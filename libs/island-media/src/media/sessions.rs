//! 系统当前项排在最前，同级按 Windows 顺序。读取、订阅和发送命令共用同一次选择。
use super::{
    Adapter, Cache, Manager, MediaProperties, PlaybackStatus as Status, Session, State, Track,
    Wait, changed, metadata, nullable, players, sample,
};
use std::cell::OnceCell;
use windows::core::Result;

pub(crate) struct Candidate {
    pub session: Session,
    current: bool,
    app: String,
    data: OnceCell<Result<(Track, Option<MediaProperties>)>>,
}

pub fn list(manager: &Manager) -> Result<Vec<Candidate>> {
    let candidate = |session: Session, current| -> Result<Candidate> {
        let app = session.SourceAppUserModelId()?.to_string_lossy();
        Ok(Candidate {
            session,
            current,
            app,
            data: OnceCell::new(),
        })
    };
    let current = nullable(manager.GetCurrentSession())?;
    let mut items: Vec<_> = manager
        .GetSessions()
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|s| candidate(s, false).ok())
        .filter(|c| players::adapted(&c.app))
        .collect();
    if let Some(session) = current {
        let current = candidate(session, true)?;
        // 两个 API 可能返回不同的 COM 对象。仅有一条同应用会话时始终绑定列表中的对象，
        // 前后台切换不换身份；同名多会话仍保留系统对象，播控绝不按应用名放行。
        let mut matches = items
            .iter()
            .enumerate()
            .filter(|(_, c)| c.app == current.app);
        if let Some((i, _)) = matches.next()
            && matches.next().is_none()
        {
            items[..=i].rotate_right(1);
            items[0].current = true;
        } else {
            items.insert(0, current);
        }
    }
    Ok(items)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Priority {
    Other,
    PausedMusic,
    Playing,
    PlayingMusic,
}

fn priority(current: bool, status: Status, music: bool) -> Option<Priority> {
    match (status, music) {
        (Status::Closed, _) => None,
        (Status::Playing, true) => Some(Priority::PlayingMusic),
        (Status::Paused, true) => Some(Priority::PausedMusic),
        (Status::Playing, false) if current => Some(Priority::Playing),
        _ => current.then_some(Priority::Other),
    }
}

impl Candidate {
    // 每轮属性变化只读一次；排序、封面和发送前复核不能各用不同的曲目。
    pub(super) fn data(&self, wait: &Wait) -> Result<&(Track, Option<MediaProperties>)> {
        self.data
            .get_or_init(|| metadata(&self.session, wait))
            .as_ref()
            .map_err(Clone::clone)
    }

    pub fn bridge(&self) -> bool {
        players::has_bridge(&self.app)
    }

    pub fn failed(&self) -> bool {
        self.data.get().is_some_and(Result::is_err)
    }

    fn rank(&self, current: bool, wait: &Wait) -> Option<Priority> {
        let track = players::adapted(&self.app).then(|| self.data(wait));
        let info = self.session.GetPlaybackInfo().ok()?;
        info.Controls().ok()?;
        let music = matches!(track, Some(Ok((t, _))) if !t.video(&info));
        priority(current, info.PlaybackStatus().ok()?, music)
    }
}

// 双会话只让原生侧参与排序。增强侧可能还在报告上一首，只有同曲、同状态且能补跳转才使用。
fn pair<'a>(
    items: &'a [Candidate],
    c: &'a Candidate,
    wait: &Wait,
) -> Option<(&'a Candidate, Option<&'a Candidate>)> {
    let mut group = items.iter().filter(|s| !s.current && s.app == c.app);
    if c.bridge()
        && let (Some(a), Some(b)) = (group.next(), group.next())
    {
        let tagged = |s: &Candidate| s.data(wait).ok().map(|(t, _)| t.song_id.is_some());
        if group.next().is_none() {
            match (tagged(a), tagged(b)) {
                (Some(false), Some(true)) => return Some((a, Some(b))),
                (Some(true), Some(false)) => return Some((b, Some(a))),
                _ => {}
            }
        }
        // 原生侧暂时读不到或配对不唯一时，带编号的旧增强会话也不能独立抢占。
        if tagged(c) != Some(false) {
            return None;
        }
    }
    Some((c, None))
}

pub fn changing(
    items: &[Candidate],
    selected: Option<&Session>,
    cache: &Cache,
    wait: &Wait,
) -> bool {
    let Some(selected) = selected else {
        return cache.adapter.loading();
    };
    let Some(current) = items.iter().find(|c| &c.session == selected) else {
        return false;
    };
    // 增强侧可能停在旧歌，切歌信号与排序都看原生侧。
    let Some((native, _)) = pair(items, current, wait) else {
        return true;
    };
    let Ok((track, _)) = native.data(wait) else {
        return true;
    };
    track.title.is_empty()
        || cache.switched_to(track)
        || matches!(
            native
                .session
                .GetPlaybackInfo()
                .and_then(|p| p.PlaybackStatus()),
            Ok(Status::Changing | Status::Opened)
        )
}

fn upgrade(native: &Candidate, other: &Candidate, wait: &Wait) -> Result<bool> {
    let (a, b) = (&native.data(wait)?.0, &other.data(wait)?.0);
    let (s, t) = (&native.session, &other.session);
    let info = s.GetPlaybackInfo()?;
    let extra = t.GetPlaybackInfo()?;
    let status = info.PlaybackStatus()?;
    Ok(players::same_song(a, b)
        && matches!(status, Status::Playing | Status::Paused)
        && status == extra.PlaybackStatus()?
        && !a.video(&info)
        && !b.video(&extra)
        && (!info.Controls()?.IsPlaybackPositionEnabled()? || sample(s)?.duration == 0.)
        && extra.Controls()?.IsPlaybackPositionEnabled()?
        && sample(t)?.duration > 0.)
}

pub struct Selection<'a> {
    pub system: Option<&'a Candidate>,
    pub playing_music: bool,
    pub allow_local: bool,
}

pub fn select<'a>(items: &'a [Candidate], wait: &Wait) -> Result<Selection<'a>> {
    let mut best = None;
    let mut system = None;
    for c in items {
        let Some((native, other)) = pair(items, c, wait) else {
            continue;
        };
        if !c.current && c.session != native.session {
            continue;
        }
        if let Some(rank) = native.rank(c.current, wait)
            && Some(rank) > best
        {
            best = Some(rank);
            system = Some(
                other
                    .filter(|b| upgrade(native, b, wait).unwrap_or(false))
                    .unwrap_or(native),
            );
            if rank == Priority::PlayingMusic {
                break;
            }
        }
    }
    wait.check()?;
    // 同一播放器不能借独立日志绕过 SMTC 的曲目、视频和权限校验。
    let playing_music = best == Some(Priority::PlayingMusic);
    let allow_local = !playing_music
        && !items.iter().any(|c| {
            players::has_local_log(&c.app)
                && c.session
                    .GetPlaybackInfo()
                    .and_then(|p| p.PlaybackStatus())
                    .is_ok_and(|s| s != Status::Closed)
        });
    Ok(Selection {
        system,
        playing_music,
        allow_local,
    })
}

pub fn for_control<'a>(
    manager: &Manager,
    items: &'a [Candidate],
    wait: &Wait,
) -> Result<Selection<'a>> {
    let choice = select(items, wait)?;
    if let Some(active) = choice.system {
        active.data(wait)?;
    }
    // 异步读取期间，Windows 可能已换了当前会话或移除了旧对象。此时放弃本次手势。
    let same = |c: &Candidate| (c.session.clone(), c.current);
    if !items.iter().map(same).eq(list(manager)?.iter().map(same)) {
        return Err(changed());
    }
    Ok(choice)
}

impl Selection<'_> {
    pub fn local(&self, manager: &Manager, adapter: &mut Adapter, refresh: bool) -> Option<State> {
        if !self.allow_local {
            if !self.system.is_some_and(|s| players::has_local_log(&s.app)) {
                adapter.suspend_log();
            }
            return None;
        }
        adapter.standalone(manager, refresh, self.system.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playing_music_wins_but_paused_music_never_hides_playback() {
        let video = priority(true, Status::Playing, false);
        let paused = priority(false, Status::Paused, true);
        assert!(priority(true, Status::Paused, false) < paused && paused < video);
        assert!(video < priority(false, Status::Playing, true));
        assert_eq!(priority(false, Status::Playing, false), None);
        for status in [Status::Closed, Status::Stopped, Status::Changing] {
            assert_eq!(priority(false, status, true), None);
        }
    }
}
