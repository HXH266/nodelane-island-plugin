//! 选区变化只传令牌。插件明确请求时，才在同一 MTA 核对选区并取词。

mod copy;

#[allow(dead_code, reason = "复用模块共用的 Lua 5.1 绑定和 ABI 2 校验")]
#[path = "../../lua.rs"]
mod lua;
mod mouse;
mod uia;
mod watch;

use lua::{BusyGuard, Function, Lua};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
};
use watch::Worker;

const EVENT: &CStr = c"island.selection.changed";
const TYPE: &CStr = c"island.selection.worker";
type Slot = Option<Worker>;
const _: () = assert!(align_of::<Slot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_newuserdata(l: Lua, size: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, i: c_int, name: *const c_char) -> *mut c_void;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_pushvalue(l: Lua, index: c_int);
    fn lua_pushnil(l: Lua);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_toboolean(l: Lua, i: c_int) -> c_int;
    fn luaL_loadbuffer(l: Lua, data: *const u8, len: usize, name: *const c_char) -> c_int;
    fn lua_call(l: Lua, args: c_int, results: c_int);
}

extern "C-unwind" fn start(lua: Lua) -> c_int {
    // SAFETY: 只让显式布尔 true 授权模拟复制，不能把字符串或数字当作开关。
    let copy_fallback = lua.kind(1) == 1 && unsafe { lua_toboolean(lua, 1) } != 0;
    let Some((post, handle)) = lua
        .host()
        .and_then(|(api, handle)| Some((api.post?, handle)))
    else {
        return lua.failure("missing Island native API");
    };
    // SAFETY: LuaJIT x64 完整 userdata 八字节对齐。先安装终结器，入口失败也可回收线程。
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
        Worker::start(copy_fallback, move || {
            post(handle, EVENT.as_ptr(), ptr::null(), 0);
        })
    };
    if worker.is_none() {
        return lua.failure(uia::UNAVAILABLE);
    }
    // SAFETY: userdata 仍在栈顶，工作线程从未取得其指针。
    unsafe { slot.write(worker) };
    1
}

extern "C-unwind" fn finalize(lua: Lua) -> c_int {
    // SAFETY: 校验私有类型后取走工作线程，取消与 GC 重复执行安全。
    if let Some(worker) = unsafe { (*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>()).take() }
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
    // SAFETY: 校验私有类型，工作线程槽仅在本次调用内借用，期间不重入 Lua。
    let slot = unsafe { &*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>() };
    slot.as_ref().map(f)
}

extern "C-unwind" fn abort(lua: Lua) -> c_int {
    with_worker(lua, Worker::abort);
    0
}

extern "C-unwind" fn current(lua: Lua) -> c_int {
    let id = lua.text(2).ok().and_then(|id| id.parse().ok());
    let Some(active) = id
        .and_then(|token| with_worker(lua, |w| w.current(token)))
        .unwrap_or(Some(false))
    else {
        // 复核尚未完成，不能把暂时不可用当作选区已撤销。
        return 0;
    };
    // SAFETY: 回调帧有一个返回值槽。
    unsafe { lua_pushboolean(lua, active.into()) };
    1
}

extern "C-unwind" fn request(lua: Lua) -> c_int {
    let Some(token) = lua.text(2).ok().and_then(|id| id.parse().ok()) else {
        return lua.failure(uia::UNAVAILABLE);
    };
    let cursor = if lua.kind(3) > 0 {
        let Some(id) = lua.text(3).ok().and_then(|id| id.parse().ok()) else {
            return lua.failure(uia::UNAVAILABLE);
        };
        Some(id)
    } else {
        None
    };
    if with_worker(lua, |w| w.request(token, cursor)) != Some(true) {
        return lua.failure(uia::UNAVAILABLE);
    }
    lua.push_integer(1);
    1
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    let Some((Some(token), reply)) = with_worker(lua, Worker::poll) else {
        return 0;
    };
    lua.push_bytes(token.to_string().as_bytes());
    match reply {
        None => 1,
        Some(Ok((text, cursor))) => {
            lua.push_bytes(text.as_bytes());
            if let Some(cursor) = cursor {
                // SAFETY: 保留错误值的位置，第四个返回值是下一段的游标。
                unsafe { lua_pushnil(lua) };
                lua.push_bytes(cursor.to_string().as_bytes());
                4
            } else {
                2
            }
        }
        Some(Err(err)) => 1 + lua.failure(err),
    }
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_selection(lua: Lua) -> c_int {
    const SCRIPT: &[u8] = include_bytes!("selection.lua");
    lua.module(&[
        (c"start", start),
        (c"current", current),
        (c"request", request),
        (c"abort", abort),
        (c"poll", poll),
        (c"cancel", cancel),
    ]);
    // SAFETY: 将私有原生函数表和事件名只交给内嵌脚本。
    unsafe {
        if luaL_loadbuffer(
            lua,
            SCRIPT.as_ptr(),
            SCRIPT.len(),
            c"=island.selection".as_ptr(),
        ) != 0
        {
            return lua.finish(Err(c"cannot load island.selection"));
        }
        lua_pushvalue(lua, -2);
        lua.push_bytes(EVENT.to_bytes());
        lua_call(lua, 2, 1);
    }
    1
}
