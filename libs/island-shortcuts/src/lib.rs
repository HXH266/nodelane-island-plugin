//! 快捷打开原生模块：按需异步提取本机文件图标，并用系统默认程序打开网址、文件与快捷方式。

#[allow(dead_code, reason = "复用模块共用的 Lua 5.1 绑定和 ABI 2 校验")]
#[path = "../../lua.rs"]
mod lua;
mod png;
mod win;
mod worker;

use lua::{BusyGuard, Function, Lua};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
};
use worker::Worker;

const EVENT: &CStr = c"island.shortcuts.icons";
const TYPE: &CStr = c"island.shortcuts.worker";
const MAX_TARGET_BYTES: usize = 8192;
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
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_rawseti(l: Lua, index: c_int, n: c_int);
    fn luaL_loadbuffer(l: Lua, data: *const u8, len: usize, name: *const c_char) -> c_int;
    fn lua_call(l: Lua, args: c_int, results: c_int);
}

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

fn valid_target(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_TARGET_BYTES
        && !text
            .chars()
            .any(|c| c == '\0' || (c.is_control() && c != '\t'))
}

extern "C-unwind" fn enqueue(lua: Lua) -> c_int {
    let path = match lua.text(2) {
        Ok(s) if valid_target(&s) => s,
        Ok(_) => return lua.finish(Err(c"expected a non-empty path")),
        Err(err) => return lua.finish(Err(err)),
    };
    let ok = with_worker(lua, |w| w.enqueue(path)).unwrap_or(false);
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
    // SAFETY: 构造连续数组表返回已完成的 { path, kind, icon?, error? }。
    unsafe { lua_createtable(lua, items.len() as c_int, 0) };
    for (idx, item) in items.iter().enumerate() {
        lua.table(4);
        lua.push_bytes(item.path.as_bytes());
        lua.set(c"path");
        lua.push_bytes(item.kind.as_bytes());
        lua.set(c"kind");
        if let Some(icon) = &item.icon {
            lua.push_bytes(icon);
            lua.set(c"icon");
        }
        if let Some(error) = item.error {
            lua.push_bytes(error.as_bytes());
            lua.set(c"error");
        }
        // SAFETY: -2 为刚创建的数组表，栈顶为当前元素表。
        unsafe { lua_rawseti(lua, -2, (idx + 1) as c_int) };
    }
    1
}

extern "C-unwind" fn open(lua: Lua) -> c_int {
    let target = match lua.text(1) {
        Ok(s) if valid_target(&s) => s,
        Ok(_) => return lua.finish(Err(c"expected a non-empty target")),
        Err(err) => return lua.finish(Err(err)),
    };
    let outcome = {
        let _busy = BusyGuard::enter(lua);
        win::open(&target)
    };
    match outcome {
        Ok(()) => {
            // SAFETY: 返回单个布尔值。
            unsafe { lua_pushboolean(lua, 1) };
            1
        }
        Err(err) => lua.failure(err),
    }
}

extern "C-unwind" fn path_kind(lua: Lua) -> c_int {
    let path = match lua.text(1) {
        Ok(s) if valid_target(&s) => s,
        Ok(_) => return lua.finish(Err(c"expected a non-empty path")),
        Err(err) => return lua.finish(Err(err)),
    };
    lua.push_bytes(win::path_kind(&path).as_str().as_bytes());
    1
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_shortcuts(lua: Lua) -> c_int {
    const SCRIPT: &[u8] = include_bytes!("shortcuts.lua");
    lua.module(&[
        (c"start", start),
        (c"enqueue", enqueue),
        (c"poll", poll),
        (c"cancel", cancel),
        (c"open", open),
        (c"path_kind", path_kind),
    ]);
    // SAFETY: 将私有原生函数表与事件名传入内嵌封装脚本。
    unsafe {
        if luaL_loadbuffer(
            lua,
            SCRIPT.as_ptr(),
            SCRIPT.len(),
            c"=island.shortcuts".as_ptr(),
        ) != 0
        {
            return lua.finish(Err(c"cannot load island.shortcuts"));
        }
        lua_pushvalue(lua, -2);
        lua.push_bytes(EVENT.to_bytes());
        lua_call(lua, 2, 1);
    }
    1
}
