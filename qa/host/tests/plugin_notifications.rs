//! 系统通知插件联测：校验 Header、全部 5 个 Channel 预览、分流策略、突发刷屏合并、异步图标回填、验证码复制、二级详情、隐私脱敏、偏好页与卸载回收。
#[path = "common/appdata.rs"]
mod appdata;
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/inbox.rs"]
mod inbox;
#[path = "common/prefs.rs"]
mod prefs;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "仅使用插件夹具与有界命令接收")]
#[path = "runtime/support.rs"]
mod support;

use inbox::{AVATAR, button, click, compact, expanded, press, step};
use island_core::{
    activity::{
        ActivityId, AlertEndReason::*, AlertSnapshot, ChannelPolicy, HostCommand,
        InterruptionLevel, Presentation, Residency,
    },
    arbiter::Owner,
    layout::{Layout, Paint},
    prefs::{ActionId, PrefsNode, PrefsTone},
    stage::StageEvent,
};
use island_script::{
    HostAction, PluginEvent, PluginHost, PluginRouter, PrefsSession, SettingsUpdate, UnloadResult,
    discover, package,
};
use std::{
    fs,
    path::PathBuf,
    sync::{LazyLock, mpsc},
    time::Duration,
};
use support::{Fixture, next};

const INIT_SOURCE: &str = include_str!("../../../plugins/notifications/init.lua");

const MOCK_BRIDGE: &str = r##"
local real_apps = assert(package.loadlib(island.native("island/apps.dll"), "luaopen_island_apps"))()

local fake_time = "14:20"
local fake_clock = 100.0
os.date = function(fmt) assert(fmt == "%H:%M"); return fake_time end
os.clock = function() return fake_clock end

local copied_last = ""
package.loaded["island.clipboard"] = {
  write = function(text)
    copied_last = text
    return true
  end,
}

local foreground_sources = { ["Teams.Foreground"] = true }
local activatable_sources = { ["Slack.App"] = "window", ["Telegram.Desktop"] = "launched" }
local pending_resolves = {}
local opened_sys_settings = 0

package.loaded["island.apps"] = {
  verification_code = real_apps.verification_code,
  regex_match = real_apps.regex_match,
  is_foreground = function(source, _)
    return foreground_sources[source] == true
  end,
  activate = function(source, _)
    return activatable_sources[source] or false
  end,
  open_notification_settings = function()
    opened_sys_settings = opened_sys_settings + 1
    return true
  end,
  resolve = function(source, cb)
    pending_resolves[source] = cb
    return true
  end,
  close = real_apps.close,
}

local notify_cb
island.notifications.watch = function(filter, callback)
  assert(filter.all == true and filter.default_enabled == true)
  notify_cb = callback
  callback {
    sources = { ["*"] = "ready", ["QQ"] = "standby" },
    added = {},
    updated = {},
    removed = {},
  }
  return { cancel = function() notify_cb = nil end }
end

island.on("step", function(cmd)
  if cmd == "ready" then
    assert(notify_cb)
  elseif cmd == "batch_triage" then
    notify_cb {
      sources = {
        ["*"] = "ready",
        ["QQ"] = "standby",
        ["MSEdge"] = "ready",
        ["Teams.Foreground"] = "ready",
        ["Slack.App"] = "ready",
      },
      added = {
        -- 1. 验证码通知 -> code 渠道 (L 档 + 一键复制)
        { id = "otp1", source = "MSEdge", app_name = "Microsoft Edge",
          texts = { "GitHub 安全验证", "您的登录验证码为 482910，5 分钟内有效。" } },
        -- 2. 前台应用通知 -> 不弹横幅，直接静默进 inbox
        { id = "fg1", source = "Teams.Foreground", app_name = "Microsoft Teams",
          texts = { "[有人@我] 林工", "下午三点对齐接口变更\n记得带上压测报告" }, avatar = png },
        -- 3. 同应用连续两条通知 -> 原地合并为单张横幅 (Slack · 2 条新通知)
        { id = "sl1", source = "Slack.App", app_name = "Slack",
          texts = { "#engineering", "阿远：CI 构建已恢复正常" } },
        { id = "sl2", source = "Slack.App", app_name = "Slack",
          texts = { "#engineering", "小林：已合并发布分支" } },
      },
      updated = {},
      removed = {},
    }
  elseif cmd == "resolve_slack_icon" then
    local cb = pending_resolves["Slack.App"]
    if cb then
      cb { source = "Slack.App", name = "Slack", icon = png }
    end
  elseif cmd == "second_otp_and_broken_avatar" then
    fake_time = "14:22"
    fake_clock = 110.0
    notify_cb {
      sources = { ["*"] = "ready", ["MSEdge"] = "ready", ["Telegram.Desktop"] = "ready" },
      added = {
        { id = "otp2", source = "MSEdge", app_name = "Microsoft Edge",
          texts = { "验证码", "G-615204 is your Google verification code." } },
        { id = "tg1", source = "Telegram.Desktop",
          texts = { "设计群" }, has_inline_image = true, avatar = png:sub(1, -3) },
      },
      updated = {},
      removed = {},
    }
  elseif cmd == "update_ignored_and_live" then
    fake_time = "14:23"
    notify_cb {
      sources = { ["*"] = "ready" },
      added = {},
      updated = {
        -- otp1 已被复制处理并标记忽略，更新不得重新弹窗
        { id = "otp1", source = "MSEdge", texts = { "GitHub", "验证码 482910 已使用" } },
        -- sl1 在收件箱中，原地更新正文
        { id = "sl1", source = "Slack.App", app_name = "Slack",
          texts = { "#engineering", "阿远：CI 构建已恢复并通过冒烟测试" } },
      },
      removed = { "sl2" },
    }
  elseif cmd == "dirty_inputs_and_code_upgrade" then
    fake_time = "14:24"
    fake_clock = 120.0
    notify_cb {
      sources = { ["*"] = "ready", ["Unmapped.App"] = "ready" },
      added = {
        -- 含 NBSP/全角空格 app_name、纯前缀标题与内嵌 NUL 正文，不得抛错或产生空白标题
        { id = "dirty1", source = "Unmapped.App", app_name = "\u{00a0}\u{3000}",
          texts = { "[有人@我]", "第一行\0含空字节\n验证码：903412" } },
        -- 先发普通占位通知，稍后 updated 补入验证码应自动升级至 code 渠道
        { id = "upg1", source = "Unmapped.App", texts = { "安全中心", "正在接收动态口令…" } },
        -- 合并横幅在无法唤醒窗口时点击本体，应兜底收入铃铛而非丢弃
        { id = "b1", source = "Unmapped.App", texts = { "构建通知", "任务 #1 完成" } },
      },
      updated = {},
      removed = {},
    }
    notify_cb {
      sources = { ["*"] = "ready", ["Unmapped.App"] = "ready" },
      added = {
        { id = "b2", source = "Unmapped.App", texts = { "构建通知", "任务 #2 完成" } },
      },
      updated = {
        { id = "upg1", source = "Unmapped.App", texts = { "安全中心", "您的动态码为 774109" } },
      },
      removed = {},
    }
  elseif cmd == "content_rules_check" then
    fake_time = "14:30"
    fake_clock = 140.0
    notify_cb {
      sources = { ["*"] = "ready", ["MSEdge"] = "ready", ["Teams.Foreground"] = "ready", ["Slack.App"] = "ready" },
      added = {
        -- 命中第 1 条正则拦截规则 (促销|优惠券) -> 直接忽略丢弃
        { id = "r_spam", source = "MSEdge", app_name = "Microsoft Edge",
          texts = { "双十二大促", "全场满减优惠券限时领" } },
        -- 命中第 2 条强提醒正则规则 \[告警\]|\bP0\b（时段 09:00–18:00 生效）-> 穿透 Teams 前台静默直接弹横幅
        { id = "r_p0", source = "Teams.Foreground", app_name = "Microsoft Teams",
          texts = { "值班群", "[告警] 核心支付网关 P0 延迟超标" } },
        -- 第 3 条夜间规则（23:00–08:00）在 14:30 不生效；命中第 4 条关键词轻提示规则「周报|备份完成」-> quiet 渠道
        { id = "r_quiet", source = "Slack.App", app_name = "Slack",
          texts = { "运维机器人", "每日数据库备份完成" } },
      },
      updated = {},
      removed = {},
    }
  elseif cmd == "mixed_burst" then
    notify_cb { sources = { ["*"] = "ready" }, added = {
      { id = "ordinary", source = "Slack.App", texts = { "普通消息" } },
      { id = "urgent", source = "Slack.App", texts = { "紧急告警" } },
    } }
  elseif cmd == "ignored_app" then
    notify_cb { sources = { ["*"] = "ready" }, added = {
      { id = "skip", source = "Slack.App", texts = { "普通消息" } },
      { id = "archive", source = "Slack.App", texts = { "归档报告" } },
    }, updated = {
      { id = "urgent", source = "Slack.App", texts = { "轻提示", "验证码 482910" } },
    } }
  elseif cmd == "change_matches" then
    notify_cb { sources = { ["*"] = "ready" }, updated = {
      { id = "archive", source = "Slack.App", texts = { "归档完成" } },
      { id = "urgent", source = "Slack.App", texts = { "普通消息" } },
    } }
  elseif cmd == "escalate" then
    notify_cb { sources = { ["*"] = "ready" }, updated = {
      { id = "archive", source = "Slack.App", texts = { "紧急告警" } },
    } }
  elseif cmd == "fill_inbox" then
    local rows = {}
    for i = 1, 33 do
      rows[i] = { id = "msg:" .. i, source = "Teams.Foreground", texts = { "进度 " .. i } }
    end
    notify_cb { sources = { ["*"] = "ready" }, added = rows }
  elseif cmd == "after_clear" then
    notify_cb {
      sources = { ["*"] = "ready" },
      updated = {
        { id = "msg:33", source = "Teams.Foreground", texts = { "最新一组的迟到更新" } },
        { id = "msg:2", source = "Teams.Foreground", texts = { "更早一组的迟到更新" } },
      },
      added = { { id = "new", source = "Teams.Foreground", texts = { "新的待处理通知" } } },
    }
  elseif cmd == "copied?" then
    island.activity { id = "copied:" .. copied_last }
  elseif cmd == "sys_settings?" then
    island.activity { id = "sys_opened:" .. tostring(opened_sys_settings) }
  end
  island.activity { id = "receipt" }
end)
"##;

static DLLS: LazyLock<PathBuf> = LazyLock::new(|| cdylib::build(&["apps", "clipboard"], false));

fn has_text(view: &Layout, needle: &str) -> bool {
    view.primitives.iter().any(|p| match &p.paint {
        Paint::Text(t) => t.text.content.contains(needle),
        Paint::ScrollText(st) => st.content.contains(needle),
        _ => false,
    })
}

fn setup() -> Option<Fixture> {
    let files = Fixture::new();
    if !appdata::isolated(&files.dir).unwrap() {
        return None;
    }
    let plugin_dir = files.dir.join("plugins/notifications");
    let lib_dir = plugin_dir.join("island");
    fs::create_dir_all(&lib_dir).unwrap();
    fs::copy(DLLS.join("island_apps.dll"), lib_dir.join("apps.dll")).unwrap();
    fs::copy(
        DLLS.join("island_clipboard.dll"),
        lib_dir.join("clipboard.dll"),
    )
    .unwrap();
    for name in [
        "model.lua",
        "rules.lua",
        "inbox.lua",
        "alerts.lua",
        "prefs.lua",
    ] {
        fs::copy(
            format!("../../plugins/notifications/{name}"),
            plugin_dir.join(name),
        )
        .unwrap();
    }

    let (header, body) = INIT_SOURCE.split_once("]]").unwrap();
    fs::write(
        plugin_dir.join("init.lua"),
        format!("{header}]]\n{AVATAR}\n{MOCK_BRIDGE}\n{body}"),
    )
    .unwrap();
    Some(files)
}

fn apply_settings(host: &mut PluginHost, changes: &str) {
    let spec = &host.plugins()[0];
    let mut settings = spec.settings.clone();
    settings.extend(toml::from_str::<toml::Table>(changes).unwrap());
    let validated = spec.validate_settings(&settings).unwrap();
    // SAFETY: 仅更新本隔离夹具已声明校验的设置。
    assert_eq!(
        unsafe { host.update_settings("notifications", validated, None) }.unwrap(),
        SettingsUpdate::Applied
    );
}

// 从同一份快照读取计数和按钮状态，防止两处清理入口不同步。
fn clear_action(session: &PrefsSession, count: usize) -> ActionId {
    let page = prefs::page(session);
    let nodes = &page.tabs[0].children;
    let PrefsNode::SummaryStrip(metrics) = nodes[0].content() else {
        panic!("缺少通知摘要");
    };
    let pending = metrics.iter().find(|m| m.label == "待处理").unwrap();
    assert_eq!(pending.value, count.to_string());
    let clear = nodes
        .iter()
        .find_map(|node| match node.content() {
            PrefsNode::Section { actions, .. } => actions.iter().find(|a| a.label == "清空收件箱"),
            _ => None,
        })
        .unwrap();
    assert_eq!(clear.disabled, count == 0);
    clear.on_click.clone()
}

#[test]
fn both_clear_actions_sync_all_pages_and_allow_new_notifications() {
    let Some(files) = setup() else { return };
    let mut host = files.start();
    let (open, requests) = mpsc::channel();
    assert!(
        host.router()
            .set_host_action_handler(move |a| open.send(a).unwrap())
    );
    let cmds = step(&host, "batch_triage");
    let single = expanded(&inbox::activity(&cmds).views);
    button(&single, "ignore:fg1");
    click(&host, &single, "settings");
    let HostAction::Settings(id) = requests.recv_timeout(Duration::from_secs(5)).unwrap() else {
        panic!("齿轮应打开插件设置")
    };
    assert_eq!(&*id, "notifications");
    let session = host.router().open_preferences(&id).unwrap().unwrap();
    clear_action(&session, 1);
    let end = HostCommand::End(ActivityId::new("notifications", "inbox"));
    click(&host, &single, "clear");
    assert_eq!(next(&host), end);
    clear_action(&session, 0);

    // 清空时未结束的横幅仍可超时入列；从设置清空时，详情页也应立即退出。
    let slack = cmds
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            HostCommand::Alert(a) if &*a.channel == "message" => Some(a),
            _ => None,
        })
        .unwrap();
    assert!(host.route(StageEvent::AlertEnded(
        slack.id.clone(),
        slack.revision,
        Timeout
    )));
    let HostCommand::Upsert(burst) = next(&host) else {
        panic!("缺少超时通知")
    };
    let clear = clear_action(&session, 2);
    click(&host, &expanded(&burst.views), "open:sl1");
    assert!(matches!(next(&host), HostCommand::Upsert(_)));
    assert!(session.action(clear, None));
    assert_eq!(next(&host), end);
    clear_action(&session, 0);

    // 超过 8 页时可双向切组，最大容量的最后一条可见，从更早组清空也覆盖最新组。
    let full = step(&host, "fill_inbox");
    let latest = expanded(&inbox::activity(&full).views);
    assert_eq!(button(&latest, "open:msg:33").page, Some(0));
    clear_action(&session, 32);
    let switch = |list, key| {
        click(&host, list, key);
        let HostCommand::Upsert(s) = next(&host) else {
            panic!("切组后未更新列表")
        };
        expanded(&s.views)
    };
    let older = switch(&latest, "older");
    assert_eq!(button(&older, "open:msg:2").page, Some(7));
    let latest = switch(&older, "latest");
    let older = switch(&latest, "older");
    click(&host, &older, "clear");
    assert_eq!(next(&host), end);
    clear_action(&session, 0);
    let fresh = step(&host, "after_clear");
    let list = expanded(&inbox::activity(&fresh).views);
    assert!(has_text(&list, "1 条待处理") && has_text(&list, "新的待处理通知"));
    clear_action(&session, 1);
    drop(session);
    assert_eq!(host.unload("notifications"), UnloadResult::Exited);
}

#[test]
fn inbox_warning_tracks_foreground_and_inbox_settings() {
    let Some(files) = setup() else { return };
    let mut host = files.start();
    step(&host, "ready");
    let session = host
        .router()
        .open_preferences("notifications")
        .unwrap()
        .unwrap();
    let check = |enabled: bool, foreground: bool| {
        let page = prefs::page(&session);
        for tab in &page.tabs {
            let warning = tab.children.iter().find_map(|node| match node.content() {
                PrefsNode::Callout {
                    tone: PrefsTone::Warning,
                    message: Some(message),
                    ..
                } if message.contains("仅收件箱") => Some(message),
                _ => None,
            });
            assert_eq!(warning.is_none(), enabled, "{}", tab.title);
            if let Some(message) = warning {
                assert_eq!(message.contains("前台静默"), foreground);
                assert!(message.contains("保留待处理通知"));
            }
        }
    };
    check(true, true);
    apply_settings(
        &mut host,
        r#"
        keep_inbox = false
        app_rules = { "Slack.App" = "inbox" }
        "#,
    );
    // 前台静默和仅收件箱均不改成横幅；重新开启收件箱后原应用规则仍生效。
    assert!(step(&host, "after_clear").is_empty());
    check(false, true);
    apply_settings(&mut host, "suppress_foreground = false");
    assert!(step(&host, "mixed_burst").is_empty());
    check(false, false);
    apply_settings(&mut host, "keep_inbox = true");
    let changes = step(&host, "ignored_app");
    assert!(has_text(
        &expanded(&inbox::activity(&changes).views),
        "2 条待处理"
    ));
    check(true, false);
    drop(session);
    assert_eq!(host.unload("notifications"), UnloadResult::Exited);
}

#[test]
fn content_rules_override_app_ignore_through_updates_and_timeout() {
    let Some(files) = setup() else { return };
    let mut host = files.start();
    step(&host, "ready");
    apply_settings(
        &mut host,
        r#"
        rules = [
            { id = "banner", pattern = "紧急", action = "banner" },
            { id = "archive", pattern = "归档", action = "inbox" },
            { id = "quiet", pattern = "轻提示", action = "quiet" },
            { id = "later", pattern = "归档|轻提示", action = "ignore" },
        ]
        "#,
    );
    let burst = step(&host, "mixed_burst");
    assert!(matches!(burst.last(), Some(HostCommand::Alert(a))
        if has_text(&expanded(&a.views), "2 条新通知")));

    // 同一横幅里只有普通消息受应用忽略影响；命中内容规则的提醒保留。
    apply_settings(&mut host, r#"app_rules = { "Slack.App" = "ignore" }"#);
    let changes = step(&host, "ready");
    let [HostCommand::Alert(urgent)] = changes.as_slice() else {
        panic!("应原地刷新合并横幅：{changes:?}");
    };
    let single = expanded(&urgent.views);
    assert!(has_text(&single, "紧急告警") && !has_text(&single, "普通消息"));

    // 内容更新后，首条命中的轻提示优先于验证码升级；另一条直接入箱。
    let changes = step(&host, "ignored_app");
    let list = expanded(&inbox::activity(&changes).views);
    assert!(has_text(&list, "1 条待处理") && has_text(&list, "归档报告"));
    let mut alerts = changes.iter().filter_map(|cmd| match cmd {
        HostCommand::Alert(a) => Some(a),
        _ => None,
    });
    let quiet = alerts.next().unwrap();
    assert!(alerts.next().is_none());
    assert_eq!(&*quiet.channel, "quiet");
    assert!(host.route(StageEvent::AlertEnded(
        quiet.id.clone(),
        quiet.revision,
        Timeout
    )));
    let HostCommand::Upsert(after_timeout) = next(&host) else {
        panic!("轻提示超时应保留在收件箱");
    };
    assert!(has_text(&expanded(&after_timeout.views), "2 条待处理"));

    // 更新后不再命中例外的通知重新受应用规则约束。
    let changes = step(&host, "change_matches");
    let list = expanded(&inbox::activity(&changes).views);
    assert!(has_text(&list, "1 条待处理") && has_text(&list, "归档完成"));

    // 已入箱的报告可升级为告警，恢复归档时撤掉横幅，同一条通知只保留一份。
    let changes = step(&host, "escalate");
    assert!(
        changes
            .iter()
            .any(|cmd| matches!(cmd, HostCommand::End(id) if &*id.id == "inbox"))
    );
    let alert = changes
        .iter()
        .find_map(|cmd| match cmd {
            HostCommand::Alert(a) if &*a.channel == "message" => Some(&a.id),
            _ => None,
        })
        .unwrap();
    let restored = step(&host, "change_matches");
    assert!(restored.contains(&HostCommand::Dismiss(alert.clone())));
    let list = expanded(&inbox::activity(&restored).views);
    assert!(has_text(&list, "1 条待处理") && has_text(&list, "归档完成"));
    assert_eq!(host.unload("notifications"), UnloadResult::Exited);
}

#[test]
fn notifications_plugin_triages_coalesces_backfills_icons_and_syncs_inbox() {
    let Some(files) = setup() else { return };
    // 1. 静态 Header 与发布规范校验
    let mut discovered = discover(&files.dir).unwrap();
    assert!(discovered.rejected.is_empty(), "{:?}", discovered.rejected);
    let spec = discovered.plugins.pop().unwrap();
    assert_eq!(spec.id, "notifications");
    package::validate_id(&spec.id).unwrap();
    package::version(&spec.version).unwrap();

    let (save, saved) = mpsc::channel();
    let router = PluginRouter::with_config_writer(move |_, key, value| {
        assert_eq!(key, "app_rules");
        let rules = value.unwrap();
        save.send(rules.clone()).unwrap();
        Ok(rules)
    });
    let mut host = PluginHost::with_router(router).unwrap();
    // SAFETY: 隔离夹具只加载本仓库的脚本与 DLL，配置写入由内存通道接收。
    unsafe { host.load(spec, None) }.unwrap();
    let channels = &host.plugins()[0].policy.channels;
    assert_eq!(
        channels["inbox"],
        ChannelPolicy::Activity {
            resident: Residency::OnDemand
        }
    );
    assert_eq!(
        channels["quiet"],
        ChannelPolicy::Alert {
            enabled: true,
            level: InterruptionLevel::Peek,
        }
    );

    // 预览从入队起限时 300 ms，先等入口和 DLL 加载完成，排除并行构建时的冷启动耗时。
    assert!(step(&host, "ready").is_empty());
    // 2. 全部 5 个 Channel 预览校验（含横竖排、Minimal、Peek / Banner / Prominent）
    preview::check(&host, "notifications", "inbox", "系统通知");
    preview::check(&host, "notifications", "code", "482910");
    preview::check(&host, "notifications", "message", "产品设计评审即将开始");
    preview::check(&host, "notifications", "quiet", "季度归档包.zip");
    preview::check(&host, "notifications", "feedback", "已复制验证码");

    // 3. 分流与突发合并：验证码走 code，前台 Teams 静默进 inbox，两条 Slack 合并为单张横幅
    let cmds = step(&host, "batch_triage");
    let alerts: Vec<&AlertSnapshot> = cmds
        .iter()
        .filter_map(|c| match c {
            HostCommand::Alert(a) => Some(a.as_ref()),
            _ => None,
        })
        .collect();
    // otp1 初发 1 次；sl1 初发 1 次 + sl2 合并原地更新 1 次 = 共 3 条 Alert 命令，仅 2 个独立 Alert ID
    assert_eq!(alerts.len(), 3);
    let otp_alert = alerts[0];
    assert_eq!(otp_alert.channel.as_ref(), "code");
    let otp_exp = expanded(&otp_alert.views);
    assert!(has_text(&otp_exp, "482910") && has_text(&otp_exp, "复制 482910"));

    let burst_alert = alerts[2];
    assert_eq!(burst_alert.id.id, alerts[1].id.id);
    assert_eq!(burst_alert.channel.as_ref(), "message");
    let burst_exp = expanded(&burst_alert.views);
    assert!(has_text(&burst_exp, "Slack · 2 条新通知"));

    // 前台 Teams 消息已静默进入 inbox，且标注 @我
    let inbox_snap = inbox::activity(&cmds);
    assert!(inbox_snap.active);
    let inbox_exp = expanded(&inbox_snap.views);
    assert!(has_text(&inbox_exp, "1 条待处理") && has_text(&inbox_exp, "1 条@我"));
    assert!(has_text(&inbox_exp, "林工") && has_text(&inbox_exp, "@我"));

    // 4. 异步应用图标回填：Slack 图标解析完成后自动刷新在途合并横幅为真实图像
    let icon_cmds = step(&host, "resolve_slack_icon");
    let refreshed_burst = icon_cmds
        .iter()
        .find_map(|c| match c {
            HostCommand::Alert(a) if a.id == burst_alert.id => Some(a.as_ref()),
            _ => None,
        })
        .expect("Slack 图标回填应原地刷新在途提醒");
    assert!(
        expanded(&refreshed_burst.views)
            .primitives
            .iter()
            .any(|p| matches!(p.paint, Paint::Image(_, _)))
    );

    // 5. 点击验证码横幅上的「复制 482910」：写入剪贴板、撤回横幅、弹 feedback，且不进收件箱
    press(
        &host,
        Owner::Alert(otp_alert.id.clone()),
        &otp_exp,
        "copy_code:otp1",
    );
    assert_eq!(next(&host), HostCommand::Dismiss(otp_alert.id.clone()));
    match next(&host) {
        HostCommand::Alert(fb) => {
            assert_eq!(fb.channel.as_ref(), "feedback");
            assert!(has_text(&expanded(&fb.views), "已复制验证码 482910"));
        }
        other => panic!("缺少复制反馈提醒: {other:?}"),
    }
    assert!(host.send(
        "notifications",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(b"copied?".to_vec()),
        }
    ));
    assert!(matches!(next(&host), HostCommand::Upsert(s) if s.id.id.as_ref() == "copied:482910"));
    assert!(matches!(next(&host), HostCommand::Upsert(s) if s.id.id.as_ref() == "receipt"));

    // 6. 合并横幅超时后，两条 Slack 明细全部沉淀进 inbox（共 3 条：sl2、sl1、fg1）
    assert!(host.route(StageEvent::AlertEnded(
        refreshed_burst.id.clone(),
        refreshed_burst.revision,
        Timeout,
    )));
    let HostCommand::Upsert(after_burst) = next(&host) else {
        panic!("合并横幅超时后应更新收件箱");
    };
    let list_exp = expanded(&after_burst.views);
    assert!(has_text(&list_exp, "3 条待处理 · 2 个应用"));
    // 展开时 bell Key 迁入卡片，Compact 仅留未迁移的数字或收窄
    assert!(compact(&after_burst.views, None).has_elements());

    // 7. 新验证码超时入列 + 损坏头像容错不中断同批提醒
    let cmds2 = step(&host, "second_otp_and_broken_avatar");
    let [HostCommand::Alert(otp2), HostCommand::Alert(tg1)] = cmds2.as_slice() else {
        panic!("应收到 otp2 与 tg1 两条提醒: {cmds2:?}");
    };
    assert_eq!(otp2.channel.as_ref(), "code");
    assert_eq!(tg1.channel.as_ref(), "message");
    assert!(has_text(&expanded(&tg1.views), "[图片]"));
    assert!(host.route(StageEvent::AlertEnded(
        otp2.id.clone(),
        otp2.revision,
        Timeout
    )));
    let HostCommand::Upsert(with_otp2) = next(&host) else {
        panic!("otp2 超时应进入收件箱");
    };
    let otp2_list = expanded(&with_otp2.views);
    assert!(has_text(&otp2_list, "1 个验证码") && has_text(&otp2_list, "615204"));
    // 在收件箱列表行直接一键复制 otp2
    button(&otp2_list, "copy:otp2");
    click(&host, &otp2_list, "copy:otp2");
    // 消费收件箱移除更新与复制反馈
    let c1 = next(&host);
    let c2 = next(&host);
    assert!(matches!(
        (&c1, &c2),
        (HostCommand::Upsert(_), HostCommand::Alert(_))
            | (HostCommand::Alert(_), HostCommand::Upsert(_))
    ));

    // 8. 已忽略的通知更新不诈尸，收件箱存活通知原地更新，removed 联动移除
    let sync_cmds = step(&host, "update_ignored_and_live");
    assert!(
        !sync_cmds
            .iter()
            .any(|c| matches!(c, HostCommand::Alert(a) if a.id.id.as_ref() == "alert:otp1")),
        "已处理的通知更新不得重新弹窗"
    );
    let synced_inbox = inbox::activity(&sync_cmds);
    let synced_exp = expanded(&synced_inbox.views);
    assert!(has_text(&synced_exp, "2 条待处理"));
    assert!(has_text(&synced_exp, "通过冒烟测试"));

    // 9. 点击行进入二级滚动正文详情页，测试快捷设为轻提示、收起自动退回列表与点击打开应用
    click(&host, &synced_exp, "open:fg1");
    let HostCommand::Upsert(detail_snap) = next(&host) else {
        panic!("点击条目应进入二级详情视图");
    };
    let detail_exp = expanded(&detail_snap.views);
    assert!(has_text(&detail_exp, "Microsoft Teams"));
    assert!(has_text(&detail_exp, "记得带上压测报告"));
    // 校验详情顶栏几何：返回按钮与底部滚动正文严格左对齐，右侧四个操作按钮保持标准尺寸无挤压变形
    let back_rect = button(&detail_exp, "back").rect;
    let body_rect = detail_exp
        .primitives
        .iter()
        .find(|p| matches!(p.paint, Paint::ScrollText(_)))
        .expect("缺少滚动正文")
        .rect;
    assert_eq!(back_rect.x, body_rect.x, "返回按钮左沿应与正文左沿对齐");
    assert_eq!((back_rect.width, back_rect.height), (36.0, 36.0));
    let copy_rect = button(&detail_exp, "detail_copy:fg1").rect;
    let quiet_rect = button(&detail_exp, "detail_quiet:fg1").rect;
    let open_rect = button(&detail_exp, "detail_open:fg1").rect;
    let ignore_rect = button(&detail_exp, "detail_ignore:fg1").rect;
    for (name, r) in [
        ("detail_copy:fg1", copy_rect),
        ("detail_quiet:fg1", quiet_rect),
        ("detail_ignore:fg1", ignore_rect),
    ] {
        assert_eq!((r.width, r.height), (36.0, 36.0), "{name} 尺寸变形: {r:?}");
    }
    assert_eq!((open_rect.width, open_rect.height), (52.0, 36.0));
    // 四个顶栏操作按钮等间距（12 DIP）且同高水平对齐
    assert_eq!(quiet_rect.x - (copy_rect.x + copy_rect.width), 12.0);
    assert_eq!(open_rect.x - (quiet_rect.x + quiet_rect.width), 12.0);
    assert_eq!(ignore_rect.x - (open_rect.x + open_rect.width), 12.0);
    assert_eq!(copy_rect.y, ignore_rect.y);

    // 快捷切换该应用为「轻提示」
    click(&host, &detail_exp, "detail_quiet:fg1");
    let q1 = next(&host);
    let q2 = next(&host);
    let quiet_detail = match (q1, q2) {
        (HostCommand::Upsert(s), HostCommand::Alert(_))
        | (HostCommand::Alert(_), HostCommand::Upsert(s)) => s,
        other => panic!("切换轻提示应刷新详情并弹反馈: {other:?}"),
    };
    assert!(has_text(&expanded(&quiet_detail.views), "轻提示"));

    // 收起胶囊时自动从二级详情复位回一级列表
    assert!(host.send(
        "notifications",
        PluginEvent::Presentation("inbox".into(), Some(Presentation::Compact))
    ));
    let HostCommand::Upsert(reset_list_snap) = next(&host) else {
        panic!("收起后应退回一级列表");
    };
    let reset_list = expanded(&reset_list_snap.views);
    assert!(has_text(&reset_list, "系统通知"));

    // 打开 Slack 详情并点「打开」唤醒窗口，成功后自动移出待处理列表
    click(&host, &reset_list, "open:sl1");
    let HostCommand::Upsert(sl_detail) = next(&host) else {
        panic!("应进入 Slack 详情");
    };
    click(&host, &expanded(&sl_detail.views), "detail_open:sl1");
    let HostCommand::Upsert(after_open) = next(&host) else {
        panic!("唤醒应用成功后应从收件箱移除该条");
    };
    assert!(has_text(&expanded(&after_open.views), "1 条待处理"));

    // 10. 脏输入容错（NBSP/全角空格/\0/纯前缀标题）、通知更新升级 code 渠道、合并横幅点击唤醒失败兜底入列
    let dirty_cmds = step(&host, "dirty_inputs_and_code_upgrade");
    let dirty_otp = dirty_cmds
        .iter()
        .find_map(|c| match c {
            HostCommand::Alert(a) if a.id.id.as_ref() == "alert:dirty1" => Some(a.as_ref()),
            _ => None,
        })
        .expect("含 NUL 正文与全角空白应用名的通知应正常提取验证码");
    assert_eq!(dirty_otp.channel.as_ref(), "code");
    let dirty_exp = expanded(&dirty_otp.views);
    assert!(has_text(&dirty_exp, "Unmapped") && has_text(&dirty_exp, "903412"));
    // 点击整条验证码提醒本体直接复制口令且 p.feedback 不因空白应用名崩溃
    assert!(host.route(StageEvent::AlertEnded(
        dirty_otp.id.clone(),
        dirty_otp.revision,
        Activated(1),
    )));
    assert!(matches!(next(&host), HostCommand::Alert(fb) if fb.channel.as_ref() == "feedback"));

    // 原普通通知 upg1 更新出验证码后应以独立 ID 拆出升级为 code 渠道，不覆盖原合并横幅
    let upgraded_code = dirty_cmds
        .iter()
        .rev()
        .find_map(|c| match c {
            HostCommand::Alert(a)
                if a.id.id.as_ref() == "code:upg1" && a.channel.as_ref() == "code" =>
            {
                Some(a.as_ref())
            }
            _ => None,
        })
        .expect("更新出验证码的通知应升级至 code 渠道");
    assert!(has_text(&expanded(&upgraded_code.views), "774109"));
    assert!(host.route(StageEvent::AlertEnded(
        upgraded_code.id.clone(),
        upgraded_code.revision,
        User,
    )));

    // 合并横幅点击本体但应用无法唤醒时，两条消息兜底进入收件箱并弹 warning 反馈，绝不丢失
    let unmapped_burst = dirty_cmds
        .iter()
        .rev()
        .find_map(|c| match c {
            HostCommand::Alert(a)
                if a.channel.as_ref() == "message"
                    && has_text(&expanded(&a.views), "Unmapped · 2 条新通知") =>
            {
                Some(a.as_ref())
            }
            _ => None,
        })
        .expect("b1 与 b2 应合并为 Unmapped 突发横幅");
    assert!(host.route(StageEvent::AlertEnded(
        unmapped_burst.id.clone(),
        unmapped_burst.revision,
        Activated(1),
    )));
    let fb1 = next(&host);
    let fb2 = next(&host);
    let fallback_inbox = match (fb1, fb2) {
        (HostCommand::Upsert(s), HostCommand::Alert(a))
        | (HostCommand::Alert(a), HostCommand::Upsert(s)) => {
            assert_eq!(a.channel.as_ref(), "feedback");
            s
        }
        other => panic!("合并横幅唤醒失败应兜底入列并提示: {other:?}"),
    };
    assert!(has_text(&expanded(&fallback_inbox.views), "3 条待处理"));

    // 11. 挂载三个偏好页，验证按顺序匹配关键词、正则和时段。
    let session = host
        .router()
        .open_preferences("notifications")
        .unwrap()
        .unwrap();
    let page = prefs::page(&session);
    let tabs: Vec<&str> = page.tabs.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(tabs, ["通知设置", "应用规则", "内容规则"]);
    // 详情里的快捷操作应在第一次打开偏好页时写回，应用 ID 中的点不能被拆成多层键。
    assert_eq!(
        saved.try_recv().unwrap()["Teams.Foreground"]["mode"].as_str(),
        Some("quiet")
    );

    apply_settings(
        &mut host,
        r#"
        [[rules]]
        id = "rule_spam"
        schema = 1
        enabled = true
        name = "拦截营销推送"
        kind = "regex"
        scope = "any"
        pattern = "(促销|优惠券|直播间)"
        action = "ignore"

        [[rules]]
        id = "rule_p0"
        schema = 1
        enabled = true
        name = "工作时段告警穿透前台"
        kind = "regex"
        scope = "body"
        pattern = '\[告警\]|\bP0\b'
        time_limit = true
        time_start = "09:00"
        time_end = "18:00"
        action = "banner"

        [[rules]]
        id = "rule_night_mute"
        schema = 1
        enabled = true
        name = "深夜免打扰"
        kind = "keyword"
        scope = "any"
        pattern = "备份"
        time_limit = true
        time_start = "23:00"
        time_end = "08:00"
        action = "ignore"

        [[rules]]
        id = "rule_routine_quiet"
        schema = 1
        enabled = true
        name = "例行通知轻提示"
        kind = "keyword"
        scope = "body"
        pattern = "周报|备份完成|自动归档任务成功"
        action = "quiet"
    "#,
    );
    // 消费 settings 事件触发的收件箱刷新
    let _ = next(&host);
    let rules_page = prefs::page(&session);
    let PrefsNode::Section { children, .. } = rules_page.tabs[2].children.last().unwrap().content()
    else {
        panic!("缺少匹配规则分节")
    };
    let PrefsNode::Collection { items, .. } = children.last().unwrap().content() else {
        panic!("缺少规则列表")
    };
    assert!(
        items
            .last()
            .unwrap()
            .subtitle
            .as_ref()
            .unwrap()
            .contains("自动归档任务成功")
    );
    drop(session);

    let rule_cmds = step(&host, "content_rules_check");
    let rule_alerts: Vec<&AlertSnapshot> = rule_cmds
        .iter()
        .filter_map(|c| match c {
            HostCommand::Alert(a) => Some(a.as_ref()),
            _ => None,
        })
        .collect();
    // r_spam 被正则拦截；r_p0 穿透前台静默弹 message 横幅；r_quiet 跳过未到时段的深夜规则并命中关键词弹 quiet 轻提示
    assert_eq!(rule_alerts.len(), 2, "{rule_alerts:?}");
    assert_eq!(
        (&*rule_alerts[0].id.id, &*rule_alerts[0].channel),
        ("alert:r_p0", "message")
    );
    assert_eq!(
        (&*rule_alerts[1].id.id, &*rule_alerts[1].channel),
        ("alert:r_quiet", "quiet")
    );
    assert!(host.route(StageEvent::AlertEnded(
        rule_alerts[0].id.clone(),
        rule_alerts[0].revision,
        User,
    )));
    assert!(host.route(StageEvent::AlertEnded(
        rule_alerts[1].id.clone(),
        rule_alerts[1].revision,
        User,
    )));

    // 12. 隐私脱敏模式切换：同时刷新在途提醒（tg1）与收件箱，剥离标题、正文和头像；关闭 keep_inbox 清空收件箱
    apply_settings(&mut host, r#"content = "source""#);
    let HostCommand::Alert(redacted_tg1) = next(&host) else {
        panic!("切换隐私模式应立即脱敏在途横幅");
    };
    assert!(!has_text(&expanded(&redacted_tg1.views), "设计群"));
    let HostCommand::Upsert(redacted_snap) = next(&host) else {
        panic!("切换隐私模式应立即刷新收件箱");
    };
    let redacted_exp = expanded(&redacted_snap.views);
    assert!(!has_text(&redacted_exp, "林工") && !has_text(&redacted_exp, "压测报告"));
    assert!(has_text(&redacted_exp, "Microsoft Teams"));

    apply_settings(&mut host, "keep_inbox = false");
    assert_eq!(
        next(&host),
        HostCommand::End(ActivityId::new("notifications", "inbox"))
    );

    // 13. 卸载插件并确认工作线程与订阅干净退出
    assert_eq!(host.unload("notifications"), UnloadResult::Exited);
}
