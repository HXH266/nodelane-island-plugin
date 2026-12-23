//! 读取与控制 Windows 输入法中英模式、大小写锁定、全半角及标点的 LuaJIT 原生模块。

#[allow(dead_code, reason = "复用模块共用的 Lua 5.1 绑定和 ABI 2 校验")]
#[path = "../../lua.rs"]
mod lua;
mod watch;
mod win;

use lua::{BusyGuard, Function, Lua};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    sync::Arc,
};
use watch::Subscription;
use win::{IME_CMODE_FULLSHAPE, IME_CMODE_SYMBOL, SharedState, Snapshot};

const DEFAULT_EVENT: &CStr = c"island.ime";
const CONTEXT_MT: &CStr = c"island.ime.context";
const SUBSCRIPTION_MT: &CStr = c"island.ime.subscription";
const REGISTRY_INDEX: c_int = -10000;
const GLOBALS: c_int = -10002;
const BOOLEAN: c_int = 1;

type ContextSlot = Arc<SharedState>;
type SubSlot = Option<Subscription>;
const _: () = assert!(align_of::<ContextSlot>() <= 8 && align_of::<SubSlot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_gettop(l: Lua) -> c_int;
    fn lua_settop(l: Lua, i: c_int);
    fn lua_getfield(l: Lua, i: c_int, key: *const c_char);
    fn lua_setfield(l: Lua, i: c_int, key: *const c_char);
    fn lua_rawset(l: Lua, i: c_int);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_toboolean(l: Lua, i: c_int) -> c_int;
    fn lua_pushnil(l: Lua);
    fn lua_pushvalue(l: Lua, i: c_int);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_newuserdata(l: Lua, size: usize) -> *mut c_void;
    fn lua_touserdata(l: Lua, i: c_int) -> *mut c_void;
    fn lua_getmetatable(l: Lua, i: c_int) -> c_int;
    fn lua_setmetatable(l: Lua, i: c_int) -> c_int;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, i: c_int, name: *const c_char) -> *mut c_void;
}

fn shared_state(lua: Lua) -> &'static Arc<SharedState> {
    // SAFETY: 每个模块函数第 3 个上值均为本 VM 初始化时创建的 ContextSlot 完整 userdata。
    unsafe { &*lua_touserdata(lua, GLOBALS - 3).cast::<ContextSlot>() }
}

fn push_snapshot(lua: Lua, s: &Snapshot) -> c_int {
    lua.table(12);
    unsafe {
        for (key, flag) in [
            (c"chinese", s.chinese),
            (c"caps_lock", s.caps_lock),
            (c"full_shape", s.full_shape),
            (c"chinese_punctuation", s.chinese_punctuation),
            (c"controllable", s.controllable),
            (c"convertible", s.convertible),
            (c"shape_available", s.shape_available),
            (c"shape_controllable", s.shape_controllable),
        ] {
            lua_pushboolean(lua, flag.into());
            lua.set(key);
        }
    }
    lua.push_bytes(s.lang.as_bytes());
    lua.set(c"lang");
    lua.push_bytes(s.name.as_bytes());
    lua.set(c"name");
    lua.push_bytes(s.source.id().as_bytes());
    lua.set(c"source_id");
    lua.push_integer(s.window as isize);
    lua.set(c"window");
    1
}

fn toggle_with(lua: Lua, op: impl FnOnce(&SharedState, Option<bool>) -> Snapshot) -> c_int {
    let desired = match lua.kind(1) {
        -1 | 0 => None,
        BOOLEAN => Some(unsafe { lua_toboolean(lua, 1) != 0 }),
        _ => return lua.finish(Err(c"expected an optional boolean")),
    };
    let snap = {
        let _busy = BusyGuard::enter(lua);
        let _com = win::Apartment::enter();
        op(shared_state(lua), desired)
    };
    push_snapshot(lua, &snap)
}

extern "C-unwind" fn status(lua: Lua) -> c_int {
    let snap = {
        let _busy = BusyGuard::enter(lua);
        let _com = win::Apartment::enter();
        win::sample(shared_state(lua))
    };
    push_snapshot(lua, &snap)
}

extern "C-unwind" fn toggle_mode(lua: Lua) -> c_int {
    toggle_with(lua, win::toggle_mode)
}

extern "C-unwind" fn toggle_caps(lua: Lua) -> c_int {
    toggle_with(lua, win::toggle_caps)
}

extern "C-unwind" fn toggle_shape(lua: Lua) -> c_int {
    toggle_with(lua, |s, want| {
        win::toggle_conv_bit(s, IME_CMODE_FULLSHAPE, want)
    })
}

extern "C-unwind" fn set_wetype_shape_hotkey(lua: Lua) -> c_int {
    if lua.kind(1) != BOOLEAN {
        return lua.finish(Err(c"expected a boolean"));
    }
    let enabled = unsafe { lua_toboolean(lua, 1) != 0 };
    let mut tracker = shared_state(lua).lock().unwrap();
    if enabled != tracker.wetype_shape.is_some() {
        tracker.wetype_shape = enabled.then_some(false);
        tracker.recheck();
    }
    0
}

extern "C-unwind" fn toggle_punctuation(lua: Lua) -> c_int {
    toggle_with(lua, |s, want| {
        win::toggle_conv_bit(s, IME_CMODE_SYMBOL, want)
    })
}

extern "C-unwind" fn open_settings(lua: Lua) -> c_int {
    if lua.kind(1) > 0 {
        return lua.finish(Err(c"open_settings takes no arguments"));
    }
    let ok = {
        let _busy = BusyGuard::enter(lua);
        win::open_language_settings()
    };
    unsafe { lua_pushboolean(lua, ok.into()) };
    1
}

fn unanchor(lua: Lua, index: c_int) {
    unsafe {
        if lua_getmetatable(lua, index) != 0 {
            lua_pushvalue(lua, index);
            lua_pushnil(lua);
            lua_rawset(lua, -3);
            lua_settop(lua, -2);
        }
    }
}

extern "C-unwind" fn watch(lua: Lua) -> c_int {
    let event = match lua.kind(1) {
        -1 | 0 => DEFAULT_EVENT.to_owned(),
        _ => match lua.text(1) {
            Ok(s) if !s.is_empty() => match CString::new(s) {
                Ok(c) => c,
                Err(_) => return lua.finish(Err(c"event name contains a NUL")),
            },
            Ok(_) => return lua.finish(Err(c"watch expects a non-empty UTF-8 event string")),
            Err(e) => return lua.finish(Err(e)),
        },
    };
    let Some((post, plugin)) = lua
        .host()
        .and_then(|(api, plugin)| Some((api.post?, plugin)))
    else {
        return lua.failure("missing Island native API");
    };
    let shared = shared_state(lua).clone();

    let (slot, index) = unsafe {
        let slot = lua_newuserdata(lua, size_of::<SubSlot>()).cast::<SubSlot>();
        slot.write(None);
        let index = lua_gettop(lua);
        lua_getfield(lua, REGISTRY_INDEX, SUBSCRIPTION_MT.as_ptr());
        lua_pushvalue(lua, index);
        lua_pushboolean(lua, 1);
        lua_rawset(lua, -3);
        lua_setmetatable(lua, -2);
        (slot, index)
    };

    let started = {
        let _busy = BusyGuard::enter(lua);
        Subscription::start(shared, plugin, post, event)
    };
    match started {
        Ok(sub) => {
            unsafe { slot.write(Some(sub)) };
            1
        }
        Err(err) => {
            unanchor(lua, index);
            lua.failure(err)
        }
    }
}

extern "C-unwind" fn drop_context(lua: Lua) -> c_int {
    unsafe {
        std::ptr::drop_in_place(luaL_checkudata(lua, 1, CONTEXT_MT.as_ptr()).cast::<ContextSlot>());
    }
    0
}

extern "C-unwind" fn cancel_sub(lua: Lua) -> c_int {
    unsafe {
        let slot = luaL_checkudata(lua, 1, SUBSCRIPTION_MT.as_ptr()).cast::<SubSlot>();
        if let Some(sub) = (*slot).take() {
            {
                let _busy = BusyGuard::enter(lua);
                drop(sub);
            }
            unanchor(lua, 1);
        }
    }
    0
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_ime(lua: Lua) -> c_int {
    if let Err(err) = lua.push_host() {
        return lua.finish(Err(err));
    }
    let handle_idx = unsafe { lua_gettop(lua) };
    let api_idx = handle_idx - 1;

    // SAFETY: 为本次加载创建独立的 VM 级 SharedState，并刷新当前 VM 订阅元表的 cancel 看门狗闭包。
    unsafe {
        let ctx = lua_newuserdata(lua, size_of::<ContextSlot>()).cast::<ContextSlot>();
        ctx.write(Arc::new(SharedState::default()));
        let ctx_idx = lua_gettop(lua);
        if luaL_newmetatable(lua, CONTEXT_MT.as_ptr()) != 0 {
            lua_pushcclosure(lua, drop_context, 0);
            lua.set(c"__gc");
        }
        lua_setmetatable(lua, ctx_idx);

        luaL_newmetatable(lua, SUBSCRIPTION_MT.as_ptr());
        let mt_idx = lua_gettop(lua);
        lua_createtable(lua, 0, 1);
        lua_pushvalue(lua, api_idx);
        lua_pushvalue(lua, handle_idx);
        lua_pushcclosure(lua, cancel_sub, 2);
        lua_setfield(lua, -2, c"cancel".as_ptr());
        lua_setfield(lua, mt_idx, c"__index".as_ptr());
        lua_pushvalue(lua, api_idx);
        lua_pushvalue(lua, handle_idx);
        lua_pushcclosure(lua, cancel_sub, 2);
        lua_setfield(lua, mt_idx, c"__gc".as_ptr());
        lua_pushboolean(lua, 0);
        lua_setfield(lua, mt_idx, c"__metatable".as_ptr());
        lua_settop(lua, ctx_idx);

        let exports: &[(&CStr, Function)] = &[
            (c"status", status),
            (c"watch", watch),
            (c"toggle_mode", toggle_mode),
            (c"toggle_caps", toggle_caps),
            (c"toggle_shape", toggle_shape),
            (c"set_wetype_shape_hotkey", set_wetype_shape_hotkey),
            (c"toggle_punctuation", toggle_punctuation),
            (c"open_settings", open_settings),
        ];
        lua.table(exports.len() as c_int);
        for &(name, func) in exports {
            lua_pushvalue(lua, api_idx);
            lua_pushvalue(lua, handle_idx);
            lua_pushvalue(lua, ctx_idx);
            lua_pushcclosure(lua, func, 3);
            lua.set(name);
        }
    }
    1
}
