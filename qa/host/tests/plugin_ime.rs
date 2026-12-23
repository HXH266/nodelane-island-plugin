//! 输入法指示插件联测：胶囊定制与预览、快捷控制、切换提醒、受限输入上下文和卸载回收。
#[path = "common/cdylib.rs"]
mod cdylib;
#[allow(dead_code, reason = "只用页面分节与按钮回放")]
#[path = "common/forms.rs"]
mod forms;
#[path = "common/prefs.rs"]
mod prefs;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "仅使用插件夹具与有界命令接收")]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{
        ActivityId, ActivitySnapshot, AlertEndReason, AlertSnapshot, ChannelPolicy, ExpandedSize,
        HostCommand, InterruptionLevel, Residency,
    },
    arbiter::Owner,
    layout::{self, CompactKind, Layout, Monospace, Paint, Primitive, Slot},
    prefs::{ActionId, EntityItem, PrefsNode, PrefsPage, PreviewResponse, SettingValue},
    stage::{
        StageEvent,
        preview::{Mode, settled},
    },
    view::{CanvasOp, Color},
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate, UnloadResult, discover, package};
use std::fs;
use support::{Fixture, next};

const SOURCE: &[u8] = include_bytes!("../../../plugins/ime/init.lua");

const MOCK_MODULE: &str = r#"
local s = {
  chinese = true, caps_lock = false, full_shape = false, chinese_punctuation = true,
  controllable = true, convertible = true, lang = "zh-CN", name = "微软拼音", source_id = "pinyin", window = 100,
}
local watched, sys_opened, wetype_shape, sogou_shape = false, 0, false, false
local function snap()
  local copy = {}
  for k, v in pairs(s) do copy[k] = v end
  copy.shape_available = s.convertible and (s.name ~= "微信输入法" or wetype_shape)
  copy.shape_controllable = copy.shape_available and (s.name ~= "搜狗拼音" or sogou_shape)
  copy.chinese_punctuation = s.chinese and s.chinese_punctuation
  return copy
end
local function flip(field)
  return function(want)
    -- 真实 DLL 总是返回布尔值；用 and/or 会把从开启切到关闭的 false 丢成 nil。
    if want == nil then want = not s[field] end
    s[field] = want
    return snap()
  end
end
island.on("step", function(cmd)
  if cmd == "key_en" then s.chinese = false
  elseif cmd == "win_zh" then s.window, s.chinese, s.full_shape = 200, true, true
  elseif cmd == "win_en" then s.window, s.chinese, s.full_shape = 300, false, false
  elseif cmd == "shift_space" and snap().shape_controllable then s.full_shape = not s.full_shape
  elseif cmd == "shape_menu" then s.full_shape = not s.full_shape
  elseif cmd == "sogou_hotkey_on" then sogou_shape = true
  elseif cmd == "ctrl_period" then s.chinese_punctuation = not s.chinese_punctuation
  elseif cmd == "caps_on" then s.caps_lock = true
  elseif cmd == "caps_off" then s.caps_lock = false
  elseif cmd == "wetype" then s.name, s.source_id = "微信输入法", "wetype"
  elseif cmd == "sogou" then s.name, s.source_id = "搜狗拼音", "sogou"
  elseif cmd == "sogou_en" then s.name, s.source_id, s.chinese, s.full_shape = "搜狗拼音", "sogou", false, true
  elseif cmd == "other_profile" then s.source_id, s.full_shape = "sogou-2", false
  elseif cmd == "us_layout" then
    s.source_id = "us"
    s.window, s.chinese, s.controllable, s.convertible = 400, false, true, false
    s.full_shape, s.chinese_punctuation, s.lang, s.name = false, false, "en-US", "美式键盘"
  elseif cmd == "password_box" then
    s.controllable, s.convertible, s.chinese, s.full_shape = false, false, false, false
  elseif cmd == "sys_count?" then
    island.activity { id = "sys:" .. sys_opened }
    island.activity { id = "receipt" }
    return
  end
  island.activity { id = "patched" }
end)
island.on("sync", function()
  assert(watched, "ime.watch must be active")
  island.activity { id = "receipt" }
end)
return {
  status = snap,
  watch = function(ev)
    assert(ev == nil or ev == "island.ime")
    watched = true
    return { cancel = function()
      local f = assert(io.open(island.native("cancelled"), "wb"))
      assert(f:write("ok")); assert(f:close())
      watched = false
    end }
  end,
  toggle_mode = flip("chinese"),
  toggle_caps = flip("caps_lock"),
  toggle_shape = flip("full_shape"),
  set_wetype_shape_hotkey = function(enabled) wetype_shape = enabled end,
  toggle_punctuation = flip("chinese_punctuation"),
  open_settings = function() sys_opened = sys_opened + 1; return true end,
}
"#;

fn id(local: &str) -> ActivityId {
    ActivityId::new("ime", local)
}

fn texts_in(layout: &Layout, slot: Slot) -> Vec<&str> {
    layout
        .primitives
        .iter()
        .filter_map(|p| match &p.paint {
            Paint::Text(t) if p.path.slot == slot => Some(t.text.content.as_ref()),
            _ => None,
        })
        .collect()
}

fn has_text(layout: &Layout, needle: &str) -> bool {
    layout
        .primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.contains(needle)))
}

fn button<'a>(layout: &'a Layout, name: &str) -> &'a Primitive {
    layout
        .buttons()
        .find(
            |p| matches!(&p.paint, Paint::Button(b) if b.accessible_name.as_deref() == Some(name)),
        )
        .unwrap_or_else(|| panic!("missing enabled button: {name}"))
}

fn assert_button_enabled(layout: &Layout, name: &str, expected: bool) {
    let active = layout.buttons().any(
        |p| matches!(&p.paint, Paint::Button(b) if b.accessible_name.as_deref() == Some(name)),
    );
    assert_eq!(active, expected, "button {name} enabled mismatch");
    if !expected {
        assert!(layout.primitives.iter().any(|p| {
            matches!(&p.paint, Paint::Button(b) if b.disabled && b.accessible_name.as_deref() == Some(name))
        }));
    }
}

fn click(host: &PluginHost, layout: &Layout, name: &str) {
    let btn = button(layout, name);
    assert!(host.route(StageEvent::Click {
        serial: 1,
        owner: Owner::Activity(id("status")),
        node: btn.id.clone(),
        path: btn.path.clone(),
        toggle: None,
    }));
}

fn drain_to_receipt(host: &PluginHost) -> Vec<HostCommand> {
    let mut cmds = Vec::new();
    loop {
        match next(host) {
            HostCommand::Upsert(s) if s.id == id("receipt") => return cmds,
            HostCommand::Upsert(s) if s.id == id("patched") => {}
            HostCommand::Alert(a) if a.id.plugin.as_ref() == "host" => panic!("host alert: {a:?}"),
            cmd => cmds.push(cmd),
        }
    }
}

fn sync(host: &PluginHost) -> Vec<HostCommand> {
    assert!(host.send(
        "ime",
        PluginEvent::Custom {
            name: "sync".into(),
            payload: None,
        }
    ));
    drain_to_receipt(host)
}

fn trigger(host: &PluginHost, cmd: &str) -> Vec<HostCommand> {
    for (name, payload) in [
        ("step", Some(cmd.as_bytes().to_vec())),
        ("island.ime", None),
    ] {
        assert!(host.send(
            "ime",
            PluginEvent::Custom {
                name: name.into(),
                payload,
            }
        ));
    }
    sync(host)
}

fn status_of(cmds: &[HostCommand]) -> &ActivitySnapshot {
    cmds.iter()
        .rev()
        .find_map(|c| match c {
            HostCommand::Upsert(s) if s.id == id("status") => Some(s.as_ref()),
            _ => None,
        })
        .expect("missing status Activity")
}

fn alerts_of<'a>(cmds: &'a [HostCommand], ch: &str) -> Vec<&'a AlertSnapshot> {
    cmds.iter()
        .filter_map(|c| match c {
            HostCommand::Alert(a) if a.channel.as_ref() == ch => Some(a.as_ref()),
            _ => None,
        })
        .collect()
}

fn compact(s: &ActivitySnapshot) -> Layout {
    layout::compact(&s.views, 1920., CompactKind::Single, None, &Monospace)
}

fn expanded(s: &ActivitySnapshot) -> Layout {
    layout::expanded(&s.views, ExpandedSize::L, 1920., &Monospace)
}

fn mock() -> Fixture {
    let files = Fixture::new();
    fs::create_dir_all(files.dir.join("plugins/ime/island")).unwrap();
    fs::write(files.dir.join("plugins/ime/init.lua"), SOURCE).unwrap();
    fs::write(files.dir.join("plugins/ime/island/ime.lua"), MOCK_MODULE).unwrap();
    files
}

fn apply(host: &mut PluginHost, cfg: &toml::Table) -> ActivitySnapshot {
    let validated = host.plugins()[0].validate_settings(cfg).unwrap();
    // SAFETY: 设置只发送给临时目录内的测试插件。
    assert_eq!(
        unsafe { host.update_settings("ime", validated, None) }.unwrap(),
        SettingsUpdate::Applied
    );
    let changes = sync(host);
    assert!(!changes.iter().any(|c| matches!(c, HostCommand::Alert(_))));
    status_of(&changes).clone()
}

#[test]
fn discovers_header_and_runs_with_real_shipped_ime_dll() {
    let f = Fixture::new();
    fs::write(f.dir.join("plugins/ime.lua"), SOURCE).unwrap();
    let found = discover(&f.dir).unwrap();
    assert!(found.rejected.is_empty(), "{:?}", found.rejected);
    let [spec] = found.plugins.try_into().unwrap();
    assert_eq!(
        (spec.id.as_str(), spec.name.as_str()),
        ("ime", "输入法指示")
    );
    package::validate_id(&spec.id).unwrap();
    package::version(&spec.version).unwrap();
    assert_eq!(spec.min_host.as_deref(), Some("0.4.2"));
    assert_eq!(
        spec.policy.channels["status"],
        ChannelPolicy::Activity {
            resident: Residency::Always
        }
    );
    for ch in ["mode", "caps", "shape"] {
        assert_eq!(
            spec.policy.channels[ch],
            ChannelPolicy::Alert {
                enabled: true,
                level: InterruptionLevel::Peek
            }
        );
    }

    let dll = cdylib::build(&["ime"], false).join("island_ime.dll");
    let lib = f.dir.join("plugins/island");
    fs::create_dir_all(&lib).unwrap();
    fs::copy(dll, lib.join("ime.dll")).unwrap();

    let mut host = f.start();
    assert!(matches!(next(&host), HostCommand::Upsert(s) if s.id == id("status")));
    preview::check(&host, "ime", "status", "微软拼音");
    preview::check(&host, "ime", "mode", "中文输入");
    preview::check(&host, "ime", "caps", "大写锁定已开启");
    preview::check(&host, "ime", "shape", "已切换到全角");
    assert_eq!(host.unload("ime"), UnloadResult::Exited);
}

#[test]
fn tracks_mode_caps_settings_and_grades_controls_for_us_layout_and_password_box() {
    let files = mock();
    let mut host = files.start();
    let startup = sync(&host);
    assert!(!startup.iter().any(|c| matches!(c, HostCommand::Alert(_))));
    let s0 = status_of(&startup);
    assert!(!s0.active);
    assert_eq!(texts_in(&compact(s0), Slot::CompactLeading), ["中", "a"]);
    let exp0 = expanded(s0);
    assert!(has_text(&exp0, "微软拼音 · 半角 · 中文标点"));
    assert!(
        layout::compact(
            &s0.views,
            1920.,
            CompactKind::Single,
            Some(&exp0),
            &Monospace
        )
        .primitives
        .is_empty(),
        "Compact 图元在展开后应全部迁移，不残留顶部分离胶囊"
    );

    // 同窗口按键切英文弹提示；跨窗口切焦回中文默认静默更新胶囊
    let to_en = trigger(&host, "key_en");
    assert_eq!(
        texts_in(&compact(status_of(&to_en)), Slot::CompactLeading),
        ["英", "a"]
    );
    assert_eq!(alerts_of(&to_en, "mode").len(), 1);

    let win_zh = trigger(&host, "win_zh");
    assert_eq!(
        texts_in(&compact(status_of(&win_zh)), Slot::CompactLeading),
        ["中", "a"]
    );
    assert!(alerts_of(&win_zh, "mode").is_empty());
    assert!(alerts_of(&win_zh, "shape").is_empty());

    // Caps Lock 开启与关闭联动 active、强调色与提醒
    let caps_on = trigger(&host, "caps_on");
    let cs = status_of(&caps_on);
    assert!(cs.active && cs.accent == Some(Color::rgb(0xFF9F0A)));
    assert_eq!(texts_in(&compact(cs), Slot::CompactLeading), ["中", "A"]);
    assert_eq!(alerts_of(&caps_on, "caps").len(), 1);

    let caps_off = trigger(&host, "caps_off");
    assert!(!status_of(&caps_off).active);
    for a in alerts_of(&caps_off, "caps") {
        assert!(host.route(StageEvent::AlertEnded(
            a.id.clone(),
            a.revision,
            AlertEndReason::Timeout
        )));
    }

    // 热更新设置：only_caps_on + EN 标签 + 跨窗口提醒
    let mut cfg = host.plugins()[0].settings.clone();
    cfg.insert("only_caps_on".into(), true.into());
    cfg.insert("mode_label".into(), "mix".into());
    cfg.insert("alert_on_window_change".into(), true.into());
    assert_eq!(
        texts_in(&compact(&apply(&mut host, &cfg)), Slot::CompactLeading),
        ["中"]
    );

    let win_en = trigger(&host, "win_en");
    let s_en = status_of(&win_en);
    assert_eq!(texts_in(&compact(s_en), Slot::CompactLeading), ["EN"]);
    assert_eq!(alerts_of(&win_en, "mode").len(), 1);
    assert_eq!(alerts_of(&win_en, "shape").len(), 1);

    // 展开快捷按钮（使用宿主标准 p.actions）交互且不自触发回声提醒
    let exp = expanded(s_en);
    click(&host, &exp, "切换中英文输入模式");
    assert!(host.send(
        "ime",
        PluginEvent::Custom {
            name: "island.ime".into(),
            payload: None,
        }
    ));
    let m_click = sync(&host);
    assert!(alerts_of(&m_click, "mode").is_empty());
    let exp = expanded(status_of(&m_click));
    assert!(has_text(&exp, "中文输入"));

    click(&host, &exp, "切换全角与半角字符");
    let exp = expanded(status_of(&sync(&host)));
    assert!(has_text(&exp, "全角"));

    click(&host, &exp, "切换中文与英文标点");
    let exp = expanded(status_of(&sync(&host)));
    assert!(has_text(&exp, "英文标点"));

    click(&host, &exp, "切换 Caps Lock 大小写锁定");
    let c_click = sync(&host);
    assert!(alerts_of(&c_click, "caps").is_empty());
    let sc = status_of(&c_click);
    assert_eq!(texts_in(&compact(sc), Slot::CompactLeading), ["中", "A"]);

    click(&host, &expanded(sc), "打开系统语言与输入法设置");
    let _ = sync(&host);
    assert!(host.send(
        "ime",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(b"sys_count?".to_vec()),
        }
    ));
    assert!(
        drain_to_receipt(&host)
            .iter()
            .any(|c| matches!(c, HostCommand::Upsert(s) if s.id == id("sys:1")))
    );

    // 美式键盘（装有中文输入法）：中英与大小写可点，全半角与标点禁用
    let us_exp = expanded(status_of(&trigger(&host, "us_layout")));
    assert!(has_text(&us_exp, "美式键盘 · en-US"));
    assert_button_enabled(&us_exp, "切换中英文输入模式", true);
    assert_button_enabled(&us_exp, "切换 Caps Lock 大小写锁定", true);
    assert_button_enabled(&us_exp, "切换全角与半角字符", false);
    assert_button_enabled(&us_exp, "切换中文与英文标点", false);

    // 密码框（NOCONVERSION）：中英、全半角、标点全部禁用，仅大小写可点
    let pwd_exp = expanded(status_of(&trigger(&host, "password_box")));
    assert_button_enabled(&pwd_exp, "切换中英文输入模式", false);
    assert_button_enabled(&pwd_exp, "切换全角与半角字符", false);
    assert_button_enabled(&pwd_exp, "切换中文与英文标点", false);
    assert_button_enabled(&pwd_exp, "切换 Caps Lock 大小写锁定", true);

    assert_eq!(host.unload("ime"), UnloadResult::Exited);
    assert_eq!(
        fs::read(files.dir.join("plugins/ime/cancelled")).unwrap(),
        b"ok"
    );
}

fn sample(page: &PrefsPage) -> &PreviewResponse {
    let PrefsNode::Grid { children, .. } = forms::section(page)[0].content() else {
        panic!("缺少预览与布局设置")
    };
    let PrefsNode::IslandPreview(response) = children[0].content() else {
        panic!("缺少灵动岛预览")
    };
    response
}

fn indicators(page: &PrefsPage) -> (&[EntityItem], &ActionId) {
    let PrefsNode::Section { children, .. } = page.tabs[0].children[1].content() else {
        panic!("缺少显示内容")
    };
    let PrefsNode::Collection {
        items,
        on_reorder: Some(reorder),
        ..
    } = children[0].content()
    else {
        panic!("缺少可排序的显示项")
    };
    (items, reorder)
}

#[test]
fn preferences_save_visibility_and_order_and_preview_both_states_without_toggling_ime() {
    let files = mock();
    let (mut host, writes) = files.start_with_drafts();
    let _ = sync(&host);
    let session = host.router().open_preferences("ime").unwrap().unwrap();
    let page = prefs::page(&session);
    forms::press(&session, &page, "全部显示");
    let page = prefs::page(&session);
    assert!(writes.try_recv().is_ok());
    let (items, reorder) = indicators(&page);
    assert!(items.iter().all(|i| i.enabled == Some(true)));
    let order = items
        .iter()
        .rev()
        .map(|i| SettingValue::String(i.id.clone()))
        .collect();
    assert!(session.action(reorder.clone(), Some(SettingValue::Array(order))));
    let page = prefs::page(&session);
    let saved = writes.try_recv().unwrap();
    let preview = sample(&page);
    let mut side = Vec::new();
    settled(preview, Mode::Vertical, None, Monospace)
        .unwrap()
        .draw_commands(|cmd| side.push(cmd.paint.clone()));
    assert!(
        matches!(side.as_slice(), [Paint::Canvas(_), Paint::Canvas(_), Paint::Text(a), Paint::Text(zh)]
        if a.text.content.as_ref() == "a" && zh.text.content.as_ref() == "中")
    );
    let minimal = layout::minimal(&preview.views, None, &Monospace);
    assert_eq!(minimal.primitives.len(), 1);
    assert_eq!(minimal.primitives[0].paint, side[0]);
    forms::press(&session, &page, "切换示例");
    let page = prefs::page(&session);
    let other = layout::compact(
        &sample(&page).views,
        1920.,
        CompactKind::Single,
        None,
        &Monospace,
    );
    assert_eq!(texts_in(&other, Slot::CompactLeading), ["A", "英"]);
    assert_ne!(other.primitives[0].paint, side[0]);
    assert_ne!(other.primitives[1].paint, side[1]);
    assert!(writes.try_recv().is_err() && sync(&host).is_empty());

    let (items, _) = indicators(&page);
    assert_eq!(items[3].id, "mode");
    assert!(session.action(
        items[3].on_toggle.clone().unwrap(),
        Some(SettingValue::Bool(false))
    ));
    let page = prefs::page(&session);
    let hidden = writes.try_recv().unwrap();
    forms::press(&session, &page, "恢复默认");
    let _ = prefs::page(&session);
    let reset = writes.try_recv().unwrap();
    drop(session);

    // 回放实际写出的配置，校验偏好页与桌面胶囊使用同一顺序，预览没有改变系统状态。
    let all = compact(&apply(&mut host, &saved.settings));
    assert_eq!(texts_in(&all, Slot::CompactLeading), ["a", "中"]);
    assert_eq!(all.primitives[0].paint, side[0]);
    assert_eq!(all.primitives[1].paint, side[1]);
    let changed = apply(&mut host, &hidden.settings);
    assert_eq!(texts_in(&compact(&changed), Slot::CompactLeading), ["a"]);
    click(&host, &expanded(&changed), "切换中文与英文标点");
    let next = compact(status_of(&sync(&host)));
    assert_eq!(next.primitives[0].paint, other.primitives[0].paint);
    assert_eq!(next.primitives[1].paint, side[1]);
    let reset = compact(&apply(&mut host, &reset.settings));
    assert_eq!(texts_in(&reset, Slot::CompactLeading), ["中", "a"]);
    assert_eq!(reset.primitives.len(), 2);
    assert_eq!(host.unload("ime"), UnloadResult::Exited);
}

#[test]
fn switching_input_sources_shows_one_name_even_on_the_same_language_and_mode() {
    let files = mock();
    let mut host = files.start();
    let _ = sync(&host);
    // 同中英模式、同时改变模式和宽度、同名不同配置都应只提示一次新输入法。
    for (step, name) in [
        ("wetype", "微信输入法"),
        ("sogou_en", "搜狗拼音"),
        ("other_profile", "搜狗拼音"),
    ] {
        let changed = trigger(&host, step);
        let alerts = alerts_of(&changed, "mode");
        assert_eq!(alerts.len(), 1);
        let peek = layout::compact(
            &alerts[0].views,
            1920.,
            CompactKind::Single,
            None,
            &Monospace,
        );
        assert!(has_text(&peek, name));
        assert!(has_text(&expanded(status_of(&changed)), name));
        assert!(alerts_of(&changed, "shape").is_empty());
        assert!(trigger(&host, "resample").is_empty());
    }
    let other_window = trigger(&host, "us_layout");
    assert!(alerts_of(&other_window, "mode").is_empty());
    assert_eq!(host.unload("ime"), UnloadResult::Exited);
}

#[test]
fn punctuation_icon_and_button_follow_the_output_in_the_same_window() {
    let files = mock();
    let mut host = files.start();
    let _ = sync(&host);
    let mut cfg = host.plugins()[0].settings.clone();
    cfg["indicators"][3]["enabled"] = true.into();
    let _ = apply(&mut host, &cfg);
    // 只打开标点图标，检查桌面实际绘制的空心句号和实心点。
    let check = |cmds: &[HostCommand], chinese: bool, enabled: bool| {
        let status = status_of(cmds);
        let row = compact(status);
        let Paint::Canvas(icon) = &row.primitives.last().unwrap().paint else {
            panic!("标点图标缺失")
        };
        assert!(matches!(
            (chinese, icon.ops.first()),
            (true, Some(CanvasOp::Arc { .. })) | (false, Some(CanvasOp::Rect { .. }))
        ));
        let view = expanded(status);
        assert!(has_text(
            &view,
            if chinese {
                "中文标点"
            } else {
                "英文标点"
            }
        ));
        assert_button_enabled(&view, "切换中文与英文标点", enabled);
        view
    };
    for source in ["wetype", "sogou"] {
        check(&trigger(&host, source), true, true);
        let view = check(&trigger(&host, "ctrl_period"), false, true);
        click(&host, &view, "切换中文与英文标点");
        check(&sync(&host), true, true);
    }
    check(&trigger(&host, "key_en"), false, false);
    assert_eq!(host.unload("ime"), UnloadResult::Exited);
}

#[test]
fn shape_peeks_follow_hotkeys_even_when_the_indicator_is_hidden() {
    let files = mock();
    let mut host = files.start();
    let _ = sync(&host);
    let _ = trigger(&host, "wetype");
    for (title, tag) in [("已切换到全角", "●"), ("已切换到半角", "◐")] {
        let changed = trigger(&host, "shift_space");
        let alerts = alerts_of(&changed, "shape");
        assert_eq!(alerts.len(), 1);
        let peek = layout::compact(
            &alerts[0].views,
            1920.,
            CompactKind::Single,
            None,
            &Monospace,
        );
        assert!(has_text(&peek, title) && has_text(&peek, tag));
        assert!(alerts_of(&changed, "mode").is_empty());
        assert!(alerts_of(&trigger(&host, "resample"), "shape").is_empty());
    }
    // 切换输入法或进入受限输入框时，宽度值也可能跟着变。
    for step in ["sogou_en", "password_box"] {
        assert!(alerts_of(&trigger(&host, step), "shape").is_empty());
    }
    assert_eq!(host.unload("ime"), UnloadResult::Exited);
}

#[test]
fn width_availability_follows_the_ime_and_hotkey_setting() {
    let files = mock();
    let mut host = files.start();
    let _ = sync(&host);
    let mut cfg = host.plugins()[0].settings.clone();
    cfg["indicators"][2]["enabled"] = true.into();
    cfg.insert("shape_icon".into(), false.into());
    let _ = apply(&mut host, &cfg);
    let enabled = trigger(&host, "wetype");
    let wx = status_of(&enabled);
    assert!(has_text(&compact(wx), "半角"));
    click(&host, &expanded(wx), "切换全角与半角字符");
    let full = trigger(&host, "resample");
    assert!(has_text(&compact(status_of(&full)), "全角"));
    assert!(alerts_of(&full, "shape").is_empty());
    cfg.insert("wetype_shape".into(), false.into());
    let wx = apply(&mut host, &cfg);
    assert!(!has_text(&compact(&wx), "全角"));
    assert!(has_text(&expanded(&wx), "微信输入法 · 中文标点"));
    assert_button_enabled(&expanded(&wx), "切换全角与半角字符", false);
    assert_button_enabled(&expanded(&wx), "切换中文与英文标点", true);
    let en = trigger(&host, "sogou_en");
    let sogou = status_of(&en);
    assert!(has_text(&expanded(sogou), "搜狗拼音 · 全角"));
    assert_button_enabled(&expanded(sogou), "切换全角与半角字符", false);
    assert!(trigger(&host, "shift_space").is_empty());
    let menu = trigger(&host, "shape_menu");
    assert!(has_text(&compact(status_of(&menu)), "半角"));
    assert_eq!(alerts_of(&menu, "shape").len(), 1);
    let enabled = trigger(&host, "sogou_hotkey_on");
    assert_button_enabled(&expanded(status_of(&enabled)), "切换全角与半角字符", true);
    let full = trigger(&host, "shift_space");
    assert!(has_text(&compact(status_of(&full)), "全角"));
    click(&host, &expanded(status_of(&full)), "切换全角与半角字符");
    let half = sync(&host);
    assert_eq!(
        texts_in(&compact(status_of(&half)), Slot::CompactLeading),
        ["英", "a", "半角"]
    );
    assert!(alerts_of(&half, "mode").is_empty());
    assert!(alerts_of(&half, "shape").is_empty());
    assert_eq!(host.unload("ime"), UnloadResult::Exited);
}

#[test]
fn custom_layouts_update_in_place_and_skip_unsupported_indicators() {
    let files = mock();
    let mut host = files.start();
    let _ = sync(&host);
    let mut cfg = host.plugins()[0].settings.clone();
    for row in cfg["indicators"].as_array_mut().unwrap() {
        row["enabled"] = true.into();
    }
    cfg.insert("mode_label".into(), "custom".into());
    cfg.insert("zh_tag".into(), "拼音".into());
    cfg.insert("lower_tag".into(), "小写".into());
    cfg.insert("shape_icon".into(), false.into());
    cfg.insert("punct_icon".into(), false.into());
    cfg.insert("zh_punct_tag".into(), "句读".into());
    cfg.insert("punct_color".into(), "#87F7AD".into());
    cfg.insert("spacing".into(), 8.into());
    let all = apply(&mut host, &cfg);
    let row = compact(&all);
    assert_eq!(
        texts_in(&row, Slot::CompactLeading),
        ["拼音", "小写", "半角", "句读"]
    );
    assert!(
        row.primitives
            .iter()
            .any(|p| matches!(&p.paint, Paint::Text(t)
        if t.text.content.as_ref() == "句读" && t.text.color == Some(Color::rgb(0x87F7AD))))
    );
    let full = expanded(&all);
    assert!(
        !layout::compact(
            &all.views,
            1920.,
            CompactKind::Single,
            Some(&full),
            &Monospace
        )
        .has_elements()
    );

    assert_eq!(row.primitives.len(), 4);
    assert_eq!(
        texts_in(
            &layout::minimal(&all.views, None, &Monospace),
            Slot::Minimal
        ),
        ["中"]
    );
    cfg.insert("badge_style".into(), "keycap".into());
    let keycap = compact(&apply(&mut host, &cfg));
    assert_eq!(keycap.primitives.len(), 5);
    assert!(matches!(keycap.primitives[0].paint, Paint::Canvas(_)));
    cfg.insert("compact_layout".into(), "stacked".into());
    let grid = compact(&apply(&mut host, &cfg));
    assert!(grid.size.width < row.size.width);
    assert_eq!(grid.primitives.len(), 4);
    assert!(grid.primitives[0].rect.bottom() <= grid.primitives[2].rect.y);
    cfg.insert("compact_layout".into(), "split".into());
    cfg.insert("badge_style".into(), "line".into());
    let split = compact(&apply(&mut host, &cfg));
    assert_eq!(texts_in(&split, Slot::CompactLeading), ["拼音", "小写"]);
    assert_eq!(texts_in(&split, Slot::CompactTrailing), ["半角", "句读"]);

    cfg["indicators"][0]["enabled"] = false.into();
    cfg.insert("only_caps_on".into(), true.into());
    let conversion = apply(&mut host, &cfg);
    click(&host, &expanded(&conversion), "切换全角与半角字符");
    assert!(has_text(&compact(status_of(&sync(&host))), "全"));
    let us = trigger(&host, "us_layout");
    let icon = compact(status_of(&us));
    assert!(matches!(
        icon.primitives.as_slice(),
        [Primitive {
            paint: Paint::Symbol(_),
            ..
        }]
    ));
    let caps = trigger(&host, "caps_on");
    assert_eq!(
        texts_in(&compact(status_of(&caps)), Slot::CompactLeading),
        ["A"]
    );
    assert_eq!(host.unload("ime"), UnloadResult::Exited);
}
