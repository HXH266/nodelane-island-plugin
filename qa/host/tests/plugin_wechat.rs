//! 验证微信消息插件的类型开关（服务号与公众号默认静默）、免打扰/前台静默实时设置、已读联动撤回、点击直达重试、预览与真实 DLL 卸载。
#[path = "common/cdylib.rs"]
mod cdylib;
#[allow(dead_code)]
#[path = "common/inbox.rs"]
mod inbox;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use inbox::{AVATAR, click, compact, expanded, step};
use island_core::{
    activity::{
        ActivityId, AlertEndReason::*, AlertSnapshot, ChannelPolicy, DEFAULT_ALERT_TTL,
        HostCommand, Residency,
    },
    layout::{Layout, Paint},
    stage::StageEvent,
    view::{Color, ImageFit},
};
use island_script::{PluginHost, SettingsUpdate, UnloadResult};
use std::{fs, time::Duration};
use support::{Fixture, next};

const ICON: &[u8] = include_bytes!("../../../plugins/wechat.store/icon.png");
const SCRIPT: &str = include_str!("../../../plugins/wechat/init.lua");

const MOCK_MODULE: &str = r#"
local M = {}
local listener
local outcomes = {}

function M.watch(fn)
  listener = fn
  island.on("step", function(cmd)
    if cmd == "initial" then
      _G.__mock_time = "10:41"
      listener {
        added = {
          { id = "xiaolin", kind = "message", title = "小林", body = "明天一起去骑车吗？", unread = 1, muted = false, mention = false, foreground = false, avatar = png },
          { id = "ride@chatroom", kind = "group", title = "周末骑行群", sender = "阿远", body = "明早八点集合", unread = 2, muted = true, mention = true, foreground = false, avatar = png:sub(1, -2) },
          { id = "noisy@chatroom", kind = "group", title = "闲聊大群", sender = "路人", body = "刷屏消息", unread = 5, muted = true, mention = false, foreground = false },
          { id = "service_box", kind = "service", title = "服务号", sender = "顺丰速运", body = "您的快件已签收", unread = 1, muted = false, mention = false, foreground = false },
          { id = "gh_weekly", kind = "official", title = "技术周刊", body = "第 42 期已发布", unread = 1, muted = false, mention = false, foreground = false },
        },
        updated = {},
        removed = {},
      }
    elseif cmd == "service_and_official" then
      _G.__mock_time = "10:42"
      listener {
        added = {
          { id = "notify_msg", kind = "service", title = "服务通知", sender = "顺丰速运", body = "您的快件已签收", unread = 1, muted = false, mention = false, foreground = false },
          { id = "gh_weekly", kind = "official", title = "技术周刊", body = "第 42 期已发布", unread = 1, muted = false, mention = true, foreground = false },
        },
        updated = {},
        removed = {},
      }
    elseif cmd == "update_in_flight" then
      _G.__mock_time = "10:43"
      listener {
        added = {},
        removed = {},
        updated = {
          { id = "xiaolin", kind = "message", title = "小林", body = "记得带头盔", unread = 2, muted = false, mention = false, foreground = false, avatar = png },
          { id = "gh_weekly", kind = "official", title = "技术周刊", body = "勘误更新", unread = 2, muted = false, mention = false, foreground = false },
        },
      }
    elseif cmd == "group_and_fg_filter" then
      _G.__mock_time = "10:44"
      listener {
        added = {
          { id = "unmuted@chatroom", kind = "group", title = "项目讨论组", sender = "小王", body = "普通群聊消息", unread = 1, muted = false, mention = false, foreground = false },
          { id = "at_me@chatroom", kind = "group", title = "项目讨论组", sender = "小王", body = "请确认排期", unread = 1, muted = false, mention = true, foreground = false },
          { id = "fg_friend", kind = "message", title = "前台好友", body = "前台静默时不弹窗", unread = 1, muted = false, mention = false, foreground = true },
        },
        updated = {},
        removed = {},
      }
    elseif cmd == "muted_allowed" then
      _G.__mock_time = "10:45"
      listener {
        added = {
          { id = "noisy@chatroom", kind = "group", title = "闲聊大群", sender = "路人", body = "免打扰放行测试", unread = 3, muted = true, mention = false, foreground = false },
        },
        updated = {},
        removed = {},
      }
    elseif cmd == "read_xiaolin" then
      listener {
        added = {},
        updated = {},
        removed = { "xiaolin" },
      }
    end
    island.activity { id = "receipt" }
  end)
  return function() listener = nil end
end

function M.activate(id)
  if id == "ride@chatroom" and not outcomes[id] then
    outcomes[id] = true
    island.activity { id = "wake-failed" }
    return false
  end
  island.activity { id = "opened:" .. id }
  return true
end

return M
"#;

const TIME_PATCH: &str = r#"
_G.__mock_time = "10:40"
os.date = function(fmt) assert(fmt == "%H:%M"); return _G.__mock_time end
"#;

fn labels(view: &Layout) -> Vec<&str> {
    view.primitives
        .iter()
        .filter_map(|p| match &p.paint {
            Paint::Text(t) => Some(t.text.content.as_ref()),
            _ => None,
        })
        .collect()
}

#[derive(Clone, Copy)]
struct WeChatPrefs {
    message: bool,
    group: bool,
    mention: bool,
    service: bool,
    official: bool,
    alert_duration: i64,
    ignore_muted: bool,
    suppress_foreground: bool,
}

impl Default for WeChatPrefs {
    fn default() -> Self {
        Self {
            message: true,
            group: true,
            mention: true,
            service: false,
            official: false,
            alert_duration: 15,
            ignore_muted: true,
            suppress_foreground: false,
        }
    }
}

fn apply_settings(host: &mut PluginHost, prefs: WeChatPrefs) {
    let settings = [
        ("message".into(), toml::Value::Boolean(prefs.message)),
        ("group".into(), toml::Value::Boolean(prefs.group)),
        ("mention".into(), toml::Value::Boolean(prefs.mention)),
        ("service".into(), toml::Value::Boolean(prefs.service)),
        ("official".into(), toml::Value::Boolean(prefs.official)),
        (
            "alert_duration".into(),
            toml::Value::Integer(prefs.alert_duration),
        ),
        (
            "ignore_muted".into(),
            toml::Value::Boolean(prefs.ignore_muted),
        ),
        (
            "suppress_foreground".into(),
            toml::Value::Boolean(prefs.suppress_foreground),
        ),
    ]
    .into_iter()
    .collect();
    // SAFETY: 同一受信任插件与临时目录，验证当前代实时监听 settings 事件而不触发重载。
    let updated = unsafe { host.update_settings("wechat", settings, None) }.unwrap();
    assert_eq!(updated, SettingsUpdate::Applied);
}

#[test]
fn wechat_plugin_routes_uia_batches_previews_settings_and_activation() {
    let files = Fixture::new();
    let dir = files.dir.join("plugins");
    fs::create_dir_all(dir.join("island")).unwrap();
    fs::create_dir_all(dir.join("wechat.store")).unwrap();
    fs::write(dir.join("wechat.store/icon.png"), ICON).unwrap();
    fs::write(
        dir.join("island/wechat.lua"),
        format!("{AVATAR}\n{MOCK_MODULE}"),
    )
    .unwrap();

    let (header, body) = SCRIPT.split_once("]]").unwrap();
    fs::write(
        dir.join("wechat.lua"),
        format!("{header}]]{TIME_PATCH}{body}"),
    )
    .unwrap();

    let mut host = files.start();
    let loaded = &host.plugins()[0].settings;
    assert_eq!(loaded.get("message"), Some(&toml::Value::Boolean(true)));
    assert_eq!(loaded.get("group"), Some(&toml::Value::Boolean(true)));
    assert_eq!(loaded.get("mention"), Some(&toml::Value::Boolean(true)));
    assert_eq!(loaded.get("service"), Some(&toml::Value::Boolean(false)));
    assert_eq!(loaded.get("official"), Some(&toml::Value::Boolean(false)));
    assert_eq!(
        loaded.get("alert_duration"),
        Some(&toml::Value::Integer(15))
    );

    let inbox_id = ActivityId::new("wechat", "inbox");
    let channels = host.plugins()[0].policy.channels.clone();
    assert_eq!(
        channels["inbox"],
        ChannelPolicy::Activity {
            resident: Residency::OnDemand,
        }
    );
    for ch in ["message", "group", "service", "official"] {
        assert_eq!(channels[ch], ChannelPolicy::DEFAULT_ALERT);
    }

    // 即使服务号与公众号默认关闭，全部 5 个 Channel 在各打扰等级与停靠方向下的预览仍须正常返回。
    preview::check(&host, "wechat", "inbox", "微信通知");
    preview::check(&host, "wechat", "message", "小林");
    preview::check(&host, "wechat", "group", "周末骑行群");
    preview::check(&host, "wechat", "service", "顺丰速运");
    preview::check(&host, "wechat", "official", "技术周刊");

    let wx_icon = island_script::decode_image(ICON, None).unwrap();
    let check_alert = |batch_cmd: &HostCommand,
                       expected_id: &str,
                       channel: &str,
                       title: &str,
                       body: &str,
                       expected_secs: u64|
     -> AlertSnapshot {
        let HostCommand::Alert(a) = batch_cmd else {
            panic!("预期提醒 {expected_id}，实际收到 {batch_cmd:?}");
        };
        assert_eq!((&*a.id.id, &*a.channel), (expected_id, channel));
        let expected_ttl = DEFAULT_ALERT_TTL.max(Duration::from_secs(expected_secs * 2));
        assert_eq!(
            (a.duration, a.ttl, a.clickable),
            (Some(Duration::from_secs(expected_secs)), expected_ttl, true)
        );
        let c = compact(&a.views, None);
        let e = expanded(&a.views);
        assert_eq!(labels(&c), [title]);
        assert_eq!(labels(&e), [title, body]);
        let Paint::Image(img, ImageFit::Cover) = &c.primitives[0].paint else {
            panic!("缺少微信图标");
        };
        if expected_id == "xiaolin" {
            assert_eq!(img.bgra.as_ref(), [0, 0, 255, 255]);
        } else {
            assert_eq!(img.source_hash, wx_icon.source_hash);
        }
        (**a).clone()
    };

    // 首轮：服务号与公众号默认关闭不提示，免打扰且无 @我 的 noisy@chatroom 默认过滤；
    // 仅好友消息与带 @我 的群消息弹出提醒。
    let initial = step(&host, "initial");
    assert_eq!(initial.len(), 2);
    let a_friend = check_alert(
        &initial[0],
        "xiaolin",
        "message",
        "小林",
        "明天一起去骑车吗？",
        15,
    );
    let a_group = check_alert(
        &initial[1],
        "ride@chatroom",
        "group",
        "[有人@我] 阿远 · 周末骑行群",
        "[2条] 明早八点集合",
        15,
    );

    let finish = |host: &PluginHost, a: &AlertSnapshot, reason| {
        assert!(host.route(StageEvent::AlertEnded(a.id.clone(), a.revision, reason)));
    };
    let expect_activity = |host: &PluginHost, id: &str| {
        let HostCommand::Upsert(s) = next(host) else {
            panic!("预期 Activity {id}");
        };
        assert_eq!(s.id, ActivityId::new("wechat", id));
        s
    };

    finish(&host, &a_friend, Timeout);
    assert!(expect_activity(&host, "inbox").active);
    finish(&host, &a_group, Preempted);
    let snap = expect_activity(&host, "inbox");

    let folded = compact(&snap.views, None);
    let [icon_prim, dot_prim] = folded.primitives.as_slice() else {
        panic!("紧凑态应仅展示微信图标与红点");
    };
    assert!(matches!(&icon_prim.paint, Paint::Image(i, _) if i.source_hash == wx_icon.source_hash));
    assert!(
        matches!(dot_prim.paint, Paint::Progress(p) if p.color == Some(Color::SEMANTIC_DESTRUCTIVE))
    );

    let list = expanded(&snap.views);
    let text = labels(&list);
    assert_eq!(
        &text[..3],
        ["微信通知", "2 条待处理 · 1 条提到我", "全部忽略"]
    );

    // 手动开启服务号通知和公众号与订阅号后，新到达的通知正常弹窗；
    // 且公众号即便携带伪造的 mention 标记也不会展示「[有人@我]」前缀。
    apply_settings(
        &mut host,
        WeChatPrefs {
            service: true,
            official: true,
            ..Default::default()
        },
    );
    let enabled_batch = step(&host, "service_and_official");
    assert_eq!(enabled_batch.len(), 2);
    let a_service = check_alert(
        &enabled_batch[0],
        "notify_msg",
        "service",
        "顺丰速运",
        "您的快件已签收",
        15,
    );
    let a_official = check_alert(
        &enabled_batch[1],
        "gh_weekly",
        "official",
        "技术周刊",
        "第 42 期已发布",
        15,
    );
    finish(&host, &a_service, Expired);
    let with_service = expanded(&expect_activity(&host, "inbox").views);
    assert_eq!(labels(&with_service)[1], "3 条待处理 · 1 条提到我");

    // 已进入积压列表的 xiaolin 收到第 2 条消息时以稳定 ID "xiaolin" 再次弹出新横幅；
    // 仍在途的 gh_weekly 横幅同样以稳定 ID "gh_weekly" 原位更新（不发前置 Dismiss，保证头像零闪烁）。
    let rev = step(&host, "update_in_flight");
    let xiaolin_alert = rev
        .iter()
        .find_map(|c| match c {
            HostCommand::Alert(a) if &*a.id.id == "xiaolin" => Some((**a).clone()),
            _ => None,
        })
        .expect("同一未读会话收到第 2 条消息时必须再次弹出横幅提醒");
    assert_eq!(
        labels(&expanded(&xiaolin_alert.views)),
        ["小林", "[2条] 记得带头盔"]
    );
    assert!(
        !rev.iter()
            .any(|c| matches!(c, HostCommand::Dismiss(id) if &*id.id == "gh_weekly")),
        "在途横幅更新不得发送前置 Dismiss，否则会改变 Owner 导致头像重播入场闪烁"
    );
    let gh_updated = rev
        .iter()
        .find_map(|c| match c {
            HostCommand::Alert(a) if &*a.id.id == "gh_weekly" => Some((**a).clone()),
            _ => None,
        })
        .expect("在途 gh_weekly 横幅应以同一稳定 ID 原位更新");
    assert_eq!(gh_updated.id, a_official.id);

    // 第 2 条 xiaolin 横幅自然超时后，回到积压顶部且不产生重复会话行。
    finish(&host, &xiaolin_alert, Timeout);
    let before_disable = expanded(&expect_activity(&host, "inbox").views);
    assert_eq!(labels(&before_disable)[1], "3 条待处理 · 1 条提到我");

    // 再次关闭服务号与公众号开关时，在途 gh_weekly 横幅立即撤回，积压中的 notify_msg 同步移除。
    apply_settings(&mut host, WeChatPrefs::default());
    let mut saw_dismiss = false;
    let mut updated_inbox = None;
    for _ in 0..2 {
        match next(&host) {
            HostCommand::Dismiss(id) if &*id.id == "gh_weekly" => saw_dismiss = true,
            HostCommand::Upsert(s) if s.id == inbox_id => updated_inbox = Some(expanded(&s.views)),
            other => panic!("关闭服务号与公众号后收到意外指令: {other:?}"),
        }
    }
    assert!(saw_dismiss, "关闭公众号开关应立即撤回在途 gh_weekly 横幅");
    let updated_inbox = updated_inbox.expect("关闭服务号开关应同步清理积压列表");
    let rev_text = labels(&updated_inbox);
    assert_eq!(rev_text[1], "2 条待处理 · 1 条提到我");
    assert_eq!(&rev_text[3..6], ["小林", "[2条] 记得带头盔", "10:43"]);
    assert_eq!(
        &rev_text[6..],
        ["阿远 · 周末骑行群", "@我", "[2条] 明早八点集合", "10:41"]
    );

    // 首次点击唤醒失败（模拟微信已退出）保留条目供重试；第二次点击成功唤醒后移出积压。
    click(&host, &updated_inbox, "open:ride@chatroom");
    expect_activity(&host, "wake-failed");
    click(&host, &updated_inbox, "open:ride@chatroom");
    expect_activity(&host, "opened:ride@chatroom");
    let single = expanded(&expect_activity(&host, "inbox").views);
    assert_eq!(labels(&single)[1], "1 条待处理");

    // 关闭常规群消息但保留「群聊 @我」，提示时长调为 3 秒并开启前台静默：
    // 未免打扰的普通群聊与前台好友均静默，仅 @我 的群聊弹窗。
    apply_settings(
        &mut host,
        WeChatPrefs {
            group: false,
            mention: true,
            alert_duration: 3,
            suppress_foreground: true,
            ..Default::default()
        },
    );
    let group_filtered = step(&host, "group_and_fg_filter");
    assert_eq!(group_filtered.len(), 1);
    let a_mention = check_alert(
        &group_filtered[0],
        "at_me@chatroom",
        "group",
        "[有人@我] 小王 · 项目讨论组",
        "请确认排期",
        3,
    );
    finish(&host, &a_mention, Timeout);
    let with_mention = expanded(&expect_activity(&host, "inbox").views);
    assert_eq!(labels(&with_mention)[1], "2 条待处理 · 1 条提到我");

    // 同时关闭「群消息」与「群聊 @我」后，积压中的 @我 群聊立即清理。
    apply_settings(
        &mut host,
        WeChatPrefs {
            group: false,
            mention: false,
            ..Default::default()
        },
    );
    let after_mention_off = expanded(&expect_activity(&host, "inbox").views);
    assert_eq!(labels(&after_mention_off)[1], "1 条待处理");

    // 恢复群消息并关闭「忽略免打扰会话」，免打扰群正常进入积压；重新开启忽略免打扰后立即清理。
    apply_settings(
        &mut host,
        WeChatPrefs {
            ignore_muted: false,
            ..Default::default()
        },
    );
    let muted_batch = step(&host, "muted_allowed");
    assert_eq!(muted_batch.len(), 1);
    let a_muted = check_alert(
        &muted_batch[0],
        "noisy@chatroom",
        "group",
        "路人 · 闲聊大群",
        "[3条] 免打扰放行测试",
        15,
    );
    finish(&host, &a_muted, Timeout);
    let two_rows = expanded(&expect_activity(&host, "inbox").views);
    assert_eq!(labels(&two_rows)[1], "2 条待处理");

    apply_settings(&mut host, WeChatPrefs::default());
    let cleaned = expanded(&expect_activity(&host, "inbox").views);
    assert_eq!(labels(&cleaned)[1], "1 条待处理");

    // 微信内读掉最后一条好友消息后，积压角标自动结束。
    let read_cmds = step(&host, "read_xiaolin");
    assert_eq!(read_cmds, [HostCommand::End(inbox_id)]);

    assert_eq!(host.unload("wechat"), UnloadResult::Exited);
}

#[test]
fn wechat_plugin_loads_previews_and_unloads_with_real_native_dll() {
    let files = Fixture::shadow();
    let dir = files.dir.join("plugins");
    let dll_dir = cdylib::build(&["wechat"], false);
    files.install_modules(&dll_dir, &["wechat"]);
    fs::create_dir_all(dir.join("wechat.store")).unwrap();
    fs::write(dir.join("wechat.store/icon.png"), ICON).unwrap();
    fs::write(dir.join("wechat.lua"), SCRIPT).unwrap();

    let mut host = files.start();
    for (ch, expected) in [
        ("inbox", "微信通知"),
        ("message", "小林"),
        ("group", "周末骑行群"),
        ("service", "顺丰速运"),
        ("official", "技术周刊"),
    ] {
        preview::check(&host, "wechat", ch, expected);
    }
    apply_settings(
        &mut host,
        WeChatPrefs {
            service: true,
            alert_duration: 8,
            ignore_muted: false,
            suppress_foreground: true,
            ..Default::default()
        },
    );

    let start = std::time::Instant::now();
    assert_eq!(host.unload("wechat"), UnloadResult::Exited);
    assert!(start.elapsed() < Duration::from_millis(500));
}
