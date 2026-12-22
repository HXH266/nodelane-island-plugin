#[allow(dead_code)]
#[path = "common/activity.rs"]
mod activity;
#[allow(dead_code)]
#[path = "common/forms.rs"]
mod forms;
#[path = "common/inbox.rs"]
mod inbox;
#[path = "common/prefs.rs"]
mod prefs;
#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use inbox::{AVATAR, click, compact, expanded, step};
use island_core::{
    activity::{
        ActivityId, AlertEndReason::*, AlertSnapshot, BANNER_DURATION, ChannelPolicy,
        DEFAULT_ALERT_TTL, HostCommand, Residency,
    },
    layout::{Layout, Paint},
    prefs::PrefsNode,
    stage::StageEvent,
    view::{Color, ImageFit},
};
use island_script::PluginHost;
use std::{fs, time::Duration};
use support::{Fixture, next};

const ICON: &[u8] = include_bytes!("../../../plugins/qq/assets/icon.png");
const MAIL: &[u8] = include_bytes!("../../../plugins/qq/assets/mail.png");

// 在入口代码前替换系统通知；头像解码、布局和点击路由仍经过宿主。
const FIXTURE: &str = r#"
local time = "10:41"
os.date = function(fmt) assert(fmt == "%H:%M"); return time end

local ffi = require "ffi"
local browser_hwnd = ffi.cast("void *", 101)
local pool_hwnd = ffi.cast("void *", 102)
local tool_hwnd = ffi.cast("void *", 103)
local qq_hwnd = ffi.cast("void *", 104)
local foreground = browser_hwnd
local attached, qq_iconic, raised, allowed_any = false, false, 0, 0
local scheduled

local raw_load = ffi.load
ffi.load = function(name)
  if name == "kernel32" then
    return {
      GetCurrentThreadId = function() return 11 end,
      OpenProcess = function(access, inherit, pid)
        assert(access == 0x1000 and inherit == 0)
        return ffi.cast("void *", pid)
      end,
      QueryFullProcessImageNameW = function(proc, flags, buf, len)
        assert(flags == 0)
        local path = proc == ffi.cast("void *", 777) and [[D:\QQNT\QQ.exe]] or [[C:\App\chrome.exe]]
        for i = 1, #path do buf[i - 1] = path:byte(i) end
        len[0] = #path
        return 1
      end,
      CloseHandle = function() return 1 end,
    }
  elseif name == "dwmapi" then
    return {
      DwmGetWindowAttribute = function(_, attr, out, size)
        assert(attr == 14 and size == 4)
        out[0] = 0
        return 0
      end,
    }
  elseif name == "user32" then
    local order = { browser_hwnd, pool_hwnd, tool_hwnd, qq_hwnd }
    return {
      FindWindowExW = function(parent, after, cls, title)
        assert(parent == nil and title == nil)
        if cls[0] ~= string.byte("C") then return nil end
        if after == nil then return order[1] end
        for i = 1, #order - 1 do
          if after == order[i] then return order[i + 1] end
        end
        return nil
      end,
      IsWindow = function(h) return h ~= nil and 1 or 0 end,
      IsWindowVisible = function(h) return h == pool_hwnd and 0 or 1 end,
      GetWindow = function(_, cmd) assert(cmd == 4); return nil end,
      GetWindowLongW = function(h, idx)
        if idx == -20 and h == tool_hwnd then return 0x80 end
        return 0
      end,
      IsHungAppWindow = function() return 0 end,
      GetWindowPlacement = function(_, p)
        p.normal.left, p.normal.top, p.normal.right, p.normal.bottom = 0, 0, 900, 640
        return 1
      end,
      GetWindowThreadProcessId = function(h, out)
        if out ~= nil then out[0] = h == browser_hwnd and 500 or 777 end
        return h == browser_hwnd and 22 or 33
      end,
      IsIconic = function(h) return (h == qq_hwnd and qq_iconic) and 1 or 0 end,
      ShowWindow = function(h, cmd)
        assert(h == qq_hwnd and cmd == 9)
        qq_iconic = false
        return 1
      end,
      GetForegroundWindow = function() return foreground end,
      AllowSetForegroundWindow = function(pid)
        if pid == 0xFFFFFFFF then allowed_any = allowed_any + 1 else assert(pid == 777) end
        return 1
      end,
      AttachThreadInput = function(cur, fg_tid, enable)
        assert(cur == 11 and fg_tid == 22)
        attached = enable ~= 0
        return 1
      end,
      BringWindowToTop = function(h) assert(h == qq_hwnd); return 1 end,
      SetForegroundWindow = function(h)
        assert(h == qq_hwnd)
        -- 模拟 Windows 前台锁：未挂载当前前台线程输入队列时拒绝抢焦。
        if attached then
          foreground = h
          raised = raised + 1
          return 1
        end
        return 0
      end,
    }
  end
  return raw_load(name)
end

island.after = function(ms, fn)
  scheduled = { ms = ms, fn = fn }
  return { cancel = function() scheduled = nil end }
end

local function action(id, success)
  return function(...)
    assert(select('#', ...) == 0)
    island.activity { id = id }
    return success
  end
end

-- 在进程边界替换诊断，不在用户的 QQ 通道发送任何测试通知。
local probe, job = require "qq_probe"
probe.start = function(repair, done)
  assert(not job)
  job = { repair = repair, done = done }
  return function() job = nil end
end

island.notifications.watch = function(filter, callback)
  assert(filter.source == "QQ" and filter.default_enabled == true)
  assert(table.concat(filter.activation_keys, ",") == "subcmd,chatType")
  assert(table.concat(filter.activation_origins, ",") ==
    "ntqq-notification://ExternalCommand,guild-notification://ExternalCommand")
  callback { sources={QQ="ready"}, added = {
    {id="a", texts={"小林", "运营活动提醒：明天有优惠"}, avatar=png},
    {id="b", texts={"[有人@我] 阿远", "[图片]", "车友群"}, tag="https://example.invalid/", activate=action("failed")},
    {id="c", texts={"骑行频道", "[有人@我] 出发"}, activation={subcmd="openGuildMsg"}, activate=action("old", true)},
    {id="d", texts={"小林", "路线图"}, activation={subcmd="openEmail"}, avatar=png, activate=action("old", true)},
    {id="e", texts={"春日骑行打卡"}, has_inline_image=true},
    {id="f", texts={"车友群", "小林：出发"}, activation={chattype="2"}, avatar=png:sub(1,-2)}, -- 损坏的头像
    {id="g", texts={"新邮件来自 小林", "你好"}, activation={chattype="1"}},
    {id="h", texts={"语音邀请"}, activation={subcmd="openGuildVoiceMic"}},
    {id="i", texts={"读书会", "轮到你发言啦，", "快回到房间开麦发言吧~"}},
    {id="j", texts={}, has_inline_image=true}, {id="k", texts={"频道私信", "你好"}},
    {id="l", texts={"小林", "新邮件来自 阿远"}, has_inline_image=true},
    {id="m", texts={}}, {id="n", texts={"QQ","甲","乙","丙"}},
  }, updated={}, removed={} }
  -- 同批撤回和替换列表里的消息与在途提醒。
  island.on("step", function(name)
    if name == "revise" then
      time = "10:42"
      callback { sources={QQ="ready"}, added={}, removed={"a","f"}, updated={
        {id="c", texts={"摄影交流", "看图"}, activation={chattype="4"}, activate=action("new", true)},
        {id="d", texts={"新邮件来自 阿远", "集合地点"}, activate=action("mail", true)},
      } }
    elseif name == "reclassify" then
      callback { sources={QQ="ready"}, added={{id="o", texts={"[有人@我] 小林", "集合", "车友群"}}}, removed={}, updated={
        {id="c", texts={"小林", "看图", "摄影群"}},
        {id="d", texts={"阿远", "集合地点"}},
      } }
    elseif name:match("^source:") then
      local status = name:sub(8)
      callback { sources=status=="off" and {} or {QQ=status}, added={}, updated={}, removed={} }
    elseif name == "test_toast" then
      local test = {id="probe", group=probe.group, tag="probe-0123456789", texts={"测试通知"}}
      callback { sources={QQ="ready"}, added={test}, updated={test}, removed={} }
      callback { sources={QQ="ready"}, added={{id="real", texts=test.texts, tag=test.tag}}, updated={}, removed={"probe"} }
    elseif name:match("^check:") or name:match("^repair:") then
      assert(job and job.repair == (name:sub(1,6)=="repair"))
      local code, done = name:match(":(.+)"), job.done
      job = nil
      done(tonumber(code) or code)
    elseif name == "cancelled" then
      assert(not job)
    elseif name == "verify_no_raise" then
      assert(foreground == browser_hwnd and raised == 0 and scheduled == nil and not attached)
      assert(allowed_any == 3)
    elseif name == "followup" then
      -- 点击会话后立即级联置顶且已解绑输入队列；随后模拟协议异步恢复/重排导致失焦，由跟进定时器拉回前台并停表。
      assert(foreground == qq_hwnd and raised == 1 and not attached)
      assert(scheduled and scheduled.ms == 240)
      foreground, qq_iconic = browser_hwnd, true
      local first = scheduled.fn
      scheduled = nil
      first()
      assert(qq_iconic and foreground == browser_hwnd and scheduled and scheduled.ms == 140)
      local second = scheduled.fn
      scheduled = nil
      second()
      assert(not qq_iconic and foreground == qq_hwnd and raised == 2 and not attached and scheduled == nil)
    elseif name ~= "sync" then
      error("未知步骤：" .. tostring(name))
    end
    island.activity {id="receipt"}
  end)
end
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

fn activity_id() -> ActivityId {
    ActivityId::new("qq", "inbox")
}

fn start(files: &Fixture, fixture: &str) -> PluginHost {
    let dir = files.dir.join("plugins/qq");
    fs::create_dir_all(dir.join("qq.store")).unwrap();
    fs::copy("../../plugins/qq/qq_probe.lua", dir.join("qq_probe.lua")).unwrap();
    fs::write(dir.join("qq.store/icon.png"), ICON).unwrap();
    fs::write(dir.join("qq.store/mail.png"), MAIL).unwrap();
    let script = include_str!("../../../plugins/qq/init.lua");
    let (header, body) = script.split_once("]]").unwrap();
    fs::write(
        dir.join("init.lua"),
        format!("{header}]]{AVATAR}{fixture}{body}"),
    )
    .unwrap();
    files.start()
}

#[test]
#[ignore = "需要已安装并允许通知的 QQ；只检查发送状态，不读取或发送消息"]
fn qq_probes_windows_through_the_real_process_handle() {
    let files = Fixture::shadow();
    let mut host = start(
        &files,
        r#"
island.notifications.watch = function() island.activity { id="loaded" } end
"#,
    );
    next(&host);
    let s = host.router().open_preferences("qq").unwrap().unwrap();
    forms::press(&s, &prefs::page(&s), "诊断通道");
    let mut page = prefs::page(&s);
    if forms::section(&page).len() == 1 {
        page = prefs::page(&s);
    }
    assert!(forms::notice(forms::section(&page), "允许 QQ"), "{page:?}");
    assert_eq!(host.unload("qq"), island_script::UnloadResult::Exited);
}

#[test]
fn qq_diagnosis_separates_listener_access_from_sender_repair() {
    let files = Fixture::new();
    let mut host = start(&files, FIXTURE);
    step(&host, "sync");
    let session = host.router().open_preferences("qq").unwrap().unwrap();
    let mut page = prefs::page(&session);
    assert!(matches!(
        page.tabs[0].children[1].content(),
        PrefsNode::ManagedSettingsSection { keys: None, .. }
    ));
    for (status, hint) in [
        ("off", "请开启"),
        ("denied", "未授权"),
        ("unavailable", "无法读取"),
        ("standby", "另一插件"),
        ("ready", "已连接"),
    ] {
        assert!(step(&host, &format!("source:{status}")).is_empty());
        page = prefs::page(&session);
        assert!(matches!(forms::section(&page)[0].content(),
            PrefsNode::Row { description: Some(text), .. } if text.contains(hint)));
    }
    for (button, reply, hint) in [
        ("诊断通道", "check:11", "QQ 通知已关闭"),
        ("诊断通道", "check:13", "系统策略"),
        ("诊断通道", "check:15", "应用标识"),
        ("诊断通道", "check:16", "腾讯签名"),
        ("诊断通道", "check:timeout", "超时"),
        ("诊断通道", "check:17", "0x80070490"),
        ("修复通道", "repair:19", "未能确认"),
        ("诊断通道", "check:17", "0x80070490"),
        ("修复通道", "repair:18", "已恢复"),
        ("诊断通道", "check:10", "允许 QQ"),
    ] {
        forms::press(&session, &page, button);
        let busy = prefs::page(&session);
        assert!(matches!(forms::rows(&busy)[0].content(),
            PrefsNode::Section { actions, .. } if actions.iter().all(|a| a.disabled)
                && actions.iter().any(|a| a.label == button && a.loading)));
        if reply == "repair:18" {
            let events = step(&host, "test_toast");
            assert!(matches!(events.as_slice(), [HostCommand::Alert(a)] if &*a.id.id == "real"));
        }
        assert!(step(&host, reply).is_empty());
        page = prefs::page(&session);
        assert!(forms::notice(forms::section(&page), hint));
        assert!(matches!(forms::rows(&page)[0].content(),
            PrefsNode::Section { actions, .. } if actions.iter().any(|a| a.label == "修复通道") == (reply == "check:17")));
        if reply == "check:17" {
            step(&host, "source:off");
            assert!(matches!(forms::rows(&prefs::page(&session))[0].content(),
                PrefsNode::Section { actions, .. } if actions.len() == 1));
            step(&host, "source:ready");
            page = prefs::page(&session);
        }
    }
    forms::press(&session, &page, "诊断通道");
    prefs::page(&session);
    drop(session);
    assert!(step(&host, "cancelled").is_empty());
    assert_eq!(host.unload("qq"), island_script::UnloadResult::Exited);
}

#[test]
fn qq_notifications_follow_their_id_from_banner_to_inbox() {
    let files = Fixture::new();
    let mut host = start(&files, FIXTURE);
    let inbox = activity_id();
    let channels = &host.plugins()[0].policy.channels;
    let on_demand = ChannelPolicy::Activity {
        resident: Residency::OnDemand,
    };
    assert_eq!(channels["inbox"], on_demand);
    let qq = island_script::decode_image(ICON, None).unwrap();
    let mail = island_script::decode_image(MAIL, None).unwrap();
    let check = |id: &str, channel: &str, title: &str, body: &str| {
        let HostCommand::Alert(a) = next(&host) else {
            panic!("缺少提醒 {id}")
        };
        assert_eq!((&*a.id.id, &*a.channel), (id, channel));
        assert_eq!(channels[channel], ChannelPolicy::DEFAULT_ALERT);
        assert_eq!(
            (a.duration, a.ttl),
            (Some(BANNER_DURATION), DEFAULT_ALERT_TTL)
        );
        assert_eq!(a.clickable, matches!(id, "b" | "c" | "d"));
        let compact = compact(&a.views, None);
        let full = expanded(&a.views);
        assert_eq!(labels(&compact), [title]);
        assert_eq!(labels(&full), [title, body]);
        for frame in [compact, full] {
            let avatar = &frame.primitives[0];
            let Paint::Image(image, ImageFit::Cover) = &avatar.paint else {
                panic!("缺少图标")
            };
            match channel {
                "mail" => {
                    assert_eq!(image.source_hash, mail.source_hash);
                    assert_eq!(avatar.radius, avatar.rect.width / 4.);
                }
                _ if id == "a" => assert_eq!(image.bgra.as_ref(), [0, 0, 255, 255]),
                _ => assert_eq!(image.source_hash, qq.source_hash),
            }
        }
        *a
    };
    let finish = |a: &AlertSnapshot, reason| {
        assert!(host.route(StageEvent::AlertEnded(a.id.clone(), a.revision, reason)));
    };
    let activity = |id: &str| {
        let HostCommand::Upsert(s) = next(&host) else {
            panic!("未收到 {id}")
        };
        assert_eq!(s.id, ActivityId::new("qq", id));
        s
    };

    let friend = check("a", "message", "小林", "运营活动提醒：明天有优惠");
    let group = check("b", "group", "[有人@我] 阿远 · 车友群", "[图片]");
    let guild = check("c", "guild", "骑行频道", "[有人@我] 出发");
    check("d", "mail", "小林", "路线图");
    let campaign = check("e", "campaign", "运营活动提醒", "春日骑行打卡");
    check("f", "group", "车友群", "小林：出发");
    let chat = check("g", "message", "新邮件来自 小林", "你好");
    let invite = check("h", "guild", "语音邀请", "收到一条新消息");
    let invitation = "轮到你发言啦， 快回到房间开麦发言吧~";
    let voice = check("i", "guild", "读书会", invitation);
    check("j", "campaign", "运营活动提醒", "QQ 有新活动");
    check("k", "guild", "频道私信", "你好");
    check("l", "message", "小林", "新邮件来自 阿远");
    let empty = check("m", "message", "QQ", "收到一条新消息");
    let multi = check("n", "message", "QQ", "甲 乙 丙");

    // 手动关闭、被抑制的提醒和活动海报不入列。
    finish(&chat, User);
    finish(&invite, Suppressed);
    finish(&campaign, Expired);
    finish(&voice, User);
    // 首条横幅最后结束，不能盖过后到的消息。
    for (a, reason) in [(&group, Expired), (&guild, Preempted)] {
        finish(a, reason);
        assert!(activity("inbox").active);
    }
    finish(&friend, Timeout);
    let views = activity("inbox").views;
    assert_eq!(views.minimal, views.compact_leading);
    let folded = compact(&views, None);
    let [icon, dot] = folded.primitives.as_slice() else {
        panic!("收起时只应有企鹅和红点")
    };
    assert!(matches!(&icon.paint, Paint::Image(i, _) if i.source_hash == qq.source_hash));
    assert!(
        matches!(dot.paint, Paint::Progress(p) if p.color == Some(Color::SEMANTIC_DESTRUCTIVE))
    );
    assert_eq!(dot.rect.right(), icon.rect.right());
    assert_eq!(dot.rect.bottom(), icon.rect.bottom());
    let list = expanded(&views);
    assert!(
        !compact(&views, Some(&list)).has_elements(),
        "展开后不重复显示角标"
    );
    let text = labels(&list);
    assert_eq!(
        &text[..3],
        ["QQ 通知", "3 条待处理 · 2 条提到我", "全部忽略"]
    );
    assert_eq!(&text[3..7], ["骑行频道", "@我", "出发", "10:41"]);

    // 撤回、同 ID 更新、打开失败都不能让旧动作串到其他行。
    let batch = step(&host, "revise");
    let [HostCommand::Dismiss(id), HostCommand::Alert(updated), ..] = batch.as_slice() else {
        panic!("未撤回和更新在途提醒")
    };
    assert_eq!(
        (&*id.id, &*updated.id.id, &*updated.channel),
        ("f", "d", "mail")
    );
    let list = expanded(&inbox::activity(&batch).views);
    let text = labels(&list);
    assert_eq!(text[1], "2 条待处理 · 1 条提到我");
    assert_eq!(&text[3..6], ["摄影交流", "看图", "10:42"]);
    assert_eq!(&text[6..], ["阿远 · 车友群", "@我", "[图片]", "10:41"]);
    finish(updated, Activated(1));
    activity("mail");
    // 原动作失败后仍可重试，不能弹出额外提醒或移除该行；邮件与失败点击均不置顶 QQ 聊天窗。
    for _ in 0..2 {
        click(&host, &list, "open:b");
        activity("failed");
    }
    assert!(step(&host, "verify_no_raise").is_empty());
    click(&host, &list, "ignore:b");
    let single = expanded(&activity("inbox").views);
    assert_eq!(labels(&single)[1], "1 条待处理");
    assert_eq!(single.buttons().count(), 2);
    click(&host, &single, "open:c");
    activity("new");
    assert_eq!(next(&host), HostCommand::End(inbox.clone()));
    assert!(step(&host, "followup").is_empty());

    // 没有原动作的消息只保留忽略按钮。
    finish(&empty, Timeout);
    let readonly = expanded(&activity("inbox").views);
    assert_eq!(readonly.buttons().count(), 1);
    inbox::button(&readonly, "ignore:m");
    finish(&multi, Timeout);
    click(&host, &expanded(&activity("inbox").views), "clear");
    assert_eq!(next(&host), HostCommand::End(inbox));
    assert_eq!(host.unload("qq"), island_script::UnloadResult::Exited);
}

#[test]
fn qq_settings_filter_live_and_pending_notifications_without_reloading() {
    let files = Fixture::new();
    fs::write(
        files.dir.join("config.toml"),
        "[plugins.qq.settings]\nmessage=false\nguild=false\ncampaign=false\nhide_content=true\nalert_duration=1",
    )
    .unwrap();
    let mut host = start(&files, FIXTURE);
    let batch = step(&host, "sync");
    let [
        HostCommand::Alert(group),
        HostCommand::Alert(mail),
        HostCommand::Alert(active),
    ] = batch.as_slice()
    else {
        panic!("启动时应只收到两条群消息和一封邮件")
    };
    assert_eq!(
        [&*group.id.id, &*mail.id.id, &*active.id.id],
        ["b", "d", "f"]
    );
    assert_eq!(mail.duration, Some(Duration::from_secs(1)));
    assert_eq!(labels(&expanded(&mail.views)), ["小林", "有新消息"]);
    for alert in [group, mail] {
        assert!(host.route(StageEvent::AlertEnded(
            alert.id.clone(),
            alert.revision,
            Timeout
        )));
    }
    let pending = step(&host, "sync");
    assert_eq!(
        labels(&expanded(&inbox::activity(&pending).views))[1],
        "2 条待处理 · 1 条提到我"
    );

    // 关闭群消息同时撤回在途和积压的群消息，保留邮件；开启频道不补发。
    activity::change(
        &mut host,
        toml::toml! { group = false guild = true alert_duration = 30 },
    );
    let changed = step(&host, "sync");
    let [HostCommand::Dismiss(id), HostCommand::Upsert(inbox)] = changed.as_slice() else {
        panic!("应撤回群提醒并刷新积压列表")
    };
    assert_eq!(id, &active.id);
    let list = expanded(&inbox.views);
    assert_eq!(labels(&list)[1], "1 条待处理");
    assert!(labels(&list).contains(&"路线图"));
    inbox::button(&list, "open:d");

    let revised = step(&host, "revise");
    let [HostCommand::Alert(guild), HostCommand::Upsert(_)] = revised.as_slice() else {
        panic!("应按新设置提醒频道消息，邮件只更新列表")
    };
    assert_eq!(&*guild.channel, "guild");
    assert_eq!(guild.duration, Some(Duration::from_secs(30)));
    assert_eq!(guild.ttl, Duration::from_secs(60));

    // 在途和积压的同 ID 通知改为已关闭类型时，一并清掉旧内容。
    assert_eq!(
        step(&host, "reclassify"),
        [
            HostCommand::Dismiss(guild.id.clone()),
            HostCommand::End(activity_id())
        ]
    );
    activity::change(&mut host, toml::toml! { mail = false guild = false });
    assert!(step(&host, "revise").is_empty());
    assert_eq!(host.unload("qq"), island_script::UnloadResult::Exited);
}
