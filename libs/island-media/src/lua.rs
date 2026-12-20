//! Lua 5.1 C API and the ABI 2 prefix of sdk/include/island.h.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr::{self, NonNull},
    slice,
};

use crate::{CLOSED, Module, audio, lyrics::Lookup};

#[cfg(test)]
pub(crate) mod fixture;

const GLOBALS: c_int = -10002;
const OWNER: c_int = GLOBALS - 1;
const NONE: c_int = -1;
const NIL: c_int = 0;
const BOOLEAN: c_int = 1;
const LIGHTUSERDATA: c_int = 2;
const NUMBER: c_int = 3;
const STRING: c_int = 4;
const TABLE: c_int = 5;
const FUNCTION: c_int = 6;
const TYPE_NAME: &CStr = c"island.media.module";
const ABI_ERROR: &CStr = c"expected Island native API ABI 2 and a valid plugin handle";

#[repr(transparent)]
#[derive(Clone, Copy)]
pub(crate) struct Lua(NonNull<c_void>);
pub(crate) type Function = extern "C-unwind" fn(Lua) -> c_int;

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_type(l: Lua, i: c_int) -> c_int;
    fn lua_gettop(l: Lua) -> c_int;
    fn lua_settop(l: Lua, i: c_int);
    fn lua_rawget(l: Lua, i: c_int);
    fn lua_rawset(l: Lua, i: c_int);
    fn lua_rawseti(l: Lua, i: c_int, n: c_int);
    fn lua_setfield(l: Lua, i: c_int, key: *const c_char);
    fn lua_pushvalue(l: Lua, i: c_int);
    fn lua_pushnil(l: Lua);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_pushnumber(l: Lua, value: f64);
    fn lua_pushlstring(l: Lua, value: *const u8, len: usize);
    fn lua_pushcclosure(l: Lua, function: Function, upvalues: c_int);
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_newuserdata(l: Lua, bytes: usize) -> *mut c_void;
    fn lua_setmetatable(l: Lua, i: c_int) -> c_int;
    fn lua_getfenv(l: Lua, i: c_int);
    fn lua_setfenv(l: Lua, i: c_int) -> c_int;
    fn lua_touserdata(l: Lua, i: c_int) -> *mut c_void;
    fn lua_tonumber(l: Lua, i: c_int) -> f64;
    fn lua_toboolean(l: Lua, i: c_int) -> c_int;
    fn lua_tolstring(l: Lua, i: c_int, len: *mut usize) -> *const u8;
    fn lua_pcall(l: Lua, args: c_int, results: c_int, handler: c_int) -> c_int;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_testudata(l: Lua, i: c_int, name: *const c_char) -> *mut c_void;
    fn luaL_error(l: Lua, format: *const c_char, ...) -> c_int;
}

type Post = extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int;
type Busy = extern "C" fn(u64);

#[repr(C)]
struct Header {
    abi_version: u32,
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

// Copy only the validated callbacks. The background thread never accesses Lua or an API table.
#[derive(Clone, Copy)]
pub(crate) struct Host {
    handle: u64,
    post: Post,
    begin: Busy,
    end: Busy,
}

impl Host {
    pub fn post(self, name: &CStr) -> bool {
        (self.post)(self.handle, name.as_ptr(), ptr::null(), 0) == 0
    }

    pub fn post_lyrics(self, name: &CStr, lyrics: &str) {
        (self.post)(
            self.handle,
            name.as_ptr(),
            lyrics.as_ptr().cast(),
            lyrics.len(),
        );
    }

    pub fn busy(self) -> BusyGuard {
        (self.begin)(self.handle);
        BusyGuard(self)
    }
}

pub(crate) struct BusyGuard(Host);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        (self.0.end)(self.0.handle);
    }
}

impl Lua {
    pub fn error(self, message: &'static CStr) -> c_int {
        // SAFETY: Both strings are terminated and all operation resources have been released.
        unsafe { luaL_error(self, c"%s".as_ptr(), message.as_ptr()) }
    }

    fn kind(self, i: c_int) -> c_int {
        // SAFETY: lua_type accepts missing argument slots as well.
        unsafe { lua_type(self, i) }
    }

    fn top(self) -> c_int {
        // SAFETY: This callback owns the current frame.
        unsafe { lua_gettop(self) }
    }

    fn field(self, table: c_int, name: &CStr) {
        self.bytes(name.to_bytes());
        // SAFETY: table is a positive table index or GLOBALS and the key is on the stack.
        unsafe { lua_rawget(self, table) }
    }

    fn accessor(self, table: c_int, name: &CStr) -> Result<(), &'static CStr> {
        self.field(table, name);
        // SAFETY: The checked function has no arguments and pcall catches accessor errors.
        if self.kind(-1) == FUNCTION && unsafe { lua_pcall(self, 0, 1, 0) } == 0 {
            Ok(())
        } else {
            Err(ABI_ERROR)
        }
    }

    pub fn host(self) -> Result<Option<Host>, &'static CStr> {
        self.field(GLOBALS, c"island");
        let island = self.top();
        match self.kind(island) {
            NIL => return Ok(None),
            TABLE => {}
            _ => return Err(ABI_ERROR),
        }
        self.accessor(island, c"native_api")?;
        if self.kind(-1) != LIGHTUSERDATA {
            return Err(ABI_ERROR);
        }
        // SAFETY: The trusted host provides a lightuserdata pointing to at least the fixed header.
        let p = unsafe { lua_touserdata(self, -1) }.cast::<Header>();
        if p.is_null() || !p.is_aligned() {
            return Err(ABI_ERROR);
        }
        // SAFETY: Read only the common prefix, even if an older table ends immediately after it.
        let header = unsafe { &*p };
        if header.abi_version < 2 || (header.size as usize) < size_of::<IslandApi>() {
            return Err(ABI_ERROR);
        }
        let p = p.cast::<IslandApi>();
        if !p.is_aligned() {
            return Err(ABI_ERROR);
        }
        // SAFETY: The checked size/version cover every ABI 2 slot, including nullable callbacks.
        let api = unsafe { &*p };
        let (Some(post), Some(begin), Some(end)) = (api.post, api.busy_begin, api.busy_end) else {
            return Err(ABI_ERROR);
        };
        self.accessor(island, c"native_handle")?;
        if self.kind(-1) != NUMBER {
            return Err(ABI_ERROR);
        }
        // SAFETY: native_handle returned a Lua number in the current frame.
        let handle = unsafe { lua_tonumber(self, -1) };
        // IslandPlugin 是不透明的 uint64_t，投递时原样传回宿主。
        if handle.fract() != 0.0 || !(0.0..2.0_f64.powi(64)).contains(&handle) {
            return Err(ABI_ERROR);
        }
        Ok(Some(Host {
            handle: handle as u64,
            post,
            begin,
            end,
        }))
    }

    pub fn open(self, module: Module, functions: &[(&CStr, Function)]) -> c_int {
        // SAFETY: Lua aligns full userdata for native types. Its Option is initialized once,
        // and only the checked, idempotent finalizer takes ownership back from Lua.
        unsafe {
            let p = lua_newuserdata(self, size_of::<Option<Module>>()).cast::<Option<Module>>();
            p.write(Some(module));
            luaL_newmetatable(self, TYPE_NAME.as_ptr());
            lua_pushcclosure(self, finalize, 0);
            self.set(c"__gc");
            self.boolean(false);
            self.set(c"__metatable");
            lua_setmetatable(self, -2);
            self.table(0);
            lua_setfenv(self, -2);
        }
        let owner = self.top();
        self.table(functions.len() as c_int);
        for &(name, f) in functions {
            self.method(owner, name, f);
        }
        1
    }

    fn method(self, owner: c_int, name: &CStr, function: Function) {
        // SAFETY: owner is this module's full userdata. The closure consumes its copy.
        unsafe {
            lua_pushvalue(self, owner);
            lua_pushcclosure(self, function, 1);
        }
        self.set(name);
    }

    // Keep all Lua stack operations (which can allocate or run finalizers) outside this borrow.
    pub fn with_module<T>(self, f: impl FnOnce(&mut Module) -> T) -> Option<T> {
        // SAFETY: Only module methods have this upvalue. All execute on the VM thread,
        // and f only uses native state and never re-enters the VM.
        unsafe { self.owner(OWNER)?.as_mut().as_mut().map(f) }
    }

    fn owner(self, i: c_int) -> Option<NonNull<Option<Module>>> {
        // SAFETY: testudata checks the named metatable before returning its typed storage.
        NonNull::new(unsafe { luaL_testudata(self, i, TYPE_NAME.as_ptr()) }.cast())
    }

    fn string(self, i: c_int) -> Vec<u8> {
        let mut len = 0;
        // SAFETY: Callers check LUA_TSTRING, which stays rooted until its bytes are copied.
        unsafe {
            let p = lua_tolstring(self, i, &mut len);
            slice::from_raw_parts(p, len).to_vec()
        }
    }

    pub fn event(self, i: c_int) -> Result<CString, &'static CStr> {
        match self.kind(i) {
            NONE | NIL if i == 1 => Ok(c"island.media".to_owned()),
            STRING => CString::new(self.string(i))
                .ok()
                .filter(|s| !s.is_empty() && s.to_str().is_ok())
                .ok_or(c"event must be a nonempty UTF-8 string without NUL"),
            _ => Err(c"event must be a string"),
        }
    }

    pub fn target(self) -> Option<crate::Target> {
        if self.kind(1) != TABLE {
            return None;
        }
        // 只读快照的原始字段，避免在原生播控期间执行 Lua 元方法。
        let field = |key| {
            self.field(1, key);
            if self.kind(-1) != STRING {
                return None;
            }
            String::from_utf8(self.string(-1)).ok()
        };
        self.field(1, c"liked");
        // SAFETY: 只接受布尔值，未提供状态和明确未喜欢不能混用。
        let liked = (self.kind(-1) == BOOLEAN).then(|| unsafe { lua_toboolean(self, -1) != 0 });
        Some(crate::Target {
            session_id: field(c"session_id")?.parse().ok()?,
            app_id: field(c"app_id")?,
            title: field(c"title")?,
            artist: field(c"artist")?,
            album: field(c"album")?,
            status: field(c"status")?,
            liked,
        })
    }

    fn finite(self, i: c_int) -> Option<f64> {
        // SAFETY: 已验证为数字，不接受数字字符串。
        (self.kind(i) == NUMBER)
            .then(|| unsafe { lua_tonumber(self, i) })
            .filter(|v| v.is_finite())
    }

    pub fn seconds(self) -> Result<f64, &'static CStr> {
        self.finite(2)
            .filter(|&v| v >= 0.)
            .ok_or(c"seek seconds must be a finite nonnegative number")
    }

    pub fn table(self, fields: c_int) {
        // SAFETY: All callbacks use fewer than LUA_MINSTACK temporary slots.
        unsafe { lua_createtable(self, 0, fields) }
    }

    pub fn set(self, key: &CStr) {
        // SAFETY: The value is directly above the newly created table.
        unsafe { lua_setfield(self, -2, key.as_ptr()) }
    }

    pub fn boolean(self, value: bool) {
        // SAFETY: The callback has a free result slot.
        unsafe { lua_pushboolean(self, value.into()) }
    }

    pub fn number(self, value: f64) {
        // SAFETY: The callback has a free result slot.
        unsafe { lua_pushnumber(self, value) }
    }

    pub fn bytes(self, value: &[u8]) {
        // SAFETY: Lua copies exactly these bytes before the call returns.
        unsafe { lua_pushlstring(self, value.as_ptr(), value.len()) }
    }

    pub fn nil(self) {
        // SAFETY: The callback has a free result slot.
        unsafe { lua_pushnil(self) }
    }

    pub fn failure(self, msg: &str) -> c_int {
        self.nil();
        self.bytes(msg.as_bytes());
        2
    }

    pub fn subscription(self, name: &CStr) -> c_int {
        self.table(1);
        self.method(OWNER, c"cancel", cancel);
        let sub = self.top();
        // SAFETY: The private environment is the anchors table: anchors[sub] = event.
        unsafe {
            lua_getfenv(self, OWNER);
            lua_pushvalue(self, sub);
            self.bytes(name.to_bytes());
            lua_rawset(self, -3);
            lua_settop(self, sub);
        }
        sub
    }

    pub fn unanchor(self, sub: c_int) {
        // SAFETY: sub denotes a live subscription table, outside the scratch stack slots.
        unsafe {
            lua_getfenv(self, OWNER);
            lua_pushvalue(self, sub);
            lua_pushnil(self);
            lua_rawset(self, -3);
            lua_settop(self, -2);
        }
    }
}

pub(crate) extern "C-unwind" fn output(lua: Lua) -> c_int {
    let analyze = match lua.kind(1) {
        NONE | NIL => None,
        // SAFETY: 只接受显式布尔值，普通的音量查询不会启动回环。
        BOOLEAN => Some(unsafe { lua_toboolean(lua, 1) } != 0),
        _ => return lua.error(c"expected boolean spectrum flag"),
    };
    read_output(lua, None, analyze)
}

pub(crate) extern "C-unwind" fn set_volume(lua: Lua) -> c_int {
    let Some(level) = lua.finite(2).filter(|v| (0.0..=1.0).contains(v)) else {
        return lua.error(c"volume must be a number in [0, 1]");
    };
    let Some(id) = (lua.kind(1) == STRING)
        .then(|| String::from_utf8(lua.string(1)).ok())
        .flatten()
        .filter(|s| !s.is_empty())
    else {
        return lua.error(c"expected output id");
    };
    read_output(lua, Some((&id, level as f32)), None)
}

fn read_output(lua: Lua, change: Option<(&str, f32)>, analyze: Option<bool>) -> c_int {
    let result = lua.with_module(|m| {
        let _busy = m.host.map(Host::busy);
        let sample = audio::sample(&mut m.output, change, analyze);
        if sample.is_err() {
            m.output = None;
        }
        sample
    });
    let sample = match result {
        Some(Ok(sample)) => sample,
        Some(Err(e)) => return lua.failure(&e.to_string()),
        None => return lua.failure(CLOSED),
    };
    lua.table(4);
    lua.bytes(sample.id.as_bytes());
    lua.set(c"id");
    lua.number(sample.volume.into());
    lua.set(c"volume");
    lua.number(sample.peak.into());
    lua.set(c"peak");
    if let Some(bands) = sample.bands {
        // SAFETY: 新建连续数组，每次写入都弹出栈顶的一个数值。
        unsafe {
            lua_createtable(lua, bands.len() as c_int, 0);
            for (i, value) in bands.into_iter().enumerate() {
                lua.number(value.into());
                lua_rawseti(lua, -2, (i + 1) as c_int);
            }
        }
        lua.set(c"bands");
    }
    1
}

pub(crate) extern "C-unwind" fn lyrics(lua: Lua) -> c_int {
    if lua.kind(1) == NIL {
        lua.with_module(|m| {
            if let Some(request) = m.lyrics.take() {
                let _busy = m.host.map(Host::busy);
                drop(request);
            }
        });
        lua.boolean(true);
        return 1;
    }
    let event = match lua.event(2) {
        Ok(name) => name,
        Err(e) => return lua.error(e),
    };
    let online = match lua.kind(3) {
        NONE | NIL => true,
        // SAFETY: 只有显式布尔值可以更改联网权限。
        BOOLEAN => unsafe { lua_toboolean(lua, 3) != 0 },
        _ => return lua.error(c"expected boolean online lyrics flag"),
    };
    let Some(target) = lua.target() else {
        return lua.error(c"expected media state from current()");
    };
    lua.field(1, c"duration");
    let Some(duration) = lua.finite(-1).filter(|&v| v > 0.) else {
        return lua.failure("expected positive duration");
    };
    let result = lua.with_module(|m| {
        let host = m.host.ok_or("missing Island native API")?;
        if target.session_id != m.session_id || m.source.is_none() {
            return Err("media target changed");
        }
        let _busy = host.busy();
        m.lyrics.take();
        m.lyrics = Some(
            Lookup::start(host, event, target, duration, online)
                .map_err(|_| "lyrics worker failed")?,
        );
        Ok(())
    });
    match result {
        Some(Ok(())) => {
            lua.boolean(true);
            1
        }
        Some(Err(e)) => lua.failure(e),
        None => lua.failure(CLOSED),
    }
}

extern "C-unwind" fn cancel(lua: Lua) -> c_int {
    if lua.kind(1) != TABLE {
        return lua.error(c"expected a media subscription");
    }
    // SAFETY: The owner's environment stores a private map keyed by subscription identity.
    unsafe {
        lua_getfenv(lua, OWNER);
        lua_pushvalue(lua, 1);
        lua_rawget(lua, -2);
    }
    if lua.kind(-1) == STRING {
        let name = CString::new(lua.string(-1)).expect("validated event name");
        lua.unanchor(1);
        lua.with_module(|module| module.cancel(&name));
    }
    0
}

extern "C-unwind" fn finalize(lua: Lua) -> c_int {
    if let Some(mut p) = lua.owner(1) {
        // SAFETY: Only this VM thread finalizes its userdata. take makes repeated calls harmless.
        drop(unsafe { p.as_mut().take() });
    }
    0
}
