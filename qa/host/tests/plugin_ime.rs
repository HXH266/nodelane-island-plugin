//! 输入法指示插件联测：非侵入加载原始脚本，校验 Header、预览、中英/大小写提醒、跨窗抑制、设置热更新、展开快捷控制、美式键盘与密码框分级禁用态及卸载回收。
#[path = "common/cdylib.rs"]
mod cdylib;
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
    stage::StageEvent,
    view::Color,
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate, UnloadResult, discover, package};
use std::fs;
use support::{Fixture, next};

const SOURCE: &[u8] = include_bytes!("../../../plugins/ime/init.lua");

const MOCK_MODULE: &str = r#"
local s = {
  chinese = true, caps_lock = false, full_shape = false, chinese_punctuation = true,
  controllable = true, convertible = true, lang = "zh-CN", name = "微软拼音", window = 100,
}
local watched, sys_opened = false, 0
local function snap()
  local copy = {}
  for k, v in pairs(s) do copy[k] = v end
  return copy
end
local function flip(field)
  return function(want)
    s[field] = want == nil and not s[field] or want
    return snap()
  end
end
island.on("step", function(cmd)
  if cmd == "key_en" then s.chinese = false
  elseif cmd == "win_zh" then s.window, s.chinese = 200, true
  elseif cmd == "win_en" then s.window, s.chinese = 300, false
  elseif cmd == "caps_on" then s.caps_lock = true
  elseif cmd == "caps_off" then s.caps_lock = false
  elseif cmd == "us_layout" then
    s.window, s.chinese, s.controllable, s.convertible = 400, false, true, false
    s.full_shape, s.chinese_punctuation, s.lang, s.name = false, false, "en-US", "美式键盘"
  elseif cmd == "password_box" then
    s.controllable, s.convertible, s.chinese = false, false, false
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
    for ch in ["mode", "caps"] {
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
    assert_eq!(host.unload("ime"), UnloadResult::Exited);
}

#[test]
fn tracks_mode_caps_settings_and_grades_controls_for_us_layout_and_password_box() {
    let files = Fixture::new();
    fs::create_dir_all(files.dir.join("plugins/ime/island")).unwrap();
    fs::write(files.dir.join("plugins/ime/init.lua"), SOURCE).unwrap();
    fs::write(files.dir.join("plugins/ime/island/ime.lua"), MOCK_MODULE).unwrap();

    let mut host = files.start();
    let startup = sync(&host);
    assert!(alerts_of(&startup, "mode").is_empty() && alerts_of(&startup, "caps").is_empty());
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
    let spec = &host.plugins()[0];
    let mut cfg = spec.settings.clone();
    cfg.insert("only_caps_on".into(), true.into());
    cfg.insert("mode_label".into(), "mix".into());
    cfg.insert("alert_on_window_change".into(), true.into());
    let validated = spec.validate_settings(&cfg).unwrap();
    assert_eq!(
        unsafe { host.update_settings("ime", validated, None) }.unwrap(),
        SettingsUpdate::Applied
    );
    assert_eq!(
        texts_in(&compact(status_of(&sync(&host))), Slot::CompactLeading),
        ["中"]
    );

    let win_en = trigger(&host, "win_en");
    let s_en = status_of(&win_en);
    assert_eq!(texts_in(&compact(s_en), Slot::CompactLeading), ["EN"]);
    assert_eq!(alerts_of(&win_en, "mode").len(), 1);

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
