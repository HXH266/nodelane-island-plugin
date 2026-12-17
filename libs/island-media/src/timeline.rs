//! SMTC 的时间戳是 UTC；收到新采样时换算，之后用开机时钟，向 Lua 交付当前位置和倍率。
use std::time::{Duration, UNIX_EPOCH};
use windows::Win32::System::SystemInformation::GetTickCount64;

pub const TICKS_PER_SECOND: f64 = 10_000_000.;

pub fn utc_ticks() -> i64 {
    // WinRT DateTime 从 1601-01-01 UTC 起按百纳秒计数。
    let epoch = UNIX_EPOCH - Duration::from_secs(11_644_473_600);
    let nanos = epoch.elapsed().unwrap_or_default().as_nanos();
    i64::try_from(nanos / 100).unwrap_or(i64::MAX)
}

pub fn now() -> f64 {
    // SAFETY: 不接收参数，无需初始化。
    unsafe { GetTickCount64() as f64 / 1000. }
}

#[derive(Clone, Copy)]
pub struct Calibration {
    pub tolerance: f64,
    pub max_age: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub position: f64,
    pub duration: f64,
    pub updated: i64,
}

impl Sample {
    pub fn from_ticks(start: i64, end: i64, position: i64, updated: i64) -> Self {
        // StartTime 可以为负，先求差再转秒，避免溢出或丢失最后几个 tick。
        let seconds = |t: i64| (i128::from(t) - i128::from(start)).max(0) as f64 / TICKS_PER_SECOND;
        Self {
            position: seconds(position),
            duration: seconds(end),
            updated,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timeline {
    pub duration: f64,
    pub rate: f64,
    base: f64,
}

impl Timeline {
    pub fn new(position: f64, duration: f64, rate: f64, at: f64) -> Self {
        Self {
            // 未取得时长时保留原始读数，避免把无时间轴的会话当作刚从零开始播放。
            base: if duration > 0. {
                position - at * rate
            } else {
                position
            },
            duration,
            rate,
        }
    }

    pub fn position_at(self, now: f64) -> f64 {
        if self.duration > 0. {
            (self.base + now * self.rate).clamp(0., self.duration)
        } else {
            self.base
        }
    }

    pub fn set_rate(&mut self, rate: f64, now: f64) {
        if self.rate != rate {
            *self = Self::new(self.position_at(now), self.duration, rate, now);
        }
    }
}

#[derive(Default)]
pub struct Clock {
    last: Option<Sample>,
    timeline: Timeline,
    previous: Option<(Sample, f64)>,
}

impl Clock {
    pub fn possible_switch(&self, sample: Sample, now: f64) -> bool {
        self.last.is_some_and(|last| {
            last != sample
                && sample.duration > 0.
                && ((last.duration - sample.duration).abs() > 1.
                    || sample.position < 2. && self.timeline.position_at(now) > 3.)
        })
    }

    pub fn update(
        &mut self,
        calibration: Calibration,
        sample: Sample,
        rate: f64,
        switched: bool,
        utc: i64,
        now: f64,
    ) -> Timeline {
        if switched {
            // 切歌时先换标题，再发上一首的进度，甚至重新盖上当前时间戳。
            if let Some(last) = self.last.take()
                && last.duration > 0.
                && self.timeline.position_at(now) > 2.
            {
                self.previous = Some((last, now));
            }
            self.timeline = Timeline::default();
        }
        let transition = self.last.is_some() && self.timeline.rate != rate;
        self.timeline.set_rate(rate, now);
        if let Some((old, since)) = self.previous {
            if old == sample
                || (old.duration == sample.duration
                    && old.position > 2.
                    && now - since < 2.
                    && (sample.position - old.position).abs() < 2.)
            {
                return self.timeline;
            }
            if now - since >= 2. {
                self.previous = None;
            }
        }
        let last = self.last;
        if let Some(old) = last {
            // 状态和时间轴独立通知。重复/过期采样只冻结或恢复本地时钟，不重复加上暂停时间。
            if sample == old
                || (sample.updated > 0 && sample.updated < old.updated && old.updated <= utc)
                || (sample.updated == 0
                    && sample.duration == old.duration
                    && sample.position == 0.
                    && old.updated > 0
                    && old.position > 0.)
                || (sample.duration == 0. && old.duration > 0. && sample.position == 0.)
            {
                return self.timeline;
            }
        }
        self.last = Some(sample);
        if self.timeline.duration > 0. && sample.duration > 0. {
            self.timeline.duration = sample.duration;
            if last.is_some_and(|old| {
                old.position == sample.position
                    && (transition || rate == 0. || old.updated == sample.updated)
            }) {
                return self.timeline;
            }
        }
        // 中途接入时保留稀疏但有效的锚点。未来、过期或能将本曲直接推过终点的时间戳无效。
        let age = utc.saturating_sub(sample.updated) as f64 / TICKS_PER_SECOND;
        let age = if sample.updated > 0
            && age >= 0.
            && !transition
            // 部分客户端拖动后只改位置，沿用开播时间会把已播时长再加一遍。
            && last.is_none_or(|old| old.updated != sample.updated)
            && age <= calibration.max_age
            && age * rate <= sample.duration - sample.position + 1.
        {
            age
        } else {
            0.
        };
        // 小抖动保留原锚点，拖动、变速和持续偏离重新对齐。
        let delta = sample.position + age * rate - self.timeline.position_at(now);
        if self.timeline.duration == 0.
            || sample.duration == 0.
            || rate == 0.
            || transition
            || delta.abs() > calibration.tolerance
        {
            self.timeline = Timeline::new(sample.position, sample.duration, rate, now - age);
        }
        self.timeline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: Calibration = Calibration {
        tolerance: 0.2,
        max_age: f64::INFINITY,
    };

    fn sample(position: f64, updated: i64) -> Sample {
        Sample {
            position,
            duration: 120.,
            updated: updated * 10_000_000,
        }
    }

    #[test]
    fn timeline_is_relative_bounded_and_handles_extreme_ticks() {
        let second = 10_000_000;
        let s = Sample::from_ticks(-2 * second, 8 * second, second, 20 * second);
        let t = Clock::default().update(RULES, s, 1., false, 22 * second, 22.);
        assert_eq!(t.duration, 10.);
        assert_eq!(t.position_at(22.), 5.);
        assert_eq!(t.position_at(1.), 0.);
        assert_eq!(t.position_at(40.), 10.);
        let paused = Clock::default().update(RULES, s, 0., false, 22 * second, 22.);
        assert_eq!(paused.position_at(40.), 3.);
        assert_eq!(Sample::from_ticks(5, -1, -3, 0), Sample::default());
        let empty = Clock::default().update(RULES, Sample::default(), 1., false, 0, 10.);
        assert_eq!(empty.position_at(90.), 0.);
        let full = Sample::from_ticks(i64::MIN, i64::MAX, i64::MAX, 1);
        assert_eq!(full.duration, u64::MAX as f64 / TICKS_PER_SECOND);
        let last = Sample::from_ticks(i64::MAX - 1, i64::MAX, i64::MAX, 0);
        assert_eq!(last.position, 1. / TICKS_PER_SECOND);
        for updated in [0, -10, 110] {
            let mut clock = Clock::default();
            let t = clock.update(RULES, sample(8., updated), 1., false, 20 * second, 50.);
            assert_eq!(t.position_at(51.), 9.);
            let seek = clock.update(RULES, sample(1., 21), 1., false, 21 * second, 51.);
            assert_eq!(seek.position_at(51.), 1.);
        }
    }

    #[test]
    fn status_changes_never_replay_elapsed_time_and_seeks_work_while_paused() {
        let mut clock = Clock::default();
        let mut at = |time: i64, s, rate| {
            clock.update(RULES, s, rate, false, time * 10_000_000, time as f64)
        };
        let old = sample(40., 10);
        let first = at(10, old, 1.);
        assert_eq!(at(11, sample(41.05, 11), 1.), first);
        assert_eq!(at(12, old, 1.), first, "乱序");
        assert_eq!(at(13, Sample::default(), 0.).position_at(20.), 43.);
        assert_eq!(at(20, sample(41.05, 11), 1.).position_at(22.), 45.);
        assert_eq!(at(22, sample(41.05, 11), 2.).position_at(23.), 47.);
        assert_eq!(at(24, sample(0., 0), 0.).position_at(25.), 49.);
        assert_eq!(at(25, sample(5., 25), 0.).position_at(44.), 5.);
        assert_eq!(at(44, sample(5., 25), 1.).position_at(45.), 6.);
        assert_eq!(at(45, sample(0., 45), 1.).position_at(45.), 0.);
        assert_eq!(at(51, sample(30., 45), 1.).position_at(51.), 30.);
    }

    #[test]
    fn either_order_of_title_and_timeline_rejects_late_old_track() {
        let mut clock = Clock::default();
        let old = sample(92., 20);
        clock.update(RULES, old, 1., false, old.updated, 20.);
        assert!(clock.possible_switch(sample(0., 21), 21.));
        let mut at = |time: i64, s, switched| {
            clock.update(RULES, s, 1., switched, time * 10_000_000, time as f64)
        };
        assert_eq!(at(21, old, true).duration, 0.);
        assert_eq!(at(21, old, true).duration, 0., "连续切歌仍需过滤残留");
        assert_eq!(at(21, sample(93., 21), false).duration, 0.);
        let next = Sample {
            duration: 180.,
            ..sample(0., 22)
        };
        let fresh = at(22, next, false);
        assert_eq!(fresh.position_at(23.), 1.);
        assert_eq!(at(22, sample(93., 22), false), fresh);
        // 稀疏进度的原始 Position 仍是 0，但上一首已按本地时钟走了 20 秒。
        assert_eq!(at(42, next, true).duration, 0.);
        let third = sample(0., 43);
        at(43, third, false);
        assert_eq!(at(44, third, true).position_at(44.), 1.);
    }
}
