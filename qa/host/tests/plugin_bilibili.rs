//! 用真实插件、表单和解码 DLL 回放脱敏响应。隔离联网、时钟、浏览器、凭据和账号存档。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/inbox.rs"]
mod inbox;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "只使用插件夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use inbox::{AVATAR, activity as inbox, button, click, compact, expanded, press, step};
use island_core::{
    activity::{
        AlertEndReason, AlertSnapshot, ChannelPolicy, ExpandedSize, HostCommand, InterruptionLevel,
    },
    arbiter::Owner,
    layout::{self, Identity, Layout, Monospace, NodeId, Paint},
    prefs::{ActionId, PrefsNode},
    stage::StageEvent,
    view::{Color, Key, ViewKind},
};
use island_script::{PluginHost, PrefsSession, PrefsUpdate, UnloadResult};
use std::{fs, os::windows::io::AsRawHandle};
use support::Fixture;
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::Threading::WaitForSingleObject,
};

const HTTP: &str = r#"
local bili = require "island.bilibili"
assert(not bili.open("https://example.invalid") and not bili.decode("bad JSON"))
assert(not bili.open("whisper", "../") and not bili.archive("../"))
assert(not bili.open("home", "https://message.bilibili.com/#/at"))
local bad = bili.decode('{"code":0,"data":{"isLogin":true,"level_info":{"current_level":-1,"current_exp":-1,"next_exp":100}}}')
assert(not bad.level and not bad.exp and not bad.next_exp)
assert(not bili.decode('{"code":0,"data":{"at":-3,"like":0}}').at)
assert(not bili.decode('{"code":0,"data":{"follow_unread":3}}').whisper)
assert(not bili.decode('{"code":0,"data":{"code":0,"url":"https://example.invalid/?SESSDATA=test"}}').session)
local now, pending, late, opened, visited, device = 1700000000, {}, {}
local archive = {}
bili.archive = function(uid, data)
    assert(uid == "555" or uid == "666")
    if uid == "666" then assert(not data); return nil, "damaged" end
    if data then assert(not data:find("test%%2Csession")); archive[uid] = data end
    return archive[uid] or ""
end
local time = os.time
os.time = function(date) if date then return time(date) end; return now end
island.secrets.get = function(slot) assert(slot == "demo"); return "test%2Csession*01" end
bili.open = function(key, target) opened = target or key; return key ~= "like" end
local function schedule(id, fn)
    assert(not pending[id], id)
    pending[id] = fn
    return { cancel = function() pending[id] = nil; late[id] = fn end }
end
island.after = function(ms, fn)
    if ms == 5000 then return schedule("settle", fn) end
    assert(ms == 2000)
    return schedule("wait", fn)
end
island.every = function(ms, fn) assert(ms == 60000); return schedule("tick", fn) end
island.on("step", function(input)
    local id, data = input:match("^(%S+)%s*(.*)$")
    if id == "tick" then now = now + tonumber(data); pending.tick()
    elseif id == "rescheduled" then assert(late.tick and pending.tick)
    elseif id == "opened" then assert((opened or "") == data); opened = nil
    elseif id == "idle" then assert(not next(pending))
    elseif id == "absent" then assert(not pending[data])
    else
        local queue = id:sub(1,1) == "!" and late or pending
        id = id:gsub("^!", "")
        local done = assert(queue[id], id)
        queue[id] = nil
        if id == "wait" then done()
        elseif id == "settle" then now = now + 5; done()
        elseif data == "timeout" then done(nil, "timeout")
        elseif id == "home" then
            device = "; buvid3=test-device; buvid4=test%3D%3D; b_nut=1700000000"
            done({ status = 200, body = "<html></html>", set_cookies = {
                "SESSDATA=ignored; Path=/", "buvid3=old; Path=/", "b_nut=1700000000; Path=/",
                "buvid4=test%3D%3D; Path=/", "buvid3=test-device; Path=/", "sid=ignored; Path=/" } })
        elseif id == "poll" and data == "cookies" then
            -- 没有跨域回跳链接，凭据位于第一条响应头，末尾还有其他 Cookie。
            done({ status = 200, body = '{"code":0,"data":{"code":0,"url":""}}',
                headers = { ["set-cookie"] = "sid=ignored; Path=/" },
                set_cookies = { "SESSDATA=test%2Csession*01; Path=/; HttpOnly; Secure",
                    "bili_jct=ignored; Path=/", "sid=ignored; Path=/" } })
        else done({ status = 200, body = data == "png" and png or data }) end
    end
    island.activity { id = "receipt" }
end)
return { request_async = function(req, callback)
    local id = req.url == "https://www.bilibili.com/" and "home" or req.url:match("^[^?]+"):match("[^/]+$")
    if id == "generate" or id == "poll" or req.url:match("^https://i%d+%.hdslb%.com/bfs/")
        or req.url:match("^https://message%.biliimg%.com/bfs/im/") then
        assert(not req.headers.Cookie)
    else
        assert(not req.url:find("update_cursor") and not req.url:find("update_ack"))
        if id == "fetch_session_msgs" then
            assert(req.url:find("talker_id=123"))
        end
        local session = "SESSDATA=test%2Csession*01"
        if id == "home" then
            assert(not req.follow_redirects and req.headers.Cookie == session .. "; DedeUserID=555")
            visited, device = true, ""
        elseif (id == "nav" and visited) or id == "reward" or id == "log" then
            assert(not req.follow_redirects and req.headers.Cookie == session .. "; DedeUserID=555" .. device)
            if id == "nav" then visited = false end
        else
            assert(req.headers.Cookie == session)
        end
        if id == "reward" or id == "log" then
            assert(req.url == "https://api.bilibili.com/x/member/web/exp/" .. id)
            assert(req.headers.Referer == "https://account.bilibili.com/account/home")
        end
    end
    if id == "poll" then assert(req.url:match("qrcode_key=0123456789abcdef0123456789abcdef$")) end
    local task = schedule(id, callback)
    return task.cancel
end }
"#;

fn files(live: bool) -> Fixture {
    let f = Fixture::new();
    let mock = (!live).then(|| [AVATAR, HTTP].concat());
    f.install_with_http("bilibili", mock.as_deref());
    let assets = f.dir.join("plugins/bilibili.store");
    fs::create_dir(&assets).unwrap();
    fs::copy(
        "../../plugins/bilibili/assets/big-vip.png",
        assets.join("big-vip.png"),
    )
    .unwrap();
    let libs = ["bilibili"];
    f.install_modules(&cdylib::build(&libs, false), &libs);
    f
}

fn account(s: &PrefsSession, expected: &str) -> ActionId {
    loop {
        // SAFETY: 事件的生命周期由偏好会话持有；不输出包含二维码的页面。
        let wake = unsafe { WaitForSingleObject(HANDLE(s.wake_handle().as_raw_handle()), 12000) };
        assert_eq!(wake, WAIT_OBJECT_0, "等待账号状态：{expected}");
        let Some(PrefsUpdate::Page(page)) = s.try_take() else {
            panic!("偏好页加载失败")
        };
        let PrefsNode::Section {
            actions,
            description,
            children,
            ..
        } = page.tabs[0].children[0].content()
        else {
            panic!("缺少账号区")
        };
        if expected == "二维码" {
            if !matches!(children.first(), Some(PrefsNode::QrCode(_))) {
                continue;
            }
        } else if !description
            .as_ref()
            .is_some_and(|text| text.contains(expected))
        {
            continue;
        }
        return actions[0].on_click.clone();
    }
}

const QR: &str = r#"generate {"code":0,"data":{"url":"https://account.bilibili.com/h5/account-h5/auth/scan-web?navhide=1\u0026qrcode_key=0123456789abcdef0123456789abcdef","qrcode_key":"0123456789abcdef0123456789abcdef"}}"#;
const CONFIRM: &str = r#"poll {"code":0,"data":{"code":0,"url":"https://passport.biligame.com/crossDomain?foo=0\u0026SESSDATA=test%252Csession*01\u0026bili_jct=ignored","refresh_token":"ignored"}}"#;
const NAV: &str = r#"nav {"code":0,"data":{"isLogin":true,"mid":555,"uname":"晚风","face":"http://i0.hdslb.com/bfs/face/a.jpg"}}"#;
const UNSIGNED: &str = r#"reward {"code":0,"data":{"login":false}}"#;
const SIGNED: &str = r#"reward {"code":0,"data":{"login":true}}"#;
const FEED: &str = r#"unread {"code":0,"data":{"at":2,"reply":0,"like":1,"sys_msg":0,"recv_reply":2,"recv_like":1}}"#;
const DM: &str = r#"single_unread {"code":0,"data":{"follow_unread":1,"unfollow_unread":2}}"#;

#[test]
fn scan_cancel_expiry_login_and_logout() {
    let f = files(false);
    let (mut host, rx) = f.start_with_drafts();
    preview::check(&host, "bilibili", "inbox", "未读");
    for (channel, text) in [
        ("at", "提到"),
        ("whisper", "私信"),
        ("reply", "回复"),
        ("like", "赞"),
        ("sys_msg", "系统通知"),
        ("new", "新消息"),
    ] {
        preview::check(&host, "bilibili", channel, text);
    }
    let open = || host.router().open_preferences("bilibili").unwrap().unwrap();
    let s = open();
    assert!(s.action(account(&s, "登录后"), None));
    account(&s, "正在获取");
    step(&host, QR);
    account(&s, "二维码");
    step(&host, "wait");
    drop(s);
    let s = open();
    let login = account(&s, "登录后");
    step(&host, &format!("!{CONFIRM}"));
    assert!(rx.try_recv().is_err());
    assert!(s.action(login, None));
    account(&s, "正在获取");
    step(&host, QR);
    step(&host, "wait");
    step(&host, r#"poll {"code":0,"data":{"code":86038}}"#);
    let mut login = account(&s, "过期");
    let scan = |button| {
        assert!(s.action(button, None));
        account(&s, "正在获取");
        step(&host, QR);
        account(&s, "二维码");
        step(&host, "wait");
    };
    for (input, expected) in [
        (r#"poll {"code":-412,"message":"private"}"#, "-412"),
        (
            r#"poll {"code":0,"data":{"code":0,"url":""}}"#,
            "未收到有效登录凭据",
        ),
    ] {
        scan(login);
        step(&host, input);
        login = account(&s, expected);
        assert!(rx.try_recv().is_err());
    }
    for success in [CONFIRM, "poll cookies"] {
        scan(login);
        step(&host, r#"poll {"code":0,"data":{"code":86090}}"#);
        account(&s, "手机上确认");
        step(&host, "wait");
        step(&host, "poll timeout");
        step(&host, "wait");
        step(&host, success);
        let logout = account(&s, "已登录");
        let draft = rx.try_recv().unwrap();
        let slot = draft.settings["account"]["slot"].as_str().unwrap();
        assert!(!draft.settings.to_string().contains("session"));
        assert_eq!(draft.secrets.len(), 1);
        assert_eq!(
            draft.secrets[slot].as_deref(),
            Some(&b"test%2Csession*01"[..])
        );
        assert!(s.action(logout, None));
        login = account(&s, "登录后");
        assert_eq!(rx.try_recv().unwrap().secrets[slot], None);
        step(&host, "idle");
        assert!(step(&host, &format!("!{NAV}")).is_empty());
    }
    // 不关闭偏好页，在扫码轮询间隙从外部切换账号。
    assert!(s.action(login, None));
    account(&s, "正在获取");
    step(&host, QR);
    account(&s, "二维码");
    let mut cfg = host.plugins()[0].settings.clone();
    cfg["account"] = toml::Value::Table(toml::toml! {slot = "demo"});
    // SAFETY: 热更新只切换测试凭据槽，仍使用隔离目录和模拟网络。
    unsafe { host.update_settings("bilibili", cfg, None) }.unwrap();
    account(&s, "已登录");
    step(&host, "!wait");
    step(&host, "absent poll");
    assert!(rx.try_recv().is_err());
    drop(s);
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

fn snapshot(commands: &[HostCommand], expected: &str) -> Layout {
    let full = expanded(&inbox(commands).views);
    assert!(has(&full, expected), "缺少 {expected}");
    full
}

fn has(layout: &Layout, label: &str) -> bool {
    layout.primitives.iter().any(|p| match &p.paint {
        Paint::Text(t) => t.text.content.as_ref() == label,
        Paint::ScrollText(t) => t.content.as_ref() == label,
        _ => false,
    })
}

// 从实际文字反查命中区，防止跳转退回到旁边的独立按钮。
fn follow(host: &PluginHost, view: &Layout, label: &str) {
    let text = view
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::Text(t) if &*t.text.content == label))
        .unwrap();
    let Some(NodeId::Stable(Identity::Key(key))) = &text.parent_button else {
        panic!("{label} 不可点击")
    };
    assert!(
        matches!(&button(view, &key.0).paint, Paint::Button(b) if b.accent.is_some_and(|c| c.a == 0))
    );
    click(host, view, &key.0);
}

fn alert<'a>(commands: &'a [HostCommand], channel: &str) -> (&'a AlertSnapshot, Layout) {
    let mut alerts = commands.iter().filter_map(|c| match c {
        HostCommand::Alert(a) => Some(a.as_ref()),
        _ => None,
    });
    let a = alerts.next().expect("未收到提醒");
    assert!(alerts.next().is_none(), "同一批消息不应连发");
    assert_eq!(&*a.channel, channel);
    let view = expanded(&a.views);
    if channel != "new" {
        assert!(a.clickable);
        assert_eq!(view.buttons().count(), 1, "单条提醒只保留已读操作");
    }
    (a, view)
}

fn activate(host: &PluginHost, alert: &AlertSnapshot) {
    assert!(host.route(StageEvent::AlertEnded(
        alert.id.clone(),
        alert.revision,
        AlertEndReason::Activated(1)
    )));
}

const AT: &str = r#"at {"code":0,"data":{"items":[{"id":9007199254740993,"at_time":1700000060,"user":{"nickname":"小林"},"item":{"source_content":"@晚风 彩蛋在哪？"}}]}}"#;
const REPLY: &str = r#"reply {"code":0,"data":{"items":[{"id":34,"reply_time":1700000070,"user":{"nickname":"南风"},"item":{"source_content":"在片尾","target_reply_content":"求时间点"}}]}}"#;
const LIKE: &str = r#"like {"code":0,"data":{"total":{"items":[{"id":56,"like_time":1700000080,"users":[{"nickname":"年糕"}],"item":{"title":"晚风随拍"}}]}}}"#;
const SYSTEM: &str = r#"query_user_notify {"code":0,"data":{"system_notify_list":[{"id":78,"time_at":1700000090,"title":"审核通过","content":"投稿成功"}]}}"#;
const SESSION: &str = r#"get_sessions {"code":0,"data":{"session_list":[{"talker_id":123,"session_type":1,"unread_count":0,"last_msg":{"msg_seqno":9007199254740993}}]}}"#;

fn lists(host: &PluginHost, overrides: &[&str]) -> Vec<HostCommand> {
    step(host, "absent unread");
    step(host, "absent single_unread");
    let mut all = Vec::new();
    for fallback in [
        r#"at {"code":0,"data":{"items":[]}}"#,
        r#"reply {"code":0,"data":{"items":[]}}"#,
        r#"like {"code":0,"data":{"total":{"items":[]}}}"#,
        r#"get_sessions {"code":0,"data":{"session_list":null}}"#,
        r#"query_user_notify {"code":0,"data":{"system_notify_list":[]}}"#,
        r#"query_unified_notify {"code":0,"data":{"system_notify_list":[]}}"#,
    ] {
        let id = fallback.split_once(' ').unwrap().0;
        let command = overrides
            .iter()
            .find(|s| s.split_once(' ').unwrap().0 == id)
            .copied()
            .unwrap_or(fallback);
        if command.ends_with(" skip") {
            step(host, &format!("absent {id}"));
        } else {
            all.extend(step(host, command));
        }
    }
    all
}

fn signed_in() -> Fixture {
    let f = files(false);
    fs::write(
        f.dir.join("config.toml"),
        "[plugins.bilibili.settings]\naccount={slot='demo'}\n",
    )
    .unwrap();
    f
}

fn relogin(host: &mut PluginHost) {
    let cfg = host.plugins()[0].settings.clone();
    let mut out = cfg.clone();
    out["account"] = toml::Value::Table(toml::Table::new());
    // SAFETY: 在隔离目录中切换模拟凭据，存档由原测试 VM 保留。
    unsafe { host.update_settings("bilibili", out, None) }.unwrap();
    step(host, "idle");
    // SAFETY: 只恢复测试账号，入口与模块未变。
    unsafe { host.update_settings("bilibili", cfg, None) }.unwrap();
}

#[test]
fn empty_category_collapses_and_only_opened_messages_change_activity() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(
        &host,
        r#"unread {"code":0,"data":{"at":0,"reply":0,"like":0,"sys_msg":0}}"#,
    );
    step(
        &host,
        r#"single_unread {"code":0,"data":{"follow_unread":0,"unfollow_unread":0}}"#,
    );
    let initial = lists(&host, &[]);
    assert!(!inbox(&initial).active);
    let pill = compact(&inbox(&initial).views, None);
    assert_eq!(pill.primitives.len(), 1);
    assert!(photo(&pill, 180));
    click(&host, &snapshot(&initial, "暂无未读消息"), "at");
    let empty = step(&host, "absent unread");
    let card = &inbox(&empty).views.expanded;
    assert_eq!(card.size, ExpandedSize::S);
    assert!(card.bottom.is_none());
    let view = snapshot(&empty, "暂无未读消息");
    assert!(has(&view, "@我的"));
    assert!(!has(&view, "本机通知") && !has(&view, "还没有收到这类通知"));

    // 空列表停留期间的新消息仍要提醒，不能被自动读掉。
    step(&host, "tick 60");
    let two = AT.replace("}]}}", r#"},{"id":22,"at_time":1700000059,"user":{"nickname":"小海"},"item":{"source_content":"第二条"}}]}}"#);
    let added = lists(&host, &[&two]);
    assert!(inbox(&added).active);
    alert(&added, "at");
    let rows = snapshot(&added, "2 条未读消息");
    assert!(has(&rows, "•  小林") && has(&rows, "•  小海"));
    click(&host, &rows, "back");
    let home = snapshot(&step(&host, "absent unread"), "2 条未读消息");
    click(&host, &home, "at");
    let rows = snapshot(&step(&host, "absent unread"), "1 条未读消息");
    assert!(has(&rows, "小林") && has(&rows, "•  小海"));
    let back = rows
        .buttons()
        .find(|b| b.id == NodeId::Stable(Identity::Key("back".into())))
        .unwrap();
    assert_eq!(back.rect.x, 20.);
    click(&host, &rows, "row:at:9007199254740993:1700000060");
    let opened = step(&host, "absent unread");
    let detail = snapshot(&opened, "@晚风 彩蛋在哪？");
    assert!(inbox(&opened).views.expanded.trailing.is_none());
    click(&host, &detail, "back");
    let rows = snapshot(&step(&host, "absent unread"), "1 条未读消息");
    assert!(has(&rows, "•  小海"));
    click(&host, &rows, "row:at:22:1700000059");
    let opened = step(&host, "absent unread");
    assert!(!inbox(&opened).active);
    assert!(has(&snapshot(&opened, "第二条"), "小海"));
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn details_drive_local_unread_even_when_official_counts_do_not_change() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(&host, "a.jpg@128w_128h_1c.jpg png");
    step(&host, FEED);
    step(&host, DM);
    let initial = lists(&host, &[]);
    assert!(!initial.iter().any(|c| matches!(c, HostCommand::Alert(_))));
    assert!(inbox(&initial).active);
    let home = snapshot(&initial, "6 条未读消息");
    click(&host, &home, "at");
    let empty = snapshot(&step(&host, "absent unread"), "2 条未读消息");
    follow(&host, &empty, "@我的");
    let empty = snapshot(&step(&host, "opened at"), "2 条未读消息");
    click(&host, &empty, "back");
    snapshot(&step(&host, "absent unread"), "6 条未读消息");
    let poll = |details: &[&str]| {
        step(&host, "tick 60");
        lists(&host, details)
    };
    let commands = poll(&[AT]);
    let (a, view) = alert(&commands, "at");
    assert_eq!(a.views.expanded.size, ExpandedSize::M);
    assert!(has(&view, "小林") && has(&view, "@晚风 彩蛋在哪？"));
    let full = snapshot(&commands, "7 条未读消息");
    assert!(host.route(StageEvent::AlertEnded(
        a.id.clone(),
        a.revision,
        AlertEndReason::Timeout
    )));
    assert!(step(&host, "opened").is_empty());
    assert!(poll(&[AT]).is_empty());
    click(&host, &full, "at");
    let rows = snapshot(&step(&host, "absent unread"), "@晚风 彩蛋在哪？");
    assert!(has(&rows, "2 条未读消息") && has(&rows, "小林"));
    click(&host, &rows, "back");
    snapshot(&step(&host, "absent unread"), "6 条未读消息");
    let commands = poll(&[AT, REPLY]);
    let (a, view) = alert(&commands, "reply");
    assert_eq!(a.views.expanded.size, ExpandedSize::L);
    assert!(photo(&view, 180) && has(&view, "在片尾") && has(&view, "原文  求时间点"));
    press(
        &host,
        Owner::Alert(a.id.clone()),
        &view,
        "read:34:1700000070",
    );
    snapshot(&step(&host, "opened"), "6 条未读消息");
    let commands = poll(&[AT, REPLY, LIKE]);
    let (a, view) = alert(&commands, "like");
    assert!(matches!(
        host.plugins()[0].policy.channels["like"],
        ChannelPolicy::Alert {
            level: InterruptionLevel::Peek,
            enabled: true
        }
    ));
    let compact = compact(&a.views, None);
    assert!(has(&compact, "年糕") && has(&compact, "赞了「晚风随拍」"));
    assert!(photo(&compact, 180) && photo(&view, 180));
    let commands = poll(&[AT, REPLY, LIKE, SYSTEM]);
    let (a, view) = alert(&commands, "sys_msg");
    assert!(has(&view, "审核通过") && has(&view, "投稿成功"));
    activate(&host, a);
    snapshot(&step(&host, "opened sys_msg"), "7 条未读消息");
    // 时间相同且相邻 ID 超过双精度的精确范围；不能误判重复或重新累计旧记录。
    let at = AT.replace("0993", "0992").replace("小林", "海盐");
    let reply = REPLY.replace("34,", "35,");
    let commands = poll(&[&at, &reply, LIKE, SYSTEM]);
    let (a, view) = alert(&commands, "new");
    assert!(has(&view, "2 条新消息") && has(&view, "海盐") && has(&view, "在片尾"));
    press(&host, Owner::Alert(a.id.clone()), &view, "dismiss");
    assert!(matches!(
        step(&host, "absent unread").as_slice(),
        [HostCommand::Dismiss(_)]
    ));
    assert!(poll(&[&at, &reply, LIKE, SYSTEM]).is_empty());
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

fn photo(layout: &Layout, side: u32) -> bool {
    layout
        .primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Image(image, _) if image.natural == (side, side)))
}

#[test]
fn read_all_clears_visible_counts_and_rows_but_keeps_hidden_and_new_messages() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(&host, FEED);
    step(&host, DM);
    lists(&host, &[]);
    let mut cfg = host.plugins()[0].settings.clone();
    cfg.insert("like".into(), false.into());
    // SAFETY: 只在隔离夹具内切换分类，不更换账号或模块。
    unsafe { host.update_settings("bilibili", cfg.clone(), None) }.unwrap();
    step(&host, "absent like");
    lists(&host, &["like skip"]);
    step(&host, "tick 120");
    let mixed = lists(&host, &[AT, REPLY, "like skip"]);
    alert(&mixed, "new");
    let home = snapshot(&mixed, "7 条未读消息");
    assert!(has(&home, "全部已读"));
    click(&host, &home, "read:all");
    let cleared = step(&host, "absent unread");
    let home = snapshot(&cleared, "暂无未读消息");
    assert!(!inbox(&cleared).active && has(&home, "小林") && has(&home, "南风"));
    assert!(cleared.iter().any(|c| matches!(c, HostCommand::Dismiss(_))));
    assert!(home.primitives.iter().any(|p| {
        p.id == NodeId::Stable(Identity::Key("read:all".into()))
            && matches!(&p.paint, Paint::Button(b) if b.disabled)
    }));
    cfg.insert("like".into(), true.into());
    // SAFETY: 恢复夹具中的点赞开关，检查原有未读仍可见。
    unsafe { host.update_settings("bilibili", cfg, None) }.unwrap();
    snapshot(&step(&host, "absent unread"), "1 条未读消息");
    lists(&host, &[AT, REPLY]);
    step(&host, "tick 60");
    let reply = REPLY.replace("1700000070", "1700000180");
    let next = lists(&host, &[AT, &reply]);
    alert(&next, "reply");
    snapshot(&next, "2 条未读消息");
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn quiet_likes_keep_unread_without_alerts_or_dock_activity() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(
        &host,
        r#"unread {"code":0,"data":{"at":0,"reply":0,"like":1,"sys_msg":0}}"#,
    );
    step(
        &host,
        r#"single_unread {"code":0,"data":{"follow_unread":0,"unfollow_unread":0}}"#,
    );
    let check = |commands: &[HostCommand], active| {
        let card = inbox(commands);
        assert_eq!(card.active, active);
        for view in [
            compact(&card.views, None),
            layout::minimal(&card.views, None, &Monospace),
        ] {
            let dot = NodeId::Stable(Identity::Key("counter".into()));
            assert_eq!(view.primitives.iter().any(|p| p.id == dot), active);
        }
    };
    check(&lists(&host, &[]), true);
    let toggle = |host: &mut PluginHost, quiet: bool| {
        let mut cfg = host.plugins()[0].settings.clone();
        cfg.insert("quiet_likes".into(), quiet.into());
        // SAFETY: 隔离夹具中只热更新点赞静默开关，不换账号或模块。
        unsafe { host.update_settings("bilibili", cfg, None) }.unwrap();
        step(host, "absent like")
    };
    check(&toggle(&mut host, true), false);
    step(&host, "tick 120");
    let likes = lists(&host, &[LIKE]);
    check(&likes, false);
    assert!(!likes.iter().any(|c| matches!(c, HostCommand::Alert(_))));
    let home = snapshot(&likes, "2 条未读消息");
    assert!(has(&home, "2") && has(&home, "•  年糕"));
    assert!(!home.primitives.iter().any(
        |p| matches!(p.paint, Paint::Progress(bar) if bar.color == Some(Color::rgb(0xDC2434)))
    ));

    // 同批新赞不把提及变成汇总提醒。读完提及后只剩点赞，关闭静默立即恢复红点。
    step(&host, "tick 60");
    let next = LIKE.replace("1700000080", "1700000150");
    let mixed = lists(&host, &[&next, AT]);
    check(&mixed, true);
    alert(&mixed, "at");
    click(&host, &snapshot(&mixed, "4 条未读消息"), "at");
    check(&step(&host, "absent unread"), false);
    check(&toggle(&mut host, false), true);
    step(&host, "tick 60");
    assert!(lists(&host, &[&next, AT]).is_empty());

    // 开启静默时，已显示的汇总只保留回复，单独的点赞提醒直接撤回。
    step(&host, "tick 60");
    let next = LIKE.replace("1700000080", "1700000260");
    alert(&lists(&host, &[&next, AT, REPLY]), "new");
    let filtered = toggle(&mut host, true);
    assert!(has(&alert(&filtered, "reply").1, "在片尾"));
    toggle(&mut host, false);
    step(&host, "tick 60");
    let next = LIKE.replace("1700000080", "1700000320");
    alert(&lists(&host, &[&next, AT, REPLY]), "like");
    let muted = toggle(&mut host, true);
    assert!(muted.iter().any(|c| matches!(c, HostCommand::Dismiss(_))));
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn like_avatars_update_in_place_and_keep_the_first_three_in_history() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(&host, FEED);
    step(&host, DM);
    lists(&host, &[]);
    step(&host, "tick 60");
    let single = LIKE.replace(
        r#""nickname""#,
        r#""mid":1,"avatar":"//i0.hdslb.com/bfs/face/one.jpg","nickname""#,
    );
    alert(&lists(&host, &[&single]), "like");
    step(&host, "absent cards");
    let loaded = step(&host, "one.jpg@128w_128h_1c.jpg png");
    let (a, view) = alert(&loaded, "like");
    assert!(photo(&compact(&a.views, None), 1) && photo(&view, 1));

    // 同一作品的新一批赞复用首人的图片。第二人从名片补齐，第四人不应下载。
    step(&host, "tick 60");
    let group = single.replace("1700000080", "1700000100").replace(
        r#"}],"item""#,
        r#"},{"mid":2,"avatar":"//example.invalid/untrusted.jpg"},
            {"mid":3,"face":"http://i1.hdslb.com/bfs/face/three.jpg"},
            {"mid":4,"avatar":"//i2.hdslb.com/bfs/face/four.jpg"}],"counts":8,"item""#,
    );
    lists(&host, &[&group]);
    let added = step(
        &host,
        r#"cards {"code":0,"data":{"2":{"name":"小南","face":"//i2.hdslb.com/bfs/face/two.jpg"}}}"#,
    );
    let faces = |view: &Layout| {
        view.primitives
            .iter()
            .filter_map(|p| match &p.paint {
                Paint::Image(image, _) => Some(image.natural.0),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let (a, view) = alert(&added, "like");
    assert!(has(&view, "年糕等 8 人"));
    assert_eq!(faces(&compact(&a.views, None)), [1, 180, 180]);
    let third = step(&host, "three.jpg@128w_128h_1c.jpg png");
    assert_eq!(faces(&alert(&third, "like").1), [1, 180, 1]);
    let loaded = step(&host, "two.jpg@128w_128h_1c.jpg png");
    let (a, view) = alert(&loaded, "like");
    assert_eq!(faces(&compact(&a.views, None)), [1, 1, 1]);
    assert_eq!(faces(&view), [1, 1, 1]);
    step(&host, "absent four.jpg@128w_128h_1c.jpg");
    snapshot(&loaded, "8 条未读消息");
    activate(&host, a);
    let home = snapshot(
        &step(&host, "opened https://message.bilibili.com/#/love/56"),
        "无法打开浏览器",
    );
    click(&host, &home, "like");
    let rows = snapshot(&step(&host, "absent cards"), "年糕等 8 人");
    assert_eq!(faces(&rows), [1, 1, 1, 1]);
    click(&host, &rows, "row:like:56:1700000100");
    let detail = snapshot(&step(&host, "absent cards"), "晚风随拍");
    assert_eq!(faces(&detail), [1, 1, 1]);

    relogin(&mut host);
    step(&host, NAV);
    step(&host, FEED);
    step(&host, DM);
    let restored = lists(&host, &[]);
    click(
        &host,
        &snapshot(&restored, "年糕等 8 人"),
        "row:like:56:1700000100",
    );
    let detail = snapshot(&step(&host, "absent cards"), "晚风随拍");
    assert_eq!(faces(&detail), [180, 180, 180]);
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn sender_photos_vip_and_links_recover_without_losing_a_delayed_dm() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(&host, "a.jpg@128w_128h_1c.jpg png");
    step(&host, FEED);
    step(&host, DM);
    lists(&host, &[SESSION]);
    step(&host, "tick 60");
    let mention = AT
        .replace("\"nickname\"", "\"mid\":42,\"nickname\"")
        .replace(
            "\"source_content\"",
            "\"source_id\":85,\"uri\":\"//www.bilibili.com/video/BV123\",\"source_content\"",
        );
    lists(&host, &[&mention, SESSION]);
    let added = step(
        &host,
        r#"cards {"code":0,"data":{"42":{"name":"小林","face":"//i1.hdslb.com/bfs/face/b.jpg","vip":{"type":2,"status":1}}}}"#,
    );
    let (_, fallback) = alert(&added, "at");
    // 自己的头像是 1×1 PNG；对方头像到达前必须是哔哩哔哩的空头像。
    assert!(photo(&fallback, 180) && photo(&fallback, 64));
    let updated = step(&host, "b.jpg@128w_128h_1c.jpg png");
    let (a, view) = alert(&updated, "at");
    assert!(photo(&view, 1) && has(&view, "小林"));
    activate(&host, a);
    snapshot(
        &step(&host, "opened https://www.bilibili.com/video/BV123#reply85"),
        "6 条未读消息",
    );
    // 普通会话仍以用户名片为准，忽略误带的系统会话字段。
    let changed = SESSION.replace("0993", "0994").replace(
        r#""last_msg""#,
        r#""system_msg_type":0,"account_info":{"name":"误带的名称"},"last_msg""#,
    );
    step(&host, "tick 60");
    lists(&host, &[&mention, &changed]);
    step(&host, "absent cards");
    snapshot(
        &step(
            &host,
            r#"fetch_session_msgs {"code":0,"data":{"messages":[]}}"#,
        ),
        "私信 · 正文待同步",
    );
    step(&host, "tick 60");
    lists(&host, &[&mention, &changed]);
    step(
        &host,
        r#"fetch_session_msgs {"code":0,"data":{"messages":[{"sender_uid":123,"timestamp":1700000100,"msg_seqno":9007199254740994,"msg_type":2,"content":"{}"}]}}"#,
    );
    let commands = step(
        &host,
        r#"cards {"code":0,"data":{"123":{"name":"海盐","face":"https://i2.hdslb.com/bfs/face/c.jpg","vip":{"type":2,"status":0}}}}"#,
    );
    let (_, view) = alert(&commands, "whisper");
    assert!(has(&view, "[图片]") && !photo(&view, 64) && photo(&view, 180));
    let updated = step(&host, "c.jpg@128w_128h_1c.jpg png");
    assert!(photo(&alert(&updated, "whisper").1, 1));
    let home = snapshot(&updated, "7 条未读消息");
    click(&host, &home, "whisper");
    let rows = snapshot(&step(&host, "absent unread"), "[图片]");
    click(&host, &rows, "row:whisper:123:9007199254740994");
    let dm = snapshot(&step(&host, "absent unread"), "[图片]");
    assert!(photo(&dm, 1) && has(&dm, "海盐"));
    follow(&host, &dm, "[图片]");
    step(
        &host,
        "opened https://message.bilibili.com/#/whisper/mid123",
    );
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn system_dm_uses_session_profile_and_repairs_saved_rows_without_replaying() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(&host, FEED);
    step(
        &host,
        &DM.replace("unfollow_unread\":2", "unfollow_unread\":1"),
    );
    lists(
        &host,
        &[&SESSION.replace("unread_count\":0", "unread_count\":2")],
    );
    step(
        &host,
        r#"fetch_session_msgs {"code":0,"data":{"messages":[
        {"sender_uid":123,"timestamp":1699999999,"msg_seqno":9007199254740993,"content":{"title":"社区公告"}},
        {"sender_uid":123,"timestamp":1699999998,"msg_seqno":9007199254740992,"content":{"title":"社区活动"}}
    ]}}"#,
    );
    // 旧版可能按同号 UID 查到普通用户的名片；系统会话缺字段时不能沿用这份资料。
    step(
        &host,
        r#"cards {"code":0,"data":{"123":{"name":"同号用户","face":"//i0.hdslb.com/bfs/face/user.png","vip":true}}}"#,
    );
    let old = snapshot(&step(&host, "user.png@128w_128h_1c.jpg png"), "•  同号用户");
    assert!(photo(&old, 1) && photo(&old, 64));
    click(&host, &old, "whisper");
    let first = snapshot(&step(&host, "absent unread"), "同号用户");
    assert!(has(&first, "社区公告") && has(&first, "1 条未读消息"));
    assert!(has(&first, "•  同号用户") && has(&first, "社区活动"));
    click(&host, &first, "back");
    step(&host, "tick 60");
    let missing = SESSION.replace(r#""last_msg""#, r#""system_msg_type":5,"last_msg""#);
    let fallback = snapshot(&lists(&host, &[&missing]), "•  UID 123");
    assert!(!photo(&fallback, 1) && !photo(&fallback, 64));
    step(&host, "tick 60");

    // 会话序号没变，单凭会话资料修复一条已读和一条未读，不重拉正文、不重复提醒。
    let community = r#"get_sessions {"code":0,"data":{"session_list":[{
        "talker_id":123,"session_type":1,"system_msg_type":5,"unread_count":0,"max_seqno":9007199254740993,
        "account_info":{"name":"社区中心","pic_url":"//i0.hdslb.com/bfs/im/community.png"}
    }]}}"#;
    let repair = lists(&host, &[community]);
    step(&host, "absent fetch_session_msgs");
    step(&host, "absent cards");
    assert!(!repair.iter().any(|c| matches!(c, HostCommand::Alert(_))));
    let home = snapshot(&repair, "4 条未读消息");
    assert!(has(&home, "社区中心") && has(&home, "•  社区中心"));
    let avatar = "community.png@128w_128h_1c.jpg png";
    assert!(photo(&snapshot(&step(&host, avatar), "社区中心"), 1));
    step(&host, "tick 60");
    let untrusted = community.replace("i0.hdslb.com", "message.biliimg.com.example.invalid");
    assert!(lists(&host, &[&untrusted]).is_empty());
    step(&host, "absent community.png@128w_128h_1c.jpg");

    // 重新登录后即使会话不在首屏，也能从本机存档还原资料。
    relogin(&mut host);
    step(&host, NAV);
    step(&host, FEED);
    step(
        &host,
        r#"single_unread {"code":0,"data":{"follow_unread":0,"unfollow_unread":0}}"#,
    );
    lists(&host, &[]);
    let restored = snapshot(&step(&host, avatar), "4 条未读消息");
    assert!(has(&restored, "社区中心") && has(&restored, "•  社区中心"));

    step(&host, "tick 60");
    let new = community.replace("0993", "0994").replace(
        "//i0.hdslb.com/bfs/im/community.png",
        "http://message.biliimg.com/bfs/im/new.png",
    );
    lists(&host, &[&new]);
    let added = step(
        &host,
        r#"fetch_session_msgs {"code":0,"data":{"messages":[
        {"sender_uid":123,"timestamp":1700000240,"msg_seqno":9007199254740994,"content":{"title":"新活动"}}
    ]}}"#,
    );
    step(&host, "absent cards");
    let (_, view) = alert(&added, "whisper");
    assert!(has(&view, "社区中心") && has(&view, "新活动") && !photo(&view, 64));
    let loaded = step(&host, "new.png@128w_128h_1c.jpg png");
    assert!(photo(&alert(&loaded, "whisper").1, 1));
    click(&host, &snapshot(&loaded, "5 条未读消息"), "whisper");
    let rows = snapshot(&step(&host, "absent cards"), "新活动");
    click(&host, &rows, "row:whisper:123:9007199254740994");
    let detail = snapshot(&step(&host, "absent cards"), "社区中心");
    assert!(photo(&detail, 1) && has(&detail, "新活动"));
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn reply_photo_recovers_and_survives_relogin_with_quote_and_comment_link() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(&host, FEED);
    step(&host, DM);
    lists(&host, &[]);
    step(&host, "tick 120");
    let reply = REPLY.replace(r#""nickname""#, r#""mid":42,"avatar":"http://i1.hdslb.com/bfs/face/r.jpg","vip":{"status":1,"type":2},"nickname""#)
        .replace(r#""source_content""#, r#""uri":"//www.bilibili.com/video/BV123","source_id":85,"source_content""#);
    let first = lists(&host, &[&reply]);
    let (_, view) = alert(&first, "reply");
    assert!(photo(&view, 64) && photo(&view, 180));
    step(&host, "absent cards");
    step(&host, "r.jpg@128w_128h_1c.jpg timeout");
    step(&host, "tick 60");
    assert!(lists(&host, &[&reply]).is_empty());
    let updated = step(&host, "r.jpg@128w_128h_1c.jpg png");
    let (a, view) = alert(&updated, "reply");
    assert!(photo(&view, 1) && has(&view, "原文  求时间点"));
    assert!(photo(&compact(&a.views, None), 1));
    // 登录用户的头像一直未返回，最近通知中的图片只能来自回复者。
    assert!(photo(&snapshot(&updated, "7 条未读消息"), 1));
    relogin(&mut host);
    step(&host, NAV);
    step(&host, FEED);
    step(&host, DM);
    lists(&host, &[]);
    let restored = snapshot(&step(&host, "r.jpg@128w_128h_1c.jpg png"), "7 条未读消息");
    click(&host, &restored, "row:reply:34:85");
    let detail = snapshot(&step(&host, "absent unread"), "在片尾\n原文：求时间点");
    assert!(photo(&detail, 64) && has(&detail, "南风") && photo(&detail, 1));
    follow(&host, &detail, "南风");
    step(&host, "opened https://www.bilibili.com/video/BV123#reply85");
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn startup_overlap_alerts_only_for_new_rows_and_backfills_late_reply_profiles() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(
        &host,
        &FEED.replace("\"at\":2,\"reply\":0", "\"at\":1,\"reply\":1"),
    );
    step(&host, DM);
    let two = AT.replace("1700000060", "1700000000").replace(
        "}]}}",
        r#"},{"id":22,"at_time":1699999999,"user":{"nickname":"旧消息"},"item":{"source_content":"旧的提及"}}]}}"#,
    );
    let first = lists(&host, &[&two]);
    assert!(has(&alert(&first, "at").1, "小林"));
    assert!(has(&snapshot(&first, "7 条未读消息"), "旧的提及"));
    step(&host, "tick 60");
    let reply = REPLY
        .replace("1700000070", "1699999998")
        .replace("\"nickname\"", "\"mid\":42,\"nickname\"");
    lists(&host, &[&two, &reply]);
    let filled = step(
        &host,
        r#"cards {"code":0,"data":{"42":{"face":"//i0.hdslb.com/bfs/face/d.jpg","vip":{"type":1,"status":1}}}}"#,
    );
    assert!(!filled.iter().any(|c| matches!(c, HostCommand::Alert(_))));
    let home = snapshot(&step(&host, "d.jpg@128w_128h_1c.jpg png"), "7 条未读消息");
    click(&host, &home, "reply");
    let rows = snapshot(&step(&host, "absent unread"), "暂无未读消息");
    assert!(has(&rows, "南风") && photo(&rows, 64) && photo(&rows, 1));
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn restarting_with_an_empty_dm_response_does_not_count_the_saved_message_twice() {
    let f = signed_in();
    let mut host = f.start();
    let session = SESSION.replace("unread_count\":0", "unread_count\":1");
    for i in 0..3 {
        if i != 0 {
            relogin(&mut host);
        }
        step(&host, NAV);
        step(&host, FEED);
        step(
            &host,
            &DM.replace("unfollow_unread\":2", "unfollow_unread\":0"),
        );
        lists(&host, &[&session]);
        if i == 1 {
            let failed = step(
                &host,
                r#"fetch_session_msgs {"code":0,"data":{"messages":[]}}"#,
            );
            snapshot(&failed, "私信 · 正文待同步");
            step(&host, "tick 60");
            lists(&host, &[&session]);
        }
        step(
            &host,
            r#"fetch_session_msgs {"code":0,"data":{"messages":[{"sender_uid":123,"timestamp":1699999999,"msg_seqno":9007199254740993,"msg_type":1,"content":{"content":"旧私信"}}]}}"#,
        );
        let data = step(&host, r#"cards {"code":0,"data":{"123":{"name":"海盐"}}}"#);
        assert!(!data.iter().any(|c| matches!(c, HostCommand::Alert(_))));
        assert!(has(&snapshot(&data, "4 条未读消息"), "旧私信"));
    }
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn delayed_startup_rows_are_reconciled_by_id_not_by_read_history_length() {
    let f = signed_in();
    let mut host = f.start();
    let account = |host: &PluginHost| {
        step(host, NAV);
        step(
            host,
            r#"unread {"code":0,"data":{"at":1,"reply":1,"like":0,"sys_msg":0}}"#,
        );
        step(
            host,
            r#"single_unread {"code":0,"data":{"follow_unread":1,"unfollow_unread":0}}"#,
        );
    };
    let mention = AT.replace("1700000060", "1699999998");
    let reply = REPLY.replace("1700000070", "1699999999");
    let session = SESSION.replace("unread_count\":0", "unread_count\":1");
    let dm = r#"fetch_session_msgs {"code":0,"data":{"messages":[{"sender_uid":123,"timestamp":1699999999,"msg_seqno":9007199254740993,"msg_type":1,"content":{"content":"上次私信"}}]}}"#;
    let cards = r#"cards {"code":0,"data":{"123":{"name":"海盐"}}}"#;
    account(&host);
    lists(&host, &[&mention, &reply, &session]);
    step(&host, dm);
    let mut commands = step(&host, cards);
    for (key, title, count) in [
        ("at", "小林", 3),
        ("reply", "南风", 2),
        ("whisper", "海盐", 1),
    ] {
        assert!(inbox(&commands).active);
        click(
            &host,
            &snapshot(&commands, &format!("{count} 条未读消息")),
            key,
        );
        click(
            &host,
            &snapshot(&step(&host, "absent unread"), title),
            "back",
        );
        commands = step(&host, "absent unread");
    }
    snapshot(&commands, "暂无未读消息");
    assert!(!inbox(&commands).active);
    step(&host, "tick 60");
    relogin(&mut host);
    account(&host);
    let session = session.replace("0993", "0994");
    lists(&host, &[&session]);
    step(
        &host,
        r#"fetch_session_msgs {"code":0,"data":{"messages":[]}}"#,
    );
    step(&host, "tick 60");
    // 启动时三个分类均缺正文。提及仍是旧 ID，回复和私信则在离线期间换成了新消息。
    let reply = reply
        .replace("1699999999", "1700000030")
        .replace("在片尾", "新的回复");
    let dm = dm
        .replace("0993", "0994")
        .replace("1699999999", "1700000031")
        .replace("上次私信", "新的私信");
    lists(&host, &[&mention, &reply, &session]);
    step(&host, &dm);
    let filled = step(&host, cards);
    assert!(!filled.iter().any(|c| matches!(c, HostCommand::Alert(_))));
    let home = snapshot(&filled, "2 条未读消息");
    assert!(has(&home, "新的私信") && has(&home, "新的回复"));
    click(&host, &home, "at");
    snapshot(&step(&host, "absent unread"), "暂无未读消息");
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn startup_backfill_does_not_repeat_overflow_or_discard_early_reads() {
    let f = signed_in();
    let mut host = f.start();
    let feed = FEED.replace("\"at\":2", "\"at\":120");
    let items = (1..=120).map(|id| format!(r#"{{"id":{id},"at_time":1699999999,"user":{{"nickname":"通知{id}"}},"item":{{"source_content":"正文{id}"}}}}"#)).collect::<Vec<_>>().join(",");
    let list = format!(r#"at {{"code":0,"data":{{"items":[{items}]}}}}"#);
    for i in 0..4 {
        if i > 0 {
            relogin(&mut host);
        }
        step(&host, NAV);
        step(&host, &feed);
        let home = snapshot(&step(&host, DM), "正在同步…");
        if i == 0 {
            click(&host, &home, "like");
            let loading = snapshot(&step(&host, "absent unread"), "正在获取消息…");
            click(&host, &loading, "read:like");
            step(&host, "absent unread");
            let early = snapshot(&lists(&host, &[LIKE]), "晚风随拍");
            assert!(has(&early, "暂无未读消息"));
            click(&host, &early, "back");
            snapshot(&step(&host, "absent unread"), "123 条未读消息");
        } else {
            let commands = lists(&host, &[&list, LIKE]);
            assert!(!commands.iter().any(|c| matches!(c, HostCommand::Alert(_))));
            let home = snapshot(&commands, "123 条未读消息");
            assert!(has(&home, "正文120"));
            if i == 3 {
                click(&host, &home, "at");
                scroll_history(&host);
            }
        }
    }
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

// 连续向下再向上翻完 100 条历史，跨过宿主单次可排的八页时也不能跳页、漏行或消耗未读。
fn scroll_history(host: &PluginHost) {
    use island_core::{
        DockPosition, Stage,
        geometry::Viewport,
        stage::{Gesture, Input},
        view::Rect,
    };
    use std::time::Duration;

    let screen = Rect::new(0., 0., 1920., 1080.);
    let mut stage = Stage::new(
        Viewport {
            monitor: screen,
            work: screen,
        },
        true,
        Monospace,
    );
    let mut now = Duration::ZERO;
    stage.handle(Input::DockPosition(DockPosition::LeftCenter), now);
    stage.handle(
        Input::Configure("bilibili".into(), host.plugins()[0].policy.clone()),
        now,
    );
    for cmd in step(host, "absent unread") {
        stage.handle(Input::Command(cmd), now);
    }
    let settle = |stage: &mut Stage<Monospace>, now: &mut Duration| {
        for _ in 0..10 {
            *now += Duration::from_millis(50);
            stage.advance(0.05, *now);
        }
    };
    settle(&mut stage, &mut now);
    let dock = stage.frame().blobs[0].contour.center;
    stage.handle(Input::Move(dock), now);
    settle(&mut stage, &mut now);
    assert!(
        stage.reading_owners().next().is_none(),
        "竖排悬停不应重复弹出头像"
    );
    stage.handle(Input::Down(dock, Gesture::Left), now);
    stage.handle(Input::Up(dock), now);
    settle(&mut stage, &mut now);
    let point = stage.frame().blobs.last().unwrap().contour.center;
    for (delta, page) in (1..50)
        .map(|p| (-120, p))
        .chain((0..49).rev().map(|p| (120, p)))
    {
        stage.handle(Input::Wheel { point, delta }, now);
        for event in stage.drain_events() {
            assert!(host.route(event));
        }
        for cmd in step(host, "absent unread") {
            stage.handle(Input::Command(cmd), now);
        }
        settle(&mut stage, &mut now);
        let mut text = Vec::new();
        stage.draw_commands(|cmd| {
            if let Paint::Text(run) = cmd.paint {
                text.push(run.text.content.to_string());
            }
        });
        assert!(
            text.contains(&format!("正文{}", 120 - page * 2)),
            "{text:?}"
        );
        assert!(text.iter().any(|s| s == "119 条未读消息"));
    }
}

#[test]
fn manual_refresh_restarts_poll_and_transient_errors_retry_only_the_affected_list() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(&host, FEED);
    step(&host, DM);
    let home = snapshot(&lists(&host, &[]), "6 条未读消息");
    click(&host, &home, "refresh");
    snapshot(&step(&host, "rescheduled"), "正在同步…");
    step(
        &host,
        r#"nav {"code":0,"data":{"isLogin":true,"mid":555,"uname":"晚风","level_info":{"current_level":0,"current_exp":0,"next_exp":0}}}"#,
    );
    let refreshed = snapshot(&lists(&host, &[]), "6 条未读消息");
    assert!(has(&refreshed, "Lv.0") && has(&refreshed, "经验 0"));
    step(&host, "tick 60");
    assert!(lists(&host, &["at timeout"]).is_empty());
    step(&host, "absent reply");
    let recovered = step(&host, AT);
    snapshot(&recovered, "7 条未读消息");
    alert(&recovered, "at");
    step(&host, "tick 60");
    let denied = r#"query_user_notify {"code":-412,"message":"private"}"#;
    snapshot(&lists(&host, &[AT, denied]), "系统 · 错误码 -412");
    step(&host, "absent query_user_notify");
    step(&host, "tick 60");
    snapshot(&lists(&host, &[AT]), "7 条未读消息");
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn recent_inbox_keeps_delayed_and_long_messages_separate_from_the_baseline() {
    let f = signed_in();
    let mut host = f.start();
    step(&host, NAV);
    step(&host, FEED);
    step(&host, DM);
    lists(&host, &["at timeout"]);
    snapshot(&step(&host, "at timeout"), "@我的 · 请求超时");
    step(&host, "tick 60");
    let long = "中文🌊".repeat(340);
    let two = AT.replace("小林", "新消息").replace("彩蛋在哪？", &long).replace(
        "}]}}",
        r#"},{"id":22,"at_time":1699999999,"user":{"nickname":"旧消息"},"item":{"source_content":"旧的提及"}}]}}"#,
    );
    let commands = lists(&host, &[&two]);
    let (_, banner) = alert(&commands, "at");
    assert!(has(&banner, "新消息"));
    let full = snapshot(&commands, "7 条未读消息");
    let HostCommand::Upsert(activity) = &commands[0] else {
        panic!("应先更新角标再弹通知")
    };
    let ViewKind::Pager { open_from, .. } = &activity.views.expanded.bottom.as_ref().unwrap().kind
    else {
        panic!("没有最近通知")
    };
    assert_eq!(
        open_from.get(&Key::from("counter")),
        Some(&Key::from("recent:1"))
    );
    let recent = full.buttons().find(|p| p.page == Some(1)).unwrap();
    assert!(host.route(StageEvent::Click {
        serial: 1,
        owner: Owner::Activity(activity.id.clone()),
        node: recent.id.clone(),
        path: recent.path.clone(),
        toggle: None,
    }));
    let opened = step(&host, "absent unread");
    let detail = snapshot(&opened, "新消息");
    let ViewKind::ScrollText { content, .. } =
        &inbox(&opened).views.expanded.bottom.as_ref().unwrap().kind
    else {
        panic!("长消息应使用连续滚动正文")
    };
    assert!(content.starts_with("@晚风 中文🌊") && content.ends_with('…'));
    follow(&host, &detail, "新消息");
    step(&host, "opened at");
    click(&host, &detail, "back");
    let home = snapshot(&step(&host, "absent unread"), "6 条未读消息");
    click(&host, &home, "at");
    let rows = snapshot(&step(&host, "absent unread"), "1 条未读消息");
    assert!(has(&rows, "旧的提及"));
    click(&host, &rows, "read:at");
    let cleared = snapshot(&step(&host, "absent unread"), "暂无未读消息");
    click(&host, &cleared, "back");
    snapshot(&step(&host, "absent unread"), "4 条未读消息");
    step(&host, "tick 60");
    assert!(lists(&host, &[&two]).is_empty());
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

fn login_before_reward(host: &PluginHost) {
    step(host, "absent nav");
    step(host, "absent reward");
    step(host, "home");
    step(host, "absent reward");
    step(host, NAV);
}

fn wait_for_reward(host: &PluginHost) {
    login_before_reward(host);
    assert!(step(host, UNSIGNED).is_empty());
    step(host, "absent reward");
}

#[test]
fn account_header_opens_home_and_settled_reward_updates_experience() {
    let f = signed_in();
    let mut host = f.start();
    step(
        &host,
        r#"nav {"code":0,"data":{"isLogin":true,"mid":555,"uname":"晚风","vipStatus":1,"level_info":{"current_level":5,"current_exp":28795,"next_exp":28800}}}"#,
    );
    step(&host, FEED);
    step(&host, DM);
    let home = snapshot(&lists(&host, &[]), "经验 28795 / 28800");
    let avatar = button(&home, "avatar");
    let images: Vec<_> = home
        .primitives
        .iter()
        .filter(|p| {
            matches!(p.paint, Paint::Image(..)) && p.parent_button.as_ref() == Some(&avatar.id)
        })
        .collect();
    let [face, badge] = images.as_slice() else {
        panic!("大会员头像应包含头像和角标")
    };
    assert!(!has(&home, "大会员") && badge.rect.width < face.rect.width);
    assert_eq!(badge.rect.right(), face.rect.right());
    assert_eq!(badge.rect.bottom(), face.rect.bottom());
    click(&host, &home, "avatar");
    let mut home = snapshot(&step(&host, "opened home"), "6 条未读消息");
    for label in ["晚风", "Lv.5", "经验 28795 / 28800", "6 条未读消息"] {
        follow(&host, &home, label);
        home = snapshot(&step(&host, "opened home"), "6 条未读消息");
    }
    click(&host, &home, "sign");
    wait_for_reward(&host);
    step(&host, "settle");
    step(&host, SIGNED);
    let settled = step(
        &host,
        r#"nav {"code":0,"data":{"isLogin":true,"mid":555,"uname":"晚风","level_info":{"current_level":6,"current_exp":28800,"next_exp":"--"}}}"#,
    );
    let home = snapshot(&settled, "经验 28800");
    assert!(has(&home, "Lv.6") && has(&home, "已签到"));
    assert!(!photo(&home, 64));
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn manual_sign_waits_for_settlement_and_ignores_cancelled_or_previous_day_results() {
    let f = signed_in();
    let mut host = f.start();
    let card = snapshot(&step(&host, NAV), "签到");
    step(&host, "absent reward");
    click(&host, &card, "sign");
    wait_for_reward(&host);
    relogin(&mut host);
    step(&host, "!settle");
    step(&host, "absent reward");

    let card = snapshot(&step(&host, NAV), "签到");
    click(&host, &card, "sign");
    wait_for_reward(&host);
    step(&host, "settle");
    step(&host, "tick 64000");
    let card = snapshot(&step(&host, SIGNED), "签到");
    click(&host, &card, "sign");
    wait_for_reward(&host);
    step(&host, "settle");
    snapshot(&step(&host, SIGNED), "已签到");
    step(&host, "absent log");
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn sign_distinguishes_request_errors_and_accepts_todays_login_reward() {
    let f = signed_in();
    let mut host = f.start();
    let mut card = snapshot(&step(&host, NAV), "签到");
    for (reply, reason) in [
        ("reward timeout", "签到 · 请求超时"),
        (
            r#"reward {"code":-412,"message":"private"}"#,
            "签到 · 错误码 -412",
        ),
        (r#"reward {"code":0,"data":{}}"#, "签到 · 响应异常"),
    ] {
        click(&host, &card, "sign");
        login_before_reward(&host);
        if reply == "reward timeout" {
            step(&host, reply);
            step(&host, "settle");
        }
        card = snapshot(&step(&host, reply), reason);
        step(&host, "absent home");
        step(&host, "absent settle");
    }
    click(&host, &card, "sign");
    wait_for_reward(&host);
    step(&host, "settle");
    step(&host, UNSIGNED);
    let result = step(
        &host,
        r#"log {"code":0,"data":{"list":[{"reason":"登录奖励","time":"2023-11-15 06:13:21","delta":5}]}}"#,
    );
    snapshot(&result, "已签到");
    step(&host, "absent home");
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
fn local_history_recovers_after_timeout_and_survives_settings_and_account_changes() {
    let f = files(false);
    fs::write(
        f.dir.join("config.toml"),
        "[plugins.bilibili.settings]\naccount={slot='demo'}\nauto_sign=true\n",
    )
    .unwrap();
    let mut host = f.start();
    step(&host, NAV);
    step(&host, "a.jpg@128w_128h_1c.jpg timeout");
    login_before_reward(&host);
    step(&host, SIGNED);
    step(&host, NAV);
    step(&host, "absent home");
    step(&host, DM);
    step(&host, FEED);
    snapshot(&lists(&host, &[AT, LIKE, SESSION]), "6 条未读消息");
    step(&host, "tick 60");
    assert!(lists(&host, &[AT, LIKE, SESSION]).is_empty());
    let first = step(&host, "a.jpg@128w_128h_1c.jpg png");
    let [HostCommand::Upsert(activity)] = first.as_slice() else {
        panic!("首次未读不弹窗")
    };
    for view in [
        compact(&activity.views, None),
        layout::minimal(&activity.views, None, &Monospace),
    ] {
        let [avatar, dot] = view.primitives.as_slice() else {
            panic!("收起时只应显示头像和未读红点")
        };
        assert!(photo(&view, 1));
        assert!(matches!(dot.paint, Paint::Progress(p) if p.color == Some(Color::rgb(0xDC2434))));
        assert_eq!(dot.id, NodeId::Stable(Identity::Key("counter".into())));
        assert_eq!(dot.rect.right(), avatar.rect.right());
        assert_eq!(dot.rect.y, avatar.rect.y);
    }
    let full = snapshot(&first, "6 条未读消息");
    assert!(!compact(&activity.views, Some(&full)).has_elements());
    assert!(has(&full, "已签到"));
    click(&host, &full, "like");
    let rows = snapshot(&step(&host, "absent unread"), "晚风随拍");
    click(&host, &rows, "row:like:56:1700000080");
    let like = snapshot(&step(&host, "absent unread"), "年糕");
    follow(&host, &like, "晚风随拍");
    snapshot(
        &step(&host, "opened https://message.bilibili.com/#/love/56"),
        "无法打开浏览器",
    );
    click(&host, &like, "back");
    let rows = snapshot(&step(&host, "absent unread"), "晚风随拍");
    click(&host, &rows, "back");
    snapshot(&step(&host, "absent unread"), "5 条未读消息");
    step(&host, "tick 60");
    click(&host, &full, "refresh");
    step(&host, NAV);
    lists(&host, &[AT, LIKE, "get_sessions timeout"]);
    snapshot(&step(&host, "get_sessions timeout"), "私信 · 请求超时");
    step(&host, "tick 60");
    step(&host, "absent nav");
    let next = SESSION.replace("0993", "0997");
    lists(&host, &[AT, LIKE, &next]);
    step(
        &host,
        r#"fetch_session_msgs {"code":0,"data":{"messages":[
        {"sender_uid":123,"timestamp":1700000080,"msg_seqno":9007199254740997,"msg_type":1,"content":"{\"content\":\"周六看展吗？\"}"},
        {"sender_uid":555,"timestamp":1700000079,"msg_seqno":9007199254740996,"msg_type":1,"content":"{\"content\":\"我的消息\"}"},
        {"sender_uid":123,"timestamp":1700000078,"msg_seqno":9007199254740995,"msg_status":1,"msg_type":1,"content":"{\"content\":\"已撤回\"}"},
        {"sender_uid":123,"timestamp":1700000077,"msg_seqno":9007199254740994,"msg_type":1,"content":"{\"content\":\"早上好\"}"}
    ]}}"#,
    );
    let more = step(&host, r#"cards {"code":0,"data":{"123":{"name":"海盐"}}}"#);
    let full = snapshot(&more, "7 条未读消息");
    let (a, view) = alert(&more, "whisper");
    assert_eq!(a.views.expanded.size, ExpandedSize::M);
    assert!(has(&view, "海盐") && has(&view, "周六看展吗？"));
    activate(&host, a);
    snapshot(
        &step(
            &host,
            "opened https://message.bilibili.com/#/whisper/mid123",
        ),
        "6 条未读消息",
    );
    click(&host, &full, "whisper");
    let rows = snapshot(&step(&host, "absent unread"), "早上好");
    click(&host, &rows, "read:whisper");
    snapshot(&step(&host, "absent unread"), "暂无未读消息");
    // 重新登录同一个账号。服务端仍有旧计数，本地已读不复活，正文也能回看。
    let mut cfg = host.plugins()[0].settings.clone();
    relogin(&mut host);
    step(&host, NAV);
    step(&host, FEED);
    step(
        &host,
        r#"single_unread {"code":0,"data":{"follow_unread":0,"unfollow_unread":0}}"#,
    );
    let restored = snapshot(&lists(&host, &[AT, LIKE, &next]), "2 条未读消息");
    click(&host, &restored, "whisper");
    snapshot(&step(&host, "absent unread"), "周六看展吗？");
    login_before_reward(&host);
    step(&host, SIGNED);
    step(&host, NAV);
    cfg.insert("whisper".into(), false.into());
    // SAFETY: 当前代只热应用开关，不更换代码或模块。
    unsafe { host.update_settings("bilibili", cfg, None) }.unwrap();
    snapshot(&step(&host, "absent get_sessions"), "2 条未读消息");
    lists(&host, &[AT, LIKE, "get_sessions skip"]);
    // 起始时间为北京时间 06:13:20；本地时区不影响午夜判定。
    step(&host, "tick 64000");
    wait_for_reward(&host);
    step(&host, "tick 60");
    step(&host, "absent nav");
    step(&host, "settle");
    step(&host, UNSIGNED);
    // 北京时间已是 16 日，昨日的登录奖励和今日的观看奖励都不能确认签到。
    let failed = step(
        &host,
        r#"log {"code":0,"data":{"list":[
            {"reason":"观看视频奖励","time":"2023-11-16 00:01:00","delta":5},
            {"reason":"登录奖励","time":"2023-11-15 06:13:20","delta":5}
        ]}}"#,
    );
    step(&host, "tick 60");
    step(&host, "absent nav");
    click(&host, &snapshot(&failed, "签到未确认，请稍后重试"), "sign");
    // 首页不可达时仍可从原登录会话确认任务。
    step(&host, "home timeout");
    step(&host, NAV);
    snapshot(&step(&host, SIGNED), "已签到");
    assert!(
        step(&host, r#"at {"code":-101}"#)
            .iter()
            .any(|c| matches!(c, HostCommand::End(_)))
    );
    step(&host, "idle");
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}

#[test]
#[ignore = "手动验证真实二维码和首次轮询；不显示二维码、不确认登录、不接收凭据"]
fn live_qr_and_cancel() {
    let f = files(true);
    // 只报告真实轮询是否返回未扫码，二维码、轮询键和响应内容不传出测试 VM。
    let path = f.dir.join("plugins/bilibili.lua");
    let mut entry = fs::read_to_string(&path).unwrap();
    entry.push_str(
        r#"
local decode = bili.decode
bili.decode = function(...)
    local r, err = decode(...)
    if r and r.status == 86101 then island.activity { id = "unscanned" } end
    return r, err
end
"#,
    );
    fs::write(path, entry).unwrap();
    let mut host = f.start();
    let s = host.router().open_preferences("bilibili").unwrap().unwrap();
    assert!(s.action(account(&s, "登录后"), None));
    let cancel = account(&s, "二维码");
    assert!(
        matches!(host.recv_timeout(std::time::Duration::from_secs(12)),
        Some(HostCommand::Upsert(s)) if s.id.id.as_ref() == "unscanned")
    );
    assert!(s.action(cancel, None));
    account(&s, "登录后");
    drop(s);
    assert_eq!(host.unload("bilibili"), UnloadResult::Exited);
}
