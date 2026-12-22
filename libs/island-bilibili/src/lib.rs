//! 只提取 B 站插件使用的字段。网络请求和取消复用 island.http。
mod archive;
mod links;
#[allow(dead_code, reason = "复用 Lua 5.1 参数、结果和宿主 ABI 校验")]
#[path = "../../lua.rs"]
mod lua;
mod messages;

use lua::{BusyGuard, Lua};
use serde_json::Value;
use std::ffi::c_int;
use windows::{
    Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    core::{HSTRING, PCWSTR, w},
};

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|c| c.is_ascii_digit())
}

fn param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    url.split_once('?')?.1.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

// 仅把同一挑战的官方扫码页交给偏好窗口。成功回执中的跨域登录地址绝不打开或展示。
fn challenge(url: &str, key: &str) -> bool {
    key.len() == 32
        && key.bytes().all(|b| b.is_ascii_hexdigit())
        && url.len() <= 512
        && (url.starts_with("https://account.bilibili.com/h5/account-h5/auth/scan-web?")
            || url.starts_with("https://passport.bilibili.com/h5-app/passport/login/scan?"))
        && param(url, "qrcode_key") == Some(key)
}

extern "C-unwind" fn decode(lua: Lua) -> c_int {
    let Ok(body) = lua.bytes(1) else {
        return lua.finish(Err(c"expected JSON bytes"));
    };
    let Some(json) = (body.len() <= 1024 * 1024)
        .then(|| serde_json::from_slice::<Value>(&body).ok())
        .flatten()
    else {
        return lua.failure("invalid Bilibili response");
    };
    let Some(code) = json["code"].as_i64() else {
        return lua.failure("missing Bilibili status");
    };
    lua.table(6);
    lua.push_integer(code as isize);
    lua.set(c"code");
    if code != 0 {
        return 1;
    }
    let data = &json["data"];
    if let Ok(source) = lua.text(2) {
        return messages::decode(lua, &source, data);
    }
    let text = |key, value: &str| {
        lua.push_bytes(value.as_bytes());
        lua.set(key);
    };
    let string = |key: &str| {
        data[key]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.contains(char::is_control))
    };
    let url = string("url").unwrap_or_default();
    if let Some(key) = string("qrcode_key").filter(|k| challenge(url, k)) {
        text(c"qr", url);
        text(c"key", key);
    }
    if let Some(status) = data["code"].as_i64() {
        lua.push_integer(status as isize);
        lua.set(c"status");
        if status == 0
            && url.starts_with("https://passport.biligame.com/crossDomain?")
            && let Some(session) = param(url, "SESSDATA")
        {
            // 保留 Cookie 本身的百分号编码，只去掉嵌入查询串时多转义的一层。
            text(c"session", &session.replace("%25", "%"));
        }
    }
    let count = |v: &Value| v.as_u64().filter(|n| *n <= u32::MAX as u64);
    if data["isLogin"] == true {
        if let Some(uid) = messages::id(&data["mid"]) {
            text(c"uid", &uid);
        }
        if let Some(name) = string("uname").filter(|name| name.len() <= 256) {
            text(c"name", name);
        }
        messages::profile(lua, data);
        let info = &data["level_info"];
        if let Some(level) = info["current_level"].as_u64().filter(|n| *n <= 6) {
            lua.push_integer(level as isize);
            lua.set(c"level");
        }
        if let Some(exp) = count(&info["current_exp"]) {
            lua.push_integer(exp as isize);
            lua.set(c"exp");
            // 满级时 next_exp 为 "--"，只交付高于当前经验的有效升级门槛。
            if let Some(next) = count(&info["next_exp"]).filter(|n| *n > exp) {
                lua.push_integer(next as isize);
                lua.set(c"next_exp");
            }
        }
    }
    // 只有明确的 false 才需要补做每日登录；缺字段不能当作未完成。
    if let Some(signed) = data["login"].as_bool() {
        lua.push_integer(signed as isize);
        lua.set(c"signed");
    }
    // 任务面板可能晚于经验流水更新。只交付最近的登录奖励日期，不传其他活动。
    if let Some(list) = data["list"].as_array()
        && let Some(day) = list
            .iter()
            .filter(|row| {
                row["reason"] == "登录奖励" && row["delta"].as_i64().is_some_and(|n| n > 0)
            })
            .filter_map(|row| row["time"].as_str()?.split_once(' ').map(|(day, _)| day))
            .filter(|day| day.len() == 10)
            .max()
    {
        text(c"login_date", day);
    }
    for key in [c"at", c"reply", c"like", c"sys_msg"] {
        if let Some(n) = count(&data[key.to_str().expect("ASCII key")]) {
            lua.push_integer(n as isize);
            lua.set(key);
        }
    }
    // 启动时只读一次全站总数，缺失的分组不能当作已读。
    if let (Some(a), Some(b)) = (
        count(&data["follow_unread"]),
        count(&data["unfollow_unread"]),
    ) {
        lua.push_integer((a + b) as isize);
        lua.set(c"whisper");
    }
    1
}

extern "C-unwind" fn open(lua: Lua) -> c_int {
    let has_target = lua.kind(2) > 0;
    let fallback = match lua.text(1).as_deref() {
        Ok("home") if !has_target => w!("https://www.bilibili.com/"),
        Ok("at") => w!("https://message.bilibili.com/#/at"),
        Ok("whisper") => w!("https://message.bilibili.com/#/whisper"),
        Ok("reply") => w!("https://message.bilibili.com/#/reply"),
        Ok("like") => w!("https://message.bilibili.com/#/love"),
        Ok("sys_msg") => w!("https://message.bilibili.com/#/system"),
        _ => return lua.failure("unknown message category"),
    };
    let target;
    let url = if has_target {
        let Some(link) = lua.text(2).ok().and_then(|s| links::web(&s)) else {
            return lua.failure("invalid message destination");
        };
        target = HSTRING::from(link);
        PCWSTR(target.as_ptr())
    } else {
        fallback
    };
    let result = {
        let _busy = BusyGuard::enter(lua);
        // SAFETY: 操作名和目标均为以 NUL 结尾的宽字符串，站内地址由 target 持有至调用返回。
        unsafe { ShellExecuteW(None, w!("open"), url, None, None, SW_SHOWNORMAL) }
    };
    if result.0 as isize <= 32 {
        return lua.failure("could not open browser");
    }
    lua.push_integer(1);
    1
}

extern "C-unwind" fn noface(lua: Lua) -> c_int {
    // 消息中心默认头像：https://i0.hdslb.com/bfs/face/member/noface.jpg
    lua.push_bytes(include_bytes!("noface.jpg"));
    1
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_bilibili(lua: Lua) -> c_int {
    lua.module(&[
        (c"decode", decode),
        (c"open", open),
        (c"noface", noface),
        (c"archive", archive::archive),
    ])
}
