use crate::message::{self, Message};
use imap::{Client, Error, Session, types::Flag};
use mail_parser::{DateTime, MONTH};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    sync::Arc,
};

#[derive(Clone)]
pub struct Account {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

impl Account {
    pub fn valid(&self) -> bool {
        let host = &self.host;
        host.len() <= 253
            && (host.parse::<std::net::IpAddr>().is_ok()
                || host.split('.').all(|label| {
                    (1..=63).contains(&label.len())
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }))
            && !self.user.trim().is_empty()
            && self.user.len() <= 320
            && !self.password.is_empty()
            && self.password.len() <= 2560
            && !self.user.contains(char::is_control)
            && !self.password.contains(char::is_control)
    }
}

pub struct Row {
    pub uid: u32,
    pub unread: bool,
    pub time: i64,
    pub message: Arc<Message>,
}

#[derive(Default)]
pub struct Inbox {
    pub validity: u32,
    pub high: u32,
    pub rows: Vec<Row>,
}

const GMAIL_CATEGORIES: &[&str] = &["primary", "social", "promotions", "updates", "forums"];
pub const MAX_CATEGORIES: usize = GMAIL_CATEGORIES.len();

pub struct CategoryFilter {
    capability: &'static str,
    search: String,
}

impl CategoryFilter {
    pub fn for_account(
        host: &str,
        provider: &str,
        ids: &[String],
    ) -> Result<Option<Self>, &'static str> {
        match (provider, host) {
            ("gmail", "imap.gmail.com") => Self::gmail(ids),
            _ => Err("invalid"),
        }
    }

    fn gmail(ids: &[String]) -> Result<Option<Self>, &'static str> {
        // 查询只拼接白名单中的分类。全选不限制范围，避免漏掉尚未归类的邮件。
        if ids.is_empty() || ids.len() > GMAIL_CATEGORIES.len() {
            return Err("invalid");
        }
        let mut terms: Vec<_> = GMAIL_CATEGORIES
            .iter()
            .filter(|id| ids.iter().any(|value| value == **id))
            .map(|id| format!("category:{id}"))
            .collect();
        if terms.len() != ids.len() {
            return Err("invalid");
        }
        if terms.len() == GMAIL_CATEGORIES.len() {
            return Ok(None);
        }
        let raw = if terms.len() == 1 {
            terms.remove(0)
        } else {
            format!("{{{}}}", terms.join(" "))
        };
        Ok(Some(Self {
            capability: "X-GM-EXT-1",
            search: format!(r#"X-GM-RAW "{raw}""#),
        }))
    }
}

#[derive(Clone, Copy)]
pub enum Request {
    Test,
    Refresh,
    MarkRead { validity: u32, uid: u32 },
}

// NO/BAD 按操作区分拒绝原因，不向 Lua 传递可能回显账号或授权码的服务端文本。
pub(crate) fn error(e: Error, denied: &'static str) -> &'static str {
    match e {
        Error::Io(_) | Error::ConnectionLost | Error::Bye(_) => "network",
        Error::No(_) | Error::Bad(_) => denied,
        _ => "protocol",
    }
}

pub fn login<T: Read + Write>(stream: T, account: Account) -> Result<Session<T>, &'static str> {
    let mut client = Client::new(stream);
    let greeting = client.read_greeting().map_err(|e| error(e, "protocol"))?;
    if !greeting
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case(b"* OK "))
    {
        return Err("protocol");
    }
    let mut session = client
        .login(account.user, account.password)
        .map_err(|(e, _)| error(e, "auth"))?;
    // 网易在登录后要求上报客户端 ID，否则打开收件箱可能被拒绝。
    if matches!(
        account.host.as_str(),
        "imap.163.com" | "imap.126.com" | "imap.yeah.net"
    ) {
        session
            .run_command_and_check_ok(
                r#"ID ("name" "NodeLane Island" "version" "0.1.6" "vendor" "NodeLane")"#,
            )
            .map_err(|e| error(e, "protocol"))?;
    }
    Ok(session)
}

// IMAP 标志不区分大小写，但 imap 库会把 \SEEN 等拼法解析为自定义标志。
fn has_seen(flags: &[Flag<'_>]) -> bool {
    flags.iter().any(|flag| {
        *flag == Flag::Seen || matches!(flag, Flag::Custom(s) if s.eq_ignore_ascii_case(r"\Seen"))
    })
}

fn newest(mut uids: Vec<u32>) -> Vec<u32> {
    uids.sort_unstable_by(|a, b| b.cmp(a));
    uids.truncate(12);
    uids
}

fn filtered_uids<T: Read + Write>(
    session: &mut Session<T>,
    filter: &CategoryFilter,
    since: &str,
) -> Result<Vec<u32>, &'static str> {
    // 先过滤再取窗口。两次搜索都必须带分类，拒绝查询时不能退回全收件箱。
    let mut search = |prefix: &str| {
        session
            .uid_search(format!("{prefix}{since} {}", filter.search))
            .map(|uids| uids.into_iter().collect::<Vec<_>>())
            .map_err(|e| error(e, "category"))
    };
    let recent = search("")?;
    let more = recent.len() > 12;
    let mut uids = newest(recent);
    if more {
        uids.extend(newest(search("UNSEEN ")?));
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.dedup();
    }
    Ok(uids)
}

pub fn sync<T: Read + Write>(
    session: &mut Session<T>,
    previous: &Inbox,
    request: Request,
    now: i64,
    filter: Option<&CategoryFilter>,
) -> Result<Inbox, &'static str> {
    // 每条新连接（含测试连接）只检查一次扩展。
    if previous.validity == 0
        && let Some(filter) = filter
        && !session
            .capabilities()
            .map_err(|e| error(e, "category"))?
            .has_str(filter.capability)
    {
        return Err("category");
    }
    let cutoff = now - 3 * 86400;
    // 只允许标记本会话刚展示过的未读邮件。测试、轮询和过期请求一律只读。
    let mark = match request {
        Request::MarkRead { validity, uid }
            if previous.validity == validity
                && previous
                    .rows
                    .iter()
                    .any(|r| r.uid == uid && r.unread && r.time >= cutoff) =>
        {
            Some(uid)
        }
        _ => None,
    };
    let mailbox = if mark.is_some() {
        session.select("INBOX").map_err(|e| error(e, "mark_read"))?
    } else {
        session.examine("INBOX").map_err(|e| error(e, "mailbox"))?
    };
    drop(session.take_all_unsolicited());
    let validity = mailbox.uid_validity.filter(|v| *v != 0).ok_or("protocol")?;
    let mut inbox = Inbox {
        validity,
        // UIDNEXT 属于整箱，未命中分类的来信也要推进提醒水位。
        high: mailbox.uid_next.unwrap_or(1).saturating_sub(1),
        rows: Vec::new(),
    };
    if matches!(request, Request::Test) || mailbox.exists == 0 {
        return Ok(inbox);
    }
    if filter.is_some() && inbox.high == 0 {
        // 缺少 UIDNEXT 时只取末封 UID，不能把分类结果中的最大值当成整箱水位。
        inbox.high = session
            .fetch(mailbox.exists.to_string(), "UID")
            .map_err(|e| error(e, "protocol"))?
            .iter()
            .find(|f| f.message == mailbox.exists)
            .and_then(|f| f.uid)
            .filter(|uid| *uid != 0)
            .ok_or("protocol")?;
    }
    // SINCE 忽略时分秒和时区，给西半球日期留出偏移；取正文前再精确截断。
    let date = DateTime::from_timestamp(cutoff - 12 * 3600);
    let month = MONTH[date.month as usize - 1];
    let since = format!("SINCE {}-{month}-{} UNDELETED", date.day, date.year);
    let filtered = filter
        .map(|f| filtered_uids(session, f, &since))
        .transpose()?;
    // SELECT 后再核对有效期，避免把重建收件箱中复用的 UID 写成已读。只追加 Seen，保留其他标志。
    let mark = mark.filter(|uid| {
        validity == previous.validity && filtered.as_ref().is_none_or(|uids| uids.contains(uid))
    });
    if let Some(uid) = mark {
        if mailbox.is_read_only
            || (!mailbox.permanent_flags.is_empty() && !has_seen(&mailbox.permanent_flags))
        {
            return Err("mark_read");
        }
        session
            .uid_store(uid.to_string(), r"+FLAGS.SILENT (\Seen)")
            .map_err(|e| error(e, "mark_read"))?;
    }
    let mut meta: BTreeMap<u32, (bool, i64)> = BTreeMap::new();
    let mut uids = if let Some(uids) = filtered {
        uids
    } else {
        // 普通 IMAP 只用序号定位末尾窗口，邮件身份由 UIDVALIDITY + UID 决定。
        let last = mailbox.exists;
        let first = last.saturating_sub(11).max(1);
        let flags = session
            .fetch(format!("{first}:{last}"), "(UID FLAGS INTERNALDATE)")
            .map_err(|e| error(e, "protocol"))?;
        for f in flags.iter() {
            let Some(uid) = f.uid.filter(|uid| *uid != 0) else {
                continue;
            };
            if !(first..=last).contains(&f.message) || f.flags().contains(&Flag::Deleted) {
                continue;
            }
            meta.insert(
                uid,
                (
                    !has_seen(f.flags()),
                    f.internal_date().map_or(0, |date| date.timestamp()),
                ),
            );
            if meta.len() > 12 {
                return Err("protocol");
            }
        }
        if first > 1 {
            let unseen = session
                .uid_search(format!("UNSEEN {since}"))
                .unwrap_or_default();
            newest(unseen.into_iter().collect())
        } else {
            Vec::new()
        }
    };
    uids.retain(|uid| *uid != 0 && !meta.contains_key(uid));
    let extra: Vec<_> = uids.iter().map(u32::to_string).collect();
    let fetched = session
        .uid_fetch(extra.join(","), "(UID FLAGS INTERNALDATE)")
        .map_err(|e| error(e, "protocol"))?;
    for f in fetched.iter() {
        let Some(uid) = f.uid else { continue };
        if !uids.contains(&uid) || f.flags().contains(&Flag::Deleted) {
            continue;
        }
        meta.insert(
            uid,
            (
                !has_seen(f.flags()),
                f.internal_date().map_or(0, |date| date.timestamp()),
            ),
        );
    }
    // 缺少 INTERNALDATE 时无法确认时效，也不取正文。相同有效期内只取新增的 UID。
    meta.retain(|_, (_, time)| *time >= cutoff);
    let cached = |uid| {
        previous
            .rows
            .iter()
            .find(|row| validity == previous.validity && row.uid == uid)
    };
    let missing: Vec<_> = meta
        .keys()
        .rev()
        .filter(|&&uid| cached(uid).is_none())
        .map(u32::to_string)
        .collect();
    // imap 对空 UID 集直接返回空结果。可写会话也只用 PEEK，避免误读其他邮件。
    let bodies = session
        .uid_fetch(missing.join(","), "(UID RFC822.SIZE BODY.PEEK[]<0.65536>)")
        .map_err(|e| error(e, "protocol"))?;
    for (uid, (unread, time)) in meta.into_iter().rev() {
        // 部分服务器会接受 STORE 却忽略标记，以随后查到的 FLAGS 为准。
        if mark == Some(uid) && unread {
            return Err("mark_read");
        }
        let message = if let Some(row) = cached(uid) {
            row.message.clone()
        } else {
            let data = bodies
                .iter()
                .filter(|item| item.uid == Some(uid))
                .find_map(|item| Some((item.body()?, item.size)));
            // FETCH 之间可能发生删除，不能把下一封邮件的正文错配给它。
            let Some((body, size)) = data else { continue };
            Arc::new(message::parse(
                &body[..body.len().min(65536)],
                body.len() > 65536 || size.is_some_and(|len| len as usize > body.len()),
            ))
        };
        inbox.rows.push(Row {
            uid,
            message,
            unread,
            time,
        });
    }
    Ok(inbox)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    const NOW: i64 = 1_796_955_825; // 2026-12-11 10:23:45 +0800

    struct Transcript<'a>(&'a [u8], &'a mut Vec<u8>);
    impl Read for Transcript<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
    impl Write for Transcript<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.1.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn account(host: &str) -> Account {
        Account {
            host: host.into(),
            port: 993,
            user: "demo@example.org".into(),
            password: "test".into(),
        }
    }

    #[test]
    fn imap_reuses_only_valid_uids_and_peeks_without_marking_read() {
        let mut out = Vec::new();
        let mut reply = String::from("* OK ready\r\na1 OK login\r\n* ID NIL\r\na2 OK id\r\n");
        let mut tag = 3;
        for (epoch, seen, body) in [(20, "", "001234"), (20, "\\Seen", ""), (21, "", "219876")] {
            reply.push_str(&format!(
                "* 1 EXISTS\r\n* OK [UIDVALIDITY {epoch}] valid\r\na{tag} OK [READ-ONLY] examined\r\n"
            ));
            tag += 1;
            reply.push_str(&format!(
                "* 1 FETCH (UID 19 FLAGS ({seen}) INTERNALDATE \"11-Dec-2026 10:23:45 +0800\")\r\na{tag} OK fetched\r\n"
            ));
            tag += 1;
            if !body.is_empty() {
                let mail = format!("Subject: OTP: {body}\r\n\r\ncontent");
                reply.push_str(&format!(
                    "* 1 FETCH (UID 19 RFC822.SIZE 99999 BODY[]<0> {{{}}}\r\n{mail})\r\na{tag} OK fetched\r\n",
                    mail.len()
                ));
                tag += 1;
            }
        }
        let stream = Transcript(reply.as_bytes(), &mut out);
        let mut session = login(stream, account("imap.163.com")).unwrap();
        let first = sync(&mut session, &Inbox::default(), Request::Refresh, NOW, None).unwrap();
        assert_eq!(first.rows[0].message.code.as_deref(), Some("001234"));
        assert!(first.rows[0].unread && first.rows[0].time > 0);
        let second = sync(&mut session, &first, Request::Refresh, NOW, None).unwrap();
        assert!(!second.rows[0].unread);
        assert!(Arc::ptr_eq(&first.rows[0].message, &second.rows[0].message));
        let third = sync(&mut session, &second, Request::Refresh, NOW, None).unwrap();
        assert_eq!(third.rows[0].message.code.as_deref(), Some("219876"));
        drop(session);
        let commands = String::from_utf8(out).unwrap();
        assert!(commands.contains("a2 ID ("));
        assert_eq!(commands.matches("EXAMINE \"INBOX\"").count(), 3);
        assert!(!commands.contains("SEARCH"));
        assert!(!commands.contains("STORE"));
        assert_eq!(
            commands
                .matches("UID FETCH 19 (UID RFC822.SIZE BODY.PEEK[]<0.65536>)")
                .count(),
            2
        );
    }

    #[test]
    fn only_downloads_the_last_72_hours_including_unseen_outside_the_tail() {
        let mut out = Vec::new();
        let mail20 = "Subject: newer\r\n\r\nbody20";
        let mail5 = "Subject: older\r\n\r\nbody5";
        let reply = format!(
            "* OK ready\r\na1 OK login\r\n\
            * 20 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\na2 OK [READ-ONLY] examined\r\n\
            * 18 FETCH (UID 18 FLAGS ())\r\n\
            * 19 FETCH (UID 19 FLAGS () INTERNALDATE \"11-Dec-2021 10:23:45 +0800\")\r\n\
            * 20 FETCH (UID 20 FLAGS () INTERNALDATE \"11-Dec-2026 10:23:45 +0800\")\r\na3 OK fetched\r\n\
            * SEARCH 4 5 20\r\na4 OK searched\r\n\
            * 4 FETCH (UID 4 FLAGS () INTERNALDATE \"08-Dec-2026 10:23:44 +0800\")\r\n\
            * 5 FETCH (UID 5 FLAGS () INTERNALDATE \"07-Dec-2026 18:23:45 -0800\")\r\na5 OK fetched\r\n\
            * 20 FETCH (UID 20 RFC822.SIZE {s20} BODY[]<0> {{{s20}}}\r\n{mail20})\r\n\
            * 1 FETCH (UID 5 RFC822.SIZE {s5} BODY[]<0> {{{s5}}}\r\n{mail5})\r\na6 OK fetched\r\n",
            s20 = mail20.len(),
            s5 = mail5.len(),
        );
        let mut session = login(
            Transcript(reply.as_bytes(), &mut out),
            account("imap.qq.com"),
        )
        .unwrap();
        let inbox = sync(&mut session, &Inbox::default(), Request::Refresh, NOW, None).unwrap();
        assert_eq!(
            inbox.rows.iter().map(|row| row.uid).collect::<Vec<_>>(),
            [20, 5]
        );
        assert!(inbox.rows.iter().all(|row| row.unread));
        assert_eq!(inbox.rows[0].message.subject, "newer");
        assert_eq!(inbox.rows[1].message.subject, "older");
        drop(session);
        let commands = String::from_utf8(out).unwrap();
        assert!(commands.contains("UID SEARCH UNSEEN SINCE 7-Dec-2026 UNDELETED"));
        assert!(commands.contains("UID FETCH 5,4 (UID FLAGS INTERNALDATE)"));
        assert!(commands.contains("UID FETCH 20,5 (UID RFC822.SIZE BODY.PEEK[]<0.65536>)"));
    }

    #[test]
    fn gmail_filters_both_windows_before_fetch_and_tracks_the_entire_inbox() {
        let filter = CategoryFilter::for_account(
            "imap.gmail.com",
            "gmail",
            &["primary".into(), "updates".into()],
        )
        .unwrap();
        let mail = "Subject: selected\r\n\r\nbody";
        let reply = format!(
            "* OK ready\r\na1 OK login\r\n\
             * CAPABILITY IMAP4rev1 X-GM-EXT-1\r\na2 OK capabilities\r\n\
             * 80 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 91] next\r\na3 OK examined\r\n\
             * SEARCH 1 2 3 4 5 6 7 8 9 10 11 12 13 14\r\na4 OK searched\r\n\
             * SEARCH 1 14\r\na5 OK searched\r\n\
             * 1 FETCH (UID 1 FLAGS () INTERNALDATE \"11-Dec-2026 10:23:45 +0800\")\r\n\
             * 14 FETCH (UID 14 FLAGS () INTERNALDATE \"08-Dec-2026 10:23:44 +0800\")\r\n\
             * 80 FETCH (UID 90 FLAGS () INTERNALDATE \"11-Dec-2026 10:23:45 +0800\")\r\na6 OK flags\r\n\
             * 1 FETCH (UID 1 RFC822.SIZE {n} BODY[]<0> {{{n}}}\r\n{mail})\r\na7 OK body\r\n\
             * 81 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\na8 OK selected\r\n\
             * 81 FETCH (UID 91)\r\na9 OK uid\r\n* SEARCH\r\na10 OK searched\r\n",
            n = mail.len(),
        );
        let mut out = Vec::new();
        let mut session = login(
            Transcript(reply.as_bytes(), &mut out),
            account("imap.gmail.com"),
        )
        .unwrap();
        let inbox = sync(
            &mut session,
            &Inbox::default(),
            Request::Refresh,
            NOW,
            filter.as_ref(),
        )
        .unwrap();
        assert_eq!(
            (inbox.high, inbox.rows.len(), inbox.rows[0].uid),
            (90, 1, 1)
        );
        // 刚预览过的邮件被移出所选分类后，不应继续写入已读。
        let mark = Request::MarkRead {
            validity: 7,
            uid: 1,
        };
        let next = sync(&mut session, &inbox, mark, NOW, filter.as_ref()).unwrap();
        assert!(next.rows.is_empty() && next.high == 91);
        drop(session);
        let commands = String::from_utf8(out).unwrap();
        let query = r#"SINCE 7-Dec-2026 UNDELETED X-GM-RAW "{category:primary category:updates}""#;
        assert!(commands.contains(&format!("a4 UID SEARCH {query}")));
        assert!(commands.contains(&format!("a5 UID SEARCH UNSEEN {query}")));
        assert!(
            commands.contains("UID FETCH 14,13,12,11,10,9,8,7,6,5,4,3,1 (UID FLAGS INTERNALDATE)")
        );
        assert!(commands.contains("UID FETCH 1 (UID RFC822.SIZE BODY.PEEK"));
        assert!(commands.contains("a9 FETCH 81 UID"));
        assert_eq!(commands.matches("FETCH").count(), 3);
        assert!(!commands.contains("STORE"));
    }

    #[test]
    fn gmail_never_falls_back_when_extension_or_search_is_denied() {
        let filter =
            CategoryFilter::for_account("imap.gmail.com", "gmail", &["primary".into()]).unwrap();
        for response in [
            "* CAPABILITY IMAP4rev1 IDLE\r\na2 OK capabilities\r\n",
            "* CAPABILITY IMAP4rev1 X-GM-EXT-1\r\na2 OK capabilities\r\n\
             * 2 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\n* OK [UIDNEXT 3] next\r\na3 OK examined\r\na4 NO private detail\r\n",
        ] {
            let reply = format!("* OK ready\r\na1 OK login\r\n{response}");
            let mut out = Vec::new();
            let mut session = login(
                Transcript(reply.as_bytes(), &mut out),
                account("imap.gmail.com"),
            )
            .unwrap();
            let result = sync(
                &mut session,
                &Inbox::default(),
                Request::Refresh,
                NOW,
                filter.as_ref(),
            );
            assert_eq!(result.err(), Some("category"));
            drop(session);
            assert!(!String::from_utf8(out).unwrap().contains("FETCH"));
        }
    }

    #[test]
    fn mark_read_checks_the_mailbox_epoch_and_confirms_seen() {
        let mut out = Vec::new();
        let mail = "Subject: hi\r\n\r\nbody";
        let reply = format!(
            "* OK ready\r\na1 OK login\r\n\
            * 1 EXISTS\r\n* OK [UIDVALIDITY 7] epoch\r\n* OK [PERMANENTFLAGS (\\seen \\Flagged)] flags\r\na2 OK [READ-WRITE] selected\r\n\
            a3 OK stored\r\n* 1 FETCH (UID 19 FLAGS (\\SEEN \\Flagged) INTERNALDATE \"11-Dec-2026 10:23:45 +0800\")\r\na4 OK fetched\r\n\
            * 1 EXISTS\r\n* OK [UIDVALIDITY 7] epoch\r\na5 OK [READ-ONLY] selected\r\n\
            * 1 EXISTS\r\n* OK [UIDVALIDITY 7] epoch\r\na6 OK [READ-WRITE] selected\r\n\
            a7 OK ignored\r\n* 1 FETCH (UID 19 FLAGS () INTERNALDATE \"11-Dec-2026 10:23:45 +0800\")\r\na8 OK fetched\r\n\
            * 1 EXISTS\r\n* OK [UIDVALIDITY 8] changed\r\na9 OK [READ-WRITE] selected\r\n\
            * 1 FETCH (UID 19 FLAGS () INTERNALDATE \"11-Dec-2026 10:23:45 +0800\")\r\na10 OK fetched\r\n\
            * 1 FETCH (UID 19 RFC822.SIZE {} BODY[]<0> {{{}}}\r\n{mail})\r\na11 OK fetched\r\n\
            * 1 EXISTS\r\n* OK [UIDVALIDITY 7] epoch\r\na12 OK [READ-ONLY] examined\r\n\
            * 1 FETCH (UID 19 FLAGS () INTERNALDATE \"11-Dec-2026 10:23:45 +0800\")\r\na13 OK fetched\r\n",
            mail.len(),
            mail.len()
        );
        let mut session = login(
            Transcript(reply.as_bytes(), &mut out),
            account("imap.qq.com"),
        )
        .unwrap();
        let previous = Inbox {
            validity: 7,
            high: 19,
            rows: vec![Row {
                uid: 19,
                unread: true,
                time: NOW,
                message: Arc::default(),
            }],
        };
        let request = Request::MarkRead {
            validity: 7,
            uid: 19,
        };
        let mut mark = || sync(&mut session, &previous, request, NOW, None);
        assert!(!mark().unwrap().rows[0].unread);
        for reason in ["只读邮箱", "写入后仍未读"] {
            assert_eq!(mark().err(), Some("mark_read"), "{reason}");
        }
        assert_eq!(mark().unwrap().validity, 8);
        let expired = sync(&mut session, &previous, request, NOW + 72 * 3600 + 1, None).unwrap();
        assert!(expired.rows.is_empty());
        drop(session);
        let commands = String::from_utf8(out).unwrap();
        assert_eq!(commands.matches("UID STORE").count(), 2);
        for tag in ["a3", "a7"] {
            assert!(commands.contains(&format!(r"{tag} UID STORE 19 +FLAGS.SILENT (\Seen)")));
        }
        assert!(commands.contains("a12 EXAMINE \"INBOX\""));
        assert_eq!(commands.matches("BODY.PEEK").count(), 1);
    }

    #[test]
    fn test_connection_redacts_denials_and_never_fetches_mail() {
        let mut out = Vec::new();
        let qq = || account("imap.qq.com");
        let denied = Transcript(b"* OK ready\r\na1 NO private detail\r\n", &mut out);
        assert_eq!(login(denied, qq()).err(), Some("auth"));
        let reply = b"* OK ready\r\na1 OK login\r\na2 NO private detail\r\n* 9 EXISTS\r\n* OK [UIDVALIDITY 7] valid\r\na3 OK examined\r\n";
        let mut session = login(Transcript(reply, &mut out), qq()).unwrap();
        assert_eq!(
            sync(&mut session, &Inbox::default(), Request::Test, NOW, None).err(),
            Some("mailbox")
        );
        let inbox = sync(&mut session, &Inbox::default(), Request::Test, NOW, None).unwrap();
        assert!(inbox.validity == 7 && inbox.rows.is_empty());
        drop(session);
        assert!(!String::from_utf8(out).unwrap().contains("FETCH"));
    }
}
