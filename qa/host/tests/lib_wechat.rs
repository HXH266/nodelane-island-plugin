//! 验证 island.wechat 原生 DLL 的 ABI 校验、看门狗配对、多 VM 隔离、Lua 封装与卸载释放。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/files.rs"]
mod files;

use files::{Files, temp::transient};
use island_core::activity::HostCommand;
use island_script::{PluginHost, UnloadResult, trusted_vm};
use mlua::{LightUserData, Lua, Table};
use std::{
    ffi::{CStr, c_char, c_int},
    fs,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, ThreadId},
    time::{Duration, Instant},
};
use windows::{Win32::System::LibraryLoader::GetModuleHandleW, core::HSTRING};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn install_dll(root: &Path) -> Result<PathBuf> {
    static DLL: LazyLock<PathBuf> =
        LazyLock::new(|| cdylib::build(&["wechat"], false).join("island_wechat.dll"));
    let dir = root.join("plugins/island");
    fs::create_dir_all(&dir)?;
    let dll = dir.join("wechat.dll");
    fs::copy(&*DLL, &dll)?;
    Ok(dll)
}

fn module_files() -> Result<Files> {
    let files = Files::in_temp("Island wechat")?;
    install_dll(&files.dir)?;
    Ok(files)
}

fn vm(files: &Files) -> mlua::Result<Lua> {
    // SAFETY: 仅加载当前工作区编译的受信任模块与本测试内嵌 Lua 脚本。
    let lua = unsafe { trusted_vm() };
    let package = lua.globals().get::<Table>("package")?;
    package.set("path", "")?;
    package.set("cpath", files.dir.join("plugins/?.dll").to_str().unwrap())?;
    Ok(lua)
}

#[repr(C)]
struct Api {
    abi_version: u32,
    size: u32,
    post: Option<unsafe extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int>,
    log: Option<extern "C" fn(u64, c_int, *const c_char)>,
    busy_begin: Option<extern "C" fn(u64)>,
    busy_end: Option<extern "C" fn(u64)>,
}

const PLUGIN: u64 = (1 << 33) + 11;
const OWNER: u64 = PLUGIN + 1;
const SURVIVOR: u64 = PLUGIN + 2;

const API: Api = Api {
    abi_version: 2,
    size: size_of::<Api>() as u32,
    post: Some(post),
    log: Some(log),
    busy_begin: Some(busy_begin),
    busy_end: Some(busy_end),
};

static BAD_POST: AtomicBool = AtomicBool::new(false);
static BUSY: Mutex<Vec<(ThreadId, u64, i32)>> = Mutex::new(Vec::new());

unsafe extern "C" fn post(
    _plugin: u64,
    event: *const c_char,
    payload: *const c_char,
    len: usize,
) -> c_int {
    // SAFETY: 按 island.h 契约，非空 event 在调用期内指向以 NUL 结尾的 C 字符串。
    let valid = !event.is_null()
        && unsafe { CStr::from_ptr(event) } == c"island.wechat.changed"
        && payload.is_null()
        && len == 0;
    if valid {
        0
    } else {
        BAD_POST.store(true, Ordering::Relaxed);
        -1
    }
}
extern "C" fn log(_: u64, _: c_int, _: *const c_char) {}
extern "C" fn busy_begin(plugin: u64) {
    BUSY.lock()
        .unwrap()
        .push((thread::current().id(), plugin, 1));
}
extern "C" fn busy_end(plugin: u64) {
    BUSY.lock()
        .unwrap()
        .push((thread::current().id(), plugin, -1));
}

fn busy_pairs(plugin: u64, operation: &str) -> usize {
    let caller = thread::current().id();
    let calls: Vec<_> = BUSY
        .lock()
        .unwrap()
        .extract_if(.., |(id, handle, _)| *id == caller || *handle == plugin)
        .collect();
    let pairs = calls.len() / 2;
    let mut depth = 0;
    for (tid, handle, delta) in calls {
        assert_eq!(tid, caller, "{operation}: plugin thread");
        assert_eq!(handle, plugin, "{operation}: plugin handle");
        depth += delta;
        assert!(depth >= 0, "{operation}: busy_end before busy_begin");
    }
    assert_eq!(depth, 0, "{operation}: unmatched busy_begin");
    pairs
}

fn mock_host(lua: &Lua, api: &'static Api, plugin: u64) -> mlua::Result<()> {
    let island = lua.create_table()?;
    island.set(
        "native_api",
        lua.create_function(move |_, ()| {
            Ok(LightUserData(std::ptr::from_ref(api).cast_mut().cast()))
        })?,
    )?;
    island.set(
        "native_handle",
        lua.create_function(move |_, ()| Ok(plugin))?,
    )?;
    island.set(
        "on",
        lua.create_function(|_, (_ev, _fn): (String, mlua::Function)| Ok(()))?,
    )?;
    lua.globals().set("island", island)
}

#[test]
fn require_rejects_incompatible_abi_tables_and_invalid_handles() -> Result {
    const INVALID: &[(&str, Api)] = &[
        (
            "short ABI 2 table",
            Api {
                size: API.size - 1,
                ..API
            },
        ),
        (
            "ABI 1 table",
            Api {
                abi_version: 1,
                ..API
            },
        ),
        (
            "no busy_begin",
            Api {
                busy_begin: None,
                ..API
            },
        ),
        (
            "no busy_end",
            Api {
                busy_end: None,
                ..API
            },
        ),
    ];
    let files = module_files()?;
    for (case, api) in INVALID {
        let lua = vm(&files)?;
        mock_host(&lua, api, PLUGIN)?;
        let err = lua.load("require 'island.wechat'").exec().expect_err(case);
        assert!(
            err.to_string().contains("ABI 2") || err.to_string().contains("watchdog"),
            "{case}: {err}"
        );
    }
    for handle in [
        "nil",
        "false",
        "'7'",
        "-1",
        "1.5",
        "0/0",
        "math.huge",
        "2^64",
    ] {
        let lua = vm(&files)?;
        mock_host(&lua, &API, PLUGIN)?;
        lua.load(format!(
            "island.native_handle = function() return {handle} end"
        ))
        .exec()?;
        assert!(
            lua.load("require 'island.wechat'").exec().is_err(),
            "{handle}"
        );
    }
    Ok(())
}

#[test]
fn lua_wrapper_delivers_batches_validates_arguments_and_masks_callback_errors() {
    let lua = Lua::new();
    let wrapper = lua
        .load(include_str!("../../../libs/island-wechat/src/wechat.lua"))
        .into_function()
        .unwrap();
    lua.load(
        r#"
        local callbacks = {}
        island = setmetatable({
          on = function(ev, fn) callbacks[ev] = fn end,
        }, {
          __index = function(_, key) error("unexpected island." .. tostring(key)) end,
        })
        local started, stopped, last_activated = 0, 0, nil
        local next_batch, activate_result = nil, true
        local w = (...)({
          start = function() started = started + 1; return { id = started } end,
          cancel = function() stopped = stopped + 1 end,
          poll = function()
            local out = next_batch
            next_batch = nil
            return out
          end,
          activate = function(_, id)
            last_activated = id
            return activate_result
          end,
        }, "changed")

        assert(not pcall(w.watch, 123))
        assert(not pcall(w.activate, ""))
        assert(not pcall(w.activate, 42))
        assert(not pcall(w.activate, "bad\0id"))
        assert(w.activate("before-watch") == false)

        local received = {}
        local cancel = assert(w.watch(function(batch) received[#received + 1] = batch end))
        assert(started == 1)
        -- 同一实例不能重复启动第二个监听。
        local dup, err = w.watch(function() end)
        assert(dup == nil and err == "unavailable")

        next_batch = {
          added = { { id = "wxid_1", kind = "message", title = "小林", body = "私人正文不外泄" } },
          updated = {},
          removed = {},
        }
        callbacks.changed()
        assert(#received == 1 and received[1].added[1].id == "wxid_1")
        assert(w.activate() == true and last_activated == nil)
        assert(w.activate("wxid_1") == true and last_activated == "wxid_1")
        activate_result = false
        assert(w.activate("wxid_2") == false and last_activated == "wxid_2")

        -- 幂等取消后可重新监听。
        cancel()
        cancel()
        assert(stopped == 1 and w.activate("wxid_1") == false)

        local cancel2 = assert(w.watch(function(batch) error(batch.added[1].body) end))
        next_batch = { added = { { body = "敏感聊天摘要" } }, updated = {}, removed = {} }
        local ok, msg = pcall(callbacks.changed)
        assert(not ok and not tostring(msg):find("敏感聊天摘要", 1, true))

        callbacks.unload()
        cancel2()
        assert(stopped == 2 and not w.watch(function() end))
    "#,
    )
    .call::<()>(wrapper)
    .unwrap();
}

fn remove_unlocked_dll(dll: &Path) -> std::io::Result<()> {
    transient(|| fs::File::options().write(true).share_mode(0).open(dll))?;
    transient(|| fs::remove_file(dll))
}

#[test]
fn two_vms_and_plugin_host_unload_cleanly_within_budget() -> Result {
    let files = module_files()?;
    let owner = vm(&files)?;
    let survivor = vm(&files)?;
    mock_host(&owner, &API, OWNER)?;
    mock_host(&survivor, &API, SURVIVOR)?;

    owner
        .load(
            r#"
        w = require "island.wechat"
        stop = assert(w.watch(function() end))
        -- 来源已失效的通知必须在投递前失败，不能转交默认微信。
        assert(not w.activate("session:4294967295:wxid_1"))
        assert(not w.activate("flash:4294967295:1"))
    "#,
        )
        .exec()?;
    assert!(busy_pairs(OWNER, "owner start") > 0);

    survivor
        .load(
            r#"
        w = require "island.wechat"
        stop = assert(w.watch(function() end))
    "#,
        )
        .exec()?;
    assert!(busy_pairs(SURVIVOR, "survivor start") > 0);

    owner.load("stop(); stop()").exec()?;
    assert!(busy_pairs(OWNER, "owner cancel") > 0);
    drop(owner);
    busy_pairs(OWNER, "owner drop");

    drop(survivor);
    busy_pairs(SURVIVOR, "survivor GC finalizer");
    assert!(!BAD_POST.load(Ordering::Relaxed));

    // 在真实 PluginHost 中加载、重启监听并在 500 ms 内完成卸载与 DLL 释放。
    let host_files = Files::shadow();
    let dll = install_dll(&host_files.dir)?;
    let path = HSTRING::from(dll.canonicalize()?.as_path());
    host_files.plugin(
        "wechat-lib-test",
        r#"
        local w = require "island.wechat"
        local sink = function() end
        local first = assert(w.watch(sink))
        assert(not w.watch(sink))
        first()
        first()
        assert(w.watch(sink))
        island.activity { id = "ready" }
    "#,
    );
    // SAFETY: 临时夹具目录仅包含本测试脚本与刚构建的工作区 DLL。
    let mut host = unsafe { PluginHost::open(&host_files.dir) }?;
    let output = host.recv_timeout(Duration::from_secs(5));
    // SAFETY: 仅检查模块句柄是否已载入，不增加引用计数。
    let loaded = unsafe { GetModuleHandleW(&path) };
    let start = Instant::now();
    let unload = host.unload("wechat-lib-test");
    let elapsed = start.elapsed();

    assert!(
        matches!(&output, Some(HostCommand::Upsert(s)) if s.id.id.as_ref() == "ready"),
        "expected ready activity, got {output:?}"
    );
    loaded?;
    assert_eq!(unload, UnloadResult::Exited);
    assert!(
        elapsed < Duration::from_millis(500),
        "unloading wechat-lib-test took {elapsed:?}"
    );
    remove_unlocked_dll(&dll)?;
    Ok(())
}
