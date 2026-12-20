//! 主窗识别和曲目复核移植自 Melos 的 QQMusicPlaybackMode.FindPlayer、
//! QQMusicTrackPreviewWindow.MatchesCaption（MIT，Copyright (c) 2026 AmorFate）。
mod footer;

use super::{Check, Identity, Like, LocalControl, Profile, STANDARD, WindowControls, window};
use crate::{
    lyrics,
    media::{self, Command, Track, changed},
    runtime::{Event, wait_for},
    timeline::{Calibration, Sample, TICKS_PER_SECOND, utc_ticks},
    watch,
};
use std::{
    os::windows::io::OwnedHandle,
    sync::Arc,
    time::{Duration, Instant},
};
use windows::{
    Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    Win32::{
        Foundation::{ERROR_TIMEOUT, HWND},
        UI::WindowsAndMessaging::{FindWindowExW, IsWindowVisible},
    },
    core::{HSTRING, Result, w},
};

pub(super) const PROFILE: Profile = Profile {
    ids: &["qqmusic", "tencent.qqmusic", "QQ音乐"],
    // QQ 音乐在恢复播放时可能给新位置附上过期时间戳。
    calibration: Calibration {
        tolerance: 0.35,
        max_age: 2.,
    },
    window_controls: Some(bind),
    lyrics: Some(lyrics::Source::Qq),
    ..STANDARD
};

fn matches_caption(text: &str, track: &Track) -> bool {
    // 歌名和歌手内部也可能有「 - 」，只能在已知歌名的边界切分。
    let title = track.title.trim();
    let artist = track.artist.trim();
    !title.is_empty()
        && !artist.is_empty()
        && text
            .trim()
            .strip_prefix(title)
            .and_then(|rest| rest.strip_prefix(" - "))
            .is_some_and(|singers| {
                singers
                    .split('/')
                    .map(str::trim)
                    .eq(artist.split('/').map(str::trim))
            })
}

fn daemon() -> Option<HWND> {
    let class = w!("QQMusic_Daemon_Wnd");
    // SAFETY: 同时存在多个实例时无法从应用标识推断目标进程。
    unsafe {
        let first = FindWindowExW(None, None, class, None).ok()?;
        FindWindowExW(None, Some(first), class, None)
            .is_err()
            .then_some(first)
    }
}

fn player(pid: u32) -> Option<(HWND, String)> {
    let daemon = daemon()?;
    if !window::owns(daemon, pid) {
        return None;
    }
    // 歌词、播放列表和浮层也使用 TXGuiFoundation；只认与守护窗同进程、同标题的唯一主窗。
    let text = window::caption(daemon)?;
    let title = HSTRING::from(&text);
    let mut last = None;
    let mut found = None;
    // SAFETY: 每次按窗口类和标题重新枚举，句柄失效或枚举未完成时不操作。
    for _ in 0..64 {
        let Ok(host) = (unsafe { FindWindowExW(None, last, w!("TXGuiFoundation"), &title) }) else {
            return Some((found?, text));
        };
        last = Some(host);
        if window::owns(host, pid) {
            if found.is_some()
                || !window::can_locate_bar(host)
                || !unsafe { IsWindowVisible(host) }.as_bool()
                || window::caption(host)? != text
            {
                return None;
            }
            found = Some(host);
        }
    }
    None
}

fn bind(track: &Track, duration: f64, stop: Option<&Event>) -> Option<WindowControls> {
    let pid = window::owner(daemon()?);
    let (process, created, path) = window::process(pid, "QQMusic.exe", None)?;
    if track.app_id.contains(['\\', '/'])
        && !window::same_path(&path, &HSTRING::from(track.app_id.replace('/', "\\")))
    {
        return None;
    }
    let mut controls = WindowControls {
        pid: Some(pid),
        duration,
        like: Like::Unavailable,
        ..Default::default()
    };
    if let Some((host, caption)) = player(pid)
        && matches_caption(&caption, track)
    {
        // 探测只读，丢弃本轮 UIA 对象；切歌或窗口重建后不能把旧红心交给新曲目。
        let liked = footer::Heart::find(host, pid, stop).map(|heart| heart.liked);
        if window::alive(&process) && player(pid) == Some((host, caption)) {
            if let Some(liked) = liked {
                controls.like = Like::Toggle(Some(liked));
            }
            controls.target = Some(Arc::new(Target {
                pid,
                process,
                created,
                duration,
            }));
        }
    }
    Some(controls)
}

#[derive(Debug)]
struct Target {
    pid: u32,
    process: OwnedHandle,
    created: i64,
    duration: f64,
}

const PAUSE_WINDOW: Duration = Duration::from_millis(850);

// QQ 22.92 在暂停时点击进度条会自动续播，先报 Playing，稍后才报跳转位置。
// 必须区别于用户单独按下播放：新采样既要落在目标附近，也要明显偏离自然播放轨迹。
fn landed(before: Sample, after: Sample, seconds: f64, sent: i64, rate: f64) -> bool {
    let elapsed = after.updated.saturating_sub(sent) as f64 / TICKS_PER_SECOND;
    let advance = elapsed * rate;
    let movement = after.position - before.position;
    before.duration == after.duration
        && after.updated > before.updated
        && (0.0..=PAUSE_WINDOW.as_secs_f64()).contains(&elapsed)
        && (after.position - seconds - advance).abs() <= 1.75
        && if seconds > before.position {
            movement > advance + 0.5
        } else {
            movement < -0.5
        }
}

impl LocalControl for Target {
    fn identity(&self) -> Identity {
        Identity::Window {
            pid: self.pid,
            created: self.created,
            duration: self.duration,
        }
    }

    fn control(&self, command: Command, check: Check<'_>) -> Result<bool> {
        let Check::System(system) = check else {
            return Ok(false);
        };
        if matches!(command, Command::Seek(seconds) if self.duration <= 0. || !(0.0..=self.duration).contains(&seconds))
        {
            return Ok(false);
        }
        let current = || {
            player(self.pid)
                .filter(|_| window::alive(&self.process))
                .ok_or_else(changed)
        };
        let window = current()?;
        // 先订阅再读元数据，UIA 查找期间发生切歌就作废，避免落点复核后再异步等待。
        let paused = system.target.status == "paused";
        let song_changed = Event::new(true)?;
        let notify = Event::new(false)?;
        let _events = watch::bind_session(
            system.session.clone(),
            system.wait.callbacks,
            &song_changed,
            &notify,
            true,
        )?;
        let (track, initial) = system.read_local()?;
        if initial.duration != self.duration
            || !matches_caption(&window.1, &track)
            || current()? != window
        {
            return Err(changed());
        }
        // 悬停与 UIA 复核均可能耗时，按下前同步复核会话、权限、时长和窗口。
        let verify = || {
            let (_, before) = system.read_local()?;
            if before.duration != self.duration || current()? != window || song_changed.signaled() {
                return Err(changed());
            }
            Ok(before)
        };
        let seconds = match command {
            Command::Like => {
                let Some(heart) = footer::Heart::find(window.0, self.pid, None) else {
                    return Ok(false);
                };
                // 客户端里已改过喜欢状态时撤销旧手势，不能把喜欢变成取消。
                if system.target.liked != Some(heart.liked) {
                    return Err(changed());
                }
                return Ok(heart.toggle(|| verify().is_ok()).is_some());
            }
            Command::Seek(seconds) => seconds,
            _ => return Ok(false),
        };
        let Some((hit, click)) =
            footer::prepare(window.0, self.pid, self.duration, seconds / self.duration)
        else {
            return Ok(false);
        };
        let before = verify()?;
        // 落在同一刻度时不点击，避免无位移却触发续播。长音频也按实际落点复核。
        if paused && (hit.landing - before.position).abs() <= (hit.step / 2.).max(0.5) {
            return Ok(true);
        }
        let deadline = Instant::now() + PAUSE_WINDOW;
        let sent = utc_ticks();
        let clicked = click();
        if !clicked || !paused {
            return Ok(clicked);
        }
        // QQ 续播也会重发同曲属性。发出后等进度回执，由 restore_pause 重读并确认曲目。
        while Instant::now() < deadline {
            let ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u32;
            match wait_for([&notify], ms) {
                Err(e) if e.code() == ERROR_TIMEOUT.to_hresult() => break,
                other => other?,
            };
            let after = media::sample(system.session)?;
            let info = system.session.GetPlaybackInfo()?;
            let rate = media::playback_rate(&info);
            if info.PlaybackStatus()? == Status::Playing
                && landed(before, after, hit.landing, sent, rate)
                && current()? == window
            {
                return system.restore_pause(after, deadline);
            }
        }
        // 保持暂停的版本也须确认位置，不能把窗口接收了鼠标消息当作跳转成功。
        let (_, after) = system.read_local()?;
        Ok(landed(before, after, hit.landing, sent, 0.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        players::{Adapter, LocalAccess},
        timeline::now,
    };

    #[test]
    fn only_restore_pause_for_a_fresh_jump_to_the_requested_position() {
        let before = Sample {
            position: 75.,
            duration: 240.,
            updated: 1,
        };
        let sent = 10_000_000;
        let after = |position, duration, ms: i64| Sample {
            position,
            duration,
            updated: sent + ms * 10_000,
        };
        let jump = |sample| landed(before, sample, 4.3, sent, 1.);
        assert!(jump(after(5.3, 240., 250)));
        assert!(!jump(after(60., 240., 250)));
        assert!(!jump(after(5.3, 241., 250)));
        assert!(!jump(after(5.3, 240., -100)));
        assert!(!jump(after(5.3, 240., 900)));
        // 2 倍速自然播放 650 ms 即可推进 1.3 秒；暂停超时回读也不能拿原位置充当成功。
        let forward = |sample, rate| landed(before, sample, 76., sent, rate);
        assert!(!forward(after(75.3, 240., 250), 1.));
        assert!(!forward(after(76.3, 240., 650), 2.));
        assert!(!forward(before, 0.));
        assert!(!forward(after(75., 240., 650), 0.));
        assert!(forward(after(76.3, 240., 650), 0.));
    }

    #[test]
    fn like_does_not_depend_on_seek_permission_or_replace_the_native_clock() {
        // 以本进程代替探测所得的已绑定进程；只验证事件路由，不访问桌面播放器。
        let pid = std::process::id();
        let exe = HSTRING::from(std::env::current_exe().unwrap().as_path());
        let (process, created, _) = window::process(pid, "QQMusic.exe", Some(&exe)).unwrap();
        let duration = 180.;
        let target = Arc::new(Target {
            pid,
            process,
            created,
            duration,
        });
        let song = Track {
            app_id: "Tencent.QQMusic".into(),
            cover: Some(vec![1]),
            ..Track::default()
        };
        let sample = Sample {
            position: 19.,
            duration,
            updated: 0,
        };
        let heart = Like::Toggle(Some(false));
        for (video, status, native, expected) in [
            (false, "paused", false, heart),
            (false, "playing", false, heart),
            (false, "paused", true, heart),
            (false, "changing", false, Like::Unavailable),
            (true, "playing", false, Like::Unsupported),
        ] {
            let mut adapter = Adapter {
                window: WindowControls {
                    pid: Some(pid),
                    duration,
                    target: Some(target.clone()),
                    like: heart,
                    next_probe: now() + 7.,
                },
                ..Default::default()
            };
            let access = LocalAccess::for_session(video, status, native);
            let playback = adapter.resolve(&song, access, sample, 0., false, false);
            assert_eq!(playback.timeline.position_at(now()), 19.);
            assert_eq!(playback.timeline.duration, duration);
            let borrow = expected == heart;
            assert_eq!(access.allows(Command::Like), borrow);
            assert_eq!(access.allows(Command::Seek(1.)), borrow && !native);
            assert_eq!(playback.like, expected);
            assert_eq!(playback.local.is_some(), borrow);
            assert_eq!(adapter.window_pid(), borrow.then_some(pid));
            assert_eq!(adapter.poll_ms(false).is_some(), borrow);
            // 窗口临时禁用，甚至守护进程尚未出现，暂停期间都不能停掉恢复探测。
            adapter.window.target = None;
            assert_eq!(adapter.poll_ms(false).is_some(), borrow);
            adapter.window.pid = None;
            assert_eq!(adapter.poll_ms(false).is_some(), borrow);
            assert!(playback.song_id.is_none() && playback.cover_url.is_none());
            let missing = adapter.resolve(&song, access, Sample::default(), 0., false, false);
            assert!(missing.local.is_none() && adapter.window_pid().is_none());
            assert!(adapter.poll_ms(false).is_none());
        }
    }

    #[test]
    fn caption_requires_full_title_and_all_artists_at_the_known_boundary() {
        let mut track = Track {
            title: " A - B ".into(),
            artist: "甲 / 乙 - 丙".into(),
            ..Track::default()
        };
        assert!(matches_caption("A - B - 甲/乙 - 丙 ", &track));
        for other in [
            "A - 甲/乙 - 丙",
            "A - B - 甲",
            "A - B (Live) - 甲/乙 - 丙",
            "A - B - 甲/乙 - 丙丁",
        ] {
            assert!(!matches_caption(other, &track));
        }
        track.artist.clear();
        assert!(!matches_caption("A - B - ", &track));
    }
}
