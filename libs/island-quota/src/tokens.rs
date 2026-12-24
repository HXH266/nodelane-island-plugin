//! 只在打开详情时读取本机用量；统计结果由插件线程取走，工作线程不接触 Lua。
use super::{Result, TIMEOUT, Value, home, read_json};
use prost::Message;
use rusqlite::{Connection, OpenFlags, config::DbConfig, limits::Limit};
use serde_json::json;
use std::{
    collections::HashSet,
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Budget {
    stop: Arc<AtomicBool>,
    end: Instant,
}

// 登录与统计都只读客户端数据库，锁冲突时立即返回，不创建空库。
pub(super) fn readonly(path: &Path) -> Option<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .ok()?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 8 * 1024 * 1024)
        .ok()?;
    Some(db)
}

impl Budget {
    fn new() -> Self {
        Self {
            stop: Arc::default(),
            end: Instant::now() + TIMEOUT,
        }
    }

    fn ended(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || Instant::now() >= self.end
    }

    fn open(&self, path: &Path) -> Option<Connection> {
        let mut db = readonly(path)?;
        let budget = self.clone();
        db.progress_handler(1000, Some(move || budget.ended()))
            .ok()?;
        Some(db)
    }
}

pub(super) struct Scan {
    budget: Budget,
    worker: Option<JoinHandle<Option<Value>>>,
}

impl Scan {
    pub fn start(id: &str) -> Result<Self> {
        let read: fn(&Budget) -> Option<Value> = match id {
            "codex" => |b| codex(&home("CODEX_HOME", ".codex")?, b),
            "claude" => |_| claude(&home("CLAUDE_CONFIG_DIR", ".claude")?),
            "agy" => |b| {
                agy(
                    &home("GEMINI_CLI_HOME", ".gemini")?.join("antigravity-cli/conversations"),
                    b,
                )
            },
            _ => return Err("invalid"),
        };
        let budget = Budget::new();
        let task = budget.clone();
        let worker = thread::Builder::new()
            .spawn(move || read(&task))
            .map_err(|_| "unavailable")?;
        Ok(Self {
            budget,
            worker: Some(worker),
        })
    }

    pub fn poll(&mut self) -> Result<Option<Vec<u8>>> {
        if !self.worker.as_ref().unwrap().is_finished() {
            return if self.budget.ended() {
                Err("timeout")
            } else {
                Ok(None)
            };
        }
        let stats = self
            .worker
            .take()
            .unwrap()
            .join()
            .map_err(|_| "unavailable")?;
        Ok(Some(stats.ok_or("unavailable")?.to_string().into_bytes()))
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.budget.stop.store(true, Ordering::Relaxed);
            let _ = worker.join();
        }
    }
}

fn codex(dir: &Path, budget: &Budget) -> Option<Value> {
    // 迁移时旧版库可能仍在。只读最高版本的索引，避免把同一会话累加多次。
    let file = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version = name
                .to_str()?
                .strip_prefix("state_")?
                .strip_suffix(".sqlite")?
                .parse::<u32>()
                .ok()?;
            Some((version, entry.path()))
        })
        .max_by_key(|(version, _)| *version)?
        .1;
    let db = budget.open(&file)?;
    db.query_row(
        "SELECT sum(tokens_used), count(*) FROM threads WHERE model_provider='openai' AND tokens_used>0",
        [],
        |row| Ok(json!({"total":row.get::<_, i64>(0)?, "sessions":row.get::<_, i64>(1)?})),
    ).ok()
}

fn claude(dir: &Path) -> Option<Value> {
    // 使用 Claude Code 自己的统计快照，不遍历包含对话正文的项目文件。
    let stats = read_json(&dir.join("stats-cache.json")).ok()?;
    let (mut input, mut output) = (0_u64, 0_u64);
    for model in stats["modelUsage"].as_object()?.values() {
        input = input
            .checked_add(model["inputTokens"].as_u64()?)?
            .checked_add(model["cacheReadInputTokens"].as_u64().unwrap_or(0))?
            .checked_add(model["cacheCreationInputTokens"].as_u64().unwrap_or(0))?;
        output = output.checked_add(model["outputTokens"].as_u64()?)?;
    }
    let total = input.checked_add(output)?;
    (total > 0).then(
        || json!({"total":total, "input":input, "output":output, "date":stats["lastComputedDate"]}),
    )
}

// Antigravity 的 gen_metadata.data 是 Protobuf。只解码生成计数，字段 3 已包含推理和输出，
// 不能再加字段 9、10 或重复的模型路由副本。
#[derive(Message)]
struct Generation {
    #[prost(message, optional, tag = "1")]
    chat: Option<Chat>,
}
#[derive(Message)]
struct Chat {
    #[prost(message, optional, tag = "4")]
    usage: Option<Usage>,
}
#[derive(Message)]
struct Usage {
    #[prost(uint64, tag = "2")]
    input: u64,
    #[prost(uint64, tag = "3")]
    output: u64,
    #[prost(uint64, tag = "5")]
    cache: u64,
    #[prost(bytes, tag = "11")]
    response: Vec<u8>,
}

fn agy(dir: &Path, budget: &Budget) -> Option<Value> {
    let (mut input, mut output) = (0_u64, 0_u64);
    for file in fs::read_dir(dir).ok()? {
        let file = file.ok()?;
        if budget.ended() {
            return None;
        }
        if file.path().extension().is_none_or(|s| s != "db") || !file.file_type().ok()?.is_file() {
            continue;
        }
        let db = budget.open(&file.path())?;
        let mut query = db.prepare("SELECT data FROM gen_metadata").ok()?;
        let mut rows = query.query([]).ok()?;
        let mut seen = HashSet::new();
        while let Some(row) = rows.next().ok()? {
            if budget.ended() {
                return None;
            }
            let bytes = row.get_ref(0).ok()?.as_blob().ok()?;
            let record = Generation::decode(bytes).ok()?;
            let Some(usage) = record.chat.and_then(|c| c.usage) else {
                continue;
            };
            if usage.response.len() > 256 {
                return None;
            }
            if !usage.response.is_empty() && !seen.insert(usage.response) {
                continue;
            }
            input = input.checked_add(usage.input)?.checked_add(usage.cache)?;
            output = output.checked_add(usage.output)?;
        }
    }
    let total = input.checked_add(output)?;
    (total > 0).then(|| json!({"total":total, "input":input, "output":output}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_totals_ignore_old_indexes_other_providers_and_duplicate_generations() {
        let dir = std::env::temp_dir().join(format!("Island 统计 {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let budget = Budget::new();
        fs::write(dir.join("state_9.sqlite"), []).unwrap();
        Connection::open(dir.join("state_10.sqlite"))
            .unwrap()
            .execute_batch(
                "CREATE TABLE threads(model_provider, tokens_used);
             INSERT INTO threads VALUES ('openai',200),('openai',15),('other',1000);",
            )
            .unwrap();
        assert_eq!(
            codex(&dir, &budget).unwrap(),
            json!({"total":215,"sessions":2})
        );
        fs::write(dir.join("stats-cache.json"), r#"{"modelUsage":{"a":{"inputTokens":20,"outputTokens":3,"cacheReadInputTokens":10,"cacheCreationInputTokens":5}}}"#).unwrap();
        assert_eq!(claude(&dir).unwrap()["total"], 38);
        let db = Connection::open(dir.join("session.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE gen_metadata(data BLOB);
            INSERT INTO gen_metadata VALUES (X'0a0d220b10041805280648035a0178');
            INSERT INTO gen_metadata SELECT * FROM gen_metadata;",
        )
        .unwrap();
        drop(db);
        assert_eq!(
            agy(&dir, &budget).unwrap(),
            json!({"total":15,"input":10,"output":5})
        );
        budget.stop.store(true, Ordering::Relaxed);
        assert!(agy(&dir, &budget).is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
