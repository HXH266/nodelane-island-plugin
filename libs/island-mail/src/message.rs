use mail_parser::MessageParser;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Default)]
pub struct Message {
    pub sender: String,
    pub address: String,
    pub reply_to: String,
    pub recipient: String,
    pub subject: String,
    pub body: String,
    pub code: Option<String>,
    pub message_id: String,
    pub references: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
}

// 只认紧邻验证提示的短码，不能把订单号、日期或链接中的数字当作验证码。
const CUE: &str = r"(?ix:
    验证码|驗證碼|校验码|动态码|安全码|登录码|确认码|认证码|一次性(?:密码|口令)
    |\b(?:(?:verification|security|confirmation|auth(?:entication)?|sign[\s-]?in|log[\s-]?in
       |one[\s-]?time|access|otp)\s+(?:pass(?:word|code)|code)|passcode|otp|your\s+code)\b
)";
const CODE: &str = r"([Gg]-[0-9]{6}|[0-9]{3}[ -][0-9]{3}|[0-9](?: [0-9]){5}|[a-zA-Z0-9]{4,8})";
const EDGE: &str = r"(?:^|[^a-zA-Z0-9_/@=.-])";
const END: &str = r"(?:$|[^a-zA-Z0-9_/@-])";

fn verification(text: &str) -> Option<String> {
    static AFTER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i:{CUE}|\bcode is\b)(?:为|是|如下|(?i:is\b)|\s|[:：,，、【\[（(「“#-])*{CODE}{END}"
        ))
        .unwrap()
    });
    static BEFORE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"{EDGE}{CODE}[\s】\]）)」”]*(?i:(?:(?:is (?:your |the )?|[为是](?:[您你]的)?\s*)(?:[a-z0-9.-]+ ){{0,3}}{CUE}|to verify\b))"
        )).unwrap()
    });
    for re in [&*AFTER, &*BEFORE] {
        for found in re.captures_iter(text) {
            let raw = &found[1];
            if !raw.bytes().any(|b| b.is_ascii_digit()) {
                continue;
            }
            // Google 的 G- 是提示前缀；分组空格或连字符不是输入内容。
            let code = raw
                .strip_prefix("G-")
                .or_else(|| raw.strip_prefix("g-"))
                .unwrap_or(raw);
            return Some(code.replace([' ', '-'], ""));
        }
    }
    None
}

fn line(value: Option<&str>) -> String {
    value
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(256)
        .collect()
}

fn addresses(list: Option<mail_parser::AddressList<'_>>) -> Vec<String> {
    list.map(|list| {
        list.mailboxes()
            .filter_map(|mailbox| {
                let address = line(mailbox.address());
                (!address.is_empty()).then_some(address)
            })
            .take(20)
            .collect()
    })
    .unwrap_or_default()
}

fn message_id(raw: Option<&str>) -> String {
    let raw = raw.unwrap_or_default().trim();
    if raw.is_empty()
        || raw.len() > 900
        || !raw
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b'"' | b'\\'))
    {
        return String::new();
    }
    format!("<{raw}>")
}

fn references(raw: Option<mail_parser::TextList<'_>>) -> String {
    let joined = raw
        .map(|list| {
            list.iter()
                .filter_map(|id| {
                    let id = message_id(Some(id));
                    (!id.is_empty()).then_some(id)
                })
                .take(20)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    if joined.len() <= 2048 {
        joined
    } else {
        String::new()
    }
}

pub fn parse(raw: &[u8], mut partial: bool) -> Message {
    let mut result = Message::default();
    if let Some(mail) = MessageParser::new().parse(raw) {
        result.subject = line(mail.subject());
        result.message_id = message_id(mail.message_id());
        result.references = references(mail.references());
        if let Some(from) = mail.from().and_then(|list| list.first()) {
            result.sender = line(from.name());
            result.address = line(from.address());
        }
        if let Some(reply_to) = mail.reply_to().and_then(|list| list.first()) {
            result.reply_to = line(reply_to.address());
        }
        result.to = addresses(mail.to());
        result.cc = addresses(mail.cc());
        // 单个 To 能显示收信别名；群发、密送或缺失时由界面显示实际收信账号。
        if let Some(to) = mail.to() {
            let mut addresses = to.mailboxes();
            if let (Some(first), None) = (addresses.next(), addresses.next()) {
                result.recipient = line(first.address());
            }
        }
        // MIME 解码时优先纯文本，只有 HTML 时转文字；不渲染网页、不请求外链。
        let text = mail.text_bodies().collect::<Vec<_>>().join("\n");
        let mut chars = text
            .trim()
            .chars()
            .filter(|c| *c == '\n' || !c.is_control());
        result.body = chars.by_ref().take(8192).collect();
        partial |= chars.next().is_some();
        result.code = verification(&result.subject).or_else(|| verification(&result.body));
        if result.code.is_none() {
            // 部分模板把验证提示放在主题，正文只单列一行数字。
            static HINT: LazyLock<Regex> = LazyLock::new(|| Regex::new(CUE).unwrap());
            if HINT.is_match(&result.subject) {
                result.code = result
                    .body
                    .lines()
                    .map(str::trim)
                    .find(|s| (4..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
                    .map(str::to_owned);
            }
        }
    }
    if result.sender.is_empty() {
        result.sender = if result.address.is_empty() {
            "未知发件人".into()
        } else {
            result.address.clone()
        };
    }
    if result.subject.is_empty() {
        result.subject = "（无主题）".into();
    }
    if result.body.is_empty() {
        result.body = "没有可预览的正文".into();
    }
    if partial {
        result.body.push_str("\n\n… 仅显示部分内容");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_contextual_codes_and_preserves_leading_zeroes() {
        for (text, code) in [
            (
                "订单 443311，您的验证码为【001234】，5 分钟内有效",
                "001234",
            ),
            ("Login code: a9BcD2", "a9BcD2"),
            ("G-109235 is your Google verification code.", "109235"),
            ("G-000963 是您的 Google 验证码。", "000963"),
            ("【009963】是你的验证码。", "009963"),
            ("Use 123456 to verify your identity.", "123456"),
            ("Your code: 1 2 3 4 5 6", "123456"),
            ("Your one-time password is 012 345.", "012345"),
            ("OTP: 6812", "6812"),
        ] {
            assert_eq!(verification(text).as_deref(), Some(code), "{text}");
        }
        for text in [
            "订单号 123456，金额 456.23 元",
            "验证码已发送到 13456789012",
            "验证码：2026-12-16",
            "https://example.com/?otp=654321",
            "Code review 12345",
            "验证码: 123456789",
            "Your verification code expires in 10 minutes",
            "邮政编码：100000",
        ] {
            assert_eq!(verification(text), None, "{text}");
        }
    }

    #[test]
    fn decodes_headers_and_bodies_without_guessing_recipients_or_reading_attachments() {
        let mail = parse(b"From: =?UTF-8?B?5bCP5p6X?= <sender@example.org>\r\nTo: Example <alias@example.org>\r\nSubject: =?UTF-8?B?6aqM6K+B56CB?=\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n<p>OTP: <b>65=34=33=32=31</b></p>\r\n--x\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=a.txt\r\n\r\nOTP: 987654\r\n--x--\r\n", false);
        assert_eq!(mail.sender, "小林");
        assert_eq!(mail.address, "sender@example.org");
        assert_eq!(mail.recipient, "alias@example.org");
        assert_eq!(mail.subject, "验证码");
        assert_eq!(mail.code.as_deref(), Some("654321"));
        assert!(!mail.body.contains(['<', '>']) && !mail.body.contains("987654"));
        let mail = parse(
            b"To: a@example.org, b@example.org\r\nSubject: Your verification code\r\nContent-Transfer-Encoding: base64\r\n\r\nMDAxMjM0",
            true,
        );
        assert!(mail.recipient.is_empty());
        assert_eq!(mail.code.as_deref(), Some("001234"));
        assert!(mail.body.contains("部分"));
        let mail = parse(
            b"From: Ann <ann@example.org>\r\nReply-To: reply@example.org\r\nTo: Bob <bob@example.org>, cy@example.org\r\nCc: copy@example.org\r\nMessage-ID: <id@example.org>\r\nReferences: <root@example.org> <old@example.org>\r\nSubject: Thread\r\n\r\nHello",
            false,
        );
        assert_eq!(mail.reply_to, "reply@example.org");
        assert_eq!(mail.to, ["bob@example.org", "cy@example.org"]);
        assert_eq!(mail.cc, ["copy@example.org"]);
        assert_eq!(mail.message_id, "<id@example.org>");
        assert_eq!(mail.references, "<root@example.org> <old@example.org>");
    }
}
