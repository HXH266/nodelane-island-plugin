//! 零外部依赖的中英文验证码与一次性口令提取器，排除错误码、邮编、时间量词、手机号与 URL 参数。

const CN_CUES: &[&str] = &[
    "验证码",
    "驗證碼",
    "校验码",
    "动态码",
    "安全码",
    "登录码",
    "确认码",
    "认证码",
    "授权码",
    "动态口令",
    "一次性密码",
    "一次性口令",
];

const EN_CUES: &[&str] = &[
    "verification code",
    "verification passcode",
    "verification password",
    "security code",
    "security passcode",
    "confirmation code",
    "authentication code",
    "auth code",
    "login code",
    "log-in code",
    "sign-in code",
    "signin code",
    "one-time code",
    "one-time password",
    "one-time passcode",
    "one time code",
    "one time password",
    "access code",
    "2fa code",
    "otp code",
    "your code",
    "passcode",
    "otp",
];

const BAD_CODE_PREFIXES: &[&str] = &[
    "exit", "error", "status", "postal", "zip", "area", "promo", "discount", "coupon", "country",
    "source", "invite", "referral", "return", "fault",
];

const TIME_OR_UNIT_SUFFIXES: &[&str] = &[
    "min", "mins", "sec", "secs", "hr", "hrs", "day", "days", "ms", "kb", "mb", "gb", "px", "hz",
];

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'/' | b'@' | b'=' | b'-')
}

fn find_cues(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    for &cue in CN_CUES {
        let mut from = 0;
        while let Some(pos) = text[from..].find(cue) {
            let start = from + pos;
            let end = start + cue.len();
            spans.push((start, end));
            from = end;
        }
    }

    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if bytes.len() == text.len() {
        for &cue in EN_CUES {
            let mut from = 0;
            while let Some(pos) = lower[from..].find(cue) {
                let start = from + pos;
                let end = start + cue.len();
                let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
                let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
                if left_ok && right_ok && !has_bad_english_prefix(&lower[..start]) {
                    spans.push((start, end));
                }
                from = start + 1;
            }
        }
    }
    spans.sort_unstable_by_key(|s| (s.0, std::cmp::Reverse(s.1)));
    spans
}

fn has_bad_english_prefix(before: &str) -> bool {
    let trimmed = before.trim_end();
    let prev_word = trimmed
        .rsplit(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or("");
    BAD_CODE_PREFIXES
        .iter()
        .any(|bad| prev_word.eq_ignore_ascii_case(bad))
}

fn is_valid_code_token(raw: &str) -> Option<String> {
    let core = raw
        .strip_prefix("G-")
        .or_else(|| raw.strip_prefix("g-"))
        .unwrap_or(raw);
    let normalized: String = core.chars().filter(|&c| c != ' ' && c != '-').collect();
    if !(4..=8).contains(&normalized.len())
        || !normalized.bytes().all(|b| b.is_ascii_alphanumeric())
        || !normalized.bytes().any(|b| b.is_ascii_digit())
    {
        return None;
    }
    let lower = normalized.to_ascii_lowercase();
    if TIME_OR_UNIT_SUFFIXES.iter().any(|u| lower.ends_with(u)) {
        return None;
    }
    // 含字母的口令须全大写字母+数字（如 A9F3K2），排除 15min / code1 等普通英文混排词。
    if normalized.bytes().any(|b| b.is_ascii_alphabetic())
        && !normalized
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return None;
    }
    Some(normalized)
}

fn parse_code_at(text: &str, start: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    if start >= bytes.len() || (start > 0 && is_word_byte(bytes[start - 1])) {
        return None;
    }
    // 拒绝紧跟在 URL 查询参数或路径后的片段
    if start > 0 && bytes[start - 1] == b'.' {
        return None;
    }

    // 1. Google G-123456 格式
    if start + 8 <= bytes.len()
        && matches!(bytes[start], b'G' | b'g')
        && bytes[start + 1] == b'-'
        && bytes[start + 2..start + 8].iter().all(u8::is_ascii_digit)
    {
        let end = start + 8;
        if check_right_boundary(bytes, end) {
            return is_valid_code_token(&text[start..end]).map(|c| (c, end));
        }
    }

    // 2. 分组 6 位数字：123 456 或 123-456
    if start + 7 <= bytes.len()
        && bytes[start..start + 3].iter().all(u8::is_ascii_digit)
        && matches!(bytes[start + 3], b' ' | b'-')
        && bytes[start + 4..start + 7].iter().all(u8::is_ascii_digit)
    {
        let end = start + 7;
        if check_right_boundary(bytes, end) {
            return is_valid_code_token(&text[start..end]).map(|c| (c, end));
        }
    }

    // 3. 逐位空格分隔 6 位数字：1 2 3 4 5 6
    if start + 11 <= bytes.len()
        && (0..6).all(|i| bytes[start + i * 2].is_ascii_digit())
        && (0..5).all(|i| bytes[start + i * 2 + 1] == b' ')
    {
        let end = start + 11;
        if check_right_boundary(bytes, end) {
            return is_valid_code_token(&text[start..end]).map(|c| (c, end));
        }
    }

    // 4. 连续 4–8 位字母数字短码
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
        end += 1;
    }
    if (4..=8).contains(&(end - start)) && check_right_boundary(bytes, end) {
        return is_valid_code_token(&text[start..end]).map(|c| (c, end));
    }
    None
}

fn check_right_boundary(bytes: &[u8], end: usize) -> bool {
    if end >= bytes.len() {
        return true;
    }
    let next = bytes[end];
    if is_word_byte(next) {
        return false;
    }
    // 排除小数、版本号或日期（如 2026.04.18），但允许句末英文句号（如 "code is 391042."）。
    if next == b'.' && end + 1 < bytes.len() && bytes[end + 1].is_ascii_alphanumeric() {
        return false;
    }
    true
}

fn is_after_connector(between: &str) -> bool {
    let mut rest = between;
    for word in ["为", "是", "如下"] {
        rest = rest.trim_start();
        if let Some(stripped) = rest.strip_prefix(word) {
            rest = stripped;
        }
    }
    let trimmed = rest.trim();
    let trimmed = if trimmed
        .get(..2)
        .is_some_and(|p| p.eq_ignore_ascii_case("is"))
    {
        let after_is = &trimmed[2..];
        if after_is.is_empty() || !after_is.as_bytes()[0].is_ascii_alphanumeric() {
            after_is
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    trimmed.chars().count() <= 6
        && trimmed.chars().all(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    ':' | '：'
                        | ','
                        | '，'
                        | '、'
                        | '【'
                        | '['
                        | '（'
                        | '('
                        | '「'
                        | '“'
                        | '"'
                        | '\''
                        | '#'
                        | '*'
                        | '-'
                )
        })
}

fn is_before_connector(between: &str) -> bool {
    let cleaned = between.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '】' | ']' | '）' | ')' | '」' | '”' | '"' | '\'' | '*')
    });
    if cleaned.is_empty() {
        return false;
    }
    let lower = cleaned.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("is your ")
        .or_else(|| lower.strip_prefix("is the "))
        .or_else(|| lower.strip_prefix("is "))
    {
        return rest.split_whitespace().count() <= 3
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '-'));
    }
    if lower == "is" || lower == "is your" || lower == "is the" {
        return true;
    }
    if let Some(mut rest) = cleaned
        .strip_prefix('是')
        .or_else(|| cleaned.strip_prefix('为'))
    {
        rest = rest.trim_start();
        for pron in ["您的", "你的"] {
            if let Some(s) = rest.strip_prefix(pron) {
                rest = s.trim_start();
            }
        }
        return rest.chars().count() <= 16
            && !rest
                .chars()
                .any(|c| matches!(c, '，' | '。' | '；' | '！' | '？' | ',' | ';' | '\n'));
    }
    false
}

pub fn verification_code(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let cues = find_cues(text);
    if cues.is_empty() {
        return None;
    }

    // 优先匹配提示词之后的验证码：提示词 + 连接符 + 短码
    for &(_, cue_end) in &cues {
        let max_scan = (cue_end + 32).min(text.len());
        let mut idx = cue_end;
        while idx < max_scan {
            if text.is_char_boundary(idx)
                && is_after_connector(&text[cue_end..idx])
                && let Some((code, _)) = parse_code_at(text, idx)
            {
                return Some(code);
            }
            idx += 1;
        }
    }

    // 其次匹配提示词之前的验证码：短码 + "是您的…验证码" / "is your ... verification code"
    for &(cue_start, _) in &cues {
        let min_scan = cue_start.saturating_sub(48);
        let mut idx = min_scan;
        while idx < cue_start {
            if text.is_char_boundary(idx)
                && let Some((code, code_end)) = parse_code_at(text, idx)
                && code_end <= cue_start
                && is_before_connector(&text[code_end..cue_start])
            {
                return Some(code);
            }
            idx += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_bilingual_verification_codes_and_rejects_noise() {
        assert_eq!(
            verification_code("【阿里云】您的登录验证码为：482910，5分钟内有效。").as_deref(),
            Some("482910")
        );
        assert_eq!(
            verification_code("G-731904 is your Google verification code.").as_deref(),
            Some("731904")
        );
        assert_eq!(
            verification_code("Your GitHub authentication code is 391 042.").as_deref(),
            Some("391042")
        );
        assert_eq!(
            verification_code("884219 是您的微软账户安全码").as_deref(),
            Some("884219")
        );
        assert_eq!(
            verification_code("一次性口令 [A9F3K2]，请勿泄露给他人").as_deref(),
            Some("A9F3K2")
        );
        assert_eq!(
            verification_code("Your code is 615-204.").as_deref(),
            Some("615204")
        );

        // 严格拦截 QA 报告指出的全部误判场景
        assert_eq!(verification_code("Build failed: exit code is 1001"), None);
        assert_eq!(verification_code("HTTP status code is 5002"), None);
        assert_eq!(verification_code("Your postal code is 100080"), None);
        assert_eq!(verification_code("Promo code is SAVE2026"), None);
        assert_eq!(verification_code("Your code is 2026.04.18"), None);
        assert_eq!(
            verification_code("Reply within 15min to verify your email"),
            None
        );
        assert_eq!(
            verification_code("快递员电话 13800138000，订单号 20261219001122"),
            None
        );
        assert_eq!(
            verification_code("点击 https://example.com/login?code=123456 查看详情"),
            None
        );
        assert_eq!(verification_code("验证码已发送至您的手机，请查收"), None);
    }
}
