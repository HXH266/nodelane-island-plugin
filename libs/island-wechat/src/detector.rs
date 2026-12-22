//! 会话未读状态机与增量批次生成。
//! 基线保留、空列表防抖与前台选中抑制移植自 wechat-message-notifier v3.1（MIT，Copyright (c) 2026 ZDDIAO-MAX）。

use crate::parser::{
    ParsedSession, SessionKind, is_recent_timestamp, looks_like_outgoing, time_advanced,
};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

const DUPLICATE_COOLDOWN: Duration = Duration::from_secs(300);
const MISSING_RETENTION: Duration = Duration::from_secs(6 * 3600);
const MAX_RETAINED: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageItem {
    pub id: String,
    pub kind: SessionKind,
    pub title: String,
    pub sender: Option<String>,
    pub body: String,
    pub unread: u32,
    pub muted: bool,
    pub mention: bool,
    pub foreground: bool,
    pub avatar: Option<Arc<[u8]>>,
}

impl MessageItem {
    fn from_session(session: &ParsedSession, foreground: bool) -> Self {
        Self {
            id: session.key.clone(),
            kind: session.kind,
            title: session.title.clone(),
            sender: session.sender.clone(),
            body: session.body.clone(),
            unread: session.unread_count(),
            muted: session.muted,
            mention: session.mention,
            foreground,
            avatar: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub added: Vec<MessageItem>,
    pub updated: Vec<MessageItem>,
    pub removed: Vec<String>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty() && self.removed.is_empty()
    }

    pub fn merge(&mut self, next: Self) {
        for id in next.removed {
            self.added.retain(|item| item.id != id);
            self.updated.retain(|item| item.id != id);
            if !self.removed.contains(&id) {
                self.removed.push(id);
            }
        }
        let mut upsert = |mut item: MessageItem, is_added: bool| {
            self.removed.retain(|id| id != &item.id);
            let existing = self
                .added
                .iter_mut()
                .find(|x| x.id == item.id)
                .or_else(|| self.updated.iter_mut().find(|x| x.id == item.id));
            if let Some(slot) = existing {
                if item.avatar.is_none() {
                    item.avatar = slot.avatar.take();
                }
                *slot = item;
            } else if is_added {
                self.added.push(item);
            } else {
                self.updated.push(item);
            }
        };
        for item in next.added {
            upsert(item, true);
        }
        for item in next.updated {
            upsert(item, false);
        }
    }
}

struct TrackedSession {
    sender: Option<String>,
    body: String,
    timestamp: String,
    unread: Option<u32>,
    last_seen: Instant,
    active: bool,
}

struct RecentSignature {
    sender: Option<String>,
    body: String,
    unread: u32,
    at: Instant,
}

#[derive(Default)]
pub struct SessionDetector {
    sessions: HashMap<String, TrackedSession>,
    recent_new: HashMap<String, RecentSignature>,
    pending_preview: Option<(String, Instant)>,
    initialized: bool,
}

impl SessionDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear_active(&mut self, id: &str) {
        if self
            .pending_preview
            .as_ref()
            .is_some_and(|(key, _)| key == id)
        {
            self.pending_preview = None;
        }
        if let Some(entry) = self.sessions.get_mut(id) {
            entry.active = false;
        }
        self.recent_new.remove(id);
    }

    pub fn is_active(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|entry| entry.active)
    }

    pub fn update(
        &mut self,
        current: &[ParsedSession],
        now: Instant,
        now_minutes: Option<u16>,
        is_wechat_foreground: bool,
        flashed: bool,
    ) -> Batch {
        let mut batch = Batch::default();

        // 微信重绘或切至非会话页时可能短暂返回 0 行，仅清理过期记录，保留基线。
        if current.is_empty() {
            if self.initialized {
                self.prune(now);
            }
            return batch;
        }

        if !self.recent_new.is_empty() {
            self.recent_new
                .retain(|_, sig| now.saturating_duration_since(sig.at) < DUPLICATE_COOLDOWN);
        }

        if !self.initialized {
            for session in current {
                self.sessions.insert(
                    session.key.clone(),
                    TrackedSession {
                        sender: session.sender.clone(),
                        body: session.body.clone(),
                        timestamp: session.timestamp.clone(),
                        unread: session.unread,
                        last_seen: now,
                        active: false,
                    },
                );
            }
            self.initialized = true;
            return batch;
        }

        // 手机自发同步和后台打开的私聊来信可能都只有正文。只暂存会话键，等同进程闪烁确认。
        let pending = self
            .pending_preview
            .take()
            .filter(|(_, at)| now.saturating_duration_since(*at) <= crate::watch::FLASH_DELAY);
        let mut preview = None;
        for session in current {
            if session.unread_count() == 0 {
                self.recent_new.remove(&session.key);
            }

            let incoming = if let Some(prev) = self.sessions.get_mut(&session.key) {
                prev.last_seen = now;
                let prev_unread = prev.unread.unwrap_or(0);
                let read_in_wechat = prev.active
                    && ((is_wechat_foreground
                        && session.is_selected
                        && session.unread_count() == 0)
                        || (prev_unread > 0 && session.unread_count() == 0));
                if read_in_wechat {
                    prev.active = false;
                    prev.sender.clone_from(&session.sender);
                    prev.body.clone_from(&session.body);
                    prev.timestamp.clone_from(&session.timestamp);
                    prev.unread = session.unread;
                    batch.removed.push(session.key.clone());
                    continue;
                }

                let content_changed = prev.sender != session.sender || prev.body != session.body;
                let clock_moved = time_advanced(&prev.timestamp, &session.timestamp);
                let triggered = match (prev.unread, session.unread) {
                    (Some(old_u), Some(new_u)) => {
                        new_u > old_u || (new_u > 0 && (content_changed || clock_moved))
                    }
                    (_, Some(new_u)) => new_u > 0,
                    (Some(old_u), None) => old_u == 0 && (content_changed || clock_moved),
                    (None, None) => content_changed || clock_moved,
                };

                if prev.sender != session.sender {
                    prev.sender.clone_from(&session.sender);
                }
                if prev.body != session.body {
                    prev.body.clone_from(&session.body);
                }
                if prev.timestamp != session.timestamp {
                    prev.timestamp.clone_from(&session.timestamp);
                }
                prev.unread = session.unread;
                triggered
            } else {
                self.sessions.insert(
                    session.key.clone(),
                    TrackedSession {
                        sender: session.sender.clone(),
                        body: session.body.clone(),
                        timestamp: session.timestamp.clone(),
                        unread: session.unread,
                        last_seen: now,
                        active: false,
                    },
                );
                let recent_top = session.position <= 2
                    && (session.unread_count() > 0
                        || is_recent_timestamp(&session.timestamp, now_minutes));
                if recent_top {
                    let dup = self.recent_new.get(&session.key).is_some_and(|sig| {
                        sig.sender == session.sender
                            && sig.body == session.body
                            && sig.unread == session.unread_count()
                            && now.saturating_duration_since(sig.at) < DUPLICATE_COOLDOWN
                    });
                    if dup {
                        false
                    } else {
                        self.recent_new.insert(
                            session.key.clone(),
                            RecentSignature {
                                sender: session.sender.clone(),
                                body: session.body.clone(),
                                unread: session.unread_count(),
                                at: now,
                            },
                        );
                        true
                    }
                } else {
                    false
                }
            };

            // 群内本人发送同步到电脑时可能只有正文。基线照常推进，不能拿进程级闪烁当作该群的发言人。
            if session.kind == SessionKind::Group
                && session.sender.is_none()
                && session.unread_count() == 0
                && !session.mention
            {
                continue;
            }

            // 免打扰红点可能没有数字，仍走原来的用户设置。
            let preview_only = session.kind == SessionKind::Message
                && session.unread_count() == 0
                && !session.mention
                && !session.muted;
            let changed_at = if incoming {
                now
            } else if preview_only
                && session.is_selected
                && let Some((key, at)) = &pending
                && key == &session.key
            {
                *at
            } else {
                continue;
            };

            // 微信处于前台且当前正打开该无未读角标会话时，用户正在实时阅读或输入，不弹提醒。
            if is_wechat_foreground && session.is_selected && session.unread_count() == 0 {
                continue;
            }
            if looks_like_outgoing(&session.body) {
                continue;
            }

            if preview_only {
                if !is_wechat_foreground && (session.is_selected || flashed) {
                    preview = Some((session, changed_at));
                }
                continue;
            }
            self.notify(&mut batch, session, is_wechat_foreground);
        }

        // 任务栏闪烁不带会话 ID；同批已有明确来信时不能再用它确认另一条手机同步。
        if batch.added.is_empty()
            && batch.updated.is_empty()
            && let Some((session, at)) = preview
        {
            if flashed {
                self.notify(&mut batch, session, false);
            } else {
                self.pending_preview = Some((session.key.clone(), at));
            }
        }

        self.prune(now);
        batch
    }

    fn notify(&mut self, batch: &mut Batch, session: &ParsedSession, foreground: bool) {
        let tracked = self.sessions.get_mut(&session.key).unwrap();
        let item = MessageItem::from_session(session, foreground);
        if tracked.active {
            batch.updated.push(item);
        } else {
            batch.added.push(item);
            tracked.active = true;
        }
    }

    fn prune(&mut self, now: Instant) {
        self.sessions
            .retain(|_, v| now.saturating_duration_since(v.last_seen) <= MISSING_RETENTION);
        if self.sessions.len() <= MAX_RETAINED {
            return;
        }
        let mut order: Vec<(String, Instant)> = self
            .sessions
            .iter()
            .filter(|(_, v)| v.last_seen < now)
            .map(|(k, v)| (k.clone(), v.last_seen))
            .collect();
        order.sort_by_key(|(_, t)| *t);
        for (key, _) in order {
            if self.sessions.len() <= MAX_RETAINED {
                break;
            }
            self.sessions.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_session;

    fn row(raw: &str, pos: usize, auto_id: &str) -> ParsedSession {
        parse_session(raw, pos, Some(auto_id)).unwrap()
    }

    #[test]
    fn baseline_suppresses_initial_rows_then_tracks_added_updated_and_removed() {
        let mut detector = SessionDetector::new();
        let t0 = Instant::now();
        let now_min = Some(10 * 60 + 42);

        let init = vec![row("小林\n[1条]\n早安\n10:40", 0, "session_item_xiaolin")];
        assert!(detector.update(&init, t0, now_min, false, false).is_empty());
        assert!(
            detector
                .update(&[], t0 + Duration::from_millis(200), now_min, false, false)
                .is_empty()
        );
        assert!(
            detector
                .update(
                    &init,
                    t0 + Duration::from_millis(400),
                    now_min,
                    false,
                    false
                )
                .is_empty()
        );

        let second = vec![row(
            "小林\n[2条]\n去骑车吗\n10:41",
            0,
            "session_item_xiaolin",
        )];
        let b1 = detector.update(&second, t0 + Duration::from_secs(1), now_min, false, false);
        assert_eq!(b1.added.len(), 1);
        assert_eq!(b1.added[0].id, "xiaolin");
        assert_eq!(b1.added[0].unread, 2);

        let third = vec![row(
            "小林\n[3条]\n八点集合\n10:42",
            0,
            "session_item_xiaolin",
        )];
        let b2 = detector.update(&third, t0 + Duration::from_secs(2), now_min, false, false);
        assert!(b2.added.is_empty() && b2.removed.is_empty());
        assert_eq!(b2.updated.len(), 1);
        assert_eq!(b2.updated[0].unread, 3);

        let mut read = row("小林\n八点集合\n10:42", 0, "session_item_xiaolin");
        read.is_selected = true;
        let b3 = detector.update(&[read], t0 + Duration::from_secs(3), now_min, true, false);
        assert_eq!(b3.removed, ["xiaolin"]);

        for n in 1..=4 {
            let repeated = vec![row(
                &format!("小林\n[{n}条]\n1\n10:43"),
                0,
                "session_item_xiaolin",
            )];
            let b = detector.update(
                &repeated,
                t0 + Duration::from_secs(3 + n),
                now_min,
                false,
                false,
            );
            if n == 1 {
                assert_eq!(b.added.len(), 1);
            } else {
                assert_eq!(b.updated.len(), 1);
                assert_eq!(b.updated[0].unread, n as u32);
            }
        }
    }

    #[test]
    fn suppresses_foreground_selected_chat_and_outgoing_messages() {
        let mut detector = SessionDetector::new();
        let t0 = Instant::now();
        let base = vec![row("阿远\n你好\n10:00", 0, "session_item_ayuan")];
        detector.update(&base, t0, Some(600), true, false);

        let mut active_chat = row("阿远\n对方正在说话\n10:01", 0, "session_item_ayuan");
        active_chat.is_selected = true;
        assert!(
            detector
                .update(
                    &[active_chat],
                    t0 + Duration::from_secs(1),
                    Some(601),
                    true,
                    false
                )
                .is_empty()
        );

        let outgoing = row("阿远\n我: 好的收到\n10:02", 0, "session_item_ayuan");
        assert!(
            detector
                .update(
                    &[outgoing],
                    t0 + Duration::from_secs(2),
                    Some(602),
                    false,
                    true
                )
                .is_empty()
        );
    }

    #[test]
    fn phone_sync_does_not_alert_but_a_flash_confirms_an_open_chat_once() {
        let mut detector = SessionDetector::new();
        let start = Instant::now();
        let chat = |text: &str| {
            let mut s = row(&format!("小林\n{text}\n13:38"), 2, "session_item_小林");
            s.is_selected = true;
            s
        };
        let mut poll = |rows: &[ParsedSession], ms, flashed| {
            detector.update(
                rows,
                start + Duration::from_millis(ms),
                Some(818),
                false,
                flashed,
            )
        };
        assert!(poll(&[chat("原消息")], 0, false).is_empty());
        assert!(poll(&[chat("手机发出")], 100, false).is_empty());
        assert!(poll(&[chat("手机发出")], 800, false).is_empty());
        assert!(poll(&[chat("手机发出")], 1500, true).is_empty());

        // 两种顺序：先收到摘要再闪，或先闪再在补读中看到摘要。
        assert!(poll(&[chat("来信一")], 2000, false).is_empty());
        let first = poll(&[chat("来信一")], 2100, true);
        assert_eq!(first.added[0].body, "来信一");
        assert!(poll(&[chat("来信一")], 2200, true).is_empty());
        let next = poll(&[chat("来信二")], 2300, true);
        assert_eq!(next.updated[0].body, "来信二");
        assert!(poll(&[chat("手机回复")], 2400, false).is_empty());
        let other = row("小王\n[1条] 新消息\n13:38", 0, "session_item_小王");
        let arrived = poll(&[chat("手机回复"), other], 2500, true);
        assert_eq!(arrived.added[0].id, "小王");
        assert!(arrived.updated.is_empty());
    }

    #[test]
    fn group_sync_needs_a_sender_unread_or_mention() {
        let mut detector = SessionDetector::new();
        let start = Instant::now();
        let mut poll = |preview: &str, selected, flashed| {
            let mut chat = row(
                &format!("骑行群\n{preview}\n14:45"),
                2,
                "session_item_骑行群",
            );
            chat.is_selected = selected;
            detector.update(&[chat], start, Some(885), false, flashed)
        };
        assert!(poll("小林: 收到", true, false).is_empty());
        assert!(poll("收到", true, false).is_empty());
        assert!(poll("[图片]", false, true).is_empty());
        // 本人发言也要推进基线，否则同一成员随后重复上一条内容时会被去重。
        let member = poll("小林: 收到", true, false);
        assert_eq!(member.added[0].sender.as_deref(), Some("小林"));
        assert!(poll("我先出发了", true, false).is_empty());
        let mention = poll("[有人@我] 快来\n消息免打扰", false, false);
        assert!(mention.updated[0].mention && mention.updated[0].muted);
        assert_eq!(poll("[1条] [图片]", false, false).updated[0].unread, 1);
        assert_eq!(poll("到了", true, false).removed, ["骑行群"]);
    }

    #[test]
    fn batch_merging_coalesces_rapid_updates_and_removals() {
        let mut acc = Batch::default();
        let item1 = MessageItem {
            id: "a".into(),
            kind: SessionKind::Message,
            title: "甲".into(),
            sender: None,
            body: "1".into(),
            unread: 1,
            muted: false,
            mention: false,
            foreground: false,
            avatar: Some(Arc::from(&b"png"[..])),
        };
        let mut item2 = item1.clone();
        item2.body = "2".into();
        item2.unread = 2;
        item2.avatar = None;

        acc.merge(Batch {
            added: vec![item1],
            ..Default::default()
        });
        acc.merge(Batch {
            updated: vec![item2],
            ..Default::default()
        });
        assert_eq!(acc.added.len(), 1);
        assert_eq!(acc.added[0].body, "2");
        assert_eq!(acc.added[0].avatar.as_deref(), Some(&b"png"[..]));
        assert!(acc.updated.is_empty());

        acc.merge(Batch {
            removed: vec!["a".into()],
            ..Default::default()
        });
        assert!(acc.is_empty() || acc.removed == ["a"]);
        assert!(acc.added.is_empty() && acc.updated.is_empty());
    }
}
