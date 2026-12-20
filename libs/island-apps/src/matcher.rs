//! 线性时间、有界内存的正则表达式编译缓存与匹配器（免疫灾难性回溯 ReDoS）。

use regex::bytes::{Regex, RegexBuilder};
use std::{
    collections::{HashMap, VecDeque},
    sync::{LazyLock, Mutex},
};

const MAX_PATTERN_BYTES: usize = 512;
const COMPILED_SIZE_LIMIT: usize = 256 * 1024;
const MAX_CACHED_REGEXES: usize = 48;

#[derive(Hash, PartialEq, Eq, Clone)]
struct CacheKey {
    pattern: String,
    case_sensitive: bool,
}

#[derive(Default)]
struct RegexCache {
    map: HashMap<CacheKey, Regex>,
    order: VecDeque<CacheKey>,
}

static CACHE: LazyLock<Mutex<RegexCache>> = LazyLock::new(|| Mutex::new(RegexCache::default()));

fn compile_bounded(pattern: &str, case_sensitive: bool) -> Result<Regex, String> {
    if pattern.is_empty() {
        return Err("正则表达式不能为空".into());
    }
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err("正则表达式长度不能超过 512 字节".into());
    }
    RegexBuilder::new(pattern)
        .unicode(false)
        .case_insensitive(!case_sensitive)
        .multi_line(true)
        .size_limit(COMPILED_SIZE_LIMIT)
        .dfa_size_limit(COMPILED_SIZE_LIMIT)
        .build()
        .map_err(|e| format!("无效的正则表达式：{e}"))
}

pub fn regex_match(pattern: &str, text: &str, case_sensitive: bool) -> Result<bool, String> {
    let key = CacheKey {
        pattern: pattern.to_owned(),
        case_sensitive,
    };
    let compiled = {
        let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        guard.map.get(&key).cloned()
    };
    let regex = match compiled {
        Some(re) => re,
        None => {
            let re = compile_bounded(pattern, case_sensitive)?;
            let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.map.contains_key(&key) {
                if guard.order.len() >= MAX_CACHED_REGEXES
                    && let Some(oldest) = guard.order.pop_front()
                {
                    guard.map.remove(&oldest);
                }
                guard.order.push_back(key.clone());
                guard.map.insert(key, re.clone());
            }
            re
        }
    };
    Ok(regex.is_match(text.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_utf8_alternation_perl_classes_and_rejects_bad_syntax() {
        assert_eq!(
            regex_match(
                "(促销|限时特惠|优惠券)",
                "【商城】双十二限时特惠开启",
                false
            ),
            Ok(true)
        );
        assert_eq!(
            regex_match(
                r"^\[告警\].*\b(P0|URGENT)\b",
                "通知\n[告警] 核心网关 urgent 延迟升高",
                false
            ),
            Ok(true)
        );
        assert_eq!(
            regex_match(r"\b(P0|URGENT)\b", "核心网关 urgent 延迟升高", true),
            Ok(false)
        );
        assert_eq!(
            regex_match(r"订单\s*#?\d{4,}", "您的订单 #883920 已发货", false),
            Ok(true)
        );
        assert!(regex_match("", "abc", false).is_err());
        assert!(regex_match("(未闭合括号", "abc", false).is_err());
    }
}
