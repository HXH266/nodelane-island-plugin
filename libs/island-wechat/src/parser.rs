//! 微信 4.x 会话项无障碍文本与标识解析。
//! 会话字段拆分、类型识别与自发消息过滤移植自 wechat-message-notifier v3.1（MIT，Copyright (c) 2026 ZDDIAO-MAX）。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    Message,
    Group,
    Service,
    Official,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Group => "group",
            Self::Service => "service",
            Self::Official => "official",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSession {
    pub key: String,
    pub title: String,
    pub sender: Option<String>,
    pub body: String,
    pub timestamp: String,
    pub unread: Option<u32>,
    pub position: usize,
    pub is_selected: bool,
    pub muted: bool,
    pub mention: bool,
    pub kind: SessionKind,
}

impl ParsedSession {
    pub fn unread_count(&self) -> u32 {
        self.unread.unwrap_or(0)
    }
}

const SESSION_PREFIX: &str = "session_item_";
const SERVICE_LABEL: &str = "服务号";
const SERVICE_NOTIFY_LABEL: &str = "服务通知";
const OFFICIAL_LABEL: &str = "公众号";
const SUBSCRIPTION_LABEL: &str = "订阅号";
const SUBSCRIPTION_BOX: &str = "订阅号消息";
const GROUP_LABEL: &str = "群聊";
const DEFAULT_BODY: &str = "收到一条新消息";

pub(crate) fn is_non_chat(name: &str) -> bool {
    matches!(
        name,
        "折叠的聊天"
            | "折叠的群聊"
            | "折叠置顶聊天"
            | "群助手"
            | "群聊助手"
            | "群消息助手"
            | "朋友圈"
            | "朋友圈消息"
    ) || name.eq_ignore_ascii_case("Folded Chats")
        || name.eq_ignore_ascii_case("Moments")
}

pub fn parse_session<'a>(
    raw_name: &'a str,
    position: usize,
    automation_id: Option<&str>,
) -> Option<ParsedSession> {
    let lines: Vec<&'a str> = raw_name
        .split('\n')
        .map(|line| line.trim_matches(|c: char| c == '\r' || c.is_whitespace()))
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() < 2 {
        return None;
    }

    let title = lines[0];
    let key = resolve_key(title, automation_id)?;
    let personal = is_personal_id(&key);

    let mut unread: Option<u32> = None;
    let mut muted = false;
    let mut mention = false;
    let mut has_service_label = !personal && is_service_title(title);
    let mut has_official_label = !personal && is_official_title(title);
    let mut has_group_label = false;
    let mut timestamp = "";
    let mut timestamp_idx = lines.len();

    for (idx, &line) in lines.iter().enumerate().skip(1) {
        if let Some(count) = parse_unread_line(line) {
            unread = Some(count);
        }
        if matches!(line, "消息免打扰" | "免打扰" | "静音") {
            muted = true;
        }
        if matches!(line, "有人@我" | "@我" | "[有人@我]") {
            mention = true;
        }
        if matches!(line, SERVICE_LABEL | SERVICE_NOTIFY_LABEL) {
            has_service_label = true;
        }
        if matches!(line, OFFICIAL_LABEL | SUBSCRIPTION_LABEL | SUBSCRIPTION_BOX) {
            has_official_label = true;
        }
        if line == GROUP_LABEL {
            has_group_label = true;
        }
        if timestamp_idx == lines.len() && is_timestamp(line) {
            timestamp = line;
            timestamp_idx = idx;
        }
    }

    let is_service_aggregate = !personal
        && (matches!(title, SERVICE_LABEL | SERVICE_NOTIFY_LABEL)
            || matches!(
                lines.get(1).copied(),
                Some(SERVICE_LABEL | SERVICE_NOTIFY_LABEL)
            ));
    let valid_preview = |line: &str| {
        !is_presentation_only(line)
            && !(is_service_aggregate && matches!(line, SERVICE_LABEL | SERVICE_NOTIFY_LABEL))
            && !is_timestamp(line)
    };
    let collect = |slice: &[&'a str]| {
        let mut parts: Vec<&str> = slice
            .iter()
            .copied()
            .filter(|line| valid_preview(line))
            .collect();
        // 服务号与服务通知聚合行按最新在前排列多条摘要，必须取首条；普通消息可能跨多行，直接拼接完整内容。
        if is_service_aggregate {
            parts.truncate(1);
        }
        parts.join(" ")
    };
    let raw_preview = {
        let head = collect(&lines[1..timestamp_idx]);
        if head.is_empty() {
            collect(lines.get(timestamp_idx + 1..).unwrap_or(&[]))
        } else {
            head
        }
    };

    let (cleaned, inline_unread, inline_mention) = clean_preview(&raw_preview);
    if unread.is_none() {
        unread = inline_unread;
    }
    if inline_mention {
        mention = true;
    }

    let kind = if has_service_label || is_service_id(&key) {
        SessionKind::Service
    } else if has_official_label || is_official_id(&key) {
        SessionKind::Official
    } else if has_group_label
        || is_group_id(&key)
        || (!personal && (mention || title.contains('群')))
    {
        SessionKind::Group
    } else {
        SessionKind::Message
    };

    let (sender, body) = split_sender_and_body(cleaned, kind, is_service_aggregate);
    let body = if body.is_empty() {
        DEFAULT_BODY.to_owned()
    } else {
        body.to_owned()
    };

    Some(ParsedSession {
        key,
        title: title.to_owned(),
        sender: sender.map(str::to_owned),
        body,
        timestamp: timestamp.to_owned(),
        unread,
        position,
        is_selected: false,
        muted,
        mention,
        kind,
    })
}

pub fn session_key_from_element(raw_name: &str, automation_id: Option<&str>) -> Option<String> {
    let first = raw_name
        .split('\n')
        .map(|s| s.trim_matches(|c: char| c == '\r' || c.is_whitespace()))
        .find(|s| !s.is_empty())?;
    resolve_key(first, automation_id)
}

fn resolve_key(title: &str, automation_id: Option<&str>) -> Option<String> {
    let key = automation_id
        .and_then(|id| id.trim().strip_prefix(SESSION_PREFIX))
        .filter(|id| !id.is_empty())
        .unwrap_or(title);
    // 采样和点击直达都跳过非聊天入口，但保留有明确联系人或群 ID 的同名会话。
    if is_non_chat(key) || (is_non_chat(title) && !is_personal_id(key) && !is_group_id(key)) {
        return None;
    }
    Some(key.to_owned())
}

fn strip_session_prefix(value: &str) -> &str {
    let trimmed = value.trim();
    trimmed.strip_prefix(SESSION_PREFIX).unwrap_or(trimmed)
}

fn is_personal_id(value: &str) -> bool {
    let id = strip_session_prefix(value);
    id.get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case("wxid_"))
        || id
            .get(id.len().saturating_sub(7)..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("@openim"))
}

fn is_service_title(title: &str) -> bool {
    matches!(
        title,
        SERVICE_LABEL
            | SERVICE_NOTIFY_LABEL
            | "服务号通知"
            | "小程序客服消息"
            | "微信支付"
            | "微信团队"
            | "公众平台安全助手"
            | "QQ邮箱提醒"
    )
}

fn is_official_title(title: &str) -> bool {
    matches!(
        title,
        OFFICIAL_LABEL
            | SUBSCRIPTION_LABEL
            | SUBSCRIPTION_BOX
            | "腾讯新闻"
            | "微信运动"
            | "微信游戏"
    )
}

fn is_service_id(id: &str) -> bool {
    const SERVICE_IDS: &[&str] = &[
        "notifymessage",
        "brandsessionholder",
        "brandservicesessionholder",
        "service_notification",
        "service_box",
        "appbrandcustomerservicemsg",
        "appbrand_notify_message",
        "weixinpay",
        "gh_3dfda90e39d6",
        "weixin",
        "mphelper",
        "qqmail",
    ];
    SERVICE_IDS.iter().any(|cand| id.eq_ignore_ascii_case(cand))
}

fn is_official_id(id: &str) -> bool {
    const OFFICIAL_IDS: &[&str] = &[
        "officialaccounts",
        "brand_timeline",
        "subscription_messages",
        "newsapp",
        "werun-wechat",
        "wechat_game",
    ];
    id.get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("gh_"))
        || OFFICIAL_IDS
            .iter()
            .any(|cand| id.eq_ignore_ascii_case(cand))
}

fn is_group_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    [b"@chatroom".as_slice(), b"@im.chatroom".as_slice()]
        .into_iter()
        .any(|needle| {
            bytes
                .windows(needle.len())
                .any(|win| win.eq_ignore_ascii_case(needle))
        })
}

fn parse_unread_line(line: &str) -> Option<u32> {
    let trimmed = line.trim();
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let inner = inner.trim();
        let digits = strip_unread_unit(inner).unwrap_or(inner).trim();
        return parse_counter_digits(digits);
    }
    parse_counter_digits(strip_unread_unit(trimmed)?.trim())
}

fn strip_unread_unit(s: &str) -> Option<&str> {
    s.strip_suffix("条未读消息")
        .or_else(|| s.strip_suffix("条未读"))
        .or_else(|| s.strip_suffix("条新消息"))
        .or_else(|| s.strip_suffix('条'))
}

fn parse_counter_digits(raw: &str) -> Option<u32> {
    let raw = raw.strip_suffix('+').unwrap_or(raw).trim();
    (!raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()))
        .then(|| raw.parse().ok())
        .flatten()
}

fn clean_preview(mut text: &str) -> (&str, Option<u32>, bool) {
    text = text.trim();
    let mut inline_unread = None;
    let mut mention = false;
    loop {
        if let Some((count, rest)) = strip_leading_unread_bracket(text) {
            if inline_unread.is_none() {
                inline_unread = Some(count);
            }
            text = rest.trim_start();
            continue;
        }
        if let Some(rest) = text
            .strip_prefix("[有人@我]")
            .or_else(|| text.strip_prefix("[有人@你]"))
        {
            mention = true;
            text = rest.trim_start();
            continue;
        }
        break;
    }
    (text, inline_unread, mention)
}

fn strip_leading_unread_bracket(text: &str) -> Option<(u32, &str)> {
    let after_open = text.strip_prefix('[')?;
    let close = after_open.find(']')?;
    let digits = strip_unread_unit(after_open[..close].trim())?.trim();
    Some((parse_counter_digits(digits)?, &after_open[close + 1..]))
}

fn split_sender_and_body(
    preview: &str,
    kind: SessionKind,
    is_service_aggregate: bool,
) -> (Option<&str>, &str) {
    if kind != SessionKind::Group && !is_service_aggregate && kind != SessionKind::Official {
        return (None, preview);
    }
    if looks_like_outgoing(preview) {
        return (None, preview);
    }
    let Some((pos, sep_len)) = preview
        .char_indices()
        .take_while(|&(_, ch)| ch != '\n')
        .find(|&(_, ch)| ch == ':' || ch == '：')
        .map(|(idx, ch)| (idx, ch.len_utf8()))
    else {
        return (None, preview);
    };
    let sender = preview[..pos].trim();
    let body = preview[pos + sep_len..].trim();
    if sender.is_empty()
        || body.is_empty()
        || sender.chars().count() > 24
        || sender.eq_ignore_ascii_case("http")
        || sender.eq_ignore_ascii_case("https")
    {
        return (None, preview);
    }
    (Some(sender), body)
}

fn is_presentation_only(line: &str) -> bool {
    matches!(
        line,
        "已置顶"
            | "置顶聊天"
            | "消息免打扰"
            | "免打扰"
            | "静音"
            | "折叠的聊天"
            | "有新消息"
            | "以下为新消息"
            | "有人@我"
            | "@我"
            | "[有人@我]"
    ) || parse_unread_line(line).is_some()
}

pub fn is_timestamp(value: &str) -> bool {
    let value = value.trim();
    if matches!(value, "刚刚" | "昨天" | "前天") {
        return true;
    }
    if let Some(rest) = value.strip_prefix("昨天").map(str::trim)
        && parse_clock_minutes(rest).is_some()
    {
        return true;
    }
    if let Some(day) = value
        .strip_prefix("星期")
        .or_else(|| value.strip_prefix('周'))
    {
        return matches!(day, "一" | "二" | "三" | "四" | "五" | "六" | "日" | "天");
    }
    parse_clock_minutes(value).is_some() || is_slash_date(value)
}

pub fn parse_clock_minutes(value: &str) -> Option<u16> {
    let (h, m) = value.trim().split_once(':')?;
    if !(1..=2).contains(&h.len())
        || m.len() != 2
        || !h.bytes().all(|b| b.is_ascii_digit())
        || !m.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hour: u16 = h.parse().ok()?;
    let minute: u16 = m.parse().ok()?;
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

fn is_slash_date(value: &str) -> bool {
    let mut parts = value.split('/');
    let (Some(first), Some(second)) = (parts.next(), parts.next()) else {
        return false;
    };
    let valid = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
    };
    match parts.next() {
        None => valid(first, 2) && valid(second, 2),
        Some(third) => {
            parts.next().is_none() && valid(first, 4) && valid(second, 2) && valid(third, 2)
        }
    }
}

pub fn time_advanced(old_time: &str, new_time: &str) -> bool {
    matches!(
        (parse_clock_minutes(old_time), parse_clock_minutes(new_time)),
        (Some(old_m), Some(new_m)) if new_m > old_m
    )
}

pub fn is_recent_timestamp(value: &str, now_minutes: Option<u16>) -> bool {
    value.trim() == "刚刚"
        || matches!(
            (parse_clock_minutes(value), now_minutes),
            (Some(ts), Some(now)) if ts.abs_diff(now) <= 3
        )
}

pub fn looks_like_outgoing(preview: &str) -> bool {
    // UIA 摘要的发送人两侧可能带零宽空格；只匹配完整的自称，不按正文首字判断。
    let space = |c: char| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}');
    let value = preview.trim_start_matches(space);
    if let Some((actor, _)) = value.split_once([':', '：']) {
        let actor = actor.trim_end_matches(space);
        if actor == "我" || actor.eq_ignore_ascii_case("you") || actor.eq_ignore_ascii_case("me") {
            return true;
        }
    }
    let Some(after_me) = value.strip_prefix('我') else {
        return false;
    };
    let rest = after_me.trim_start_matches(space);
    const FIXED_SUMMARIES: &[&str] = &[
        "[图片]",
        "[文件]",
        "[语音]",
        "[视频]",
        "[动画表情]",
        "[表情]",
        "[位置]",
        "[链接]",
        "[音乐]",
        "[小程序]",
        "[视频号]",
        "[名片]",
        "[聊天记录]",
        "发起了语音通话",
        "发起了视频通话",
    ];
    // 没有分隔空格时只认完整附件摘要，避免误拦“我[图片]发错了”等正文。
    FIXED_SUMMARIES
        .iter()
        .any(|item| rest == *item || (rest != after_me && rest.starts_with(item)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_direct_group_service_and_official_sessions() {
        let group = parse_session(
            "周末骑行\n已置顶\n[4条] [有人@我] 阿远: 明早八点集合\n10:41\n消息免打扰",
            1,
            Some("session_item_9988@chatroom"),
        )
        .unwrap();
        assert_eq!(
            (
                group.key.as_str(),
                group.kind,
                group.sender.as_deref(),
                group.body.as_str(),
                group.unread
            ),
            (
                "9988@chatroom",
                SessionKind::Group,
                Some("阿远"),
                "明早八点集合",
                Some(4)
            )
        );
        assert!(group.muted && group.mention);

        let numeric = parse_session(
            "文件传输助手\n1\n23:19\n",
            3,
            Some("session_item_文件传输助手"),
        )
        .unwrap();
        assert_eq!((numeric.unread, numeric.body.as_str()), (None, "1"));

        let multiline = parse_session(
            "小林\n第一行消息\n第二行消息\n10:42",
            2,
            Some("session_item_wxid_xiaolin"),
        )
        .unwrap();
        assert_eq!(multiline.body, "第一行消息 第二行消息");

        let cases = [
            (
                "小林\n[2条]\n明天一起去骑车吗？\n10:42",
                "session_item_wxid_xiaolin",
                SessionKind::Message,
                None,
                "明天一起去骑车吗？",
            ),
            (
                "服务号\n服务号\n顺丰速运: 您的快件已签收\n招商银行: 账单提醒\n10:38",
                "session_item_service_box",
                SessionKind::Service,
                Some("顺丰速运"),
                "您的快件已签收",
            ),
            (
                "服务通知\n[1条]\n顺丰速运：快件已派送\n10:36",
                "session_item_notifymessage",
                SessionKind::Service,
                Some("顺丰速运"),
                "快件已派送",
            ),
            (
                "微信支付\n收款到账通知\n10:35",
                "session_item_gh_3dfda90e39d6",
                SessionKind::Service,
                None,
                "收款到账通知",
            ),
            (
                "技术周刊\n第 42 期已发布\n星期五",
                "session_item_gh_abcdef123",
                SessionKind::Official,
                None,
                "第 42 期已发布",
            ),
            (
                "腾讯新闻\n早间要闻速览\n09:00",
                "session_item_newsapp",
                SessionKind::Official,
                None,
                "早间要闻速览",
            ),
            (
                "项目协同\n小王: 下午两点评审\n10:30",
                "session_item_8899@im.chatroom",
                SessionKind::Group,
                Some("小王"),
                "下午两点评审",
            ),
            (
                "张群\n晚上一起吃饭\n10:20",
                "session_item_wxid_zhangqun",
                SessionKind::Message,
                None,
                "晚上一起吃饭",
            ),
            (
                "腾讯新闻\n这是外部联系人昵称\n10:15",
                "session_item_alice@openim",
                SessionKind::Message,
                None,
                "这是外部联系人昵称",
            ),
        ];
        for (idx, (raw, auto_id, kind, sender, body)) in cases.into_iter().enumerate() {
            let parsed = parse_session(raw, idx, Some(auto_id)).unwrap();
            assert_eq!(
                (parsed.kind, parsed.sender.as_deref(), parsed.body.as_str()),
                (kind, sender, body),
                "{auto_id}"
            );
        }
    }

    #[test]
    fn non_chat_rows_are_neither_notifications_nor_activation_targets() {
        for (raw, id) in [
            ("折叠的聊天\n某群: 消息\n10:00", None),
            ("群助手\n[3条] 邀请入群\n10:01", Some("session_item_群助手")),
            ("群聊\n[2条] 旧消息\n10:02", Some("session_item_折叠的群聊")),
            ("Folded Chats\n[1条] Hi\n10:03", None),
            ("朋友圈\n[1条] 新动态\n10:04", Some("session_item_朋友圈")),
            ("朋友圈消息\n[2条] 赞\n10:05", None),
            ("Moments\n[1条] Hi\n10:06", None),
        ] {
            assert!(parse_session(raw, 0, id).is_none());
            assert!(session_key_from_element(raw, id).is_none());
        }
        let chat = parse_session(
            "群助手\n阿远: 在吗\n10:04",
            0,
            Some("session_item_1@chatroom"),
        );
        assert_eq!(chat.unwrap().sender.as_deref(), Some("阿远"));
        let contact = parse_session(
            "朋友圈\n看朋友圈了吗\n10:07",
            0,
            Some("session_item_wxid_demo"),
        );
        assert_eq!(contact.unwrap().key, "wxid_demo");
    }

    #[test]
    fn outgoing_filter_avoids_false_positives_on_normal_chinese_sentences() {
        assert!(looks_like_outgoing("我: 马上到"));
        assert!(looks_like_outgoing("我：收到"));
        assert!(looks_like_outgoing("You: on my way"));
        assert!(looks_like_outgoing("Me：收到"));
        assert!(looks_like_outgoing("\u{feff}我\u{200b}：收到"));
        assert!(looks_like_outgoing("我 [图片]"));
        assert!(looks_like_outgoing("我[图片]"));
        assert!(looks_like_outgoing("我 [聊天记录]"));
        assert!(looks_like_outgoing("我 发起了语音通话"));
        assert!(!looks_like_outgoing("我[图片]发错了"));
        assert!(!looks_like_outgoing("Mei: 收到"));
        assert!(!looks_like_outgoing("我爱骑车"));
        assert!(!looks_like_outgoing("你好：明天见"));
        assert!(!looks_like_outgoing("我们明天出发"));
    }

    #[test]
    fn timestamps_and_unread_variants_parse_cleanly() {
        assert_eq!(parse_unread_line("[99+条]"), Some(99));
        assert_eq!(parse_unread_line("[ 3 条 ]"), Some(3));
        assert_eq!(parse_unread_line("5条未读消息"), Some(5));
        assert!(is_timestamp("09:05") && is_timestamp("刚刚") && is_timestamp("昨天 21:30"));
        assert!(is_timestamp("12/18") && is_timestamp("2026/12/18") && is_timestamp("周日"));
        assert!(time_advanced("10:41", "10:42") && !time_advanced("昨天", "10:42"));
        assert!(is_recent_timestamp("10:40", Some(10 * 60 + 42)));
        assert!(!is_recent_timestamp("10:30", Some(10 * 60 + 42)));
    }
}
