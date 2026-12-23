//! 真宿主、LuaJIT 和偏好页。邮件与剪贴板用合成数据，TLS 测试只连接回环地址。
#[path = "common/appdata.rs"]
mod appdata;
#[path = "common/cdylib.rs"]
mod cdylib;
#[allow(dead_code, reason = "邮件测试只复用表单夹具的 collection 和 rows")]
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
    layout::{Identity, Layout, NodeId, Paint},
    prefs::{ActionId, PrefsInput, PrefsNode, SettingValue},
    stage::{StageEvent, TextEdit},
    view::{Color, EditorEvent, Rect, SymbolId},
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
    let (head, body) = include_str!("../../../plugins/mail/init.lua")
        .split_once("]]")
        .unwrap();
    fs::write(dir.join("init.lua"), format!("{head}]]\n{fixture}\n{body}")).unwrap();
    fs::create_dir(dir.join("mail.store")).unwrap();
    for name in ICONS {
        fs::copy(
            format!("../../plugins/mail/assets/{name}.png"),
            dir.join(format!("mail.store/{name}.png")),
        )
        .unwrap();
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
    let bytes = fs::read(format!("../../plugins/mail/assets/{name}.png")).unwrap();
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
    if key.starts_with("dismiss:") {
        assert!(
            matches!(&button.paint, Paint::Button(b) if b.accessible_name.as_deref() == Some("关闭邮件通知"))
        );
        assert!(view.primitives.iter().any(|p| p.parent_button.as_ref() == Some(&button.id)
            && matches!(&p.paint, Paint::Symbol(s) if Some(s.id) == SymbolId::parse("Dismiss"))));
    }
    assert_eq!(
        (button.rect.width, button.rect.height, button.radius),
        (36., 36., 18.),
        "{key}"
    );
    button.rect
}

fn text_rect(view: &Layout, label: &str) -> Rect {
    view.primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::Text(t) if &*t.text.content == label))
        .unwrap_or_else(|| panic!("缺少文本：{label}"))
        .rect
}

fn logo_rect(view: &Layout) -> Rect {
    view.primitives
        .iter()
        .find(|p| matches!(p.paint, Paint::Image(..)))
        .expect("缺少邮箱图标")
        .rect
}

const CONNECT_MOCK: &str = r#"
local native, ready = require "island.mail"
local on = island.on
island.on = function(name, fn)
    if name == "island.mail.ready" then ready = fn end
    return on(name, fn)
end
island.secrets.has = function() return false end
local function session()
    return { refresh = function() return true end, mark_read = function() return true end,
        close = function() end, poll = function() return { validity = 7 } end }
end
native.open = function() return session() end
native.watch = nil
native.test = function(opts)
    assert(opts.host == "imap.example.org" and opts.user == "me@example.org" and opts.password == "fixture-private")
    return session()
end
island.on("step", function(command)
    if command == "ready" then ready() end
    island.activity { id = "receipt" }
end)
"#;

#[test]
fn blank_install_previews_and_custom_account_store_only_a_slot() {
    // 从签名包加载发行 DLL，并核对运行时才会用到的服务商图标。
    let f = Fixture::new();
    let dir = f.dir.join("plugins/mail");
    fs::create_dir(&dir).unwrap();
    let bytes = fs::read("../../packages/mail-0.1.19.island").unwrap();
    let verified = package::verify_package(&bytes).unwrap();
    package::extract(&bytes, &verified, &dir).unwrap();
    let source = fs::read_to_string(dir.join("init.lua")).unwrap();
    let (head, body) = source.split_once("]]").unwrap();
    fs::write(
        dir.join("init.lua"),
        format!("{head}]]\n{CONNECT_MOCK}\n{body}"),
    )
    .unwrap();
    for name in ICONS {
        assert_eq!(
            fs::read(dir.join(format!("mail.store/{name}.png"))).unwrap(),
            fs::read(format!("../../plugins/mail/assets/{name}.png")).unwrap()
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
    let chooser = page(&session);
    assert!(format!("{chooser:?}").contains("Outlook"));
    let choose = find_template_picker(&chooser.subview.as_ref().unwrap().children).unwrap();
    assert!(session.action(choose, Some(SettingValue::String("custom".into()))));
    let mut edit = page(&session);
    assert!(forms::input(rows(&edit), "收信分类").is_none());
    for (name, value) in [
        ("邮箱地址", "me@example.org"),
        ("IMAP 服务器", "imap.example.org"),
        ("密码或授权码", "fixture-private"),
    ] {
        let action = find_input(&edit.subview.as_ref().unwrap().children, name).unwrap();
        assert!(session.action(action, Some(SettingValue::String(value.into()))));
        edit = page(&session);
    }
    assert!(!format!("{edit:?}").contains("fixture-private"));
    forms::press(&session, &edit, "测试连接");
    assert!(page(&session).subview.as_ref().unwrap().footer_actions[0].loading);
    step(&host, "ready");
    edit = page(&session);
    assert!(format!("{edit:?}").contains("连接成功"));
    forms::press(&session, &edit, "保存");
    let draft = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!draft.settings.to_string().contains("fixture-private"));
    let slot = draft.settings["accounts"][0]["password"].as_str().unwrap();
    assert_eq!(
        draft.secrets[slot].as_deref(),
        Some(b"fixture-private".as_slice())
    );
    assert!(page(&session).subview.is_none());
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
local seen, sent, job_done, categories = {}, nil, false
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
    assert(opts.password == "test-only" and opts.port == 993)
    if opts.provider == "gmail" then
        assert(opts.host == "imap.gmail.com" and opts.user == "test@gmail.com")
        categories = opts.categories and table.concat(opts.categories, ",") or "all"
    else
        assert(opts.user == "test@qq.com" and opts.host == "imap.qq.com" and not opts.categories)
    end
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
-- 模拟 IDLE 的合并唤醒，测试账号不连接外部服务器。
local pushed = false
native.watch = function()
    return { poll = function() if pushed then pushed = false; return true end end,
        close = function() pushed = false end }
end
native.send = function(opts, message)
    assert(opts.host == "smtp.qq.com" and opts.port == 465 and opts.tls == "tls")
    assert(opts.user == "test@qq.com" and opts.password == "test-only")
    sent, job_done = message, false
    return { poll = function()
                 if not job_done then return end
                 return true
             end, close = function() end }
end
island.on("step", function(command)
    if command == "tick" then tick()
    elseif command == "push" then pushed = true; ready()
    elseif command == "mail-send" then job_done = true; ready()
    elseif command == "sent reply" then
        assert(sent.from == "test@qq.com" and sent.to == "reply@example.org"
            and sent.cc == "cc@example.org" and sent.bcc == "hidden@example.org")
        assert(sent.subject == "回复: 登录（答复）" and sent.body == "收到，谢谢！")
        assert(sent.in_reply_to == "<m10@example.org>"
            and sent.references == "<root@example.org> <m10@example.org>")
    elseif command == "sent forward" then
        assert(sent.from == "test@qq.com" and sent.to == "friend@example.org"
            and sent.cc == "" and sent.bcc == "")
        assert(sent.subject == "Fwd: 登录" and sent.in_reply_to == "" and sent.references == "")
        assert(sent.body:match("^%-%-%-%-%-%-%-%-%-%- 转发邮件 %-%-%-%-%-%-%-%-%-%-"))
        assert(sent.body:find("\n主题: 登录\n收件人: alias@qq.com\n\n验证码 012345", 1, true))
    elseif command == "sent new" then
        assert(sent.from == "test@qq.com" and sent.to == "you@example.org"
            and sent.cc == "copy@example.org" and sent.bcc == "")
        assert(sent.subject == "测试主题" and sent.body == "正文"
            and sent.in_reply_to == "" and sent.references == "")
    elseif command == "sent first line" then
        assert(sent.to == "you@example.org" and sent.cc == "copy@example.org")
        assert(sent.subject == "测试主题" and sent.body == "正文第一行：你好")
    elseif command == "busy" then fail = true
    elseif command == "retry" then assert(not copied and not pending); fail = false
    elseif command == "copied" then assert(copied == "012345" and pending == "11 7")
    elseif command == "local copy" then assert(copied == "012345" and not pending)
    elseif command == "writing" then assert(pending == "10 7")
    elseif command == "writing after dismiss" then assert(pending == "12 7")
    elseif command == "idle" then assert(not pending)
    elseif command == "refreshing" then assert(pending == true)
    elseif command:match("^categories ") then assert(command == "categories " .. categories and pending == true)
    elseif command == "receipt" then
    else
        -- m 为普通信，w 为宽字符验证码，裸 UID 为数字验证码。
        local list, epoch, high = command:match("^([mw%d,]*) (%d+) ?(%d*)$")
        value = command
        if list then
            value = {validity = tonumber(epoch), high = tonumber(high)}
            for kind, uid in list:gmatch("([mw]?)(%d+)") do
                local key = uid .. " " .. epoch
                if pending == key then seen[key] = true end
                local code = kind == "w" and "WWWWWWW1" or kind == "" and "012345" or nil
                local reply = code and tonumber(uid) == 10
                value[#value + 1] = {uid = tonumber(uid), unread = not seen[key], time = 1700000000,
                    sender = "示例", address = "demo@example.org", recipient = "alias@qq.com",
                    subject = code and "登录" or "普通邮件", body = code and "验证码 " .. code or "普通正文", code = code,
                    reply_to = reply and "reply@example.org" or "",
                    message_id = reply and "<m10@example.org>" or "",
                    references = reply and "<root@example.org>" or ""}
            end
        end
        ready()
        value = nil
    end
    island.activity { id = "receipt" }
end)
"#;

#[test]
fn gmail_categories_apply_per_account_and_do_not_replay_hidden_mail() {
    let f = files(&ACCOUNT.replace("qq", "gmail"), MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let (mut host, rx) = f.start_with_drafts();
    step(&host, "categories all");
    let initial = step(&host, "m10 7");
    click(
        &host,
        &expanded(&activity(&initial).views),
        "dismiss:a:7:10",
    );
    step(&host, "idle");
    let session = host.router().open_preferences("mail").unwrap().unwrap();
    let edit = |summary: &str, count| {
        let home = page(&session);
        let item = &collection(&home).0[0];
        assert!(item.subtitle.as_deref().unwrap().contains(summary));
        assert!(session.action(item.on_edit.clone().unwrap(), None));
        let edit = page(&session);
        let (node, _) = forms::input(rows(&edit), "收信分类").unwrap();
        let PrefsNode::Input {
            field: PrefsInput::MultiSelect { value, options, .. },
            ..
        } = node.content()
        else {
            panic!("缺少分类多选")
        };
        assert_eq!(value.len(), count);
        assert_eq!(
            options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
            ["主要", "社交", "推广", "动态", "论坛"]
        );
        edit
    };
    let pick = |nodes: &[PrefsNode], ids: &[&str]| {
        forms::change(
            &session,
            nodes,
            "收信分类",
            SettingValue::Array(
                ids.iter()
                    .map(|id| SettingValue::String((*id).into()))
                    .collect(),
            ),
        )
    };
    let save = |nodes: &[PrefsNode], ids: &[&str]| {
        forms::press(&session, &pick(nodes, ids), "保存");
        let draft = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(draft.secrets.is_empty());
        let mut cfg = host.plugins()[0].settings.clone();
        cfg.extend(draft.settings);
        assert!(host.send("mail", PluginEvent::Settings(cfg)));
    };
    let empty = pick(rows(&edit("全部分类", 5)), &[]);
    assert!(forms::notice(rows(&empty), "至少选择一个"));
    assert!(
        empty
            .subview
            .as_ref()
            .unwrap()
            .footer_actions
            .iter()
            .all(|a| a.disabled)
    );
    save(rows(&empty), &["primary", "updates"]);
    let switching = step(&host, "categories primary,updates");
    assert!(!activity(&switching).active);
    let silent = |cmd| {
        let batch = step(&host, cmd);
        assert!(!batch.iter().any(|c| matches!(c, HostCommand::Alert(_))));
        batch
    };
    // 连续两轮都没命中，整箱水位仍须推进，旧信稍后被移入分类也不能补弹。
    assert!(!activity(&silent(" 7 18")).active);
    step(&host, "push");
    assert!(silent(" 7 20").is_empty());
    step(&host, "tick");
    assert!(activity(&silent("m19 7 20")).active);
    step(&host, "tick");
    let failed = silent("category");
    let last = expanded(&activity(&failed).views);
    assert!(has(&last, "分类过滤不可用") && has(&last, "普通邮件"));
    step(&host, "tick");
    step(&host, "categories primary,updates");
    let batch = step(&host, "21 7 21");
    assert!(
        batch
            .iter()
            .any(|c| matches!(c, HostCommand::Alert(a) if &*a.channel == "code"))
    );
    let limited = edit("主要、动态", 2);
    save(
        rows(&limited),
        &["primary", "social", "promotions", "updates", "forums"],
    );
    let reset = step(&host, "categories all");
    assert!(reset.iter().any(|c| matches!(c, HostCommand::Dismiss(_))));
    // 全选恢复普通收信，之前关闭的邮件仍保留本机已读。
    let restored = silent("m10 7 21");
    assert!(!activity(&restored).active);
    assert!(has(&expanded(&activity(&restored).views), "普通邮件"));
    drop(session);
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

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
        ("proxy", "系统代理连接失败"),
        ("tls", "TLS 握手失败"),
        ("timeout", "连接超时"),
        ("auth", "登录被拒"),
        ("mailbox", "已登录，无法打开收件箱"),
        ("private-server-response", "连接中断"),
    ] {
        forms::press(&session, &edit, "测试连接");
        assert!(page(&session).subview.as_ref().unwrap().footer_actions[0].loading);
        assert!(step(&host, reply).is_empty());
        edit = page(&session);
        assert!(format!("{edit:?}").contains(expected), "{reply}");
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
    let forward = button(&header, "forward:a:7:10").rect;
    let dismiss = circle_rect(&header, "dismiss:a:7:10");
    let body = header
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::ScrollText(t) if &*t.content == "验证码 012345"))
        .unwrap();
    let back = button(&header, "back").rect;
    assert_eq!(back.x, body.rect.x);
    assert_eq!(dismiss.y, back.y);
    assert_eq!(dismiss.right(), body.rect.right());
    assert!(dismiss.x > forward.right() && dismiss.y < forward.y);
    let title = text_rect(&header, "登录");
    let logo = logo_rect(&header);
    assert!(back.right() < title.x && back.bottom() < logo.y && logo.right() <= back.right());
    for (label, value) in [("发件人", "demo@example.org"), ("收件人", "alias@qq.com")] {
        let name = text_rect(&header, label);
        let address = text_rect(&header, value);
        assert_eq!(name.x, body.rect.x);
        assert_eq!(address.x, title.x);
        assert_eq!(name.center().1, address.center().1);
    }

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
    let initial = inbox_view(activity(&silent("10 7")), Some(logo_hash("qq")), true);
    assert!(has_code(&initial));
    assert!(
        initial
            .primitives
            .iter()
            .any(|p| matches!(p.paint, Paint::Progress(_)))
    );
    step(&host, "idle");
    // 收信未结束时又有推送，即使首份快照没变化，也要再收一次。
    step(&host, "push");
    step(&host, "refreshing");
    step(&host, "push");
    assert!(silent("10 7").is_empty());
    step(&host, "refreshing");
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
    assert!(activity(&refresh("99 8")).active);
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

    // 首次同步已有未读会出现在收件箱，但不弹提醒；打开只显示验证码后隐藏普通邮件。
    let initial_batch = step(&host, "m10,9 7");
    assert!(
        !initial_batch
            .iter()
            .any(|cmd| matches!(cmd, HostCommand::Alert(_)))
    );
    let initial = inbox_view(activity(&initial_batch), Some(logo_hash("qq")), true);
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

    // 重启首轮漏掉最高 UID，稍后补回时仍应显示未读，但不能再弹一次。
    let mut host = f.start();
    assert!(!activity(&step(&host, "m14 7")).active);
    step(&host, "tick");
    let restored = step(&host, "m15,m14 7");
    assert!(activity(&restored).active && !alerts(&restored, "newmail"));
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn unread_only_and_dismissing_a_notification_only_change_the_local_view() {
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
    let initial = inbox_view(activity(&step(&host, "10 7")), Some(logo_hash("qq")), true);
    assert!(has_code(&initial));
    step(&host, "tick");
    let fresh = step(&host, "11 7");
    let list = inbox_view(activity(&fresh), Some(logo_hash("qq")), true);
    assert!(has_code(&list));
    click(&host, &list, "dismiss:a:7:11");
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
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
    drop(host);
    let mut host = f.start();
    assert!(!activity(&step(&host, "11 7")).active);
    let mut cfg = host.plugins()[0].settings.clone();
    cfg.insert("unread_only".into(), false.into());
    assert!(host.send("mail", PluginEvent::Settings(cfg)));
    let shown = step(&host, "idle");
    let view = inbox_view(activity(&shown), Some(logo_hash("qq")), false);
    assert!(has_code(&view));

    // 刷新占用连接时先阅读再关闭通知，不能取消已排队的阅读同步。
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
    let dismiss = circle_rect(&detail, "dismiss:a:7:12");
    let copy = button(&detail, "copy:a:7:12").rect;
    assert!(has(&detail, "WWWWWWW1"));
    assert!(copy.right() <= dismiss.x && copy.width >= 115.);
    click(&host, &detail, "dismiss:a:7:12");
    let hidden = step(&host, "refreshing");
    assert!(!has(&expanded(&activity(&hidden).views), "WWWWWWW1"));
    step(&host, "w12 7");
    step(&host, "writing after dismiss");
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
    { id="4", provider="gmail", email="d@gmail.com", password="s4", categories=["social"] },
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
        local native = require "island.mail"
        local category = "social"
        native.watch = nil
        native.open = function(opts)
            assert(expected[opts.host] == opts.user)
            if opts.provider == "gmail" then assert(table.concat(opts.categories, ",") == category)
            else assert(opts.categories == nil) end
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
        island.on("step", function(command)
            assert(not next(expected))
            if command == "change" then
                category, expected["imap.gmail.com"] = "forums", "d@gmail.com"
            end
            island.activity {id="receipt"}
        end)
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
    let mut list = inbox_view(activity(&batch), None, true);
    assert!(!has(&list, "封未读"));
    let toolbar = ["next", "compose", "refresh", "settings"].map(|key| circle_rect(&list, key));
    assert_eq!(
        toolbar[3].right(),
        circle_rect(&list, "dismiss:1:1:1").right()
    );
    let gap = toolbar[3].x - toolbar[2].right();
    assert!(gap > 0.);
    for pair in toolbar.windows(2) {
        assert_eq!(pair[1].x - pair[0].right(), gap);
        assert_eq!(pair[0].y, pair[1].y);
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
        list = inbox_view(activity(&step(&host, "next")), logo, true);
    }
    assert!(has(&list, "收件箱"));
    click(&host, &list, "open:1:1:1");
    let detail = expanded(&activity(&step(&host, "read")).views);
    assert!(has(&detail, "a@163.com") && has(&detail, "收件人"));
    // 修改 Gmail 分类只刷新该账号，保留正在阅读的另一个收件箱。
    step(&host, "change");
    let mut cfg = host.plugins()[0].settings.clone();
    cfg["accounts"][3]["categories"] = toml::Value::Array(vec!["forums".into()]);
    assert!(host.send("mail", PluginEvent::Settings(cfg)));
    let detail = expanded(&activity(&step(&host, "changed")).views);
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
        -- 仅最后一次握手同时启动监听，避免前两次的错误响应发给监听连接。
        local watch, attempts = m.watch, 0
        m.watch = function(opts)
            attempts = attempts + 1
            if attempts == 3 then
                local watcher = assert(watch(opts))
                assert(not watcher:poll())
                return watcher
            end
        end
        assert(select(2, m.open({host="https://example.org", user="test", password="test"})) == "invalid")
        assert(select(2, m.open({host="127.0.0.1", user="test", password="bad\r\ncommand"})) == "invalid")
        for _, ids in ipairs({{}, "primary", {"unknown"}, {"updates","updates"}, {[2]="primary"},
            {primary=true}, {"primary\"\r\nBAD"}, {"primary",false}}) do
            assert(select(2, m.open({host="imap.gmail.com", user="test", password="test",
                provider="gmail", categories=ids})) == "invalid")
        end
        assert(select(2, m.open({host="127.0.0.1", user="test", password="test",
            provider="gmail", categories={"primary"}})) == "invalid")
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
    // 模拟握手超时、误连明文端口、主连接和监听握手中卸载。各连接均须先发 TLS ClientHello。
    let server = std::thread::spawn(move || {
        for _ in 0..4 {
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
    let _fourth = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
    server.join().unwrap();
}

fn find_input(nodes: &[PrefsNode], label: &str) -> Option<ActionId> {
    for node in nodes {
        match node.content() {
            PrefsNode::Input {
                label: Some(found),
                on_change,
                ..
            } if found == label => return Some(on_change.clone()),
            PrefsNode::SecretInput {
                label: found,
                on_change,
                ..
            } if found == label => return Some(on_change.clone()),
            PrefsNode::Stack { children, .. }
            | PrefsNode::Grid { children, .. }
            | PrefsNode::Card { children, .. }
            | PrefsNode::Section { children, .. } => {
                if let Some(action) = find_input(children, label) {
                    return Some(action);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_action(nodes: &[PrefsNode], label: &str) -> Option<ActionId> {
    for node in nodes {
        match node.content() {
            PrefsNode::Action(action) if action.label == label => {
                return Some(action.on_click.clone());
            }
            PrefsNode::Stack { children, .. }
            | PrefsNode::Grid { children, .. }
            | PrefsNode::Card { children, .. }
            | PrefsNode::Section { children, .. } => {
                if let Some(action) = find_action(children, label) {
                    return Some(action);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_template_picker(nodes: &[PrefsNode]) -> Option<ActionId> {
    for node in nodes {
        match node.content() {
            PrefsNode::TemplatePicker { on_select, .. } => return Some(on_select.clone()),
            PrefsNode::Stack { children, .. }
            | PrefsNode::Grid { children, .. }
            | PrefsNode::Card { children, .. }
            | PrefsNode::Section { children, .. } => {
                if let Some(action) = find_template_picker(children) {
                    return Some(action);
                }
            }
            _ => {}
        }
    }
    None
}

#[test]
fn compose_sends_over_smtp_and_clears_the_draft() {
    let f = files(
        r#"
[plugins.mail.settings]
unread_only = false
accounts = [{ id = "a", provider = "qq", email = "test@qq.com", password = "slot" }]
"#,
        r#"
local native, ready = require "island.mail"
local sent, job_done = nil, false
local on = island.on
island.on = function(name, fn)
    if name == "island.mail.ready" then ready = fn end
    return on(name, fn)
end
island.open_settings = function() end
island.secrets.get = function(key) assert(key == "slot"); return "test-only" end
native.watch = nil
native.open = function(opts)
    assert(opts.host == "imap.qq.com" and opts.user == "test@qq.com" and opts.password == "test-only")
    return { refresh = function() return true end, mark_read = function() return true end,
        close = function() end, poll = function() return { validity = 7 } end }
end
native.test = native.open
native.send = function(opts, message)
    assert(opts.host == "smtp.qq.com" and opts.port == 465 and opts.tls == "tls")
    assert(opts.user == "test@qq.com" and opts.password == "test-only")
    sent = message
    job_done = false
    return { poll = function()
                 if not job_done then return end
                 return true
             end, close = function() end }
end
island.on("step", function(command)
    if command == "ready" then ready()
    elseif command == "send" then job_done = true; ready()
    elseif command == "sent" then
        assert(sent and sent.from == "test@qq.com" and sent.to == "you@example.org"
            and sent.subject == "测试主题" and sent.body == "正文")
    end
    island.activity { id = "receipt" }
end)
"#,
    );
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    step(&host, "ready");
    let session = host.router().open_preferences("mail").unwrap().unwrap();
    let mut current = page(&session);
    assert_eq!(current.tabs.len(), 2);
    assert_eq!(current.tabs[0].id, "mail");
    assert_eq!(current.tabs[1].id, "compose");
    for (label, value) in [
        ("收件人", "you@example.org"),
        ("主题", "测试主题"),
        ("正文", "正文"),
    ] {
        let action = find_input(&current.tabs[1].children, label).unwrap();
        assert!(session.action(action, Some(SettingValue::String(value.into()))));
        current = page(&session);
    }
    let send = find_action(&current.tabs[1].children, "发送邮件").unwrap();
    assert!(session.action(send, None));
    current = page(&session);
    assert!(format!("{current:?}").contains("正在发送"));
    step(&host, "send");
    current = page(&session);
    assert!(format!("{current:?}").contains("邮件已发送"));
    step(&host, "sent");
    drop(session);
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

fn with_editor<R>(
    snapshot: &ActivitySnapshot,
    f: impl FnOnce(&island_core::layout::ScrollRun) -> R,
) -> R {
    let view = expanded(&snapshot.views);
    let primitive = view
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::ScrollText(run) if run.editor.is_some()))
        .unwrap_or_else(|| panic!("缺少文本编辑框：{snapshot:?}"));
    match &primitive.paint {
        Paint::ScrollText(run) => f(run),
        _ => unreachable!(),
    }
}

fn editor_text(snapshot: &ActivitySnapshot) -> String {
    with_editor(snapshot, |run| run.editor.as_ref().unwrap().0.to_string())
}

fn editor_options(snapshot: &ActivitySnapshot) -> island_core::view::EditorOptions {
    with_editor(snapshot, |run| (*run.editor.as_ref().unwrap().1).clone())
}

fn edit_island_editor(
    host: &mut PluginHost,
    snapshot: &ActivitySnapshot,
    value: &str,
    kind: EditorEvent,
) {
    let view = expanded(&snapshot.views);
    let editor = view
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::ScrollText(run) if run.editor.is_some()))
        .unwrap_or_else(|| panic!("缺少文本编辑框：{snapshot:?}"));
    assert!(host.route(StageEvent::TextEditor(TextEdit {
        id: snapshot.id.clone(),
        node: editor.id.clone(),
        path: editor.path.clone(),
        text: value.into(),
        selection: Default::default(),
        kind,
    })));
}

fn feedback_title(commands: &[HostCommand], title: &str) -> bool {
    commands.iter().any(|cmd| match cmd {
        HostCommand::Alert(a) if &*a.channel == "feedback" => has(&expanded(&a.views), title),
        _ => false,
    })
}

fn sending_button(view: &Layout) -> &island_core::view::Button {
    view.primitives
        .iter()
        .find_map(|p| match &p.paint {
            Paint::Button(button) if p.id == NodeId::Stable(Identity::Key("draft-send".into())) => {
                Some(button)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("缺少发送按钮"))
}

fn editor_field(snapshot: &ActivitySnapshot) -> String {
    let view = expanded(&snapshot.views);
    let primitive = view
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::ScrollText(run) if run.editor.is_some()))
        .unwrap_or_else(|| panic!("缺少文本编辑框：{snapshot:?}"));
    let field = match &primitive.id {
        NodeId::Stable(Identity::Key(key)) => key.0.as_ref().rsplit(':').next().unwrap(),
        _ => panic!("编辑框缺少 Key：{snapshot:?}"),
    };
    // 正文模式让出整行给主题；单行模式只高亮当前字段，并提供返回正文的入口。
    let mut selected = view
        .buttons()
        .filter(|p| matches!(&p.paint, Paint::Button(b) if b.selected));
    if field == "body" {
        assert!(!has(&view, "回到正文") && !has(&view, "写正文"));
    } else {
        assert_eq!(
            selected.next(),
            Some(button(&view, &format!("draft-field-{field}")))
        );
        button(&view, "draft-field-body");
    }
    assert!(selected.next().is_none());
    field.to_owned()
}

fn select_draft_field(
    host: &mut PluginHost,
    snapshot: &ActivitySnapshot,
    field: &str,
) -> ActivitySnapshot {
    if editor_field(snapshot) == field {
        return snapshot.clone();
    }
    click(
        host,
        &expanded(&snapshot.views),
        &format!("draft-field-{field}"),
    );
    let next = activity(&step(host, "receipt")).clone();
    assert_eq!(editor_field(&next), field);
    next
}

fn set_draft_field(
    host: &mut PluginHost,
    snapshot: &ActivitySnapshot,
    field: &str,
    value: &str,
    kind: EditorEvent,
) -> ActivitySnapshot {
    let mut snap = select_draft_field(host, snapshot, field);
    let changed = editor_text(&snap) != value;
    edit_island_editor(host, &snap, value, kind);
    if kind == EditorEvent::Commit && field != "body" && changed {
        snap = activity(&step(host, "receipt")).clone();
    }
    snap
}

fn prepare_reply(
    host: &mut PluginHost,
    reply: &ActivitySnapshot,
    body_event: EditorEvent,
) -> ActivitySnapshot {
    let cc = set_draft_field(host, reply, "cc", "cc@example.org", EditorEvent::Commit);
    let bcc = set_draft_field(host, &cc, "bcc", "hidden@example.org", EditorEvent::Commit);
    let subject = set_draft_field(
        host,
        &bcc,
        "subject",
        "回复: 登录（答复）",
        EditorEvent::Commit,
    );
    set_draft_field(host, &subject, "body", "收到，谢谢！", body_event)
}

#[test]
fn island_detail_opens_reply_and_forward_composers() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let qq = Some(logo_hash("qq"));
    assert!(!activity(&step(&host, " 7")).active);
    step(&host, "tick");
    let initial = step(&host, "10 7");
    let home = inbox_view(activity(&initial), qq, true);
    step(&host, "tick");
    click(&host, &home, "open:a:7:10");
    let opened = step(&host, "refreshing");
    let header = inbox_view(activity(&opened), qq, false);
    assert!(has(&header, "回复") && has(&header, "转发"));
    for key in ["reply:a:7:10", "forward:a:7:10"] {
        let rect = button(&header, key).rect;
        assert_eq!((rect.width, rect.height), (42., 30.), "{key}");
    }

    click(&host, &header, "reply:a:7:10");
    let reply = activity(&step(&host, "receipt")).clone();
    let reply_view = expanded(&reply.views);
    // 回复已填好收件人和主题，直接编辑空白正文。
    assert!(has(&reply_view, "回复邮件"), "{reply:?}");
    assert!(has(&reply_view, "编辑正文") && has(&reply_view, "Ctrl+Enter 发送"));
    assert!(has(&reply_view, "抄送") && has(&reply_view, "密送"));
    let close = button(&reply_view, "draft-close").rect;
    let send = button(&reply_view, "draft-send").rect;
    let editor_rect = reply_view
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::ScrollText(run) if run.editor.is_some()))
        .unwrap()
        .rect;
    // 标题、字段名和正文从同一左沿开始；图标跟随发件地址，关闭与发送分开靠右。
    let logo = logo_rect(&reply_view);
    let sender = text_rect(&reply_view, "test@qq.com");
    assert!(logo.right() < sender.x && logo.center().1 == sender.center().1);
    assert_eq!(text_rect(&reply_view, "回复邮件").x, editor_rect.x);
    for (label, value) in [("收件人", "reply@example.org"), ("主题", "回复: 登录")] {
        let name = text_rect(&reply_view, label);
        let content = text_rect(&reply_view, value);
        assert_eq!(name.x, editor_rect.x);
        assert_eq!(content.x, logo.x);
        assert_eq!(name.center().1, content.center().1);
        assert!(logo.bottom() <= content.y && content.bottom() <= editor_rect.y);
    }
    assert_eq!(close.right(), editor_rect.right());
    assert_eq!(send.right(), editor_rect.right());
    assert!(close.bottom() < send.y && send.bottom() < editor_rect.y);
    assert!(button(&reply_view, "draft-field-bcc").rect.right() < send.x);
    assert_eq!(
        (editor_rect.x, editor_rect.width, editor_rect.height),
        (24., 432., 140.)
    );
    assert_eq!(editor_field(&reply), "body");
    let reply_text = editor_text(&reply);
    assert_eq!(reply_text, "", "回复正文默认应为空白，不显示原文引用");
    assert!(editor_options(&reply).selection.is_none());
    assert!(!editor_options(&reply).listens(EditorEvent::Cancel));

    // 从左栏进入主题，Esc 用宿主回传的入场文本撤销，不丢失已经输入的正文。
    edit_island_editor(&mut host, &reply, "未写完的回复", EditorEvent::Change);
    click(&host, &reply_view, "draft-label-subject");
    let subject = activity(&step(&host, "receipt")).clone();
    assert_eq!(editor_field(&subject), "subject");
    assert!(editor_options(&subject).listens(EditorEvent::Cancel));
    edit_island_editor(&mut host, &subject, "误改的主题", EditorEvent::Change);
    let changed = activity(&step(&host, "receipt")).clone();
    assert!(has(&expanded(&changed.views), "误改的主题"));
    edit_island_editor(&mut host, &changed, "回复: 登录", EditorEvent::Cancel);
    let reverted = activity(&step(&host, "receipt")).clone();
    assert_eq!(editor_text(&reverted), "回复: 登录");
    let resumed = select_draft_field(&mut host, &reverted, "body");
    assert_eq!(editor_text(&resumed), "未写完的回复");

    // 清空收件人后发送保留草稿并提示，切回收件人字段继续编辑。
    let to_empty = set_draft_field(&mut host, &resumed, "to", "", EditorEvent::Commit);
    assert_eq!(editor_field(&to_empty), "to");
    assert_eq!(editor_text(&to_empty), "");
    click(&host, &expanded(&to_empty.views), "draft-send");
    let rejected = activity(&step(&host, "receipt")).clone();
    assert!(has(&expanded(&rejected.views), "请填写收件人"));
    assert!(has(&expanded(&rejected.views), "回复邮件"));
    assert_eq!(editor_field(&rejected), "to");
    edit_island_editor(
        &mut host,
        &rejected,
        "reply@example.org",
        EditorEvent::Change,
    );
    let fixed = activity(&step(&host, "receipt")).clone();
    let fixed_view = expanded(&fixed.views);
    assert!(!has(&fixed_view, "请填写收件人"));
    assert!(has(&fixed_view, "reply@example.org"));
    assert!(has(&fixed_view, "Enter → 正文"));
    edit_island_editor(&mut host, &fixed, "reply@example.org", EditorEvent::Submit);
    let resumed = activity(&step(&host, "receipt")).clone();
    assert_eq!(editor_field(&resumed), "body");
    assert_eq!(editor_text(&resumed), "未写完的回复");

    // 抄送、密送、主题和正文分别在对应字段提交后再发送。
    let edited = prepare_reply(&mut host, &resumed, EditorEvent::Commit);
    assert!(has(&expanded(&edited.views), "回复: 登录（答复）"));
    click(&host, &expanded(&edited.views), "draft-send");
    let sending = activity(&step(&host, "receipt")).clone();
    let sending_view = expanded(&sending.views);
    assert!(sending_button(&sending_view).loading);
    assert!(sending_button(&sending_view).disabled);
    assert!(
        sending_view.buttons().next().is_none(),
        "发送中不能关闭或切换字段"
    );
    assert!(editor_options(&sending).readonly);
    let reply_done = step(&host, "mail-send");
    assert!(feedback_title(&reply_done, "邮件已发送"));
    let detail_view = expanded(&activity(&reply_done).views);
    assert!(!has(&detail_view, "回复邮件"));
    step(&host, "sent reply");

    // 转发保留原件头与正文并换成 Fwd: 主题，收件人留空等待填写。
    click(&host, &detail_view, "forward:a:7:10");
    let forward = activity(&step(&host, "receipt")).clone();
    let forward_view = expanded(&forward.views);
    assert!(has(&forward_view, "转发邮件"), "{forward:?}");
    assert!(has(&forward_view, "收件人") && has(&forward_view, "未填写"));
    assert!(has(&forward_view, "Fwd: 登录"));
    assert_eq!(editor_field(&forward), "to");
    assert_eq!(editor_text(&forward), "");
    let forward_body = select_draft_field(&mut host, &forward, "body");
    let forward_text = editor_text(&forward_body);
    assert!(
        forward_text.starts_with(
            "\n\n---------- 转发邮件 ----------\n发件人: 示例 <demo@example.org>\n时间: "
        ),
        "{forward_text}"
    );
    assert!(
        forward_text.ends_with("\n主题: 登录\n收件人: alias@qq.com\n\n验证码 012345"),
        "{forward_text}"
    );
    click(&host, &expanded(&forward_body.views), "draft-send");
    let rejected = activity(&step(&host, "receipt")).clone();
    assert!(has(&expanded(&rejected.views), "请填写收件人"));
    assert!(has(&expanded(&rejected.views), "转发邮件"));
    assert_eq!(editor_field(&rejected), "to");
    let filled = set_draft_field(
        &mut host,
        &rejected,
        "to",
        "friend@example.org",
        EditorEvent::Commit,
    );
    click(&host, &expanded(&filled.views), "draft-send");
    let sending = activity(&step(&host, "receipt")).clone();
    assert!(sending_button(&expanded(&sending.views)).loading);
    let forward_done = step(&host, "mail-send");
    assert!(feedback_title(&forward_done, "邮件已发送"));
    step(&host, "sent forward");
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn island_reply_sends_on_first_click_with_commit_then_button() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let qq = Some(logo_hash("qq"));
    assert!(!activity(&step(&host, " 7")).active);
    step(&host, "tick");
    let initial = step(&host, "10 7");
    let home = inbox_view(activity(&initial), qq, true);
    step(&host, "tick");
    click(&host, &home, "open:a:7:10");
    let opened = step(&host, "refreshing");
    let header = inbox_view(activity(&opened), qq, false);
    click(&host, &header, "reply:a:7:10");
    let reply = activity(&step(&host, "receipt")).clone();
    let body = prepare_reply(&mut host, &reply, EditorEvent::Commit);
    // 真实宿主点击插件按钮时先结束编辑并发送 Commit，再派发按钮 Click。
    click(&host, &expanded(&body.views), "draft-send");
    let sending = step(&host, "receipt");
    let sending = activity(&sending).clone();
    assert!(sending_button(&expanded(&sending.views)).loading);
    let done = step(&host, "mail-send");
    assert!(feedback_title(&done, "邮件已发送"));
    step(&host, "sent reply");
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn island_reply_clears_validation_and_sends_in_one_click_batch() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let qq = Some(logo_hash("qq"));
    assert!(!activity(&step(&host, " 7")).active);
    step(&host, "tick");
    let initial = step(&host, "10 7");
    let home = inbox_view(activity(&initial), qq, true);
    step(&host, "tick");
    click(&host, &home, "open:a:7:10");
    let opened = step(&host, "refreshing");
    let header = inbox_view(activity(&opened), qq, false);
    click(&host, &header, "reply:a:7:10");
    let reply = activity(&step(&host, "receipt")).clone();
    let body = prepare_reply(&mut host, &reply, EditorEvent::Commit);
    let to_empty = set_draft_field(&mut host, &body, "to", "", EditorEvent::Commit);
    click(&host, &expanded(&to_empty.views), "draft-send");
    let rejected = activity(&step(&host, "receipt")).clone();
    // 同一批事件：末次输入 Change（清错误并发布）、失焦 Commit、按钮 Click。
    edit_island_editor(
        &mut host,
        &rejected,
        "reply@example.org",
        EditorEvent::Change,
    );
    edit_island_editor(
        &mut host,
        &rejected,
        "reply@example.org",
        EditorEvent::Commit,
    );
    click(&host, &expanded(&rejected.views), "draft-send");
    let sending = step(&host, "receipt");
    let sending = activity(&sending).clone();
    assert!(sending_button(&expanded(&sending.views)).loading);
    let done = step(&host, "mail-send");
    assert!(feedback_title(&done, "邮件已发送"));
    step(&host, "sent reply");
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn island_reply_commit_clears_validation_and_sends_once() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let qq = Some(logo_hash("qq"));
    assert!(!activity(&step(&host, " 7")).active);
    step(&host, "tick");
    let initial = step(&host, "10 7");
    let home = inbox_view(activity(&initial), qq, true);
    step(&host, "tick");
    click(&host, &home, "open:a:7:10");
    let opened = step(&host, "refreshing");
    let header = inbox_view(activity(&opened), qq, false);
    click(&host, &header, "reply:a:7:10");
    let reply = activity(&step(&host, "receipt")).clone();
    let body = prepare_reply(&mut host, &reply, EditorEvent::Commit);
    let to_empty = set_draft_field(&mut host, &body, "to", "", EditorEvent::Commit);
    click(&host, &expanded(&to_empty.views), "draft-send");
    let rejected = activity(&step(&host, "receipt")).clone();
    assert!(has(&expanded(&rejected.views), "请填写收件人"));
    // 失焦提交本身就带着最新收件人，必须同步草稿并清掉上一条校验提示。
    edit_island_editor(
        &mut host,
        &rejected,
        "reply@example.org",
        EditorEvent::Commit,
    );
    let synced = activity(&step(&host, "receipt")).clone();
    assert!(!has(&expanded(&synced.views), "请填写收件人"));
    assert_eq!(editor_text(&synced), "reply@example.org");
    click(&host, &expanded(&synced.views), "draft-send");
    let sending = activity(&step(&host, "receipt")).clone();
    assert!(sending_button(&expanded(&sending.views)).loading);
    let done = step(&host, "mail-send");
    assert!(feedback_title(&done, "邮件已发送"));
    step(&host, "sent reply");
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn island_new_mail_first_body_line_with_colon_is_sent() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let qq = Some(logo_hash("qq"));
    assert!(!activity(&step(&host, " 7")).active);
    step(&host, "tick");
    let initial = step(&host, "10 7");
    let home = inbox_view(activity(&initial), qq, true);
    step(&host, "tick");
    click(&host, &home, "compose");
    let opened = activity(&step(&host, "receipt")).clone();
    let to = set_draft_field(
        &mut host,
        &opened,
        "to",
        "you@example.org",
        EditorEvent::Commit,
    );
    let cc = set_draft_field(
        &mut host,
        &to,
        "cc",
        "copy@example.org",
        EditorEvent::Commit,
    );
    let subject = set_draft_field(&mut host, &cc, "subject", "测试主题", EditorEvent::Commit);
    let body = set_draft_field(
        &mut host,
        &subject,
        "body",
        "正文第一行：你好",
        EditorEvent::Commit,
    );
    click(&host, &expanded(&body.views), "draft-send");
    let sending = activity(&step(&host, "receipt")).clone();
    assert!(sending_button(&expanded(&sending.views)).loading);
    let done = step(&host, "mail-send");
    assert!(feedback_title(&done, "邮件已发送"));
    step(&host, "sent first line");
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}

#[test]
fn island_new_mail_sends_from_the_activity() {
    let f = files(ACCOUNT, MOCK);
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    let qq = Some(logo_hash("qq"));
    assert!(!activity(&step(&host, " 7")).active);
    step(&host, "tick");
    let initial = step(&host, "10 7");
    let home = inbox_view(activity(&initial), qq, true);
    step(&host, "tick");
    assert_eq!(
        circle_rect(&home, "settings").right(),
        circle_rect(&home, "dismiss:a:7:10").right()
    );
    circle_rect(&home, "compose");
    click(&host, &home, "compose");
    let opened = activity(&step(&host, "receipt")).clone();
    let opened_view = expanded(&opened.views);
    assert!(has(&opened_view, "写邮件"));
    assert!(has(&opened_view, "收件人") && has(&opened_view, "未填写"));
    assert_eq!(editor_field(&opened), "to");
    assert!(editor_options(&opened).submit_on_enter && has(&opened_view, "Enter → 主题"));
    assert_eq!(editor_text(&opened), "");
    assert!(editor_options(&opened).selection.is_none());

    // 未填写收件人时发送保持草稿并切到收件人字段；取消按钮关闭草稿回到列表。
    click(&host, &opened_view, "draft-send");
    let rejected = step(&host, "receipt");
    let rejected = activity(&rejected).clone();
    assert!(has(&expanded(&rejected.views), "请填写收件人"));
    assert_eq!(editor_field(&rejected), "to");
    assert_eq!(editor_text(&rejected), "");
    let rejected_view = expanded(&rejected.views);
    click(&host, &rejected_view, "draft-close");
    let closed = step(&host, "receipt");
    assert!(!has(&expanded(&activity(&closed).views), "写邮件"));
    click(&host, &expanded(&activity(&closed).views), "compose");
    let reopened = activity(&step(&host, "receipt")).clone();

    // 新信按 Enter 从地址进入主题、再进入正文；只有在正文确认才发送。
    edit_island_editor(&mut host, &reopened, "you@example.org", EditorEvent::Change);
    let typed = activity(&step(&host, "receipt")).clone();
    assert!(has(&expanded(&typed.views), "you@example.org"));
    edit_island_editor(&mut host, &typed, "you@example.org", EditorEvent::Submit);
    let subject = activity(&step(&host, "receipt")).clone();
    assert_eq!(editor_field(&subject), "subject");
    edit_island_editor(&mut host, &subject, "测试主题", EditorEvent::Submit);
    let body = activity(&step(&host, "receipt")).clone();
    assert_eq!(editor_field(&body), "body");
    assert!(!editor_options(&body).submit_on_enter);
    let cc = select_draft_field(&mut host, &body, "cc");
    edit_island_editor(&mut host, &cc, "copy@example.org", EditorEvent::Submit);
    let body = activity(&step(&host, "receipt")).clone();
    assert_eq!(editor_field(&body), "body");
    edit_island_editor(&mut host, &body, "正文", EditorEvent::Submit);
    let sending = step(&host, "receipt");
    let sending = activity(&sending).clone();
    assert!(sending_button(&expanded(&sending.views)).loading);
    assert!(editor_options(&sending).readonly);
    let done = step(&host, "mail-send");
    assert!(feedback_title(&done, "邮件已发送"));
    assert!(!has(&expanded(&activity(&done).views), "写邮件"));
    step(&host, "sent new");
    assert_eq!(host.unload("mail"), UnloadResult::Exited);
}
