//! SMTP 发信：直接 TLS 或 STARTTLS，支持 AUTH PLAIN / LOGIN。正文以 UTF-8 Base64 发送。
use crate::{inbox::Account, tls};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    sync::atomic::AtomicBool,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Tls,
    StartTls,
}

#[derive(Default)]
pub struct Outgoing {
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub in_reply_to: String,
    pub references: String,
}

fn parse_addresses(raw: &str) -> Result<Vec<String>, &'static str> {
    let mut out = Vec::new();
    for part in raw.split([',', ';']) {
        let address = part.trim();
        if address.is_empty() {
            continue;
        }
        if out.len() >= 50 || !valid_address(address) {
            return Err("invalid");
        }
        if !out
            .iter()
            .any(|old: &String| old.eq_ignore_ascii_case(address))
        {
            out.push(address.to_owned());
        }
    }
    Ok(out)
}

fn valid_address(address: &str) -> bool {
    if address.len() > 254 || !address.is_ascii() {
        return false;
    }
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || domain.is_empty() || domain.len() > 253 {
        return false;
    }
    let local_ok = local
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~.".contains(&b))
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..");
    let domain_ok = domain.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    local_ok && domain_ok
}

fn header_value(raw: &str, max: usize) -> Result<&str, &'static str> {
    if raw.len() > max || raw.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
        return Err("invalid");
    }
    Ok(raw.trim())
}

fn message_id_value(raw: &str) -> Result<String, &'static str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let raw = raw
        .strip_prefix('<')
        .and_then(|value| value.strip_suffix('>'))
        .unwrap_or(raw);
    if raw.is_empty()
        || raw.len() > 900
        || !raw
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b'"' | b'\\'))
    {
        return Err("invalid");
    }
    Ok(format!("<{raw}>"))
}

fn references_value(raw: &str) -> Result<String, &'static str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    if raw.len() > 2048 {
        return Err("invalid");
    }
    let mut out = Vec::new();
    for token in raw.split_whitespace() {
        out.push(message_id_value(token)?);
    }
    if out.is_empty() || out.join(" ").len() > 2048 {
        return Err("invalid");
    }
    Ok(out.join(" "))
}

fn encoded_word(text: &str) -> String {
    let mut out = Vec::new();
    let mut chunk = String::new();
    let mut bytes = 0;
    for ch in text.chars() {
        let len = ch.len_utf8();
        if !chunk.is_empty() && bytes + len > 36 {
            out.push(format!("=?UTF-8?B?{}?=", STANDARD.encode(chunk.as_bytes())));
            chunk.clear();
            bytes = 0;
        }
        chunk.push(ch);
        bytes += len;
    }
    if !chunk.is_empty() {
        out.push(format!("=?UTF-8?B?{}?=", STANDARD.encode(chunk.as_bytes())));
    }
    out.join("\r\n ")
}

fn header(text: &str) -> String {
    if text.is_ascii() && text.bytes().all(|b| b >= 0x20 && b != 0x7f) {
        text.trim().to_owned()
    } else {
        encoded_word(text.trim())
    }
}

fn date_header() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let days = seconds.div_euclid(86400);
    let of_day = seconds.rem_euclid(86400);
    let (hour, minute, second) = (of_day / 3600, of_day / 60 % 60, of_day % 60);
    // 从 1970-01-01 起推算公历日期。
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(m - 1) as usize];
    format!("{weekday}, {d:02} {month} {y:04} {hour:02}:{minute:02}:{second:02} +0000")
}

fn message_id_header(from: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let domain = from
        .split_once('@')
        .map_or("island.local", |(_, domain)| domain);
    format!("<{nanos}.{}@{domain}>", std::process::id())
}

fn base64_body(body: &str) -> String {
    let encoded = STANDARD.encode(body.as_bytes());
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 76 * 2 + 4);
    for chunk in encoded.as_bytes().chunks(76) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push_str("\r\n");
    }
    out
}

struct Envelope {
    from: String,
    recipients: Vec<String>,
    data: Vec<u8>,
}

fn envelope(message: &Outgoing) -> Result<Envelope, &'static str> {
    let from = message.from.trim();
    if !valid_address(from) {
        return Err("invalid");
    }
    let to = parse_addresses(&message.to)?;
    let cc = parse_addresses(&message.cc)?;
    let bcc = parse_addresses(&message.bcc)?;
    let mut recipients = to.clone();
    for address in cc.iter().chain(bcc.iter()) {
        if !recipients
            .iter()
            .any(|old| old.eq_ignore_ascii_case(address))
        {
            recipients.push(address.clone());
        }
    }
    if recipients.is_empty() || recipients.len() > 100 {
        return Err("invalid");
    }
    let subject = header_value(&message.subject, 998)?;
    let references = references_value(&message.references)?;
    let in_reply_to = message_id_value(&message.in_reply_to)?;
    if message.body.len() > 256 * 1024 {
        return Err("invalid");
    }
    let mut data = String::new();
    data.push_str(&format!("From: <{from}>\r\n"));
    data.push_str(&format!("To: {}\r\n", to.join(", ")));
    if !cc.is_empty() {
        data.push_str(&format!("Cc: {}\r\n", cc.join(", ")));
    }
    data.push_str(&format!("Subject: {}\r\n", header(subject)));
    data.push_str(&format!("Date: {}\r\n", date_header()));
    data.push_str(&format!("Message-ID: {}\r\n", message_id_header(from)));
    if !in_reply_to.is_empty() {
        data.push_str(&format!("In-Reply-To: {in_reply_to}\r\n"));
    }
    if !references.is_empty() {
        data.push_str(&format!("References: {references}\r\n"));
    }
    data.push_str("MIME-Version: 1.0\r\n");
    data.push_str("Content-Type: text/plain; charset=UTF-8\r\n");
    data.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
    let body = message.body.replace("\r\n", "\n").replace('\r', "\n");
    data.push_str(&base64_body(&body));
    Ok(Envelope {
        from: from.to_owned(),
        recipients,
        data: data.into_bytes(),
    })
}

struct Client<T: Read + Write> {
    stream: BufReader<T>,
}

fn io_error(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "timeout",
        _ => "network",
    }
}

impl<T: Read + Write> Client<T> {
    fn new(stream: T) -> Self {
        Self {
            stream: BufReader::new(stream),
        }
    }

    fn reply(&mut self) -> Result<(u16, Vec<String>), &'static str> {
        let mut lines = Vec::new();
        let mut total = 0usize;
        loop {
            let mut line = String::new();
            let read = self.stream.read_line(&mut line).map_err(io_error)?;
            if read == 0 {
                return Err("network");
            }
            total += read;
            if total > 64 * 1024 || line.len() > 4096 {
                return Err("protocol");
            }
            let text = line.trim_end_matches(['\r', '\n']);
            if text.len() < 3 {
                return Err("protocol");
            }
            let code: u16 = text[..3].parse().map_err(|_| "protocol")?;
            let separator = text.as_bytes().get(3).copied();
            if !matches!(separator, None | Some(b' ') | Some(b'-')) {
                return Err("protocol");
            }
            lines.push(text.get(4..).unwrap_or_default().to_owned());
            if separator != Some(b'-') {
                return Ok((code, lines));
            }
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        self.stream
            .get_mut()
            .write_all(bytes)
            .and_then(|()| self.stream.get_mut().flush())
            .map_err(io_error)
    }

    fn command(&mut self, command: &str) -> Result<(u16, Vec<String>), &'static str> {
        if command.len() > 8192 || command.contains(['\r', '\n']) {
            return Err("invalid");
        }
        self.write(format!("{command}\r\n").as_bytes())?;
        self.reply()
    }

    fn ehlo(&mut self) -> Result<Vec<String>, &'static str> {
        let (code, lines) = self.command("EHLO island.local")?;
        (code == 250).then_some(lines).ok_or("protocol")
    }

    fn authenticate(
        &mut self,
        user: &str,
        password: &str,
        caps: &[String],
    ) -> Result<(), &'static str> {
        let methods: Vec<String> = caps
            .iter()
            .filter_map(|line| {
                let line = line.trim();
                let lower = line.to_ascii_lowercase();
                if lower.starts_with("auth ") || lower.starts_with("auth=") {
                    Some(
                        line[5..]
                            .split_whitespace()
                            .map(str::to_ascii_uppercase)
                            .collect::<Vec<_>>(),
                    )
                } else {
                    None
                }
            })
            .flatten()
            .collect();
        if methods.iter().any(|m| m == "PLAIN") {
            let token = STANDARD.encode(format!("\0{user}\0{password}"));
            let (code, _) = self.command(&format!("AUTH PLAIN {token}"))?;
            return if code == 235 {
                Ok(())
            } else if (530..=538).contains(&code) {
                Err("auth")
            } else {
                Err("protocol")
            };
        }
        if methods.iter().any(|m| m == "LOGIN") {
            let (code, _) = self.command("AUTH LOGIN")?;
            if code != 334 {
                return Err(if (530..=538).contains(&code) {
                    "auth"
                } else {
                    "protocol"
                });
            }
            let (code, _) = self.command(&STANDARD.encode(user.as_bytes()))?;
            if code != 334 {
                return Err(if (530..=538).contains(&code) {
                    "auth"
                } else {
                    "protocol"
                });
            }
            let (code, _) = self.command(&STANDARD.encode(password.as_bytes()))?;
            return if code == 235 {
                Ok(())
            } else if (530..=538).contains(&code) {
                Err("auth")
            } else {
                Err("protocol")
            };
        }
        Err("auth")
    }

    fn data(&mut self, data: &[u8]) -> Result<(), &'static str> {
        let mut out = Vec::with_capacity(data.len() + data.len() / 64 + 8);
        let mut line_start = true;
        for &byte in data {
            if line_start && byte == b'.' {
                out.push(b'.');
            }
            out.push(byte);
            line_start = byte == b'\n';
        }
        if !out.ends_with(b"\r\n") {
            if out.ends_with(b"\n") {
                out.pop();
                out.push(b'\r');
            }
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b".\r\n");
        self.write(&out)
    }

    fn deliver(&mut self, envelope: &Envelope) -> Result<(), &'static str> {
        let (code, _) = self.command(&format!("MAIL FROM:<{}>", envelope.from))?;
        if code != 250 {
            return Err(if (550..=554).contains(&code) {
                "sender"
            } else {
                "protocol"
            });
        }
        for recipient in &envelope.recipients {
            let (code, _) = self.command(&format!("RCPT TO:<{recipient}>"))?;
            if !matches!(code, 250 | 251) {
                return Err(if (550..=554).contains(&code) {
                    "recipient"
                } else {
                    "protocol"
                });
            }
        }
        let (code, _) = self.command("DATA")?;
        if code != 354 {
            return Err("protocol");
        }
        self.data(&envelope.data)?;
        let (code, _) = self.reply()?;
        if code != 250 {
            return Err(if (550..=554).contains(&code) {
                "rejected"
            } else {
                "protocol"
            });
        }
        let _ = self.command("QUIT");
        Ok(())
    }
}

fn connect_and_send(
    account: &Account,
    mode: Mode,
    envelope: &Envelope,
    budget: &tls::Budget<'_>,
) -> Result<(), &'static str> {
    match mode {
        Mode::Tls => {
            let stream = tls::Socket::connect(&account.host, account.port, budget)?;
            let mut client = Client::new(stream);
            let (code, _) = client.reply()?;
            if code != 220 {
                return Err("protocol");
            }
            let caps = client.ehlo()?;
            client.authenticate(&account.user, &account.password, &caps)?;
            client.deliver(envelope)
        }
        Mode::StartTls => {
            let mut plain = tls::Socket::connect_plain(&account.host, account.port, budget)?;
            {
                let mut client = Client::new(&mut plain);
                let (code, _) = client.reply()?;
                if code != 220 {
                    return Err("protocol");
                }
                let caps = client.ehlo()?;
                if !caps
                    .iter()
                    .any(|line| line.trim().eq_ignore_ascii_case("starttls"))
                {
                    return Err("protocol");
                }
                let (code, _) = client.command("STARTTLS")?;
                if code != 220 {
                    return Err("protocol");
                }
            }
            let stream = plain.start_tls(&account.host)?;
            let mut client = Client::new(stream);
            let caps = client.ehlo()?;
            client.authenticate(&account.user, &account.password, &caps)?;
            client.deliver(envelope)
        }
    }
}

pub fn validate(message: &Outgoing) -> Result<(), &'static str> {
    envelope(message).map(|_| ())
}

pub fn send(
    account: &Account,
    mode: Mode,
    message: &Outgoing,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<(), &'static str> {
    let envelope = envelope(message)?;
    let budget = tls::Budget::new(stop);
    budget.reset(timeout);
    let _runtime = tls::Runtime::start().map_err(|_| "unavailable")?;
    match connect_and_send(account, mode, &envelope, &budget) {
        Ok(()) => Ok(()),
        Err(_) if budget.expired() => Err("timeout"),
        Err(reason) => Err(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Duplex<'a>(Cursor<&'a [u8]>, &'a mut Vec<u8>);
    impl Read for Duplex<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
    impl Write for Duplex<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.1.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn outgoing() -> Outgoing {
        Outgoing {
            from: "me@example.org".into(),
            to: "you@example.org, other@example.org".into(),
            cc: "copy@example.org".into(),
            bcc: "hidden@example.org".into(),
            subject: "你好 world".into(),
            body: ".first\r\nsecond\nthird".into(),
            in_reply_to: "old@example.org".into(),
            references: "<older@example.org>".into(),
        }
    }

    #[test]
    fn builds_mime_headers_and_omits_bcc_from_headers() {
        let env = envelope(&outgoing()).unwrap();
        let text = String::from_utf8(env.data.clone()).unwrap();
        assert!(text.starts_with("From: <me@example.org>\r\n"));
        assert!(text.contains("To: you@example.org, other@example.org\r\n"));
        assert!(text.contains("Cc: copy@example.org\r\n"));
        assert!(!text.contains("hidden@example.org"));
        assert!(text.contains("Subject: =?UTF-8?B?"));
        assert!(text.contains("In-Reply-To: <old@example.org>\r\n"));
        assert!(text.contains("References: <older@example.org>\r\n"));
        assert!(text.contains("Content-Type: text/plain; charset=UTF-8\r\n"));
        assert!(text.contains("Content-Transfer-Encoding: base64\r\n\r\n"));
        assert_eq!(env.recipients.len(), 4);
        assert!(env.recipients.contains(&"hidden@example.org".into()));
    }

    #[test]
    fn rejects_header_injection_and_bad_addresses() {
        let mut bad = outgoing();
        bad.to = "a@example.org\r\nBcc: x@example.org".into();
        assert_eq!(envelope(&bad).err(), Some("invalid"));
        bad = outgoing();
        bad.from = "me@example.org\r\nRCPT TO:<x@example.org>".into();
        assert_eq!(envelope(&bad).err(), Some("invalid"));
        bad = outgoing();
        bad.subject = "hello\r\nBcc: x@example.org".into();
        assert_eq!(envelope(&bad).err(), Some("invalid"));
        bad = outgoing();
        bad.in_reply_to = "x\r\nBcc: y".into();
        assert_eq!(envelope(&bad).err(), Some("invalid"));
        bad = outgoing();
        bad.to = "<x@example.org>".into();
        assert_eq!(envelope(&bad).err(), Some("invalid"));
        assert_eq!(envelope(&Outgoing::default()).err(), Some("invalid"));
    }

    #[test]
    fn smtp_session_authenticates_and_dot_stuffs_message() {
        let env = envelope(&outgoing()).unwrap();
        let reply = b"220 smtp.example.org ready\r\n\
            250-smtp.example.org\r\n250-AUTH PLAIN LOGIN\r\n250 OK\r\n\
            235 authenticated\r\n\
            250 sender ok\r\n250 recipient ok\r\n250 recipient ok\r\n250 recipient ok\r\n250 recipient ok\r\n\
            354 send data\r\n250 queued\r\n221 bye\r\n";
        let mut out = Vec::new();
        let mut client = Client::new(Duplex(Cursor::new(reply), &mut out));
        let (code, _) = client.reply().unwrap();
        assert_eq!(code, 220);
        let caps = client.ehlo().unwrap();
        client
            .authenticate("me@example.org", "secret", &caps)
            .unwrap();
        client.deliver(&env).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("EHLO island.local\r\n"));
        assert!(text.contains("AUTH PLAIN "));
        assert_eq!(text.matches("RCPT TO:<").count(), 4);
        assert!(text.contains("DATA\r\n"));
        assert!(text.contains("Content-Type: text/plain; charset=UTF-8\r\n"));
        assert!(text.ends_with("\r\n.\r\nQUIT\r\n"));
    }

    #[test]
    fn smtp_dot_stuffs_data_and_starttls_capability() {
        let mut out = Vec::new();
        let mut client = Client::new(Duplex(Cursor::new(&b""[..]), &mut out));
        client.data(b".first\r\nsecond\r\n").unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "..first\r\nsecond\r\n.\r\n"
        );
        let mut out = Vec::new();
        let reply = b"220 ready\r\n250-STARTTLS\r\n250 AUTH LOGIN PLAIN\r\n354 data\r\n250 queued\r\n221 bye\r\n";
        let mut client = Client::new(Duplex(Cursor::new(&reply[..]), &mut out));
        assert_eq!(client.reply().unwrap().0, 220);
        let caps = client.ehlo().unwrap();
        assert!(
            caps.iter()
                .any(|line| line.trim().eq_ignore_ascii_case("starttls"))
        );
    }
}
