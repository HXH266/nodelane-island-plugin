//! Lua 5.1 stack and userdata boundary. Each exported closure captures the module
//! userdata and the private table anchoring its subscriptions.

use crate::{Busy, Device, Host, Module, Post};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr::NonNull,
    slice,
};

#[repr(transparent)]
#[derive(Clone, Copy)]
struct Lua(NonNull<c_void>);
type Function = extern "C-unwind" fn(Lua) -> c_int;
type Slot = Option<Box<Module>>;

const GLOBALS: c_int = -10002;
const STATE: c_int = GLOBALS - 1;
const ANCHORS: c_int = GLOBALS - 2;
const BOOLEAN: c_int = 1;
const TABLE: c_int = 5;
const STRING: c_int = 4;
const METATABLE: &CStr = c"island.devices.module";
const ABI_ERROR: &CStr = c"expected Island native API ABI 2 and a valid plugin handle";

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_type(l: Lua, i: c_int) -> c_int;
    fn lua_gettop(l: Lua) -> c_int;
    fn lua_settop(l: Lua, i: c_int);
    fn lua_rawget(l: Lua, i: c_int);
    fn lua_rawset(l: Lua, i: c_int);
    fn lua_rawseti(l: Lua, i: c_int, n: c_int);
    fn lua_setfield(l: Lua, i: c_int, key: *const c_char);
    fn lua_setmetatable(l: Lua, i: c_int) -> c_int;
    fn lua_newuserdata(l: Lua, size: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, key: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, i: c_int, key: *const c_char) -> *mut c_void;
    fn lua_tolstring(l: Lua, i: c_int, len: *mut usize) -> *const u8;
    fn lua_tonumber(l: Lua, i: c_int) -> f64;
    fn lua_toboolean(l: Lua, i: c_int) -> c_int;
    fn lua_touserdata(l: Lua, i: c_int) -> *mut c_void;
    fn lua_pushvalue(l: Lua, i: c_int);
    fn lua_pushinteger(l: Lua, value: isize);
    fn lua_pushlstring(l: Lua, data: *const u8, len: usize);
    fn lua_pushnil(l: Lua);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_pcall(l: Lua, args: c_int, results: c_int, handler: c_int) -> c_int;
    fn luaL_error(l: Lua, fmt: *const c_char, ...) -> c_int;
}

// ABI 2 prefix of sdk/include/island.h. A short caller may supply only Header.
#[repr(C)]
struct Header {
    version: u32,
    size: u32,
}
#[repr(C)]
struct IslandApi {
    header: Header,
    post: Option<Post>,
    log: Option<extern "C" fn(u64, c_int, *const c_char)>,
    busy_begin: Option<Busy>,
    busy_end: Option<Busy>,
}

impl Lua {
    fn kind(self, i: c_int) -> c_int {
        // SAFETY: lua_type accepts both real and absent indices.
        unsafe { lua_type(self, i) }
    }

    fn push(self, bytes: &[u8]) {
        // SAFETY: Lua copies the counted string while the slice is live.
        unsafe { lua_pushlstring(self, bytes.as_ptr(), bytes.len()) };
    }

    fn get(self, table: c_int, key: &CStr) {
        self.push(key.to_bytes());
        // SAFETY: All callers pass an absolute table index or a table pseudo-index.
        unsafe { lua_rawget(self, table) };
    }

    fn set(self, key: &CStr) {
        // SAFETY: Callers put the value immediately above its freshly created table.
        unsafe { lua_setfield(self, -2, key.as_ptr()) };
    }

    fn error(self, error: &'static CStr) -> c_int {
        // SAFETY: The two C strings are static. No module borrow or lock spans luaL_error.
        unsafe { luaL_error(self, c"%s".as_ptr(), error.as_ptr()) }
    }

    fn failure(self, message: &str) -> c_int {
        // SAFETY: Every callback uses fewer than LUA_MINSTACK temporary slots.
        unsafe { lua_pushnil(self) };
        self.push(message.as_bytes());
        2
    }

    fn accessor(self, table: c_int, key: &CStr) -> Option<()> {
        self.get(table, key);
        // SAFETY: pcall invokes the verified function and catches Lua errors from the accessor.
        (self.kind(-1) == 6 && unsafe { lua_pcall(self, 0, 1, 0) } == 0).then_some(())
    }

    fn host(self) -> Option<Host> {
        // SAFETY: luaopen left the global island on top, rooted throughout both accessors.
        let table = unsafe { lua_gettop(self) };
        if self.kind(table) != TABLE {
            return None;
        }
        self.accessor(table, c"native_api")?;
        if self.kind(-1) != 2 {
            return None;
        } // LUA_TLIGHTUSERDATA
        // SAFETY: island.h guarantees a live, aligned header from the trusted accessor.
        let api = unsafe { lua_touserdata(self, -1) }.cast::<IslandApi>();
        if api.is_null() || !api.is_aligned() {
            return None;
        }
        // SAFETY: Read just the fixed header until the ABI 2 prefix is known to fit.
        let header = unsafe { &*api.cast::<Header>() };
        if header.version < 2 || (header.size as usize) < size_of::<IslandApi>() {
            return None;
        }
        // SAFETY: The verified prefix contains each optional function pointer.
        let (post, begin, end) = unsafe { ((*api).post?, (*api).busy_begin?, (*api).busy_end?) };
        self.accessor(table, c"native_handle")?;
        if self.kind(-1) != 3 {
            return None;
        } // LUA_TNUMBER
        // SAFETY: The handle is a Lua 5.1 number at the top of the current stack.
        let n = unsafe { lua_tonumber(self, -1) };
        if n.fract() != 0.0 || !(1.0..2.0_f64.powi(64)).contains(&n) {
            return None;
        }
        Some(Host {
            plugin: n as u64,
            post,
            begin,
            end,
        })
    }

    fn event(self, index: c_int) -> Option<CString> {
        if self.kind(index) != STRING {
            return None;
        }
        let mut len = 0;
        // SAFETY: The string stays rooted at index while CString copies its counted bytes.
        let bytes = unsafe {
            let data = lua_tolstring(self, index, &mut len);
            slice::from_raw_parts(data, len)
        };
        if !bytes.is_empty() && std::str::from_utf8(bytes).is_ok() {
            CString::new(bytes).ok()
        } else {
            None
        }
    }

    fn state<R>(self, apply: impl FnOnce(&mut Module) -> R) -> Option<R> {
        // SAFETY: Only luaopen initializes this metatable's pointer-sized Slot. The VM
        // serializes calls, and apply never invokes Lua while the module is borrowed.
        unsafe {
            let slot = luaL_checkudata(self, STATE, METATABLE.as_ptr()).cast::<Slot>();
            (*slot).as_deref_mut().map(apply)
        }
    }

    fn function(self, key: &CStr, f: Function, state: c_int, anchors: c_int) {
        // SAFETY: Both indices refer to the live module's userdata and strong table.
        unsafe {
            lua_pushvalue(self, state);
            lua_pushvalue(self, anchors);
            lua_pushcclosure(self, f, 2);
        }
        self.set(key);
    }

    fn unanchor(self, sub: c_int) {
        // SAFETY: sub is a rooted table. The shared anchors table is the second upvalue.
        unsafe {
            lua_pushvalue(self, sub);
            lua_pushnil(self);
            lua_rawset(self, ANCHORS);
        }
    }

    fn push_part(self, key: &CStr, part: Option<crate::model::PartBattery>) {
        let Some(part) = part else { return };
        // SAFETY: Caller has the `parts` table on top of the stack.
        unsafe {
            lua_createtable(self, 0, if part.charging.is_some() { 2 } else { 1 });
            lua_pushinteger(self, part.battery.into());
            self.set(c"battery");
            if let Some(charging) = part.charging {
                lua_pushboolean(self, charging.into());
                self.set(c"charging");
            }
        }
        self.set(key);
    }

    fn devices(self, devices: &[Device], events: bool) -> c_int {
        // SAFETY: Lua copies every field into fresh tables. Only one element at a time
        // occupies stack slots; each rawseti consumes it into the 1-based array.
        unsafe {
            lua_createtable(self, devices.len() as c_int, 0);
            for (i, d) in devices.iter().enumerate() {
                lua_createtable(self, 0, if events { 10 } else { 9 });
                self.push(d.id.as_bytes());
                self.set(c"id");
                self.push(d.name.as_bytes());
                self.set(c"name");
                self.push(d.kind.as_str().as_bytes());
                self.set(c"kind");
                lua_pushboolean(self, d.connected.into());
                self.set(c"connected");
                lua_pushboolean(self, d.bluetooth.into());
                self.set(c"bluetooth");
                if let Some(battery) = d.battery {
                    lua_pushinteger(self, battery.into());
                    self.set(c"battery");
                }
                if let Some(charging) = d.charging {
                    lua_pushboolean(self, charging.into());
                    self.set(c"charging");
                }
                if d.approximate {
                    lua_pushboolean(self, 1);
                    self.set(c"approximate");
                }
                if let Some(parts) = d.parts.filter(|p| !p.is_empty()) {
                    lua_createtable(self, 0, 3);
                    self.push_part(c"left", parts.left);
                    self.push_part(c"right", parts.right);
                    self.push_part(c"case", parts.case);
                    self.set(c"parts");
                }
                if events {
                    self.push(if d.connected {
                        b"connected"
                    } else {
                        b"disconnected"
                    });
                    self.set(c"action");
                }
                lua_rawseti(self, -2, (i + 1) as c_int);
            }
        }
        1
    }
}

extern "C-unwind" fn list(lua: Lua) -> c_int {
    let refresh = match lua.kind(1) {
        ..=0 => false,
        // SAFETY: 参数已确认是布尔值，不把字符串 "false" 当作刷新请求。
        BOOLEAN => unsafe { lua_toboolean(lua, 1) != 0 },
        _ => return lua.error(c"battery refresh must be a boolean"),
    };
    match lua.state(|module| module.list(refresh)) {
        Some(Ok(devices)) => lua.devices(&devices, false),
        Some(Err(e)) => lua.failure(&e.to_string()),
        None => lua.failure("devices module is closed"),
    }
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    let events = lua.state(|module| {
        module
            .queue
            .lock()
            .expect("event queue lock")
            .drain(..)
            .collect::<Vec<_>>()
    });
    lua.devices(&events.unwrap_or_default(), true)
}

extern "C-unwind" fn watch(lua: Lua) -> c_int {
    let name = if lua.kind(1) <= 0 {
        c"island.devices".to_owned()
    } else if let Some(name) = lua.event(1) {
        name
    } else {
        return lua.error(c"watch event must be a nonempty UTF-8 string without NUL bytes");
    };
    // SAFETY: Create the subscription and anchor it before starting any native resources.
    unsafe { lua_createtable(lua, 0, 1) };
    lua.function(c"cancel", cancel, STATE, ANCHORS);
    // SAFETY: The subscription remains on the stack below its duplicate key.
    unsafe { lua_pushvalue(lua, -1) };
    lua.push(name.to_bytes());
    // SAFETY: The subscription key and event string are on top.
    unsafe { lua_rawset(lua, ANCHORS) };
    match lua.state(|module| module.subscribe(name)) {
        Some(Ok(())) => 1,
        result => {
            lua.unanchor(-1);
            lua.failure(
                result
                    .and_then(Result::err)
                    .as_deref()
                    .unwrap_or("devices module is closed"),
            )
        }
    }
}

extern "C-unwind" fn cancel(lua: Lua) -> c_int {
    if lua.kind(1) != TABLE {
        return lua.error(c"subscription:cancel() requires a subscription table");
    }
    // SAFETY: Look up self in the module-private strong table. Only active
    // subscriptions map to event strings; a second cancellation finds nil.
    unsafe {
        lua_pushvalue(lua, 1);
        lua_rawget(lua, ANCHORS);
    }
    if let Some(name) = lua.event(-1) {
        lua.unanchor(1);
        lua.state(|module| module.cancel(&name));
    }
    0
}

extern "C-unwind" fn gc(lua: Lua) -> c_int {
    // SAFETY: Only the registered userdata can pass checkudata. Taking the Box
    // clears the slot before Drop joins the worker and makes __gc idempotent.
    unsafe {
        let slot = luaL_checkudata(lua, 1, METATABLE.as_ptr()).cast::<Slot>();
        drop((*slot).take());
    }
    0
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_devices(lua: Lua) -> c_int {
    lua.get(GLOBALS, c"island");
    let host = if lua.kind(-1) == 0 {
        None
    } else if let Some(host) = lua.host() {
        Some(host)
    } else {
        return lua.error(ABI_ERROR);
    };
    // SAFETY: Set up the finalizer and module state before publishing closures.
    // Lua owns the suitably aligned Slot from here through its final __gc.
    unsafe {
        lua_settop(lua, 0);
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        luaL_newmetatable(lua, METATABLE.as_ptr());
        lua_pushcclosure(lua, gc, 0);
        lua.set(c"__gc");
        lua_setmetatable(lua, 1);
        slot.write(Some(Box::new(Module {
            host,
            watch: None,
            queue: Default::default(),
            mta: None,
            battery: None,
        })));
        lua_createtable(lua, 0, 0);
        lua_createtable(lua, 0, 3);
    }
    lua.function(c"list", list, 1, 2);
    lua.function(c"poll", poll, 1, 2);
    lua.function(c"watch", watch, 1, 2);
    1
}
