//! Only the test DLL loaded by island-script's lib_media integration test exports this opener.
use super::*;
use crate::{
    FUNCTIONS,
    media::{Command, Source, tests::state},
    push_state,
};
use std::{cell::Cell, sync::Arc};
use windows::{Win32::Foundation::E_UNEXPECTED, core::Error};

#[derive(Clone, Copy)]
struct Session {
    host: Host,
    expected: Command,
    response: Option<bool>,
    id: u32,
}

thread_local! {
    static SESSION: Cell<Option<Session>> = const { Cell::new(None) };
}

pub(crate) fn send(
    source: &Source,
    command: Command,
    target: &crate::Target,
) -> windows::core::Result<Option<bool>> {
    let session = SESSION.get().expect("fixture session installed");
    let current = fixture_state(session.expected);
    target.check(
        *source == Source::Fixture(session.id),
        &current.track,
        current.status,
    )?;
    if command != session.expected || !session.host.post(c"fixture.command") {
        return Err(Error::new(E_UNEXPECTED, "unexpected fixture command"));
    }
    Ok(session.response)
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_media_fixture(lua: Lua) -> c_int {
    if lua.kind(1) != STRING || lua.kind(2) != STRING {
        return lua.error(c"expected fixture command and outcome");
    }
    let expected = match lua.string(1).as_slice() {
        b"play" => Command::Play,
        b"pause" => Command::Pause,
        b"toggle" => Command::Toggle,
        b"next" => Command::Next,
        b"previous" => Command::Previous,
        b"like" => Command::Like,
        b"seek" => Command::Seek(1.25),
        _ => return lua.error(c"unknown fixture command"),
    };
    let outcome = lua.string(2);
    let response = match outcome.as_slice() {
        b"accepted" | b"legacy" => Some(true),
        b"declined" => Some(false),
        b"absent" => None,
        _ => return lua.error(c"unknown fixture outcome"),
    };
    let Ok(Some(host)) = lua.host() else {
        return lua.error(c"expected fixture host");
    };
    // 再次打开可模拟元数据完全相同的另一个会话，旧模块仍保留上次交付的快照。
    let id = SESSION.get().map_or(1, |s| s.id + 1);
    SESSION.set(Some(Session {
        host,
        expected,
        response,
        id,
    }));
    let mut module = Module::new(Some(host)).unwrap();
    let session_id = module.bind(Some(&Source::Fixture(id)));
    let mut state = fixture_state(expected);
    if outcome == b"legacy" {
        state.like = crate::Like::Toggle(None);
    }
    module.like = state.like;
    lua.open(module, FUNCTIONS);
    push_state(lua, &state, session_id);
    2
}

fn fixture_state(expected: Command) -> crate::State {
    let playing = matches!(
        expected,
        Command::Pause | Command::Toggle | Command::Previous
    );
    let mut s = state(if playing { "playing" } else { "paused" }, 12_500_000, 0);
    if !playing {
        Arc::get_mut(&mut s.track)
            .expect("fixture owns its track")
            .cover = None;
        s.cover_url = Some("https://covers.example/1.jpg".into());
    }
    s.can_play = expected == Command::Play;
    s.can_pause = expected == Command::Pause;
    s.can_toggle = expected == Command::Toggle;
    s.can_next = expected == Command::Next;
    s.can_previous = expected == Command::Previous;
    if expected == Command::Like {
        let track = Arc::get_mut(&mut s.track).unwrap();
        track.app_id = "cloudmusic.exe".into();
        s.netease_id = Some(9_007_199_254_740_993);
        s.like = crate::Like::Toggle(Some(false));
        // 模拟正在缓冲的本地播放器：播放状态仍为真，时间轴却不推进。
        s.status = "playing";
    }
    s.can_seek = matches!(expected, Command::Seek(_));
    s
}
