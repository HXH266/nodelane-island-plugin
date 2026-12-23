//! island.ime 原生模块的参数校验、多 VM 隔离、MTA 插件线程实测及热重载/卸载 DLL 释放测试。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/files.rs"]
mod files;

use files::Files;
use island_core::activity::HostCommand;
use island_script::{PluginEvent, PluginHost, UnloadResult, discover, trusted_vm};
use mlua::{LightUserData, Lua, Table};
use std::{
    cell::RefCell,
    ffi::{c_char, c_int},
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};
use windows::{
    Win32::{Foundation::ERROR_MOD_NOT_FOUND, System::LibraryLoader::GetModuleHandleW},
    core::HSTRING,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn install(files: &Files) -> Result<PathBuf> {
    static DLL: LazyLock<PathBuf> =
        LazyLock::new(|| cdylib::build(&["ime"], false).join("island_ime.dll"));
    let lib = files.dir.join("plugins");
    fs::create_dir_all(lib.join("island"))?;
    fs::copy(&*DLL, lib.join("island/ime.dll"))?;
    Ok(lib)
}

fn vm(lib: &Path) -> mlua::Result<Lua> {
    let lua = unsafe { trusted_vm() };
    let pkg = lua.globals().get::<Table>("package")?;
    pkg.set("path", "")?;
    pkg.set("cpath", lib.join("?.dll"))?;
    Ok(lua)
}

#[repr(C)]
struct Api {
    version: u32,
    size: u32,
    post: extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int,
    log: extern "C" fn(u64, c_int, *const c_char),
    busy_begin: extern "C" fn(u64),
    busy_end: extern "C" fn(u64),
}

extern "C" fn post(_: u64, _: *const c_char, _: *const c_char, _: usize) -> c_int {
    0
}
extern "C" fn log(_: u64, _: c_int, _: *const c_char) {}
thread_local! {
    static BEGIN: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    static END: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}
extern "C" fn begin(h: u64) {
    BEGIN.with_borrow_mut(|v| v.push(h));
}
extern "C" fn end(h: u64) {
    END.with_borrow_mut(|v| v.push(h));
}

const API: Api = Api {
    version: 2,
    size: size_of::<Api>() as u32,
    post,
    log,
    busy_begin: begin,
    busy_end: end,
};

fn provide_api(lua: &Lua, handle: u64) -> mlua::Result<()> {
    let island = lua.create_table()?;
    let ptr = LightUserData(std::ptr::from_ref(&API).cast_mut().cast());
    island.set("native_api", lua.create_function(move |_, ()| Ok(ptr))?)?;
    island.set(
        "native_handle",
        lua.create_function(move |_, ()| Ok(handle))?,
    )?;
    lua.globals().set("island", island)
}

#[test]
fn standalone_status_argument_validation_and_multi_vm_isolation() -> Result {
    let files = Files::in_temp("Island ime")?;
    let lib = install(&files)?;
    let standalone = vm(&lib)?;
    standalone
        .load(
            r#"
        local ime = require "island.ime"
        local ffi = require "ffi"
        ffi.cdef [[ short __stdcall GetKeyState(int nVirtKey); ]]
        local c1 = bit.band(ffi.C.GetKeyState(0x14), 1) ~= 0
        local s = ime.status()
        local c2 = bit.band(ffi.C.GetKeyState(0x14), 1) ~= 0
        assert(type(s) == "table" and type(s.name) == "string" and #s.name > 0)
        assert(type(s.source_id) == "string" and #s.source_id > 0)
        assert(type(s.lang) == "string" and #s.lang >= 2 and type(s.window) == "number")
        for _, k in ipairs({"chinese", "caps_lock", "full_shape", "chinese_punctuation", "controllable", "convertible", "shape_available", "shape_controllable"}) do
            assert(type(s[k]) == "boolean", k)
        end
        if not s.controllable then assert(not s.convertible) end
        if not s.convertible then assert(not s.shape_available) end
        if not s.shape_available then assert(not s.shape_controllable) end
        if c1 == c2 then assert(s.caps_lock == c1) end
        assert(not pcall(ime.set_wetype_shape_hotkey))
        ime.set_wetype_shape_hotkey(true)
        ime.set_wetype_shape_hotkey(false)

        local sub, err = ime.watch()
        assert(sub == nil and err == "missing Island native API")
        for _, bad in ipairs({"", false, 9, {}, "a\0b", "\xff"}) do
            assert(not pcall(ime.watch, bad))
        end
        for _, bad in ipairs({"true", 1, {}}) do
            assert(not pcall(ime.toggle_mode, bad))
            assert(not pcall(ime.toggle_caps, bad))
            assert(not pcall(ime.toggle_shape, bad))
            assert(not pcall(ime.set_wetype_shape_hotkey, bad))
            assert(not pcall(ime.toggle_punctuation, bad))
        end
        assert(not pcall(ime.open_settings, "typing"))
    "#,
        )
        .exec()?;

    let first = vm(&lib)?;
    let second = vm(&lib)?;
    provide_api(&first, 101)?;
    provide_api(&second, 202)?;
    first.load(r#"ime = require "island.ime""#).exec()?;
    second.load(r#"ime = require "island.ime""#).exec()?;

    let expect_handle = |h| {
        let b = BEGIN.take();
        assert_eq!(b, END.take(), "unpaired watchdog");
        assert!(!b.is_empty() && b.iter().all(|&id| id == h));
    };
    BEGIN.with_borrow_mut(Vec::clear);
    END.with_borrow_mut(Vec::clear);

    first.load("assert(ime.status())").exec()?;
    expect_handle(101);
    first.load("sub = assert(ime.watch())").exec()?;
    expect_handle(101);
    second
        .load(
            r#"
        weak = setmetatable({}, { __mode = "v" })
        weak[1] = assert(ime.watch("second.ime"))
        -- 同 VM 重新加载模块不得破坏在场订阅的元表指针或锚定
        package.loaded["island.ime"] = nil
        ime = require "island.ime"
        for _ = 1, 3 do collectgarbage("collect") end
        assert(weak[1] ~= nil)
    "#,
        )
        .exec()?;
    expect_handle(202);

    // first 直接销毁 VM 由 __gc 触发回收，second 显式重复 :cancel()
    drop(first);
    expect_handle(101);
    second
        .load(
            r#"
        weak[1]:cancel()
        weak[1]:cancel()
        for _ = 1, 3 do collectgarbage("collect") end
        assert(weak[1] == nil)
    "#,
        )
        .exec()?;
    expect_handle(202);
    Ok(())
}

fn mapped(path: &Path) -> windows::core::Result<bool> {
    match unsafe { GetModuleHandleW(&HSTRING::from(path)) } {
        Ok(_) => Ok(true),
        Err(e) if e.code() == ERROR_MOD_NOT_FOUND.to_hresult() => Ok(false),
        Err(e) => Err(e),
    }
}

#[test]
fn mta_plugin_host_reads_status_joins_watcher_and_unmaps_dll_across_reloads() -> Result {
    let files = Files::shadow();
    let lib = install(&files)?;
    let dll = lib.join("island/ime.dll").canonicalize()?;
    files.plugin(
        "ime-probe",
        r#"
        local gen = tostring(island.native_handle())
        island.on("start-probe", function()
            local ime = require "island.ime"
            local before = ime.status()
            assert(type(before.name) == "string" and #before.name > 0)
            local weak = setmetatable({}, { __mode = "v" })
            weak[1] = assert(ime.watch())
            local after = ime.status()
            assert(type(after.name) == "string" and #after.name > 0)
            collectgarbage("collect")
            assert(weak[1] ~= nil)
            island.activity { id = "watching-" .. gen }
        end)
        island.activity { id = "ready-" .. gen }
    "#,
    );
    let spec = discover(&files.dir)?.plugins.pop().expect("ime-probe");
    let mut host = PluginHost::new()?;
    unsafe { host.load(spec.clone(), None) }?;
    for generation in 0..3 {
        if generation > 0 {
            assert_eq!(
                unsafe { host.reload(spec.clone(), None) }?,
                UnloadResult::Exited
            );
        }
        let h = host.generation("ime-probe").unwrap().handle;
        let ready = host.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(ready, HostCommand::Upsert(s) if s.id.id.as_ref() == format!("ready-{h}"))
        );
        assert!(!mapped(&dll)?, "retired generation leaked ime.dll");

        assert!(host.send(
            "ime-probe",
            PluginEvent::Custom {
                name: "start-probe".into(),
                payload: None,
            }
        ));
        let watching = host.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(watching, HostCommand::Upsert(s) if s.id.id.as_ref() == format!("watching-{h}"))
        );
        assert!(mapped(&dll)?);
    }
    assert_eq!(host.unload("ime-probe"), UnloadResult::Exited);
    assert!(!mapped(&dll)?, "unload retained ime.dll");
    Ok(())
}
