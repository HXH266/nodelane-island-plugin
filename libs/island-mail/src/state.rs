//! 本机已读记录只保存 UID。账号标识和登录地址只参与计算文件名，不落盘。
use crate::lua::{BusyGuard, Lua};
use std::{
    ffi::c_int,
    fmt::Write,
    fs,
    io::{self, Read},
    path::PathBuf,
};
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

// 保留原记录格式；五个收信分类各预留一窗，切换分类后仍能识别本机已读。
const MAX_FIELDS: usize = 3 + crate::inbox::MAX_CATEGORIES * 12;
const MAX_LEN: usize = MAX_FIELDS * 11 - 1;

fn valid(data: &str) -> bool {
    data.len() <= MAX_LEN
        && (3..=MAX_FIELDS).contains(&data.split(':').count())
        && data.split(':').all(|n| n.parse::<u32>().is_ok())
}

fn state(key: &[u8], update: Option<String>) -> io::Result<String> {
    let mut hash = [0; 32];
    // SAFETY: 系统 SHA-256 伪句柄无需释放；输入和输出在调用期间有效。
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, key, &mut hash) }.ok()?;
    let mut name = String::with_capacity(64);
    for byte in hash {
        write!(name, "{byte:02x}").unwrap();
    }
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(io::ErrorKind::NotFound)?
        .join("Island/state/mail");
    let path = dir.join(name);
    if let Some(data) = update {
        fs::create_dir_all(dir)?;
        // 同目录替换，写入失败保留上次的已读起点。
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        if let Err(err) = fs::write(&tmp, &data).and_then(|()| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(tmp);
            return Err(err);
        }
        return Ok(data);
    }
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e),
    };
    let mut data = String::new();
    file.take(MAX_LEN as u64 + 1).read_to_string(&mut data)?;
    if !valid(&data) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

pub(super) extern "C-unwind" fn read_state(lua: Lua) -> c_int {
    let Some(key) = lua.bytes(1).ok().filter(|k| (1..=1024).contains(&k.len())) else {
        return lua.failure("invalid");
    };
    let update = if lua.kind(2) <= 0 {
        None
    } else if let Ok(data) = lua.text(2)
        && valid(&data)
    {
        Some(data)
    } else {
        return lua.failure("invalid");
    };
    let result = {
        let _busy = BusyGuard::enter(lua);
        state(&key, update)
    };
    match result {
        Ok(data) => {
            lua.push_bytes(data.as_bytes());
            1
        }
        Err(_) => lua.failure("unavailable"),
    }
}
