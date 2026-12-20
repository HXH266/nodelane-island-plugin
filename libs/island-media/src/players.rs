//! 适配入口：普通播放器只登记 SMTC 标识和校时参数；独有数据源放到同名子模块。
mod netease;
mod qqmusic;
mod window;

use std::{fmt::Debug, sync::Arc};
use windows::{Win32::Foundation::HANDLE, core::Result};

use crate::{
    lyrics,
    media::{Command, Manager, MediaProperties, State, SystemControl, Track},
    timeline::{Calibration, Clock, Sample, Timeline, now, utc_ticks},
};

type OpenSupplement = fn() -> Option<Box<dyn Supplement>>;

struct Bridge {
    song_id: fn(&MediaProperties) -> Option<u64>,
    same_song: fn(&Track, &Track) -> bool,
}

struct Profile {
    ids: &'static [&'static str],
    normalize: Option<fn(&mut Track)>,
    calibration: Calibration,
    supplement: Option<OpenSupplement>,
    window_seek: Option<fn(&Track, f64) -> Option<WindowSeek>>,
    lyrics: Option<lyrics::Source>,
    bridge: Option<Bridge>,
}

const STANDARD: Profile = Profile {
    ids: &[],
    normalize: None,
    calibration: Calibration {
        tolerance: 0.15,
        max_age: f64::INFINITY,
    },
    supplement: None,
    window_seek: None,
    lyrics: None,
    bridge: None,
};

static PLAYERS: &[Profile] = &[
    netease::PROFILE,
    qqmusic::PROFILE,
    Profile {
        ids: &["汽水音乐", "sodamusic", "qishui", "qishuimusic"],
        normalize: Some(soda_metadata),
        ..STANDARD
    },
    Profile {
        ids: &[
            "spotify",
            "SpotifyAB.SpotifyMusic",
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
        ],
        ..STANDARD
    },
    Profile {
        ids: &[
            "applemusic",
            "Apple.Music",
            "AppleInc.AppleMusic",
            "AppleInc.AppleMusicWin",
            "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App",
        ],
        // Apple Music 的整秒采样不应反复把歌词拉回上一句。
        calibration: Calibration {
            tolerance: 1.,
            ..STANDARD.calibration
        },
        ..STANDARD
    },
];

fn profile(id: &str) -> &'static Profile {
    // 只匹配完整文件名或 AUMID，避免对名称相似的其他会话应用兼容规则。
    let leaf = id.rsplit(['\\', '/']).next().unwrap_or(id);
    let name = leaf
        .rsplit_once('.')
        .filter(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        .map_or(leaf, |(name, _)| name);
    PLAYERS
        .iter()
        .find(|p| p.ids.iter().any(|id| id.eq_ignore_ascii_case(name)))
        .unwrap_or(&STANDARD)
}

pub fn has_bridge(app: &str) -> bool {
    profile(app).bridge.is_some()
}

pub fn preferred_lyrics(app: &str) -> Option<lyrics::Source> {
    profile(app).lyrics
}

pub fn same_song(current: &Track, other: &Track) -> bool {
    current.app_id == other.app_id
        && !current.is_video
        && !other.is_video
        && current.song_id.is_none()
        && other.song_id.is_some()
        && profile(&current.app_id)
            .bridge
            .as_ref()
            .is_some_and(|b| (b.same_song)(current, other))
}

pub fn normalize(track: &mut Track, properties: &MediaProperties) {
    let profile = profile(&track.app_id);
    track.song_id = profile
        .bridge
        .as_ref()
        .and_then(|b| (b.song_id)(properties));
    if !profile.ids.is_empty() && track.artist.trim().is_empty() {
        track.artist = properties
            .AlbumArtist()
            .unwrap_or_default()
            .to_string_lossy();
        if track.artist.is_empty() {
            track.artist = properties.Subtitle().unwrap_or_default().to_string_lossy();
        }
    }
    if let Some(normalize) = profile.normalize {
        normalize(track);
    }
}

fn soda_metadata(track: &mut Track) {
    // 系统歌词模式用标题显示当前歌词，Artist 才是稳定的「歌名 - 歌手」。
    if let Some((title, artist)) = track.artist.rsplit_once(" - ")
        && !title.trim().is_empty()
        && !artist.trim().is_empty()
    {
        track.title = title.trim().to_owned();
        track.artist = artist.trim().to_owned();
    }
}

// 只跨线程传递曲目身份和播控实现；窗口、无障碍对象在执行时重新获取。
pub type LocalTarget = Arc<dyn LocalControl>;

#[derive(PartialEq)]
pub enum Identity {
    Resource {
        pid: u32,
        ui_pid: u32,
        id: u64,
    },
    Window {
        pid: u32,
        created: i64,
        duration: f64,
    },
}

// 独立播放用本地曲目校验快照；借用跳转必须反过来核对最新系统曲目和原生时长。
pub enum Check<'a> {
    Local(&'a dyn Fn(&Track, &str) -> Result<()>),
    System(SystemControl<'a>),
}

pub trait LocalControl: Debug + Send + Sync {
    fn identity(&self) -> Identity;
    fn control(&self, command: Command, check: Check<'_>) -> Result<bool>;
}

impl PartialEq for dyn LocalControl {
    fn eq(&self, other: &Self) -> bool {
        // 进程、资源或跳转比例所依据的时长改变时撤销旧手势。
        self.identity() == other.identity()
    }
}

pub struct Playback {
    pub timeline: Timeline,
    pub seek: Option<LocalTarget>,
    pub cover_url: Option<Arc<str>>,
    pub song_id: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalAccess {
    Disabled,
    ReadOnly,
    Seek,
}

impl LocalAccess {
    // 快照和发送前复核共用同一规则。时长只决定从哪里取进度，不代表系统支持跳转。
    pub fn for_session(is_video: bool, status: &str, native_seek: bool) -> Self {
        if is_video {
            Self::Disabled
        } else if native_seek || !matches!(status, "playing" | "paused") {
            Self::ReadOnly
        } else {
            Self::Seek
        }
    }
}

// 记住已探测的时长。进程未找到时不监听，窗口隐藏时只监听还原，不授予跳转。
#[derive(Default)]
struct WindowSeek {
    pid: Option<u32>,
    duration: f64,
    target: Option<LocalTarget>,
}

// 时间轴、跳转目标、封面和歌词编号必须来自同一份已匹配的快照，不能在两次读日志之间切歌。
trait Supplement {
    fn matched(
        &mut self,
        track: &Track,
        rate: f64,
        now: f64,
        need_timeline: bool,
        refresh: bool,
    ) -> Option<Playback>;
    fn standalone(&mut self, manager: &Manager, refresh: bool) -> Option<State>;
    fn poll_ms(&self, readback: bool) -> Option<u32>;
    fn signal(&self) -> Option<HANDLE>;
    fn rearm(&mut self) -> bool;
}

#[derive(Default)]
pub struct Adapter {
    clock: Clock,
    sources: Vec<(&'static Profile, Box<dyn Supplement>)>,
    window: WindowSeek,
}

impl Adapter {
    fn open(&mut self, player: &'static Profile) {
        if let Some(open) = player.supplement
            && !self.sources.iter().any(|(p, _)| std::ptr::eq(*p, player))
            && let Some(source) = open()
        {
            self.sources.push((player, source));
        }
    }

    pub fn standalone(&mut self, manager: &Manager, refresh: bool) -> Option<State> {
        // 已安装不等于正在播放。监听所有本地源，按登记顺序选第一份有效快照。
        for player in PLAYERS {
            self.open(player);
        }
        self.sources
            .iter_mut()
            .find_map(|(_, s)| s.standalone(manager, refresh))
    }

    pub fn possible_switch(&self, sample: Sample) -> bool {
        self.clock.possible_switch(sample, now())
    }

    pub fn window_pid(&self) -> Option<u32> {
        self.window.pid
    }

    pub fn resolve(
        &mut self,
        track: &Track,
        access: LocalAccess,
        sample: Sample,
        rate: f64,
        switched: bool,
        refresh: bool,
    ) -> Playback {
        let profile = profile(&track.app_id);
        let now = now();
        let mut cover_url = None;
        let mut song_id = track.song_id;
        let need_timeline = sample.duration == 0.;
        let needs_source =
            access != LocalAccess::Disabled && (need_timeline || track.cover.is_none());
        self.sources
            .retain(|(p, _)| needs_source && std::ptr::eq(*p, profile));
        if needs_source {
            self.open(profile);
        }
        if let Some((_, source)) = self.sources.first_mut()
            && let Some(mut matched) = source.matched(track, rate, now, need_timeline, refresh)
        {
            if track.cover.is_some() {
                matched.cover_url = None;
            }
            // 单独补图不能覆盖原生时间轴，也不能授予本地跳转。
            if need_timeline {
                self.clock = Clock::default();
                self.window = WindowSeek::default();
                if access != LocalAccess::Seek {
                    matched.seek = None;
                }
                return matched;
            }
            cover_url = matched.cover_url;
            song_id = song_id.or(matched.song_id);
        }
        let timeline = self.clock.update(
            profile.calibration,
            sample,
            rate,
            switched,
            utc_ticks(),
            now,
        );
        // 补跳转不替换 SMTC 时间轴。纯进度事件复用已绑定进程，切歌过渡期拒绝旧时长。
        if !need_timeline
            && access == LocalAccess::Seek
            && timeline.duration == sample.duration
            && let Some(bind) = profile.window_seek
        {
            if refresh || switched || self.window.duration != sample.duration {
                // 探测失败也缓存到下次完整刷新，避免逐条进度通知重新枚举窗口。
                self.window = bind(track, sample.duration).unwrap_or(WindowSeek {
                    duration: sample.duration,
                    ..Default::default()
                });
            }
        } else {
            self.window = WindowSeek::default();
        }
        Playback {
            timeline,
            seek: self.window.target.clone(),
            cover_url,
            song_id,
        }
    }

    pub fn poll_ms(&self, readback: bool) -> Option<u32> {
        self.sources
            .iter()
            .filter_map(|(_, s)| s.poll_ms(readback))
            .min()
    }

    pub fn signals(&self) -> impl Iterator<Item = HANDLE> + '_ {
        self.sources.iter().filter_map(|(_, s)| s.signal())
    }

    pub fn rearm(&mut self, signal: HANDLE) {
        self.sources
            .retain_mut(|(_, s)| s.signal() != Some(signal) || s.rearm());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_matching_players_use_metadata_rules_and_local_sources() {
        let mut song = Track {
            app_id: "汽水音乐".into(),
            title: "歌词第一句".into(),
            artist: "临海 - 岛屿乐队".into(),
            ..Track::default()
        };
        profile(&song.app_id).normalize.unwrap()(&mut song);
        assert_eq!((&*song.title, &*song.artist), ("临海", "岛屿乐队"));
        assert!(profile("other.cloudmusic.exe").supplement.is_none());
        assert!(profile(r"C:\NetEase\CloudMusic.EXE").supplement.is_some());
        song.app_id = "cloudmusic.exe".into();
        let mut adapter = Adapter::default();
        let native = Sample {
            position: 13.,
            duration: 100.,
            updated: 0,
        };
        song.cover = Some(vec![1]);
        let playback = adapter.resolve(&song, LocalAccess::Seek, native, 0., false, true);
        assert!(playback.seek.is_none());
        assert_eq!(playback.timeline.position_at(now()), 13.);
        assert!(
            playback.cover_url.is_none() && adapter.sources.is_empty(),
            "系统已提供时间轴和封面时不打开本地补充源"
        );
    }

    #[test]
    fn enhanced_session_requires_a_known_player_and_the_same_song() {
        let mut native = Track {
            app_id: "cloudmusic.exe".into(),
            title: "海岸线".into(),
            artist: "甲/乙".into(),
            ..Track::default()
        };
        let mut other = Track {
            app_id: native.app_id.clone(),
            title: native.title.clone(),
            artist: "甲 / 乙".into(),
            album: "沿途".into(),
            ..Track::default()
        };
        assert!(!same_song(&native, &other));
        other.song_id = Some(75);
        assert!(same_song(&native, &other));
        native.artist = "甲".into();
        assert!(same_song(&native, &other));
        native.album = "现场版".into();
        assert!(!same_song(&native, &other));
        native.album.clear();
        other.is_video = true;
        assert!(!same_song(&native, &other));
        other.is_video = false;
        other.title = "新歌".into();
        assert!(!same_song(&native, &other));
        other.title = native.title.clone();
        other.app_id = "Spotify.exe".into();
        assert!(!same_song(&native, &other));
        native.app_id = other.app_id.clone();
        assert!(!same_song(&native, &other));
    }

    #[test]
    fn sparse_spotify_samples_qq_stale_anchors_and_apple_whole_seconds() {
        let sample = Sample {
            position: 2.,
            duration: 180.,
            updated: 10_000_000,
        };
        let mut clock = Clock::default();
        let spotify = profile("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify");
        assert!(!spotify.ids.is_empty() && std::ptr::eq(spotify, profile("Spotify.exe")));
        let rules = spotify.calibration;
        let t = Clock::default().update(rules, sample, 1., false, 310_000_000, 50.);
        assert_eq!(t.position_at(51.), 33.);
        let t = clock.update(
            profile("Tencent.QQMusic").calibration,
            sample,
            1.,
            false,
            310_000_000,
            50.,
        );
        assert_eq!(t.position_at(51.), 3.);
        let rules = profile("AppleInc.AppleMusicWin_nzyj5cx40ttqa!App").calibration;
        let coarse = Sample {
            position: 2.,
            updated: 318_000_000,
            ..sample
        };
        assert_eq!(clock.update(rules, coarse, 1., false, 318_000_000, 50.8), t);
        let seek = Sample {
            position: 15.,
            updated: 320_000_000,
            ..sample
        };
        assert_eq!(
            clock
                .update(rules, seek, 1., false, 320_000_000, 51.)
                .position_at(51.),
            15.
        );
    }
}
