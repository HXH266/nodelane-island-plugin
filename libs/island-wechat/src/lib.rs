//! 微信 4.x 纯 UIA 消息监听与点击直达模块。

mod avatar;
mod detector;
mod gate;
#[allow(dead_code, reason = "复用模块共用的 Lua 5.1 绑定和 ABI 2 校验")]
#[path = "../../lua.rs"]
mod lua;
mod parser;
mod uia;
mod watch;

use detector::{Batch, MessageItem};
use lua::{BusyGuard, Function, Lua};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
};
use watch::Worker;

const EVENT: &CStr = c"island.wechat.changed";
const TYPE: &CStr = c"island.wechat.worker";
const UNAVAILABLE: &str = "unavailable";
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
    // SAFETY: LuaJIT x64 完整 userdata 八字节对齐。先安装 __gc 终结器，确保任何异常路径均回收线程。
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
    if worker.is_none() {
        return lua.failure(UNAVAILABLE);
    }
    // SAFETY: userdata 位于栈顶，工作线程不持有其指针。
    unsafe { slot.write(worker) };
    1
}

extern "C-unwind" fn finalize(lua: Lua) -> c_int {
    // SAFETY: 校验私有 metatable 后取走工作线程，重复取消与 GC 终结幂等。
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
    // SAFETY: 校验私有 userdata 类型，调用期内不重入 Lua。
    let slot = unsafe { &*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>() };
    slot.as_ref().map(f)
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    let Some(batch) = with_worker(lua, Worker::poll).flatten() else {
        return 0;
    };
    push_batch(lua, &batch);
    1
}

extern "C-unwind" fn activate(lua: Lua) -> c_int {
    let id = if lua.kind(2) <= 0 {
        String::new()
    } else {
        match lua.text(2) {
            Ok(id) if !id.is_empty() => id,
            Ok(_) => return lua.finish(Err(c"expected a non-empty session id")),
            Err(err) => return lua.finish(Err(err)),
        }
    };
    let ok = {
        let _busy = BusyGuard::enter(lua);
        with_worker(lua, |w| w.activate(id)).unwrap_or(false)
    };
    // SAFETY: 回调栈帧有充足空间压入单个布尔返回值。
    unsafe { lua_pushboolean(lua, ok.into()) };
    1
}

fn push_batch(lua: Lua, batch: &Batch) {
    lua.table(3);
    push_items(lua, &batch.added);
    lua.set(c"added");
    push_items(lua, &batch.updated);
    lua.set(c"updated");
    // SAFETY: 创建连续整数下标数组保存已读撤回的会话 ID。
    unsafe { lua_createtable(lua, batch.removed.len() as c_int, 0) };
    for (idx, id) in batch.removed.iter().enumerate() {
        lua.push_bytes(id.as_bytes());
        // SAFETY: 栈顶为元素，-2 为刚创建的数组表。
        unsafe { lua_rawseti(lua, -2, (idx + 1) as c_int) };
    }
    lua.set(c"removed");
}

fn push_items(lua: Lua, items: &[MessageItem]) {
    // SAFETY: 创建连续数组表，逐项填入结构化会话摘要。
    unsafe { lua_createtable(lua, items.len() as c_int, 0) };
    for (idx, item) in items.iter().enumerate() {
        lua.table(10);
        lua.push_bytes(item.id.as_bytes());
        lua.set(c"id");
        lua.push_bytes(item.kind.as_str().as_bytes());
        lua.set(c"kind");
        lua.push_bytes(item.title.as_bytes());
        lua.set(c"title");
        if let Some(sender) = &item.sender {
            lua.push_bytes(sender.as_bytes());
            lua.set(c"sender");
        }
        if let Some(avatar) = &item.avatar {
            lua.push_bytes(avatar);
            lua.set(c"avatar");
        }
        lua.push_bytes(item.body.as_bytes());
        lua.set(c"body");
        lua.push_integer(item.unread as isize);
        lua.set(c"unread");
        // SAFETY: 为当前消息表压入布尔标志。
        unsafe { lua_pushboolean(lua, item.muted.into()) };
        lua.set(c"muted");
        unsafe { lua_pushboolean(lua, item.mention.into()) };
        lua.set(c"mention");
        unsafe { lua_pushboolean(lua, item.foreground.into()) };
        lua.set(c"foreground");
        unsafe { lua_rawseti(lua, -2, (idx + 1) as c_int) };
    }
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_wechat(lua: Lua) -> c_int {
    const SCRIPT: &[u8] = include_bytes!("wechat.lua");
    lua.module(&[
        (c"start", start),
        (c"poll", poll),
        (c"activate", activate),
        (c"cancel", cancel),
    ]);
    // SAFETY: 将私有原生函数表与事件名仅传给内嵌脚本封装。
    unsafe {
        if luaL_loadbuffer(
            lua,
            SCRIPT.as_ptr(),
            SCRIPT.len(),
            c"=island.wechat".as_ptr(),
        ) != 0
        {
            return lua.finish(Err(c"cannot load island.wechat"));
        }
        lua_pushvalue(lua, -2);
        lua.push_bytes(EVENT.to_bytes());
        lua_call(lua, 2, 1);
    }
    1
}
