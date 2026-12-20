//! Exercise island.media through the Lua C loader and a real plugin generation.
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/files.rs"]
mod files;

use files::{Files, temp::transient};
use island_core::activity::HostCommand;
use island_script::{PluginHost, UnloadResult, trusted_vm};
use mlua::{LightUserData, Lua, Table};
use std::{
    collections::BTreeMap,
    ffi::{CStr, c_char, c_int},
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, ThreadId},
    time::{Duration, Instant},
};
use windows::{Win32::System::LibraryLoader::GetModuleHandleW, core::HSTRING};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const FIRST_EVENT_TIMEOUT: Duration = Duration::from_secs(10);

fn media_dll(fixture: bool) -> &'static Path {
    static DLL: OnceLock<PathBuf> = OnceLock::new();
    static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
    let dll = if fixture { &FIXTURE } else { &DLL };
    dll.get_or_init(|| cdylib::build(&["media"], fixture).join("island_media.dll"))
}

fn install(files: &Files) -> Result<PathBuf> {
    let dir = files.dir.join("plugins/island");
    fs::create_dir_all(&dir)?;
    let path = dir.join("media.dll");
    fs::copy(media_dll(false), &path)?;
    Ok(path)
}

fn test_files() -> Result<Files> {
    let files = Files::in_temp("Island media")?;
    install(&files)?;
    Ok(files)
}

fn vm(files: &Files) -> mlua::Result<Lua> {
    // SAFETY: VM 仅执行测试脚本与当前仓库编译的模块。
    let lua = unsafe { trusted_vm() };
    let package: Table = lua.globals().get("package")?;
    package.set("path", "")?;
    package.set("cpath", files.dir.join("plugins/?.dll").to_str().unwrap())?;
    Ok(lua)
}

#[repr(C)]
struct Api {
    abi_version: u32,
    size: u32,
    post: Option<extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int>,
    log: Option<extern "C" fn(u64, c_int, *const c_char)>,
    busy_begin: Option<extern "C" fn(u64)>,
    busy_end: Option<extern "C" fn(u64)>,
}

const API: Api = Api {
    abi_version: 2,
    size: size_of::<Api>() as u32,
    post: Some(post),
    log: Some(log),
    busy_begin: Some(begin),
    busy_end: Some(end),
};

fn pointer<T>(value: &'static T) -> LightUserData {
    LightUserData(std::ptr::from_ref(value).cast_mut().cast())
}

fn install_host(lua: &Lua, api: LightUserData, handle: u64) -> mlua::Result<()> {
    let island = lua.create_table()?;
    island.set("native_api", lua.create_function(move |_, ()| Ok(api))?)?;
    island.set(
        "native_handle",
        lua.create_function(move |_, ()| Ok(handle))?,
    )?;
    lua.globals().set("island", island)
}

#[derive(Debug)]
struct Posted {
    name: String,
    null_payload: bool,
    len: usize,
    thread: ThreadId,
    during_busy: bool,
}

enum Busy {
    Begin,
    End,
}

struct Calls {
    posts: mpsc::Sender<Posted>,
    busy: Vec<(ThreadId, Busy)>,
}

// Opaque generation handles stay safe to look up even after a VM has retired.
static HOSTS: Mutex<BTreeMap<u64, Calls>> = Mutex::new(BTreeMap::new());

fn with_host<T>(handle: u64, f: impl FnOnce(&mut Calls) -> T) -> Option<T> {
    HOSTS.lock().ok()?.get_mut(&handle).map(f)
}

extern "C" fn post(handle: u64, event: *const c_char, payload: *const c_char, len: usize) -> c_int {
    if event.is_null() {
        return -1;
    }
    // SAFETY: island.h supplies a terminated event name that remains readable during post.
    let name = unsafe { CStr::from_ptr(event) }
        .to_string_lossy()
        .into_owned();
    let caller = thread::current().id();
    if with_host(handle, |host| {
        host.posts
            .send(Posted {
                name,
                null_payload: payload.is_null(),
                len,
                thread: caller,
                during_busy: matches!(host.busy.last(), Some((id, Busy::Begin)) if *id == caller),
            })
            .is_ok()
    }) == Some(true)
    {
        0
    } else {
        -1
    }
}

extern "C" fn log(_: u64, _: c_int, _: *const c_char) {}
extern "C" fn begin(handle: u64) {
    with_host(handle, |host| {
        host.busy.push((thread::current().id(), Busy::Begin))
    });
}
extern "C" fn end(handle: u64) {
    with_host(handle, |host| {
        host.busy.push((thread::current().id(), Busy::End))
    });
}

struct HostedVm {
    lua: Lua,
    handle: u64,
    posts: mpsc::Receiver<Posted>,
}

impl HostedVm {
    fn new(files: &Files) -> Result<Self> {
        let vm = Self::with_api(files)?;
        vm.lua.load("media = require 'island.media'").exec()?;
        Ok(vm)
    }

    fn with_api(files: &Files) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let lua = vm(files)?;
        let handle = NEXT.fetch_add(1, Ordering::Relaxed);
        install_host(&lua, pointer(&API), handle)?;
        let (tx, posts) = mpsc::channel();
        HOSTS.lock().unwrap().insert(
            handle,
            Calls {
                posts: tx,
                busy: vec![],
            },
        );
        Ok(Self { lua, handle, posts })
    }

    fn first_post(&self, expected: &str) -> ThreadId {
        let start = Instant::now();
        loop {
            let remaining = FIRST_EVENT_TIMEOUT
                .checked_sub(start.elapsed())
                .unwrap_or_else(|| panic!("timed out waiting for {expected}"));
            let event = self
                .posts
                .recv_timeout(remaining)
                .unwrap_or_else(|e| panic!("initial post for {expected}: {e}"));
            assert!(event.null_payload, "post must carry Lua nil: {event:?}");
            assert_eq!(event.len, 0);
            assert_ne!(
                event.thread,
                thread::current().id(),
                "post on the Lua thread"
            );
            // Other active routes can receive real GSMTC changes while adding this one.
            if event.name == expected {
                return event.thread;
            }
        }
    }

    fn take_busy_pairs(&self) -> usize {
        let calls = with_host(self.handle, |host| std::mem::take(&mut host.busy)).unwrap();
        let mut depth = 0usize;
        let mut pairs = 0;
        for (caller, call) in calls {
            assert_eq!(
                caller,
                thread::current().id(),
                "watchdog call outside the Lua thread"
            );
            match call {
                Busy::Begin => depth += 1,
                Busy::End => {
                    depth = depth.checked_sub(1).expect("busy_end without busy_begin");
                    pairs += 1;
                }
            }
        }
        assert_eq!(depth, 0, "busy_begin without busy_end");
        pairs
    }

    fn current_busy_pairs(&self) -> mlua::Result<usize> {
        self.take_busy_pairs();
        check_current(&self.lua)?;
        Ok(self.take_busy_pairs())
    }

    fn check_watched_current(&self, event: &str) -> mlua::Result<()> {
        self.take_busy_pairs();
        let mut success = check_current(&self.lua)?;
        let mut pairs = self.take_busy_pairs();
        if success && pairs == 1 {
            // A live read just recovered. Synchronize with the listener's recovery post.
            self.first_post(event);
            success = check_current(&self.lua)?;
            pairs = self.take_busy_pairs();
        }
        assert_eq!(
            pairs,
            usize::from(!success),
            "successful watched reads must hit the cache"
        );
        Ok(())
    }
}

impl Drop for HostedVm {
    fn drop(&mut self) {
        HOSTS.lock().unwrap().remove(&self.handle);
    }
}

fn check_current(lua: &Lua) -> mlua::Result<bool> {
    lua.load(r#"
        local function check(...)
            local count, s, err = select('#', ...), ...
            if err ~= nil then
                assert(count == 2 and s == nil and type(err) == "string" and #err > 0,
                       "expected nil and an error string")
                return false
            end
            assert(count == 1, "current must return exactly one value on success")
            if s == nil then return true end
            assert(type(s) == "table")
            for _, key in ipairs({"session_id", "app_id", "title", "artist", "album"}) do
                assert(type(s[key]) == "string", key)
            end
            local status = {closed=true, opened=true, changing=true, stopped=true, playing=true, paused=true}
            assert(status[s.status], "status")
            assert(s.playing == (s.status == "playing"), "playing")
            assert(s.playback_rate >= 0 and s.playback_rate <= 16 and (s.playing or s.playback_rate == 0))
            assert(s.netease_id == nil or s.netease_id:match("^[1-9]%d*$"))
            assert(type(s.supports_local_lyrics) == "boolean")
            assert(not s.lyric_line or (not s.is_video and type(s.lyric_line) == "string" and #s.lyric_line > 0))
            assert(s.cover == nil or (type(s.cover) == "string" and #s.cover > 0), "cover")
            assert(s.cover_url == nil or (not s.cover and s.cover_url:match("^https://")), "cover_url")
            for _, key in ipairs({"position", "duration"}) do
                local seconds = s[key]
                assert(type(seconds) == "number" and seconds >= 0 and seconds < math.huge, key)
            end
            for _, key in ipairs({"is_video", "is_local_session", "can_play", "can_pause", "can_toggle", "can_next", "can_previous", "can_seek", "supports_like", "can_like"}) do
                assert(type(s[key]) == "boolean", key)
            end
            assert(not s.can_like or s.supports_like, "an actionable heart must be visible")
            assert(not s.is_video or not s.supports_like, "video must not borrow a heart")
            assert(s.liked == nil or (s.can_like and type(s.liked) == "boolean"), "liked")
            return true
        end
        return check(require("island.media").current())
    "#).eval()
}

#[test]
fn lua_state_and_all_controls_follow_the_session_and_watchdog_contract() -> Result {
    let files = Files::in_temp("Island media fixture")?;
    let fixture = files.dir.join("fixture.dll");
    fs::copy(media_dll(true), &fixture)?;
    let vm = HostedVm::with_api(&files)?;
    let open: mlua::Function = vm
        .lua
        .load(r#"return assert(package.loadlib(..., "luaopen_island_media_fixture"))"#)
        .call(fixture.to_str().unwrap())?;
    let check: mlua::Function = vm
        .lua
        .load(
            r#"
        return function(open, command, outcome)
            local media, s = open(command, outcome)
            local moving = command == "pause" or command == "toggle" or command == "previous"
            local playing = moving or command == "like"
            assert(s.app_id == (command == "like" and "cloudmusic.exe" or "test.player") and s.title == "曲名")
            assert(s.netease_id == (command == "like" and "9007199254740993" or nil))
            -- 夹具始终是 Source::Fixture，模拟网易云编号和喜欢能力也不能改变会话来源。
            assert(s.is_local_session == false)
            assert(s.supports_like == (command == "like"))
            -- 明确未喜欢的 false 和无法判断的 nil 必须能区分。
            if s.can_like and outcome ~= "legacy" then assert(s.liked == false) else assert(s.liked == nil) end
            assert(s.artist == "artist" and s.album == "album")
            assert(s.status == (playing and "playing" or "paused") and s.playing == playing)
            assert(s.is_video == false)
            assert(s.playback_rate == (moving and 1 or 0) and s.duration == 90)
            assert(s.position >= 1.25 and s.position <= (moving and 1.5 or 1.25))
            assert(s.cover == (moving and string.char(255, 0, 129) or nil))
            assert(s.cover_url == (not moving and "https://covers.example/1.jpg" or nil))
            for _, name in ipairs({"play", "pause", "toggle", "next", "previous", "seek", "like"}) do
                assert(s["can_" .. name] == (command == name), name)
            end
            assert(type(s.session_id) == "string" and s.session_id ~= "")

            local function check_result(...)
                local ok, err = ...
                if outcome == "accepted" or outcome == "legacy" then
                    assert(select('#', ...) == 1 and ok == true)
                else
                    local expected = outcome == "declined" and "media session declined the command"
                                     or "no current media session"
                    assert(select('#', ...) == 2 and ok == false and err == expected, tostring(err))
                end
            end
            if command == "seek" then check_result(media.seek(s, 1.25))
            else check_result(media[command](s)) end
        end
    "#,
        )
        .eval()?;
    for command in [
        "play", "pause", "toggle", "next", "previous", "seek", "like",
    ] {
        for outcome in ["accepted", "declined", "absent"]
            .into_iter()
            .chain((command == "like").then_some("legacy"))
        {
            check.call::<()>((&open, command, outcome))?;
            let dispatched = vm.posts.try_recv()?;
            assert_eq!(dispatched.name, "fixture.command");
            assert!(
                dispatched.during_busy,
                "{command}/{outcome} outside busy guard"
            );
            assert_eq!(vm.take_busy_pairs(), 1, "{command}/{outcome}");
        }
    }
    // 使用真实 Lua C 入口，过期状态不能触发任何播放器命令。
    vm.lua
        .load(
            r#"
        local open = ...
        local media, s = open("like", "accepted")
        -- 已经变色或丢失状态的旧快照不能反向切换喜欢。
        for _, value in ipairs({true, "false"}) do
            s.liked = value
            local ok, err = media.like(s)
            assert(not ok and err:find("media target changed", 1, true))
        end
        local media, s = open("like", "legacy")
        assert(s.can_like and s.liked == nil)
        for _, value in ipairs({true, false}) do
            s.liked = value
            assert(not media.like(s))
        end
        local media, s = open("toggle", "accepted")
        s.can_like, s.supports_like = true, true
        assert(not media.like(s))
        for _, key in ipairs({"app_id", "title", "artist", "album", "status"}) do
            local original = s[key]
            s[key] = key == "status" and "paused" or "changed"
            local ok, err = media.toggle(s)
            assert(ok == false and err:find("media target changed", 1, true))
            s[key] = original
        end
        local other, same = open("toggle", "accepted")
        assert(s.session_id ~= same.session_id)
        local accepted, err = other.lyrics(s, "old.lyrics")
        assert(accepted == nil and err == "media target changed")
        -- 会话已切换但旧模块还没有收到事件；新模块也不能接受旧快照。
        for _, m in ipairs({media, other}) do
            local ok, err = m.toggle(s)
            assert(ok == false and err:find("media target changed", 1, true))
        end
    "#,
        )
        .call::<()>(open)?;
    assert!(vm.posts.try_recv().is_err());
    assert_eq!(vm.take_busy_pairs(), 6);
    Ok(())
}

#[test]
fn require_rejects_incompatible_tables_and_handles() -> Result {
    #[repr(C, align(8))]
    struct Header {
        abi_version: u32,
        size: u32,
    }
    let files = test_files()?;
    let lua = vm(&files)?;
    let rejects: mlua::Function = lua
        .load(
            r#"
        return function(case)
            package.loaded["island.media"] = nil
            local ok, err = pcall(require, "island.media")
            assert(not ok and type(err) == "string" and err:find("ABI 2", 1, true),
                   case .. ": " .. tostring(err))
        end
    "#,
        )
        .eval()?;
    for (case, api) in [
        ("null API", LightUserData(std::ptr::null_mut())),
        (
            "old version with full size",
            pointer(&Api {
                abi_version: 1,
                ..API
            }),
        ),
        (
            "header only",
            pointer(&Header {
                abi_version: 2,
                size: size_of::<Header>() as u32,
            }),
        ),
        (
            "size ends inside busy_end",
            pointer(&Api {
                size: API.size - 1,
                ..API
            }),
        ),
        ("missing post", pointer(&Api { post: None, ..API })),
        (
            "missing busy_begin",
            pointer(&Api {
                busy_begin: None,
                ..API
            }),
        ),
        (
            "missing busy_end",
            pointer(&Api {
                busy_end: None,
                ..API
            }),
        ),
    ] {
        install_host(&lua, api, 1)?;
        rejects.call::<()>(case)?;
    }
    install_host(&lua, pointer(&API), 1)?;
    lua.load(
        r#"
        local rejects = ...
        local function invalid(handle)
            island.native_handle = function() return handle end
            rejects("handle " .. tostring(handle))
        end
        invalid(nil)
        for _, handle in ipairs({false, "1", -1, 1.5, 0/0, math.huge, 2^64}) do invalid(handle) end
        island.native_handle = function() error("accessor failed") end
        rejects("failed handle accessor")
        island.native_api = function() return {} end
        rejects("wrong API type")
        island = {}
        rejects("missing native accessors")
    "#,
    )
    .call::<()>(rejects)?;
    // island.h leaves generation encoding to the host, including for an opaque zero.
    install_host(&lua, pointer(&API), 0)?;
    lua.load(r#"package.loaded["island.media"] = nil; assert(require("island.media").current)"#)
        .exec()?;
    Ok(())
}

#[test]
fn standalone_module_reads_current_and_reports_the_missing_host() -> Result {
    let files = test_files()?;
    let lua = vm(&files)?;
    lua.load(r#"
        assert(island == nil)
        local media = require "island.media"
        for _, key in ipairs({"current", "watch", "play", "pause", "toggle", "next", "previous", "seek", "like", "output", "set_volume", "lyrics"}) do
            assert(type(media[key]) == "function", key)
        end
        local function missing(...)
            local sub, err = ...
            assert(select('#', ...) == 2 and sub == nil and err == "missing Island native API", tostring(err))
        end
        missing(media.watch())
        missing(media.watch(nil))
        missing(media.watch("test.media"))
    "#).exec()?;
    check_current(&lua)?;
    Ok(())
}

#[test]
fn invalid_media_arguments_are_rejected_before_dispatch() -> Result {
    let files = test_files()?;
    let vm = HostedVm::new(&files)?;
    vm.lua.load(r#"
        local function rejects(fn, ...)
            assert(type(fn) == "function")
            local ok, err = pcall(fn, ...)
            assert(not ok and type(err) == "string" and #err > 0, "expected a Lua argument error")
        end
        for _, event in ipairs({"", "prefix\0suffix", "\xff", false, 123, {}}) do rejects(media.watch, event) end
        rejects(media.toggle)
        rejects(media.like, {})
        rejects(media.play, {})
        rejects(media.pause, {app_id = false})
        rejects(media.seek, 1.25)
        local s = {session_id="1", app_id="app", title="", artist="", album="", status="playing"}
        rejects(media.seek, s)
        for _, seconds in ipairs({false, {}, "1", -1, 0/0, math.huge, -math.huge}) do
            rejects(media.seek, s, seconds)
            rejects(media.set_volume, "old", seconds)
        end
        rejects(media.set_volume, "old", 1.01)
        rejects(media.set_volume, "", 0)
        rejects(media.output, "true")
        rejects(media.lyrics, s)
        rejects(media.lyrics, s, "bad\0name")
        rejects(media.lyrics, s, "lyrics", "false")
        rejects(media.lyrics, {}, "lyrics")
        local result, err = media.lyrics(s, "lyrics")
        assert(result == nil and err == "expected positive duration")
        assert(media.lyrics(nil))
    "#).exec()?;
    assert_eq!(vm.take_busy_pairs(), 0);
    Ok(())
}

#[test]
fn output_reports_levels_and_rejects_a_stale_endpoint_without_adjusting_volume() -> Result {
    let files = test_files()?;
    let vm = HostedVm::new(&files)?;
    vm.lua
        .load(
            r#"
        local output, err = media.output()
        if output then
            assert(type(output.id) == "string" and #output.id > 0)
            assert(output.volume >= 0 and output.volume <= 1)
            assert(output.peak >= 0 and output.peak <= 1)
            assert(output.bands == nil)
        else
            assert(type(err) == "string" and #err > 0)
        end
        local sample = media.output(true)
        if sample and sample.bands then
            assert(#sample.bands == 7)
            for _, v in ipairs(sample.bands) do assert(v >= 0 and v <= 1) end
        end
        local stopped = media.output(false)
        assert(not stopped or stopped.bands == nil)
        local updated, why = media.set_volume("fixture.invalid", 0.5)
        assert(updated == nil and type(why) == "string" and #why > 0)
        if output then assert(why:find("audio output changed", 1, true)) end
    "#,
        )
        .exec()?;
    assert_eq!(vm.take_busy_pairs(), 4);
    Ok(())
}

#[test]
fn watch_survives_gc_until_cancel_then_current_resumes_synchronous_reads() -> Result {
    let files = test_files()?;
    let vm = HostedVm::new(&files)?;
    assert!(
        vm.current_busy_pairs()? > 0,
        "synchronous current omitted the watchdog"
    );
    vm.lua
        .load(
            r#"
        weak = setmetatable({}, {__mode="v"})
        local sub = assert(media.watch())
        local ok, err = pcall(sub.cancel)
        assert(not ok and type(err) == "string" and #err > 0)
        ok, err = pcall(sub.cancel, "bad")
        assert(not ok and type(err) == "string" and #err > 0)
        weak[1] = sub
        sub = nil
        for i=1,4 do collectgarbage("collect") end
        assert(weak[1] ~= nil, "watch collected while active")
    "#,
        )
        .exec()?;
    vm.first_post("island.media");
    for _ in 0..3 {
        vm.check_watched_current("island.media")?;
    }
    vm.lua
        .load(
            r#"
        cancelled = assert(weak[1])
        cancelled:cancel()
        cancelled:cancel()
    "#,
        )
        .exec()?;
    assert!(
        vm.current_busy_pairs()? > 0,
        "cancel did not restore synchronous current"
    );
    vm.lua
        .load(
            r#"
        cancelled = nil
        for i=1,4 do collectgarbage("collect") end
        assert(weak[1] == nil, "watch still anchored after cancel")
    "#,
        )
        .exec()?;
    vm.take_busy_pairs();
    Ok(())
}

#[test]
fn two_vms_sharing_the_dll_keep_separate_watches_and_caches() -> Result {
    let files = test_files()?;
    let first = HostedVm::new(&files)?;
    first
        .lua
        .load("sub = assert(media.watch('first.media'))")
        .exec()?;
    first.first_post("first.media");
    let second = HostedVm::new(&files)?;
    assert!(
        second.current_busy_pairs()? > 0,
        "second VM inherited the first VM's cache"
    );
    second
        .lua
        .load("sub = assert(media.watch('second.media'))")
        .exec()?;
    let second_worker = second.first_post("second.media");
    first.check_watched_current("first.media")?;
    first.lua.load("sub:cancel()").exec()?;
    assert!(first.current_busy_pairs()? > 0);
    drop(first);
    second.check_watched_current("second.media")?;
    second
        .lua
        .load("probe = assert(media.watch('second.probe'))")
        .exec()?;
    assert_eq!(
        second.first_post("second.probe"),
        second_worker,
        "closing the first VM replaced the second worker"
    );
    second.lua.load("probe:cancel(); sub:cancel()").exec()?;
    second.take_busy_pairs();
    Ok(())
}

#[test]
fn cancelling_one_subscription_keeps_the_other_names_and_cached_state_live() -> Result {
    let files = test_files()?;
    let vm = HostedVm::new(&files)?;
    vm.lua.load("a = assert(media.watch('first'))").exec()?;
    vm.first_post("first");
    // The first listener can receive the wake and skip current(), e.g. while hidden.
    vm.lua.load("b = assert(media.watch('first'))").exec()?;
    vm.first_post("first");
    vm.lua
        .load("c = assert(media.watch('second')); a:cancel()")
        .exec()?;
    vm.first_post("second");
    vm.lua.load("c:cancel(); a:cancel()").exec()?;
    vm.check_watched_current("first")?;
    vm.lua.load("b:cancel()").exec()?;
    assert!(vm.current_busy_pairs()? > 0);
    Ok(())
}

#[test]
#[ignore = "手动验证当前桌面播放器的实际时间轴，不发送播控命令"]
fn live_music_session_keeps_time_between_events() -> Result {
    let files = test_files()?;
    let vm = HostedVm::new(&files)?;
    vm.lua.load("sub = assert(media.watch())").exec()?;
    vm.first_post("island.media");
    let read = || {
        vm.lua
            .load(
                r#"
        local s = assert(media.current())
        assert(s.title ~= "" and s.duration > 0 and s.position >= 0 and s.position <= s.duration)
        return s.session_id, s.title, s.app_id, s.position, s.duration, s.playback_rate, s.can_seek
    "#,
            )
            .eval::<(String, String, String, f64, f64, f64, bool)>()
    };
    let (session, title, app, position, duration, rate, seek) = read()?;
    let start = Instant::now();
    thread::sleep(Duration::from_millis(1100));
    let (next, song, _, current, _, speed, _) = read()?;
    eprintln!("{app} {position:.3} -> {current:.3} / {duration:.3}s, rate={rate}, seek={seek}");
    assert_eq!((next, song, speed), (session, title, rate));
    let expected = (position + start.elapsed().as_secs_f64() * rate).min(duration);
    assert!((current - expected).abs() < 0.25);
    vm.lua.load("sub:cancel()").exec()?;
    Ok(())
}

#[test]
#[ignore = "手动验证网易云跳转：先暂停一首歌，按 ClearDesk 的四个位置跳转并尝试恢复原位置"]
fn live_netease_seek_round_trip() -> Result {
    live_seek_round_trip("cloudmusic.exe", 1.)
}

#[test]
#[ignore = "只读验证汽水音乐 4.0 当前曲目的本地歌词，不联网或发送播控"]
fn live_soda_lyrics_reach_lua_offline() -> Result {
    let files = test_files()?;
    let vm = HostedVm::new(&files)?;
    vm.lua.load("sub = assert(media.watch())").exec()?;
    vm.first_post("island.media");
    let start = Instant::now();
    vm.lua
        .load(
            r#"
        local s = assert(media.current())
        assert(s.supports_local_lyrics and not s.is_video and not s.is_local_session)
        assert(s.title ~= "" and s.artist ~= "" and s.duration > 0)
        assert(media.lyrics(s, "soda.offline", false))
    "#,
        )
        .exec()?;
    loop {
        let event = vm
            .posts
            .recv_timeout(Duration::from_secs(4).saturating_sub(start.elapsed()))?;
        if event.name == "soda.offline" {
            assert!(!event.null_payload && event.len > 0);
            eprintln!(
                "Soda Music: {} LRC bytes in {:?}",
                event.len,
                start.elapsed()
            );
            break;
        }
    }
    vm.lua
        .load("assert(media.lyrics(nil)); sub:cancel()")
        .exec()?;
    Ok(())
}

#[test]
#[ignore = "只读验证 QQ 音乐红心：开启 SMTC 并保持主窗口展开，不修改真实收藏"]
fn live_qqmusic_heart_is_available_on_a_system_session() -> Result {
    let files = test_files()?;
    let vm = HostedVm::new(&files)?;
    let start = Instant::now();
    vm.lua.load("sub = assert(media.watch())").exec()?;
    vm.first_post("island.media");
    let (liked, seek) = vm
        .lua
        .load(
            r#"
        local s = assert(media.current())
        assert(s.app_id == "Tencent.QQMusic" and not s.is_local_session and not s.is_video)
        assert(s.supports_like and s.can_like and type(s.liked) == "boolean")
        return s.liked, s.can_seek
    "#,
        )
        .eval::<(bool, bool)>()?;
    eprintln!(
        "QQ Music liked={liked}, seek={seek}, first snapshot={:?}",
        start.elapsed()
    );
    vm.lua.load("sub:cancel()").exec()?;
    Ok(())
}

#[test]
#[ignore = "手动验证 QQ 音乐跳转：开启 SMTC，暂停一首歌并保持主窗口展开，测试后尝试恢复原位置"]
fn live_qqmusic_seek_round_trip() -> Result {
    // 进度条按逻辑像素取整，暂停前还会短暂续播。
    live_seek_round_trip("Tencent.QQMusic", 1.75)
}

fn live_seek_round_trip(app: &str, tolerance: f64) -> Result {
    let files = test_files()?;
    let vm = HostedVm::new(&files)?;
    vm.lua.load("sub = assert(media.watch())").exec()?;
    vm.first_post("island.media");
    let (original, duration) = vm
        .lua
        .load(
            r#"
        song = assert(media.current())
        assert(song.app_id == ... and song.status == "paused" and not song.is_video)
        assert(song.can_seek and song.duration > 20)
        assert(not media.seek(song, song.duration + 1))
        -- 同一会话的旧标题必须在投递前被拒绝。
        local stale = {}
        for k, v in pairs(song) do stale[k] = v end
        stale.title = song.title .. " (旧)"
        local ok, err = media.seek(stale, song.position)
        assert(not ok and err:find("media target changed", 1, true))
        return song.position, song.duration
    "#,
        )
        .call::<(f64, f64)>(app)?;
    let seek = |seconds: f64| -> Result {
        let start = Instant::now();
        vm.lua
            .load("assert(media.seek(song, ...))")
            .call::<()>(seconds)?;
        let sent = start.elapsed();
        // QQ 音乐先短暂报 Playing，暂停位置还会在约 300 ms 后校正。
        if app == "Tencent.QQMusic" {
            thread::sleep(Duration::from_millis(450));
        }
        loop {
            let (position, paused) = vm.lua.load(r#"
                local s = assert(media.current())
                assert(s.session_id == song.session_id and s.title == song.title and s.artist == song.artist)
                return s.position, s.status == "paused"
            "#).eval::<(f64, bool)>()?;
            if paused && (position - seconds).abs() < tolerance {
                eprintln!(
                    "target={seconds:.3}s actual={position:.3}s sent={sent:?} readback={:?}",
                    start.elapsed()
                );
                return Ok(());
            }
            vm.posts
                .recv_timeout(Duration::from_secs(2).saturating_sub(start.elapsed()))?;
        }
    };
    // 中途失败也只向原快照绑定的暂停曲目请求恢复。
    let result = [0.2, 0.7, 0.4, 0.25]
        .into_iter()
        .try_for_each(|ratio| seek(ratio * duration));
    let restore = seek(original);
    vm.lua.load("sub:cancel()").exec()?;
    result.and(restore)
}

#[test]
#[ignore = "手动验证在线取词、原生线程回投整首 LRC 和在途卸载"]
fn live_lyrics_reach_lua_and_unload_interrupts_the_next_request() -> Result {
    // 夹具要用 LuaJIT 的 loadlib 直接取导出函数，绕过宿主 require 的 Unicode 路径适配。
    let files = Files::with_plugins("Island lyrics");
    let dll = files.dir.join("plugins/fixture.dll");
    fs::copy(media_dll(true), &dll)?;
    files.plugin("lyrics", r#"
        local open = assert(package.loadlib(island.native("fixture.dll"), "luaopen_island_media_fixture"))
        local media, s = open("pause", "accepted")
        s.title, s.artist, s.album, s.duration = "晴天", "周杰伦", "叶惠美", 270
        island.on("fixture.lyrics", function(lrc)
            local _, count = lrc:gsub("%[%d+:%d+", "")
            assert(count > 10, "missing timed lines")
            assert(media.lyrics(nil))
            assert(media.lyrics(s, "fixture.next"))
            island.activity { id = "received" }
        end)
        assert(media.lyrics(s, "fixture.lyrics"))
    "#);
    // SAFETY: 临时目录只包含当前测试入口和本仓库构建的夹具。
    let mut host = unsafe { PluginHost::open(&files.dir) }?;
    let ready = host.recv_timeout(Duration::from_secs(16));
    assert!(
        matches!(&ready, Some(HostCommand::Upsert(s)) if s.id.id.as_ref() == "received"),
        "{ready:?}"
    );
    let start = Instant::now();
    assert_eq!(host.unload("lyrics"), UnloadResult::Exited);
    assert!(start.elapsed() < Duration::from_secs(1));
    transient(|| fs::remove_file(&dll))?;
    Ok(())
}

#[test]
fn plugin_receives_initial_event_and_unloads_the_active_watch_and_dll() -> Result {
    let files = Files::shadow();
    let dll = install(&files)?;
    files.plugin(
        "watch",
        r#"
        local media = require "island.media"
        island.on("island.media", function(payload)
            assert(payload == nil)
            island.activity {id="ready"}
        end)
        assert(media.watch(nil))
        for i=1,4 do collectgarbage("collect") end
    "#,
    );
    // SAFETY: 隔离目录仅含测试脚本和本次构建的模块。
    let mut host = unsafe { PluginHost::open(&files.dir) }?;
    let ready = host
        .recv_timeout(FIRST_EVENT_TIMEOUT)
        .expect("Activity from the first media event");
    assert!(
        matches!(&ready, HostCommand::Upsert(s) if s.id.plugin.as_ref() == "watch" && s.id.id.as_ref() == "ready"),
        "{ready:?}"
    );
    let loaded = || {
        // SAFETY: This queries the exact DLL path without acquiring a loader reference.
        unsafe { GetModuleHandleW(&HSTRING::from(dll.as_path())) }.is_ok()
    };
    assert!(loaded(), "the plugin did not load its installed media.dll");
    let start = Instant::now();
    let result = host.unload("watch");
    let elapsed = start.elapsed();
    assert_eq!(result, UnloadResult::Exited);
    assert!(elapsed < Duration::from_secs(1), "unload took {elapsed:?}");
    assert!(!loaded(), "media.dll still mapped after unload");
    eprintln!("unload after initial media event: {elapsed:?}");

    // Also unload immediately after watch returns, before waiting for the first snapshot.
    drop(host);
    files.plugin(
        "watch",
        r#"
        assert(require("island.media").watch())
        island.activity {id="started"}
    "#,
    );
    // SAFETY: Only the test entry and the same checked distribution DLL are loaded.
    let mut host = unsafe { PluginHost::open(&files.dir) }?;
    let started = host
        .recv_timeout(FIRST_EVENT_TIMEOUT)
        .expect("watch started");
    assert!(matches!(started, HostCommand::Upsert(s) if s.id.id.as_ref() == "started"));
    let start = Instant::now();
    assert_eq!(host.unload("watch"), UnloadResult::Exited);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(1),
        "immediate unload took {elapsed:?}"
    );
    assert!(!loaded(), "media.dll still mapped after immediate unload");
    eprintln!("unload immediately after watch: {elapsed:?}");
    transient(|| fs::remove_file(&dll))?;
    Ok(())
}
