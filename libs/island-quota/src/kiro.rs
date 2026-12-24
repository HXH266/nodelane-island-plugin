use super::{Lua, Result, Value, c_int, directory, header_value, read_json, tokens};
use rusqlite::OptionalExtension;
use std::path::Path;

// 只取访问令牌。刷新令牌由客户端轮换，插件自行续期可能使原登录失效。
fn login(token: &Value, profile: &Value) -> Result<(String, String)> {
    let arn = match profile {
        Value::Null => "",
        Value::String(s) if s.len() <= 2048 => header_value(profile)?,
        _ => return Err("invalid"),
    };
    Ok((header_value(token)?.to_owned(), arn.to_owned()))
}

fn cli(path: &Path) -> Result<(String, String)> {
    if !path.try_exists().map_err(|_| "unavailable")? {
        return Err("missing");
    }
    let mut db = tokens::readonly(path).ok_or("unavailable")?;
    // 同一快照内读取令牌与当前 profile，避免切换账号时串用。
    let tx = db.transaction().map_err(|_| "unavailable")?;
    let get = |sql| -> Result<Option<Value>> {
        tx.query_row(sql, [], |r| r.get::<_, String>(0))
            .optional()
            .map_err(|_| "unavailable")?
            .map(|s| serde_json::from_str(&s).map_err(|_| "invalid"))
            .transpose()
    };
    // odic 是客户端实际存储的键名。
    let auth = get(
        "SELECT value FROM auth_kv WHERE key IN ('kirocli:odic:token','kirocli:social:token')
         ORDER BY key LIMIT 1",
    )?
    .ok_or("missing")?;
    let profile = get("SELECT value FROM state WHERE key='api.codewhisperer.profile'")?;
    let arn = match &profile {
        Some(p) => p.get("arn").filter(|v| v.is_string()).ok_or("invalid")?,
        None => &auth["profile_arn"],
    };
    login(&auth["access_token"], arn)
}

fn read() -> Result<(String, String, &'static str)> {
    if let Some(home) = directory("USERPROFILE") {
        match read_json(&home.join(".aws/sso/cache/kiro-auth-token.json")) {
            Ok(data) => {
                let (token, arn) = login(&data["accessToken"], &data["profileArn"])?;
                return Ok((token, arn, "IDE"));
            }
            Err("missing") => {}
            Err(e) => return Err(e),
        }
    }
    let dirs = match directory("KIRO_DATA_DIR") {
        Some(dir) => [Some(dir), None],
        None => {
            ["APPDATA", "LOCALAPPDATA"].map(|key| directory(key).map(|dir| dir.join("kiro-cli")))
        }
    };
    for dir in dirs.into_iter().flatten() {
        match cli(&dir.join("data.sqlite3")) {
            Ok((token, arn)) => return Ok((token, arn, "CLI")),
            Err("missing") => {}
            Err(e) => return Err(e),
        }
    }
    Err("missing")
}

pub(super) extern "C-unwind" fn token(lua: Lua) -> c_int {
    let (token, profile, source) = match read() {
        Ok(login) => login,
        Err(err) => return lua.failure(err),
    };
    lua.push_bytes(token.as_bytes());
    lua.push_bytes(profile.as_bytes());
    lua.push_bytes(source.as_bytes());
    3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kiro_login_is_read_only_and_profile_is_optional() {
        assert!(login(&Value::from("bad\nheader"), &Value::Null).is_err());
        let path = std::env::temp_dir().join(format!("island-kiro-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert_eq!(cli(&path), Err("missing"));
        assert!(!path.exists());
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(r#"
            CREATE TABLE auth_kv(key TEXT PRIMARY KEY, value TEXT);
            CREATE TABLE state(key TEXT PRIMARY KEY, value TEXT);
            INSERT INTO auth_kv VALUES('kirocli:social:token','{"access_token":"test","refresh_token":"ignored"}');
        "#).unwrap();
        assert_eq!(cli(&path), Ok(("test".into(), String::new())));
        db.execute_batch(
            r#"
            INSERT INTO auth_kv VALUES('kirocli:odic:token','{"access_token":"current"}');
            INSERT INTO state VALUES('api.codewhisperer.profile','{"arn":"profile"}');
        "#,
        )
        .unwrap();
        assert_eq!(cli(&path), Ok(("current".into(), "profile".into())));
        db.execute_batch("UPDATE state SET value='{}'").unwrap();
        assert_eq!(cli(&path), Err("invalid"));
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}
