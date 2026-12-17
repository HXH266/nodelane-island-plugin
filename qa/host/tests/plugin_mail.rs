//! 真宿主、LuaJIT 和偏好页。邮件与剪贴板用合成数据，TLS 测试只连接回环地址。
#[path = "common/appdata.rs"]
mod appdata;
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/forms.rs"]
mod forms;
#[allow(dead_code, reason = "复用消息插件的点击和回执夹具")]
#[path = "common/inbox.rs"]
mod inbox;
#[path = "common/prefs.rs"]
mod prefs;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "复用插件夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use forms::{collection, rows};
use inbox::{activity, button, click, compact, expanded, press, step};
use island_core::{
    activity::{ActivitySnapshot, HostCommand},
    arbiter::Owner,
    layout::{Layout, Paint},
    prefs::{PrefsNode, SettingValue},
    view::{Color, Rect},
};
use island_script::{PluginEvent, PluginHost, UnloadResult, package};
use prefs::page;
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    sync::{LazyLock, mpsc},
    time::Duration,
};
use support::{Fixture, next};

const ICONS: [&str; 6] = ["icon", "qq", "netease", "exmail", "gmail", "icloud"];

fn files(config: &str, fixture: &str) -> Fixture {
    const MODULES: [&str; 2] = ["mail", "clipboard"];
    static DLL: LazyLock<std::path::PathBuf> = LazyLock::new(|| cdylib::build(&MODULES, false));
    let f = Fixture::new();
    let dir = f.dir.join("plugins/mail");
    fs::create_dir_all(dir.join("island")).unwrap();
    for name in MODULES {
        fs::copy(
            DLL.join(format!("island_{name}.dll")),
            dir.join(format!("island/{name}.dll")),
        )
        .unwrap();
    }
    let (head, body) = include_str!("../../../plugins/mail.lua")
        .split_once("]]")
        .unwrap();
    fs::write(dir.join("init.lua"), format!("{head}]]\n{fixture}\n{body}")).unwrap();
    fs::create_dir(dir.join("mail.store")).unwrap();
    for name in ICONS {
        let path = format!("mail.store/{name}.png");
        fs::copy(format!("../../plugins/{path}"), dir.join(path)).unwrap();
    }
    fs::write(f.dir.join("config.toml"), config).unwrap();
    f
}

fn snapshot(host: &PluginHost) -> Box<ActivitySnapshot> {
    match next(host) {
        HostCommand::Upsert(s) => s,
        other => panic!("收件箱发布失败：{other:?}"),
    }
}

fn has(view: &Layout, text: &str) -> bool {
    view.primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.contains(text)))
}

fn has_code(view: &Layout) -> bool {
    view.primitives.iter().any(|p| {
        matches!(&p.paint, Paint::Text(t)
            if &*t.text.content == "012345" && t.text.color == Some(Color::rgb(0x58E1C2))
            && t.text.spans.iter().all(|s| !s.highlight))
    })
}

fn logo_hash(name: &str) -> u64 {
    let bytes = fs::read(format!("../../plugins/mail.store/{name}.png")).unwrap();
    island_script::decode_image(&bytes, None)
        .unwrap()
        .source_hash
}

fn inbox_view(s: &ActivitySnapshot, logo: Option<u64>, unread: bool) -> Layout {
    assert_eq!(s.active, unread);
    assert_eq!(s.views.minimal, s.views.compact_leading);
    assert_eq!(s.views.minimal, s.views.compact_vertical);
    let folded = compact(&s.views, None);
    let view = expanded(&s.views);
    assert_eq!(folded.primitives.len(), 1 + usize::from(unread));
    let icon = &folded.primitives[0];
    assert_eq!((icon.rect.width, icon.rect.height), (22., 22.));
    if let Some(hash) = logo {
        assert!(matches!(&icon.paint, Paint::Image(i, _) if i.source_hash == hash));
    } else {
        assert!(matches!(&icon.paint, Paint::Canvas(c) if !c.ops.is_empty()));
        assert!(
            view.primitives
                .iter()
                .any(|p| p.paint == icon.paint && (p.rect.width, p.rect.height) == (44., 44.))
        );
    }
    if unread {
        let dot = &folded.primitives[1];
        assert!(
            matches!(dot.paint, Paint::Progress(p) if p.color == Some(Color::SEMANTIC_DESTRUCTIVE))
        );
        assert_eq!((dot.rect.width, dot.rect.height, dot.radius), (8., 8., 4.));
    }
    view
}

fn circle_rect(view: &Layout, key: &str) -> Rect {
    let button = button(view, key);
    assert_eq!(
        (button.rect.width, button.rect.height, button.radius),
        (36., 36., 18.),
        "{key}"
    );
    button.rect
}

#[test]
fn blank_install_previews_and_custom_account_store_only_a_slot() {
    // 从签名包加载发行 DLL，并核对运行时才会用到的服务商图标。
    let f = Fixture::new();
    let dir = f.dir.join("plugins/mail");
    fs::create_dir(&dir).unwrap();
    let bytes = fs::read("../../plugins/packages/mail-0.1.7.island").unwrap();
    let verified = package::verify_package(&bytes).unwrap();
    package::extract(&bytes, &verified, &dir).unwrap();
    for name in ICONS {
        let path = format!("mail.store/{name}.png");
        assert_eq!(
            fs::read(dir.join(&path)).unwrap(),
            fs::read(format!("../../plugins/{path}")).unwrap()
        );
    }
    let (mut host, rx) = f.start_with_drafts();
    let empty = inbox_view(&snapshot(&host), None, false);
    assert!(has(&empty, "添加邮箱"));
    for (channel, text) in [
        ("inbox", "028641"),
        ("code", "028641"),
        ("newmail", "骑行路线"),
        ("feedback", "已复制"),
    ] {
        preview::check(&host, "mail", channel, text);
    }
    let session = host.router().open_preferences("mail").unwrap().unwrap();
    forms::press(&session, &page(&session), "添加邮箱");
    let mut edit = page(&session);
    for (name, value) in [
        ("邮箱服务", "custom"),
        ("邮箱地址", "me@example.org"),
        ("IMAP 服务器", "imap.example.org"),
        ("授权码或应用专用密码", "fixture-private"),
    ] {
        edit = forms::change(
            &session,
            rows(&edit),
            name,
            SettingValue::String(value.into()),
        );
    }
    assert!(!format!("{edit:?}").contains("fixture-private"));
    forms::press(&session, &edit, "保存");
    let draft = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!draft.settings.to_string().contains("fixture-private"));
    let slot = draft.settings["accounts"][0]["password"].as_str().unwrap();
    assert_eq!(
        draft.secrets[slot].as_deref(),
        Some(b"fixture-private".as_slice())
    );
    drop(session);
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

const ACCOUNT: &str = r#"
[plugins.mail.settings]
accounts = [{ id = "a", provider = "qq", email = "test@qq.com", password = "slot" }]
unread_only = false
"#;

const MOCK: &str = r#"
local native, ready, tick, pending, value, copied, fail = require "island.mail"
local seen = {}
local on = island.on
island.on = function(name, fn)
    if name == "island.mail.ready" then ready = fn end
    return on(name, fn)
end
island.every = function(ms, fn)
    assert(ms == 30000)
    tick = fn
    return {cancel = function() tick = nil end}
end
island.secrets.has = function(key) return key == "slot" end
island.secrets.get = function(key) assert(key == "slot"); return "test-only" end
require("island.clipboard").write = function(text)
    assert(text == "012345")
    if fail then return nil, "busy" end
    copied = text
    return true
end
native.open = function(opts)
    assert(opts.user == "test@qq.com" and opts.password == "test-only")
    assert(opts.host == "imap.qq.com" and opts.port == 993)
    pending = true
    return { refresh = function() assert(not pending); pending = true; return true end,
        mark_read = function(_, validity, uid)
            assert(not pending and not island.settings.code_only)
            pending = uid .. " " .. validity
            return true
        end,
        poll = function()
            assert(pending)
            if not value then return end
            pending = false
            if type(value) == "string" then return nil, value end
            return value
        end,
        close = function() pending = false end }
end
native.test = native.open
island.on("step", function(command)
    if command == "tick" then tick()
    elseif command == "busy" then fail = true
    elseif command == "retry" then assert(not copied and not pending); fail = false
    elseif command == "copied" then assert(copied == "012345" and pending == "11 7")
    elseif command == "local copy" then assert(copied == "012345" and not pending)
    elseif command == "writing" then assert(pending == "10 7")
    elseif command == "writing after delete" then assert(pending == "12 7")
    elseif command == "idle" then assert(not pending)
    elseif command == "refreshing" then assert(pending == true)
    else
        -- m 为普通信，w 为宽字符验证码，裸 UID 为数字验证码。
        local list, epoch = command:match("^([mw%d,]*) (%d+)$")
        value = command
        if list then
            value = {validity = tonumber(epoch)}
            for kind, uid in list:gmatch("([mw]?)(%d+)") do
                local key = uid .. " " .. epoch
                if pending == key then seen[key] = true end
                local code = kind == "w" and "WWWWWWW1" or kind == "" and "012345" or nil
                value[#value + 1] = {uid = tonumber(uid), unread = not seen[key], time = 1700000000,
                    sender = "示例", address = "demo@example.org", recipient = "alias@qq.com",
                    subject = code and "登录" or "普通邮件", body = code and "验证码 " .. code or "普通正文", code = code}
            end
        end
        ready()
        value = nil
    end
    island.activity { id = "receipt" }
end)
"#;

#[test]
fn testing_a_saved_account_reports_the_failure_without_changing_the_inbox() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    step(&host, "10 7");
    let session = host.router().open_preferences("mail").unwrap().unwrap();
    let home = page(&session);
    assert!(rows(&home).iter().any(|node| matches!(node.content(),
        PrefsNode::ManagedSettingsSection { keys: Some(keys), .. } if keys.iter().any(|k| k == "code_only"))));
    let (items, _) = collection(&home);
    assert!(session.action(items[0].on_edit.clone().unwrap(), None));
    let mut edit = page(&session);
    for (reply, expected) in [
        ("tls", "TLS 握手失败"),
        ("timeout", "连接超时"),
        ("auth", "登录被拒"),
        ("mailbox", "已登录，无法打开收件箱"),
        ("10 7", "连接成功"),
        ("private-server-response", "连接中断"),
    ] {
        forms::press(&session, &edit, "测试连接");
        assert!(page(&session).subview.as_ref().unwrap().footer_actions[0].loading);
        assert!(step(&host, reply).is_empty());
        edit = page(&session);
        assert!(forms::notice(rows(&edit), expected), "{reply}");
    }
    assert!(!format!("{edit:?}").contains("private-server-response"));
    drop(session);
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn reading_during_refresh_survives_collapse_and_reopen_or_reports_denial() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let qq = Some(logo_hash("qq"));
    assert!(!activity(&step(&host, " 7")).active);
    step(&host, "tick");
    let home = inbox_view(activity(&step(&host, "10 7")), qq, true);
    assert!(has_code(&home));
    step(&host, "tick");
    click(&host, &home, "open:a:7:10");
    let header = inbox_view(activity(&step(&host, "refreshing")), qq, false);
    assert!(has_code(&header));
    assert!(has(&header, "demo@example.org") && has(&header, "alias@qq.com"));
    let body = header
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::ScrollText(t) if &*t.content == "验证码 012345"))
        .unwrap();
    let back = circle_rect(&header, "back");
    assert_eq!(back.x, body.rect.x);
    let text = |label: &str| {
        header
            .primitives
            .iter()
            .find(|p| matches!(&p.paint, Paint::Text(t) if &*t.text.content == label))
            .unwrap()
            .rect
    };
    let title = text("登录");
    assert_eq!(back.y, title.y);
    assert_eq!(title.x, text("发件人").x);
    assert_eq!(title.x, text("收件人").x);

    // 收起后收到的旧快照不能恢复红点，服务器明确拒绝写入才恢复。
    assert!(host.send("mail", PluginEvent::Presentation("inbox".into(), None)));
    assert!(!activity(&step(&host, "10 7")).active);
    step(&host, "writing");
    let denied = inbox_view(activity(&step(&host, "mark_read")), qq, true);
    assert!(has(&denied, "无法同步已读"));

    // 重连后立即阅读并返回，再重建会话，确认已读来自服务器。
    step(&host, "tick");
    let home = expanded(&activity(&step(&host, "10 7")).views);
    click(&host, &home, "open:a:7:10");
    let header = expanded(&activity(&step(&host, "writing")).views);
    click(&host, &header, "back");
    assert!(!activity(&step(&host, "10 7")).active);
    step(&host, "tick");
    step(&host, "timeout");
    step(&host, "tick");
    assert!(!activity(&step(&host, "10 7")).active);
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn copy_and_recover_without_replaying_old_codes() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let silent = |reply| {
        let update = step(&host, reply);
        assert!(
            update
                .iter()
                .all(|cmd| !matches!(cmd, HostCommand::Alert(_))),
            "{reply}"
        );
        update
    };
    let initial = inbox_view(activity(&silent("10 7")), Some(logo_hash("qq")), false);
    assert!(has_code(&initial));
    assert!(
        !initial
            .primitives
            .iter()
            .any(|p| matches!(p.paint, Paint::Progress(_)))
    );
    step(&host, "idle");
    step(&host, "tick");
    let fresh = step(&host, "11 7");
    let alert = fresh
        .iter()
        .find_map(|cmd| match cmd {
            HostCommand::Alert(a) if &*a.channel == "code" => Some(a),
            _ => None,
        })
        .unwrap();
    let banner = expanded(&alert.views);
    assert!(has_code(&banner) && alert.clickable);
    step(&host, "busy");
    press(
        &host,
        Owner::Alert(alert.id.clone()),
        &banner,
        "copy:a:7:11",
    );
    let failed = step(&host, "retry");
    assert!(activity(&failed).active);
    assert!(
        failed.iter().any(
            |cmd| matches!(cmd, HostCommand::Alert(a) if has(&expanded(&a.views), "复制失败"))
        )
    );
    click(&host, &expanded(&activity(&failed).views), "copy:a:7:11");
    assert!(!activity(&step(&host, "copied")).active);
    assert!(step(&host, "11 7").is_empty());
    let refresh = |reply| {
        step(&host, "tick");
        silent(reply)
    };
    assert!(refresh("11 7").is_empty(), "原信未变，不重发快照");
    let cached = expanded(&activity(&refresh("timeout")).views);
    assert!(has_code(&cached) && has(&cached, "显示上次结果"));
    assert!(refresh("timeout").is_empty(), "重复故障不重发快照");
    let restored = refresh("11 7");
    let restored = activity(&restored);
    assert!(!restored.active && !has(&expanded(&restored.views), "超时"));
    assert!(!activity(&refresh("99 8")).active);
    refresh("auth");
    step(&host, "tick");
    step(&host, "idle");
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn code_only_silences_ordinary_mail_and_keeps_reads_local_across_restarts() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let settings = |host: &PluginHost, enabled: bool| {
        let mut cfg = host.plugins()[0].settings.clone();
        cfg.insert("code_only".into(), enabled.into());
        assert!(host.send("mail", PluginEvent::Settings(cfg)));
        step(host, "idle")
    };
    let alerts = |batch: &[HostCommand], channel: &str| {
        batch
            .iter()
            .any(|cmd| matches!(cmd, HostCommand::Alert(a) if &*a.channel == channel))
    };
    let silent = |batch: &[HostCommand]| {
        assert!(!batch.iter().any(|cmd| matches!(cmd, HostCommand::Alert(_))));
        let view = inbox_view(activity(batch), Some(logo_hash("qq")), false);
        assert!(
            !view
                .primitives
                .iter()
                .any(|p| matches!(p.paint, Paint::Progress(_)))
        );
        view
    };

    // 初次导入只建立本机起点。打开开关时也要撤回已弹出的普通邮件。
    let initial = silent(&step(&host, "m10,9 7"));
    assert!(has_code(&initial) && has(&initial, "普通邮件"));
    step(&host, "tick");
    let ordinary = step(&host, "m11,m10,9 7");
    assert!(alerts(&ordinary, "newmail") && activity(&ordinary).active);
    let enabled = settings(&host, true);
    assert!(
        enabled
            .iter()
            .any(|cmd| matches!(cmd, HostCommand::Dismiss(_)))
    );
    let hidden = silent(&enabled);
    assert!(has_code(&hidden) && !has(&hidden, "普通邮件"));

    // 只显示验证码：普通邮件不显示也不弹窗，验证码复制只在本机标为已读。
    step(&host, "tick");
    let quiet = silent(&step(&host, "m12,m11,9 7"));
    assert!(has_code(&quiet) && !has(&quiet, "普通邮件"));
    click(&host, &quiet, "copy:a:7:9");
    assert!(!activity(&step(&host, "local copy")).active);

    // 同批最新的普通信不遮挡验证码。复制后服务器持续返回未读，也不能再亮红点。
    step(&host, "tick");
    let mixed = step(&host, "m14,13 7");
    assert!(alerts(&mixed, "code") && !alerts(&mixed, "newmail"));
    assert!(activity(&mixed).active);
    let mixed_view = expanded(&activity(&mixed).views);
    assert!(has_code(&mixed_view) && !has(&mixed_view, "普通邮件"));
    click(&host, &mixed_view, "copy:a:7:13");
    assert!(!activity(&step(&host, "local copy")).active);
    step(&host, "tick");
    assert!(step(&host, "m14,13 7").is_empty());
    silent(&settings(&host, false));
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
    drop(host);

    let mut host = f.start();
    silent(&step(&host, "m14,13 7"));
    step(&host, "tick");
    let next = step(&host, "m15,m14 7");
    assert!(activity(&next).active && alerts(&next, "newmail"));
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
    drop(host);

    // 重启时不能把普通模式的新未读吞掉，也不能再弹一次。
    let mut host = f.start();
    let restored = step(&host, "m15,m14 7");
    assert!(activity(&restored).active && !alerts(&restored, "newmail"));
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn unread_only_and_deleting_a_notification_only_change_the_local_view() {
    let f = files(
        r#"[plugins.mail.settings]
accounts = [{ id = "a", provider = "qq", email = "test@qq.com", password = "slot" }]
"#,
        MOCK,
    );
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let initial = inbox_view(activity(&step(&host, "10 7")), Some(logo_hash("qq")), false);
    assert!(!has_code(&initial));
    step(&host, "tick");
    let fresh = step(&host, "11 7");
    let list = inbox_view(activity(&fresh), Some(logo_hash("qq")), true);
    assert!(has_code(&list));
    click(&host, &list, "delete:a:7:11");
    let after = step(&host, "idle");
    assert!(
        after
            .iter()
            .any(|cmd| matches!(cmd, HostCommand::Dismiss(_)))
    );
    assert!(!activity(&after).active);
    let hidden = inbox_view(activity(&after), Some(logo_hash("qq")), false);
    assert!(!has_code(&hidden));
    step(&host, "tick");
    assert!(step(&host, "11 7").is_empty());
    let mut cfg = host.plugins()[0].settings.clone();
    cfg.insert("unread_only".into(), false.into());
    assert!(host.send("mail", PluginEvent::Settings(cfg)));
    let shown = step(&host, "idle");
    let view = inbox_view(activity(&shown), Some(logo_hash("qq")), false);
    assert!(has_code(&view));

    // 刷新占用连接时先阅读再删除，删除不能取消已排队的阅读同步。
    step(&host, "tick");
    let fresh = step(&host, "w12 7");
    let banner = fresh
        .iter()
        .find_map(|cmd| match cmd {
            HostCommand::Alert(a) if &*a.channel == "code" => Some(expanded(&a.views)),
            _ => None,
        })
        .unwrap();
    assert!(button(&banner, "copy:a:7:12").rect.width >= 115.);
    step(&host, "tick");
    click(&host, &expanded(&activity(&fresh).views), "open:a:7:12");
    let detail = expanded(&activity(&step(&host, "refreshing")).views);
    let delete = circle_rect(&detail, "delete:a:7:12");
    let copy = button(&detail, "copy:a:7:12").rect;
    assert!(has(&detail, "WWWWWWW1"));
    assert!(copy.right() <= delete.x && copy.width >= 115.);
    click(&host, &detail, "delete:a:7:12");
    let hidden = step(&host, "refreshing");
    assert!(!has(&expanded(&activity(&hidden).views), "WWWWWWW1"));
    step(&host, "w12 7");
    step(&host, "writing after delete");
    step(&host, "w12 7");
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn distinct_mailboxes_can_share_the_same_uid_and_switch_views() {
    let f = files(
        r#"[plugins.mail.settings]
unread_only = false
accounts = [
    { id="1", provider="163", email="a@163.com", password="s1" },
    { id="2", provider="126", email="b@126.com", password="s2" },
    { id="3", provider="exmail", email="c@example.org", password="s3" },
    { id="4", provider="gmail", email="d@gmail.com", password="s4" },
    { id="5", provider="icloud", email="e@icloud.com", password="s5" },
    { id="6", provider="custom", email="f@example.org", username="alias", host="imap.example.org", port=9993, password="s6" },
    { id="7", provider="qq", email="g@qq.com", password="disabled", enabled=false },
]"#,
        r#"
        local expected = {
            ["imap.163.com"] = "a@163.com", ["imap.126.com"] = "b@126.com",
            ["imap.exmail.qq.com"] = "c@example.org", ["imap.gmail.com"] = "d@gmail.com",
            ["imap.mail.me.com"] = "e", ["imap.example.org"] = "alias",
        }
        island.secrets.get = function(slot)
            assert(slot ~= "disabled")
            return slot == "s4" and "app pass" or "test"
        end
        require("island.mail").open = function(opts)
            assert(expected[opts.host] == opts.user)
            assert(opts.password == (opts.host == "imap.gmail.com" and "apppass" or "test"))
            assert(opts.port == (opts.user == "alias" and 9993 or 993))
            expected[opts.host] = nil
            return { close = function() end, mark_read = function(_, validity, uid)
                assert(opts.user == "a@163.com" and validity == 1 and uid == 1)
                return true
            end, poll = function()
                return { validity=1, { uid=1, unread=true, time=1700000000, sender=opts.user,
                    address="demo@example.org", subject="周末来信", body="正文" } }
            end }
        end
        island.on("step", function() assert(not next(expected)); island.activity {id="receipt"} end)
        "#,
    );
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    assert!(host.send(
        "mail",
        PluginEvent::Custom {
            name: "island.mail.ready".into(),
            payload: None,
        }
    ));
    let batch = step(&host, "ready");
    let mut list = inbox_view(activity(&batch), None, false);
    assert!(!has(&list, "封未读"));
    for key in ["next", "refresh", "settings"] {
        circle_rect(&list, key);
    }
    let netease = Some(logo_hash("netease"));
    // 自定义账号和最后切回的合并收件箱共用透明信封。
    for logo in [
        netease,
        netease,
        Some(logo_hash("exmail")),
        Some(logo_hash("gmail")),
        Some(logo_hash("icloud")),
        None,
        None,
    ] {
        click(&host, &list, "next");
        list = inbox_view(activity(&step(&host, "next")), logo, false);
    }
    assert!(has(&list, "收件箱"));
    click(&host, &list, "open:1:1:1");
    let detail = expanded(&activity(&step(&host, "read")).views);
    assert!(has(&detail, "a@163.com") && has(&detail, "收件人"));
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn native_tls_timeout_retry_and_unload_during_handshake() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = format!(
        r#"[plugins.mail.settings]
accounts = [{{ id="a", provider="custom", email="test@example.org", host="127.0.0.1", port={port}, password="slot" }}]"#
    );
    let f = files(
        &config,
        r#"
        island.secrets.get = function() return "test-only" end
        local m = require "island.mail"
        assert(select(2, m.open({host="https://example.org", user="test", password="test"})) == "invalid")
        assert(select(2, m.open({host="127.0.0.1", user="test", password="bad\r\ncommand"})) == "invalid")
        local open = m.open
        m.open = function(opts)
            m.open = open
            local port = opts.port
            for _, invalid in ipairs({0, 65536, 1.5, "993"}) do
                opts.port = invalid
                assert(select(2, open(opts)) == "invalid")
            end
            opts.port, opts.timeout_ms = port, 500
            local s = assert(open(opts))
            assert(select(2, s:refresh()) == "busy")
            assert(select(2, s:mark_read(1, 1)) == "busy")
            for _, invalid in ipairs({0, 4294967296, 1.5, "1"}) do
                assert(select(2, s:mark_read(1, invalid)) == "invalid")
            end
            assert(select(2, s:mark_read(0, 1)) == "invalid")
            return s
        end
    "#,
    );
    let (tx, rx) = mpsc::channel();
    // 分别模拟握手超时、误连明文端口、握手中卸载。三次都须先发 TLS ClientHello。
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut header = [0; 3];
            socket.read_exact(&mut header).unwrap();
            assert_eq!(header[..2], [22, 3]);
            tx.send(socket).unwrap();
        }
    });
    let mut host = f.start();
    let _loading = snapshot(&host);
    let _first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let timeout = expanded(&snapshot(&host).views);
    assert!(has(&timeout, "超时"));
    click(&host, &timeout, "refresh");
    let mut second = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let _loading = snapshot(&host);
    second.write_all(b"* OK plaintext\r\n").unwrap();
    second.shutdown(std::net::Shutdown::Write).unwrap();
    let failed = expanded(&snapshot(&host).views);
    assert!(has(&failed, "TLS 握手失败"));
    click(&host, &failed, "refresh");
    let _third = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
    server.join().unwrap();
}
