//! Windows 本机订阅读数。插件线程轮询 CLI 和按需启动的 Token 统计，卸载前回收。

#[allow(dead_code, reason = "复用 Lua 5.1 绑定和宿主 ABI 校验")]
#[path = "../../lua.rs"]
mod lua;
mod tokens;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use lua::{Function, Lua};
use serde_json::Value;
use std::{
    env,
    ffi::{CStr, c_char, c_int, c_void},
    fs,
    io::{self, Read, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::{
            Pipes::PeekNamedPipe,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW},
        },
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    },
    core::{HSTRING, w},
};

const LIMIT: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);
const NO_WINDOW: u32 = 0x08000000;
// app-server 使用按行分隔的 JSON，初始化成功后才发送读数请求。
const INITIALIZE: &[u8] = br#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"island_quota","version":"0.3.4"}}}
"#;
const TRAE_INITIALIZE: &[u8] = br#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"island_quota","version":"0.3.4"},"capabilities":{"experimentalApi":true}}}
"#;
const READ_LIMITS: &[u8] = br#"{"method":"initialized"}
{"id":2,"method":"account/rateLimits/read","params":null}
"#;
type Result<T> = std::result::Result<T, &'static str>;

fn directory(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

fn home(key: &str, folder: &str) -> Option<PathBuf> {
    directory(key).or_else(|| directory("USERPROFILE").map(|p| p.join(folder)))
}

fn read_file(path: &Path) -> Result<Vec<u8>> {
    let file = fs::File::open(path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            "missing"
        } else {
            "unavailable"
        }
    })?;
    let mut buf = Vec::new();
    file.take(LIMIT as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "unavailable")?;
    if buf.len() > LIMIT {
        return Err("invalid");
    }
    Ok(buf)
}

fn read_json(path: &Path) -> Result<Value> {
    serde_json::from_slice(&read_file(path)?).map_err(|_| "invalid")
}

// 登录文件的值会进入 HTTP 请求头，拒绝空值、空白和控制字符。
fn header_value(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or("invalid")
}

// 只接受 Harness 写出的块映射和简单标量。未支持的节点整棵跳过，不能把子项当作同级授权。
fn dsh_login(text: &str) -> Result<(&str, &str)> {
    fn scalar(s: &str) -> Option<&str> {
        match s.as_bytes().first()? {
            b'"' => s[1..]
                .strip_suffix('"')
                .filter(|v| !v.contains(['"', '\\'])),
            b'\'' => s[1..].strip_suffix('\'').filter(|v| !v.contains('\'')),
            b'|' | b'>' | b'[' | b'{' | b'&' | b'*' | b'!' => None,
            _ => Some(s),
        }
    }
    let mut path = Vec::new();
    let mut indents = Vec::new();
    let mut skip = usize::MAX;
    let mut started = false;
    let (mut account_seen, mut payload_seen) = (false, false);
    let (mut version, mut kind, mut issuer, mut token, mut key) = (None, None, None, None, None);
    for line in text.lines() {
        let content = line.trim_start_matches(' ');
        let indent = line.len() - content.len();
        if content.is_empty() || content.starts_with('#') || indent > skip {
            continue;
        }
        // 不允许混用多个文档里的 issuer 和 token。
        if !started && content.trim_end() == "---" {
            started = true;
            continue;
        }
        started = true;
        if content.starts_with("---") || content.starts_with("...") {
            return Err("invalid");
        }
        while indents.last().is_some_and(|i| *i >= indent) {
            path.pop();
            indents.pop();
        }
        skip = indent;
        let Some((name, raw)) = content.split_once(':') else {
            continue;
        };
        let Some(name) = scalar(name.trim_end()) else {
            continue;
        };
        let raw = raw.split_once(" #").map_or(raw, |(v, _)| v).trim();
        const ACCOUNT: &str = "deepseek-account-platform/default";
        if raw.is_empty() && !content.starts_with('-') {
            // 重复映射也可能把一个 payload 的签发方和另一个的令牌拼在一起。
            let seen = match (path.as_slice(), name) {
                (["records"], ACCOUNT) => Some(&mut account_seen),
                (["records", ACCOUNT], "payload") => Some(&mut payload_seen),
                _ => None,
            };
            if let Some(seen) = seen {
                if *seen {
                    return Err("invalid");
                }
                *seen = true;
            }
            path.push(name);
            indents.push(indent);
            skip = usize::MAX;
            continue;
        }
        let slot = match (path.as_slice(), name) {
            ([], "version") => &mut version,
            (["records", ACCOUNT], "kind") => &mut kind,
            (["records", ACCOUNT, "payload"], "issuer") => &mut issuer,
            (["records", ACCOUNT, "payload"], "token") => &mut token,
            (["refs"], "DEEPSEEK_API_KEY") => &mut key,
            _ => continue,
        };
        if slot.replace(scalar(raw).ok_or("invalid")?).is_some() {
            return Err("invalid");
        }
    }
    if version != Some("1") {
        return Err("invalid");
    }
    let grant = match (kind, issuer) {
        (
            Some("grant"),
            Some("https://platform.deepseek.com" | "https://platform.deepseek.com/"),
        ) => token.unwrap_or_default(),
        _ => "",
    };
    let key = key.unwrap_or_default();
    if grant.is_empty() && key.is_empty() {
        return Err("missing");
    }
    if !grant
        .bytes()
        .chain(key.bytes())
        .all(|b| b.is_ascii_graphic())
    {
        return Err("invalid");
    }
    Ok((grant, key))
}

extern "C-unwind" fn dsh_token(lua: Lua) -> c_int {
    let bytes = home("DSH_HOME", ".dsh")
        .ok_or("missing")
        .and_then(|dir| read_file(&dir.join(".credentials.yaml")));
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(e) => return lua.failure(e),
    };
    let text = str::from_utf8(&bytes).map_err(|_| "invalid");
    let (grant, key) = match text.and_then(dsh_login) {
        Ok(login) => login,
        Err(e) => return lua.failure(e),
    };
    lua.push_bytes(grant.as_bytes());
    lua.push_bytes(key.as_bytes());
    2
}

// Internet Settings 支持按协议分开配置。额度请求全为 HTTPS，优先使用对应项。
fn parse_proxy_server(raw: &str) -> Option<String> {
    let (mut http, mut https, mut socks, mut bare) = (None, None, None, None);
    for part in raw.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((scheme, value)) = part.split_once('=') {
            match scheme.trim().to_ascii_lowercase().as_str() {
                "http" => http = Some(value),
                "https" => https = Some(value),
                "socks" => socks = Some(value),
                _ => {}
            }
        } else {
            bare = Some(part);
        }
    }
    let (value, default) = match https.or(http).or(bare) {
        Some(v) => (v.trim(), "http"),
        None => (socks?.trim(), "socks5h"),
    };
    let (scheme, address) = value.split_once("://").unwrap_or((default, value));
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "socks5" | "socks5h")
        || address.is_empty()
        || address.len() > 256
        || !address
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b))
    {
        return None;
    }
    Some(format!("{scheme}://{address}"))
}

fn system_proxy() -> Option<String> {
    let path = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
    let mut enabled = 0u32;
    let mut bytes = size_of_val(&enabled) as u32;
    let mut buf = [0u16; 1024];
    // SAFETY: 只读当前用户显式代理。输出缓冲区各自独占，大小以字节传递，不执行 PAC。
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            path,
            w!("ProxyEnable"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut enabled).cast()),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
        if enabled == 0 {
            return None;
        }
        bytes = size_of_val(&buf) as u32;
        RegGetValueW(
            HKEY_CURRENT_USER,
            path,
            w!("ProxyServer"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
    }
    let text = String::from_utf16(&buf[..bytes as usize / 2]).ok()?;
    parse_proxy_server(text.trim_end_matches('\0'))
}

extern "C-unwind" fn system_proxy_lua(lua: Lua) -> c_int {
    lua.push_bytes(system_proxy().unwrap_or_default().as_bytes());
    1
}

fn workbuddy_login_url(url: &str) -> bool {
    let Some(query) = url.strip_prefix("https://www.workbuddy.cn/login?") else {
        return false;
    };
    url.len() <= 1024
        && query
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~%=&+".contains(&b))
        && query.split('&').filter(|v| v.starts_with("state=")).count() == 1
        && query.split('&').all(|v| {
            v.split_once('=').is_some_and(|(k, val)| {
                !k.is_empty() && !k.contains('%') && (k != "state" || !val.is_empty())
            })
        })
}

extern "C-unwind" fn open_url(lua: Lua) -> c_int {
    let Some(url) = lua.text(1).ok().filter(|url| workbuddy_login_url(url)) else {
        return lua.failure("invalid");
    };
    let result = {
        let _busy = lua::BusyGuard::enter(lua);
        // SAFETY: 仅将校验过的官网 HTTPS 登录地址交给系统，宽字符串在同步调用期间有效。
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &HSTRING::from(url),
                None,
                None,
                SW_SHOWNORMAL,
            )
        }
    };
    if result.0 as isize <= 32 {
        return lua.failure("unavailable");
    }
    lua.push_integer(1);
    1
}

fn claude_login(dir: &Path) -> Result<(String, Option<String>)> {
    let data = read_json(&dir.join(".credentials.json"))?;
    let oauth = &data["claudeAiOauth"];
    // expiresAt 是访问令牌有效期，不是订阅到期日。
    let token = header_value(&oauth["accessToken"])?;
    let plan = match (
        oauth["subscriptionType"].as_str(),
        oauth["rateLimitTier"].as_str(),
    ) {
        (Some("max"), Some("default_claude_max_5x")) => Some("Max 5x"),
        (Some("max"), Some("default_claude_max_20x")) => Some("Max 20x"),
        (plan, _) => plan,
    };
    Ok((token.to_owned(), plan.map(str::to_owned)))
}

extern "C-unwind" fn claude_token(lua: Lua) -> c_int {
    let dir = home("CLAUDE_CONFIG_DIR", ".claude").ok_or("missing");
    let (token, plan) = match dir.and_then(|p| claude_login(&p)) {
        Ok(login) => login,
        Err(e) => return lua.failure(e),
    };
    lua.push_bytes(token.as_bytes());
    if let Some(plan) = plan {
        lua.push_bytes(plan.as_bytes());
        2
    } else {
        1
    }
}

fn codex_auth() -> Result<Value> {
    let dir = home("CODEX_HOME", ".codex").ok_or("missing")?;
    read_json(&dir.join("auth.json"))
}

fn codex_login(auth: &Value) -> Result<(&str, &str)> {
    // 旧版登录文件可能没有 auth_mode；API Key 登录不代表 ChatGPT 订阅。
    let legacy = auth["auth_mode"].is_null() && auth["OPENAI_API_KEY"].is_null();
    if auth["auth_mode"] != "chatgpt" && !legacy {
        return Err("missing");
    }
    let tokens = &auth["tokens"];
    Ok((
        header_value(&tokens["access_token"])?,
        header_value(&tokens["account_id"])?,
    ))
}

fn codex_subscription(auth: &Value, account: &str) -> Option<(String, String)> {
    // ID token 仅提供同一账户的套餐和到期日，查询方还须核对实际套餐。
    let payload = auth["tokens"]["id_token"].as_str()?.split('.').nth(1)?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let profile = &claims["https://api.openai.com/auth"];
    if profile["chatgpt_account_id"].as_str()? != account {
        return None;
    }
    Some((
        profile["chatgpt_plan_type"].as_str()?.to_owned(),
        profile["chatgpt_subscription_active_until"]
            .as_str()?
            .to_owned(),
    ))
}

extern "C-unwind" fn codex_token(lua: Lua) -> c_int {
    let auth = match codex_auth() {
        Ok(auth) => auth,
        Err(e) => return lua.failure(e),
    };
    let (token, account) = match codex_login(&auth) {
        Ok(login) => login,
        Err(e) => return lua.failure(e),
    };
    lua.push_bytes(token.as_bytes());
    lua.push_bytes(account.as_bytes());
    if let Some((plan, until)) = codex_subscription(&auth, account) {
        lua.push_bytes(plan.as_bytes());
        lua.push_bytes(until.as_bytes());
        4
    } else {
        2
    }
}

fn codex_expiry(result: &Value, auth: &Value) -> Option<String> {
    let (expected, until) = codex_subscription(auth, result["accountId"].as_str()?)?;
    let plan = result["rateLimitsByLimitId"]["codex"]["planType"]
        .as_str()
        .or_else(|| result["rateLimits"]["planType"].as_str())?;
    (expected == plan).then_some(until)
}

fn valid_page(key: &str) -> bool {
    matches!(
        key,
        "overview"
            | "codex"
            | "claude"
            | "agy"
            | "trae"
            | "dsh"
            | "workbuddy"
            | "wallets"
            | "traecn"
            | "traeintl"
            | "mimoplan"
            | "glm"
            | "minimax"
    )
}

// 页名独立于账号、额度和安装目录；重启时只恢复一个短标识。
extern "C-unwind" fn page(lua: Lua) -> c_int {
    let Some(dir) = directory("LOCALAPPDATA").map(|p| p.join("Island/state")) else {
        return lua.failure("unavailable");
    };
    let file = dir.join("quota-page");
    if lua.kind(1) <= 0 {
        let mut key = String::new();
        if let Ok(f) = fs::File::open(file)
            && f.take(33).read_to_string(&mut key).is_ok()
            && valid_page(&key)
        {
            lua.push_bytes(key.as_bytes());
            return 1;
        }
        return 0;
    }
    let Some(key) = lua.text(1).ok().filter(|s| valid_page(s)) else {
        return lua.failure("invalid");
    };
    if fs::create_dir_all(&dir)
        .and_then(|()| fs::write(file, &key))
        .is_err()
    {
        return lua.failure("unavailable");
    }
    lua.push_bytes(key.as_bytes());
    1
}

fn executable(dir: &Path, name: &str) -> Option<PathBuf> {
    let exe = dir.join(name);
    if exe.is_file() {
        return Some(exe);
    }
    // TRAE CLI 2.0 的 Windows 安装器用 traecli.cmd 转发给同目录的 traex.exe。
    if name == "traecli.exe" && dir.join("traecli.cmd").is_file() {
        let binary = dir.join("traex.exe");
        return binary.is_file().then_some(binary);
    }
    // npm 全局安装仅在 PATH 暴露脚本。直接调用对应的 x64 程序，取消时不会遗留 Node 子进程。
    if name != "codex.exe" || !dir.join("codex.cmd").is_file() {
        return None;
    }
    let package = dir.join("node_modules/@openai/codex");
    [
        package.join("node_modules/@openai/codex-win32-x64"),
        package,
    ]
    .into_iter()
    .flat_map(|root| {
        let vendor = root.join("vendor/x86_64-pc-windows-msvc");
        [vendor.join("bin/codex.exe"), vendor.join("codex/codex.exe")]
    })
    .find(|p| p.is_file())
}

struct Request {
    child: Child,
    codex: bool,
    initialized: bool,
    started: Instant,
    buffer: Vec<u8>,
    consumed: usize,
}

impl Request {
    fn start(kind: &str) -> Result<Self> {
        let (name, default) = match kind {
            "codex" => ("codex.exe", "Programs/OpenAI/Codex/bin"),
            "agy" => ("agy.exe", "agy/bin"),
            "trae" => ("traecli.exe", "Programs/TraeCLI/bin"),
            _ => return Err("invalid"),
        };
        // 不通过 shell 或当前工作目录解析可执行文件，兼容安装后尚未更新的 PATH。
        let path = env::var_os("PATH").unwrap_or_default();
        let exe = env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .chain(directory("LOCALAPPDATA").map(|p| p.join(default)))
            .find_map(|p| executable(&p, name))
            .ok_or("missing")?;
        let mut cmd = Command::new(exe);
        if let Some(home) = directory("USERPROFILE") {
            cmd.current_dir(home);
        }
        if kind == "codex" {
            cmd.arg("app-server").stdin(Stdio::piped());
        } else if kind == "trae" {
            cmd.args(["app-server", "--stdio"]).stdin(Stdio::piped());
        } else {
            cmd.args(["usage", "--json"]).stdin(Stdio::null());
        }
        let child = cmd
            .creation_flags(NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "unavailable")?;
        Self::new(child, kind == "codex")
    }

    fn new(child: Child, codex: bool) -> Result<Self> {
        let mut job = Self {
            child,
            codex,
            initialized: false,
            started: Instant::now(),
            buffer: Vec::new(),
            consumed: 0,
        };
        if let Some(input) = &mut job.child.stdin {
            // TRAE 由 CLI 自行处理登录；只申请读取额度所需的实验接口。
            input
                .write_all(if codex { INITIALIZE } else { TRAE_INITIALIZE })
                .map_err(|_| "unavailable")?;
        }
        Ok(job)
    }

    fn poll(&mut self) -> Result<Option<Vec<u8>>> {
        if self.started.elapsed() >= TIMEOUT {
            return Err("timeout");
        }
        let exit = self.child.try_wait().map_err(|_| "unavailable")?;
        let output = self.child.stdout.as_mut().unwrap();
        let pipe = HANDLE(output.as_raw_handle());
        let mut available = 0;
        // 匿名管道可能尚未收到完整行，只读已经到达的字节，不能阻塞插件消息泵。
        // SAFETY: stdout 在调用期间保持打开；只请求可读长度，不传数据缓冲区。
        let peek = unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut available), None) };
        if peek.is_err() && exit.is_none() {
            return Ok(None);
        }
        if self.buffer.len() + available as usize > LIMIT {
            return Err("invalid");
        }
        output
            .take(available as u64)
            .read_to_end(&mut self.buffer)
            .map_err(|_| "unavailable")?;
        if let Some(input) = &mut self.child.stdin {
            // App Server 同时发通知。只处理匹配请求 ID 的完整 JSON 行，不返回账户资料。
            for line in self.buffer[self.consumed..].split_inclusive(|&b| b == b'\n') {
                if !line.ends_with(b"\n") {
                    break;
                }
                self.consumed += line.len();
                let Ok(mut msg) = serde_json::from_slice::<Value>(line) else {
                    continue;
                };
                // 服务端的请求也可能使用相同 ID；初始化完成前不能接受额度结果。
                let expected = if self.initialized { 2 } else { 1 };
                if msg.get("method").is_some() || msg["id"].as_u64() != Some(expected) {
                    continue;
                }
                let result = &mut msg["result"];
                if !result.is_object() {
                    return Err("unavailable");
                }
                if !self.initialized {
                    input.write_all(READ_LIMITS).map_err(|_| "unavailable")?;
                    self.initialized = true;
                    continue;
                }
                if self.codex
                    && result["accountId"].is_string()
                    && let Ok(auth) = codex_auth()
                    && let Some(until) = codex_expiry(result, &auth)
                {
                    result["subscriptionExpiresAt"] = Value::String(until);
                }
                result.as_object_mut().unwrap().remove("accountId");
                return Ok(Some(result.to_string().into_bytes()));
            }
        } else if exit.is_some_and(|status| status.success()) {
            return Ok(Some(std::mem::take(&mut self.buffer)));
        }
        if exit.is_some() {
            Err("unavailable")
        } else {
            Ok(None)
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum Job {
    Cli(Request),
    Tokens(tokens::Scan),
}

type Slot = Option<Job>;
const TYPE: &CStr = c"island.quota.request";
const _: () = assert!(align_of::<Slot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_newuserdata(l: Lua, bytes: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, index: c_int, name: *const c_char) -> *mut c_void;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn lua_pushvalue(l: Lua, index: c_int);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_pushboolean(l: Lua, value: c_int);
}

extern "C-unwind" fn start(lua: Lua) -> c_int {
    spawn(lua, |kind| Request::start(kind).map(Job::Cli))
}

extern "C-unwind" fn token_usage(lua: Lua) -> c_int {
    spawn(lua, |kind| tokens::Scan::start(kind).map(Job::Tokens))
}

fn spawn(lua: Lua, launch: impl FnOnce(&str) -> Result<Job>) -> c_int {
    let Ok(kind) = lua.text(1) else {
        return lua.failure("invalid");
    };
    // SAFETY: 先为本 VM 的完整 userdata 安装终结器，再启动查询。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_setmetatable(lua, -2);
        slot
    };
    match launch(&kind) {
        Ok(job) => {
            // SAFETY: 新槽仍由栈顶持有。
            unsafe { slot.write(Some(job)) };
            1
        }
        Err(e) => lua.failure(e),
    }
}

extern "C-unwind" fn cancel(lua: Lua) -> c_int {
    let _busy = lua::BusyGuard::enter(lua);
    finalize(lua)
}

extern "C-unwind" fn finalize(lua: Lua) -> c_int {
    // SAFETY: 元表校验后取走请求；取消与 GC 可重复执行。
    unsafe { (*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>()).take() };
    0
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    // SAFETY: 首参持有已校验的槽，返回 Lua 前结束借用。
    let slot = unsafe { &mut *luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>() };
    let Some(job) = slot else {
        return lua.failure("closed");
    };
    let result = match job {
        Job::Cli(cli) => cli.poll(),
        Job::Tokens(scan) => scan.poll(),
    };
    let Some(result) = result.transpose() else {
        return 0;
    };
    {
        let _busy = lua::BusyGuard::enter(lua);
        slot.take();
    }
    match result {
        Ok(body) => {
            lua.push_bytes(&body);
            1
        }
        Err(e) => lua.failure(e),
    }
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_quota(lua: Lua) -> c_int {
    lua.module(&[(c"poll", poll), (c"cancel", cancel)]);
    // SAFETY: 元表仅本模块可见，方法表在其下方。
    unsafe {
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_pushvalue(lua, -2);
        lua.set(c"__index");
        lua_pushcclosure(lua, finalize, 0);
        lua.set(c"__gc");
        lua_pushboolean(lua, 0);
        lua.set(c"__metatable");
    }
    lua.module(&[
        (c"start", start),
        (c"tokens", token_usage),
        (c"codex_token", codex_token),
        (c"claude_token", claude_token),
        (c"dsh_token", dsh_token),
        (c"open_url", open_url),
        (c"system_proxy", system_proxy_lua),
        (c"page", page),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsh_only_accepts_a_single_public_grant() {
        let yaml = "version: 1\nrecords:\n  'deepseek-account-platform/default':\n    kind: grant\n    payload:\n      token: abc\n      issuer: https://platform.deepseek.com\nrefs:\n  DEEPSEEK_API_KEY: \"xyz\" # Models\n";
        assert_eq!(dsh_login(yaml), Ok(("abc", "xyz")));
        for invalid in [
            yaml.replace("grant", "other"),
            yaml.replace(".com", ".com.invalid"),
            yaml.replace("token: abc", "notes: |\n        token: abc"),
        ] {
            assert_eq!(dsh_login(&invalid), Ok(("", "xyz")));
        }
        assert_eq!(dsh_login(&yaml.replace("abc", "a b")), Err("invalid"));
        assert_eq!(
            dsh_login(&yaml.replace("      issuer:", "    payload:\n      issuer:")),
            Err("invalid")
        );
        assert_eq!(
            dsh_login(&yaml.replace("version: 1", "version: 2")),
            Err("invalid")
        );
        assert_eq!(dsh_login(&format!("{yaml}---\n{yaml}")), Err("invalid"));
        assert_eq!(dsh_login("version: 1\n"), Err("missing"));
    }

    #[test]
    fn explicit_proxy_prefers_https_and_rejects_userinfo() {
        for (raw, expected) in [
            ("127.0.0.1:7890", Some("http://127.0.0.1:7890")),
            ("http=one:80;https=two:443", Some("http://two:443")),
            ("socks=[::1]:1080", Some("socks5h://[::1]:1080")),
            ("https=socks5://local:123", Some("socks5://local:123")),
            ("", None),
            ("user:pass@127.0.0.1:7890", None),
            ("ftp://127.0.0.1:21", None),
            ("http=localhost;https=bad value", None),
        ] {
            assert_eq!(parse_proxy_server(raw).as_deref(), expected);
        }
    }

    #[test]
    fn browser_only_accepts_workbuddy_login_links() {
        assert!(workbuddy_login_url(
            "https://www.workbuddy.cn/login?platform=brimdeck&state=a-b_c"
        ));
        for bad in [
            "http://www.workbuddy.cn/login?state=x",
            "https://www.workbuddy.cn/login?state=x\r\n",
            "https://other.invalid/login?state=x",
            "https://www.workbuddy.cn/login?state=a&state=b",
            "https://www.workbuddy.cn/login?%73tate=a&state=b",
            "https://www.workbuddy.cn/login?state=",
        ] {
            assert!(!workbuddy_login_url(bad));
        }
    }

    #[test]
    fn command_shims_resolve_to_native_executables() {
        let dir = env::temp_dir().join(format!("Island npm {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("codex.cmd"), "exit 1").unwrap();
        assert_eq!(executable(&dir, "codex.exe"), None);
        let bin = dir.join("node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("codex.exe");
        fs::write(&exe, []).unwrap();
        assert_eq!(executable(&dir, "codex.exe"), Some(exe));
        assert_eq!(executable(&dir, "agy.exe"), None);
        let trae = dir.join("traex.exe");
        fs::write(&trae, []).unwrap();
        assert_eq!(executable(&dir, "traecli.exe"), None);
        fs::write(dir.join("traecli.cmd"), "exit 1").unwrap();
        assert_eq!(executable(&dir, "traecli.exe"), Some(trae));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_the_current_claude_access_token_is_accepted() {
        let dir = env::temp_dir().join(format!("Island 额度 {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert_eq!(claude_login(&dir), Err("missing"));
        let path = dir.join(".credentials.json");
        for (token, expected) in [
            ("selected", Ok("selected")),
            (r"bad\r\nheader", Err("invalid")),
        ] {
            let bytes = format!(
                r#"{{"claudeAiOauth":{{"accessToken":"{token}","refreshToken":"ignored","subscriptionType":"max","rateLimitTier":"default_claude_max_5x","expiresAt":1800000000}}}}"#
            );
            fs::write(&path, &bytes).unwrap();
            assert_eq!(
                claude_login(&dir),
                expected.map(|t: &str| (t.to_owned(), Some("Max 5x".into())))
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn codex_login_requires_chatgpt_credentials_and_safe_headers() {
        let mut auth = serde_json::json!({"tokens":{
            "access_token":"login","account_id":"a","refresh_token":"ignore"
        }});
        assert_eq!(codex_login(&auth), Ok(("login", "a")));
        auth["OPENAI_API_KEY"] = "key".into();
        assert_eq!(codex_login(&auth), Err("missing"));
        auth["auth_mode"] = "apikey".into();
        assert_eq!(codex_login(&auth), Err("missing"));
        auth["auth_mode"] = "chatgpt".into();
        assert_eq!(codex_login(&auth), Ok(("login", "a")));
        for field in ["account_id", "access_token"] {
            for bad in ["", "a\r\nX: y"] {
                let mut invalid = auth.clone();
                invalid["tokens"][field] = bad.into();
                assert_eq!(codex_login(&invalid), Err("invalid"));
            }
        }
    }

    #[test]
    fn codex_expiry_belongs_to_the_current_subscription() {
        let until = "2027-01-15T08:00:00Z";
        let claims = serde_json::json!({"exp":123, "https://api.openai.com/auth":{
            "chatgpt_account_id":"a","chatgpt_plan_type":"plus","chatgpt_subscription_active_until":until
        }});
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        let auth = serde_json::json!({"tokens":{"id_token":format!("header.{payload}.sig")}});
        for (account, plan, expected) in [
            ("a", Some("plus"), Some(until)),
            ("a", None, None),
            ("a", Some("free"), None),
            ("b", Some("plus"), None),
        ] {
            let result = serde_json::json!({"accountId":account,"rateLimits":{"planType":plan}});
            assert_eq!(codex_expiry(&result, &auth).as_deref(), expected);
        }
    }

    fn app_server_fixture(trae: bool) {
        let mut lines = io::stdin().lines();
        for method in ["initialize", "initialized", "account/rateLimits/read"] {
            let msg: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            assert_eq!(msg["method"], method);
            if method == "initialize" {
                assert_eq!(
                    msg["params"]["capabilities"]["experimentalApi"] == true,
                    trae
                );
                println!("\n{}", serde_json::json!({"id":2,"result":{"early":true}}));
                println!("\n{}", serde_json::json!({"id":1,"result":{}}));
            }
        }
        println!("{}", serde_json::json!({"id":2,"method":"account/updated"}));
        let mut result = serde_json::json!({"rateLimits":{}});
        if trae {
            result["accountId"] = "fixture".into();
        }
        println!("{}", serde_json::json!({"id":2,"result":result}));
        // 模拟收到结果后仍在等待下一条命令的常驻服务。
        let _ = lines.next();
    }

    #[test]
    fn poll_filters_notifications_and_reaps_the_server() {
        if let Ok(kind) = env::var("ISLAND_QUOTA_FIXTURE") {
            return app_server_fixture(kind == "trae");
        }
        for kind in ["codex", "trae"] {
            check_app_server(kind);
        }
    }

    fn check_app_server(kind: &str) {
        let child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env("ISLAND_QUOTA_FIXTURE", kind)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut job = Request::new(child, kind == "codex").unwrap();
        loop {
            if let Some(body) = job.poll().unwrap() {
                assert_eq!(body, br#"{"rateLimits":{}}"#);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        job.started -= TIMEOUT;
        assert_eq!(job.poll(), Err("timeout"));
        assert!(job.child.try_wait().unwrap().is_none());
        drop(job);
    }
}
