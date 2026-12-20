//! 系统通知辅助原生模块：AUMID 应用图标异步解析、前台焦点检测、应用唤醒与验证码提取。

mod code;
#[allow(dead_code, reason = "复用模块共用的 Lua 5.1 绑定和 ABI 2 校验")]
#[path = "../../lua.rs"]
mod lua;
mod matcher;
mod png;
mod win;
mod worker;

use lua::{BusyGuard, Function, Lua};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
};
use win::ActivateOutcome;
use worker::Worker;

const EVENT: &CStr = c"island.apps.resolved";
const TYPE: &CStr = c"island.apps.worker";
type Slot = Option<Worker>;
const _: () = assert!(align_of::<Slot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_newuserdata(l: Lua, size: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, i: c_int, name: *const c_char) -> c_int_ptr;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_pushvalue(l: Lua, index: c_int);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_pushnil(l: Lua);
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_rawseti(l: Lua, index: c_int, n: c_int);
    fn luaL_loadbuffer(l: Lua, data: *const u8, len: usize, name: *const c_char) -> c_int;
    fn lua_call(l: Lua, args: c_int, results: c_int);
}

#[allow(non_camel_case_types)]
type c_int_ptr = *mut c_void;

extern "C-unwind" fn start(lua: Lua) -> c_int {
    let Some((post, handle)) = lua
        .host()
        .and_then(|(api, handle)| Some((api.post?, handle)))
    else {
        return lua.failure("missing Island native API");
    };
    // SAFETY: x64 LuaJIT 完整 userdata 按 8 字节对齐，先挂载 __gc 保证异常或卸载时回收线程。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        if luaL_newmetatable(lua, TYPE.as_ptr()) != 0 {
            lua_pushcclosure(lua, finalize, 0);
            lua.set(c"__gc");
        }
        lua_setmetatable(lua, -2);
        slot
    };
    let worker = {
        let _busy = BusyGuard::enter(lua);
        Worker::start(move || {
            post(handle, EVENT.as_ptr(), ptr::null(), 0);
        })
    };
    let Some(worker) = worker else {
        return lua.failure("unavailable");
    };
    // SAFETY: 新建的 userdata 位于栈顶，工作线程不引用该指针。
    unsafe { slot.write(Some(worker)) };
    1
}

extern "C-unwind" fn finalize(lua: Lua) -> c_int {
    // SAFETY: 核对私有 metatable 后取出 Worker 并阻塞 join，重复调用幂等。
    if let Some(mut worker) =
        unsafe { (*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>()).take() }
    {
        worker.stop();
    }
    0
}

extern "C-unwind" fn cancel(lua: Lua) -> c_int {
    let _busy = BusyGuard::enter(lua);
    finalize(lua)
}

fn with_worker<T>(lua: Lua, f: impl FnOnce(&Worker) -> T) -> Option<T> {
    // SAFETY: 校验私有 userdata 类型，调用期间不重入 Lua。
    let slot = unsafe { &*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>() };
    slot.as_ref().map(f)
}

extern "C-unwind" fn enqueue(lua: Lua) -> c_int {
    let source = match lua.text(2) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return lua.finish(Err(c"expected a non-empty AUMID")),
        Err(err) => return lua.finish(Err(err)),
    };
    let ok = with_worker(lua, |w| w.enqueue(source)).unwrap_or(false);
    // SAFETY: 栈帧有充足槽位返回单个布尔值。
    unsafe { lua_pushboolean(lua, ok.into()) };
    1
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    let Some(items) = with_worker(lua, Worker::drain) else {
        return 0;
    };
    if items.is_empty() {
        return 0;
    }
    // SAFETY: 构造连续数组表返回已完成解析的 { source, name?, icon? }。
    unsafe { lua_createtable(lua, items.len() as c_int, 0) };
    for (idx, item) in items.iter().enumerate() {
        lua.table(3);
        lua.push_bytes(item.source.as_bytes());
        lua.set(c"source");
        if let Some(name) = &item.name {
            lua.push_bytes(name.as_bytes());
            lua.set(c"name");
        }
        if let Some(icon) = &item.icon {
            lua.push_bytes(icon);
            lua.set(c"icon");
        }
        // SAFETY: -2 为刚创建的数组表，栈顶为当前元素表。
        unsafe { lua_rawseti(lua, -2, (idx + 1) as c_int) };
    }
    1
}

fn optional_text(lua: Lua, index: c_int) -> Result<Option<String>, &'static CStr> {
    match lua.kind(index) {
        -1 | 0 => Ok(None),
        _ => lua.text(index).map(|s| (!s.trim().is_empty()).then_some(s)),
    }
}

extern "C-unwind" fn verification_code(lua: Lua) -> c_int {
    let text = match lua.text(1) {
        Ok(text) => text,
        Err(err) => return lua.finish(Err(err)),
    };
    match code::verification_code(&text) {
        Some(found) => {
            lua.push_bytes(found.as_bytes());
            1
        }
        None => {
            // SAFETY: 未匹配到验证码时显式压入 nil。
            unsafe { lua_pushnil(lua) };
            1
        }
    }
}

extern "C-unwind" fn is_foreground(lua: Lua) -> c_int {
    let source = match lua.text(1) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return lua.finish(Err(c"expected a non-empty AUMID")),
        Err(err) => return lua.finish(Err(err)),
    };
    let app_name = match optional_text(lua, 2) {
        Ok(name) => name,
        Err(err) => return lua.finish(Err(err)),
    };
    let ok = win::is_foreground(&source, app_name.as_deref());
    // SAFETY: 返回单个布尔值。
    unsafe { lua_pushboolean(lua, ok.into()) };
    1
}

extern "C-unwind" fn activate(lua: Lua) -> c_int {
    let source = match lua.text(1) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return lua.finish(Err(c"expected a non-empty AUMID")),
        Err(err) => return lua.finish(Err(err)),
    };
    let app_name = match optional_text(lua, 2) {
        Ok(name) => name,
        Err(err) => return lua.finish(Err(err)),
    };
    let outcome = {
        let _busy = BusyGuard::enter(lua);
        win::activate(&source, app_name.as_deref())
    };
    match outcome {
        ActivateOutcome::Window => lua.push_bytes(b"window"),
        ActivateOutcome::Launched => lua.push_bytes(b"launched"),
        ActivateOutcome::None => unsafe { lua_pushboolean(lua, 0) },
    }
    1
}

extern "C-unwind" fn open_notification_settings(lua: Lua) -> c_int {
    let ok = {
        let _busy = BusyGuard::enter(lua);
        win::open_notification_settings()
    };
    // SAFETY: 返回单个布尔值。
    unsafe { lua_pushboolean(lua, ok.into()) };
    1
}

extern "C-unwind" fn regex_match(lua: Lua) -> c_int {
    let pattern = match lua.text(1) {
        Ok(p) => p,
        Err(err) => return lua.finish(Err(err)),
    };
    let text = match lua.text(2) {
        Ok(t) => t,
        Err(err) => return lua.finish(Err(err)),
    };
    // Lua 第 3 参为可选布尔值 case_sensitive（默认 false）。
    let case_sensitive = match lua.kind(3) {
        -1 | 0 => false,
        1 => {
            #[link(name = "lua51", kind = "raw-dylib")]
            unsafe extern "C-unwind" {
                fn lua_toboolean(l: Lua, index: c_int) -> c_int;
            }
            // SAFETY: 已确认索引 3 为布尔类型。
            unsafe { lua_toboolean(lua, 3) != 0 }
        }
        _ => return lua.finish(Err(c"expected an optional boolean case_sensitive")),
    };
    match matcher::regex_match(&pattern, &text, case_sensitive) {
        Ok(matched) => {
            // SAFETY: 压入匹配布尔结果。
            unsafe { lua_pushboolean(lua, matched.into()) };
            1
        }
        Err(err) => lua.failure(&err),
    }
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_apps(lua: Lua) -> c_int {
    const SCRIPT: &[u8] = include_bytes!("apps.lua");
    lua.module(&[
        (c"start", start),
        (c"enqueue", enqueue),
        (c"poll", poll),
        (c"cancel", cancel),
        (c"verification_code", verification_code),
        (c"regex_match", regex_match),
        (c"is_foreground", is_foreground),
        (c"activate", activate),
        (c"open_notification_settings", open_notification_settings),
    ]);
    // SAFETY: 将私有原生函数表与事件名传入内嵌封装脚本。
    unsafe {
        if luaL_loadbuffer(lua, SCRIPT.as_ptr(), SCRIPT.len(), c"=island.apps".as_ptr()) != 0 {
            return lua.finish(Err(c"cannot load island.apps"));
        }
        lua_pushvalue(lua, -2);
        lua.push_bytes(EVENT.to_bytes());
        lua_call(lua, 2, 1);
    }
    1
}
