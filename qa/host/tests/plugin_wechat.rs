//! 验证微信消息插件的分类提醒、免打扰/前台静默实时设置、已读联动撤回、点击直达重试、预览与真实 DLL 卸载。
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
    elseif cmd == "update_and_read" then
      _G.__mock_time = "10:42"
      listener {
        added = {},
        removed = { "service_box" },
        updated = {
          { id = "xiaolin", kind = "message", title = "小林", body = "记得带头盔", unread = 2, muted = false, mention = false, foreground = false, avatar = png },
          { id = "gh_weekly", kind = "official", title = "技术周刊", body = "勘误更新", unread = 2, muted = false, mention = false, foreground = false },
        },
      }
    elseif cmd == "muted_allowed_and_fg" then
      _G.__mock_time = "10:43"
      listener {
        added = {
          { id = "noisy@chatroom", kind = "group", title = "闲聊大群", sender = "路人", body = "免打扰放行测试", unread = 3, muted = true, mention = false, foreground = false },
          { id = "fg_friend", kind = "message", title = "前台好友", body = "前台静默时不弹窗", unread = 1, muted = false, mention = false, foreground = true },
        },
        updated = {},
        removed = {},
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

fn apply_settings(
    host: &mut PluginHost,
    alert_duration: i64,
    ignore_muted: bool,
    suppress_foreground: bool,
) {
    let settings = [
        (
            "alert_duration".into(),
            toml::Value::Integer(alert_duration),
        ),
        ("ignore_muted".into(), toml::Value::Boolean(ignore_muted)),
        (
            "suppress_foreground".into(),
            toml::Value::Boolean(suppress_foreground),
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
    assert_eq!(
        host.plugins()[0].settings.get("alert_duration"),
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

    // 校验全部 5 个 Channel 在各打扰等级与停靠方向下的预览输出。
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

    // 首轮：默认提示时长 15 秒；免打扰且无 @我 的 noisy@chatroom 被默认过滤，带 @我 的免打扰群正常提醒。
    let initial = step(&host, "initial");
    assert_eq!(initial.len(), 4);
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
    let a_service = check_alert(
        &initial[2],
        "service_box",
        "service",
        "顺丰速运",
        "您的快件已签收",
        15,
    );
    let a_official = check_alert(
        &initial[3],
        "gh_weekly",
        "official",
        "技术周刊",
        "第 42 期已发布",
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

    let _ = &a_official;
    finish(&host, &a_friend, Timeout);
    assert!(expect_activity(&host, "inbox").active);
    finish(&host, &a_group, Preempted);
    expect_activity(&host, "inbox");
    finish(&host, &a_service, Expired);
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
        ["微信通知", "3 条待处理 · 1 条提到我", "全部忽略"]
    );

    // 微信内已读 service_box 自动从积压移除；
    // 已进入积压列表的 xiaolin 收到第 2 条消息时以稳定 ID "xiaolin" 再次弹出新横幅；
    // 仍在途的 gh_weekly 横幅同样以稳定 ID "gh_weekly" 原位更新（不发前置 Dismiss，保证同 Owner::Alert 下头像零闪烁）。
    let rev = step(&host, "update_and_read");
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

    // 第 2 条 xiaolin 横幅同样自然超时后，回到积压顶部且不产生重复会话行。
    finish(&host, &xiaolin_alert, Timeout);
    let updated_inbox = expanded(&expect_activity(&host, "inbox").views);
    let rev_text = labels(&updated_inbox);
    assert_eq!(rev_text[1], "2 条待处理 · 1 条提到我");
    assert_eq!(&rev_text[3..6], ["小林", "[2条] 记得带头盔", "10:42"]);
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

    // 动态修改设置：提示时长调为 3 秒 + 放行免打扰会话 + 开启微信前台静默（Applied 不重载）。
    apply_settings(&mut host, 3, false, true);
    let batch2 = step(&host, "muted_allowed_and_fg");
    assert_eq!(batch2.len(), 1);
    let a_muted = check_alert(
        &batch2[0],
        "noisy@chatroom",
        "group",
        "路人 · 闲聊大群",
        "[3条] 免打扰放行测试",
        3,
    );
    finish(&host, &a_muted, Timeout);
    let two_rows = expanded(&expect_activity(&host, "inbox").views);
    assert_eq!(labels(&two_rows)[1], "2 条待处理");

    // 重新开启忽略免打扰会话时，积压列表中的非 @我 免打扰项立即清理。
    apply_settings(&mut host, 15, true, false);
    let cleaned = expanded(&expect_activity(&host, "inbox").views);
    assert_eq!(labels(&cleaned)[1], "1 条待处理");

    // 忽略最后一条后积压角标自动结束。
    click(&host, &cleaned, "ignore:xiaolin");
    assert_eq!(next(&host), HostCommand::End(inbox_id));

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
    apply_settings(&mut host, 8, false, true);

    let start = std::time::Instant::now();
    assert_eq!(host.unload("wechat"), UnloadResult::Exited);
    assert!(start.elapsed() < Duration::from_millis(500));
}

#[test]
fn wechat_subscription_messages_dismiss_host_alerts() {
    let lua = mlua::Lua::new();
    let wrapper = include_str!("../../../libs/island-wechat/src/wechat.lua");
    let script = r#"
        local dismissed, callbacks, batch = {}, {}, nil
        island = {
            on = function(name, fn) callbacks[name] = fn end,
            dismiss_alert = function(id) table.insert(dismissed, id) end,
        }
        local native = {
            start = function() return {} end,
            cancel = function() end,
            poll = function() local value = batch; batch = nil; return value end,
            activate = function(_, id) return id == "opened" end,
        }
        local wechat = assert((function(...) __WRAPPER__ end)(native, "island.wechat.changed"))
        local seen = {}
        wechat.watch(function(b) table.insert(seen, #b.removed) end)
        batch = {removed = {"removed"}, added = {}, updated = {}}
        callbacks["island.wechat.changed"]()
        assert(wechat.activate("opened") == true)
        assert(wechat.activate("missing") == false)
        return table.concat(dismissed, ","), table.concat(seen, ",")
    "#
    .replace("__WRAPPER__", wrapper);
    let (dismissed, seen): (String, String) = lua.load(script).eval().unwrap();
    assert_eq!(dismissed, "removed,opened");
    assert_eq!(seen, "1");
}
