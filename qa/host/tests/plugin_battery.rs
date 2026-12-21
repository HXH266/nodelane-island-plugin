//! 在独立 LuaJIT 线程上运行电池插件。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{
        ActivityId, ActivityViews, AlertEndReason, AlertSnapshot, ChannelPolicy, DEFAULT_ALERT_TTL,
        ExpandedSize, HostCommand, InterruptionLevel, Residency,
    },
    arbiter::Owner,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Primitive, Slot},
    stage::StageEvent,
    view::{Color, Rect, ViewKind},
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate, UnloadResult, discover};
use std::fs;
use support::{Fixture, next};

fn fixture() -> Fixture {
    let f = Fixture::new();
    fs::write(
        f.dir.join("plugins/battery.lua"),
        include_bytes!("../../../plugins/battery/init.lua"),
    )
    .unwrap();
    f
}

fn id(local: &str) -> ActivityId {
    ActivityId::new("battery", local)
}

#[test]
fn discovers_the_header_and_runs_with_the_shipped_power_dll() {
    let f = fixture();
    let [battery] = discover(&f.dir).unwrap().plugins.try_into().unwrap();
    assert_eq!(battery.id, "battery");
    assert_eq!((battery.name.as_str(), battery.api), ("电池", 1));
    assert_eq!(battery.author.as_deref(), Some("NodeLane"));
    assert!(battery.description.is_some_and(|s| !s.trim().is_empty()));
    assert_eq!(battery.settings["low"].as_integer(), Some(20));
    assert_eq!(battery.settings["critical"].as_integer(), Some(10));
    let level = ChannelPolicy::Activity {
        resident: Residency::OnDemand,
    };
    let enabled = |level| ChannelPolicy::Alert {
        level,
        enabled: true,
    };
    let channels = [
        ("level".into(), level),
        ("charging".into(), enabled(InterruptionLevel::Peek)),
        ("low".into(), enabled(InterruptionLevel::Banner)),
        ("critical".into(), enabled(InterruptionLevel::Prominent)),
    ];
    assert_eq!(battery.policy.channels, channels.into());

    let dll = cdylib::build(&["power"], false).join("island_power.dll");
    let lib = f.dir.join("plugins");
    fs::create_dir_all(lib.join("island")).unwrap();
    fs::copy(dll, lib.join("island/power.dll")).unwrap();

    // 无电池时不会发布快照，用同一 VM 中的测试回执确认原脚本已执行完毕。
    let runner = Fixture::new();
    runner.plugin(
        "battery",
        r#"
        dofile(island.native("battery.lua"))
        assert(debug.getinfo(assert(package.loaded["island.power"]).status, "S").what == "C")
        island.activity { id = "test-receipt" }
    "#,
    );
    let [mut entry] = discover(&runner.dir).unwrap().plugins.try_into().unwrap();
    entry.settings = battery.settings;
    entry.policy = battery.policy;
    let mut host = PluginHost::new().unwrap();
    // SAFETY: 两个目录仅包含插件源码、测试入口和本工作区构建的 DLL。
    unsafe { host.load(entry, battery.source.parent()) }.unwrap();
    through_receipt(&host);
    unload(&mut host);
}

fn through_receipt(host: &PluginHost) -> Vec<HostCommand> {
    let mut commands = Vec::new();
    loop {
        match next(host) {
            HostCommand::Upsert(s) if s.id == id("test-receipt") => return commands,
            HostCommand::Alert(a) if a.id.plugin.as_ref() == "host" => {
                panic!("plugin error: {a:?}")
            }
            command => commands.push(command),
        }
    }
}

fn unload(host: &mut PluginHost) {
    assert_eq!(host.unload("battery"), UnloadResult::Exited);
    for cmd in host.drain() {
        assert!(
            !matches!(&cmd, HostCommand::Alert(a) if a.id.plugin.as_ref() == "host"),
            "{cmd:?}"
        );
    }
}

// Each sample is consumed only on the watched event. A separate FIFO event publishes
// the receipt after all preceding callbacks, including ones that publish nothing.
const POWER: &str = r#"
    local sample = INITIAL_SAMPLE
    local statuses = { absent = "not_present", dc = "discharging", ac = "charging",
        idle = "idle", ["ac-discharging"] = "discharging" }
    local watched
    island.on("test.sample", function(value) sample = value end)
    island.on("test.sync", function()
        assert(watched, "power watch is inactive")
        island.activity { id = "test-receipt" }
    end)
    return {
        status = function()
            if sample == "error" then return nil, "power status unavailable" end
            local supply, pct, seconds, saver = sample:match("^(%S+)%s*(%S*)%s*(%S*)%s*(%S*)$")
            local status = assert(statuses[supply], "unknown power sample: " .. sample)
            return { has_battery = supply ~= "absent", plugged = supply ~= "absent" and supply ~= "dc",
                status = status, charging = status == "charging", saver = saver == "saver",
                percent = tonumber(pct), remaining_seconds = tonumber(seconds) }
        end,
        watch = function(event)
            assert(event == nil or event == "island.power")
            watched = true
            return { cancel = function()
                local marker = assert(io.open(island.native("cancelled"), "ab"))
                assert(marker:write("cancel\n"))
                assert(marker:close())
                watched = nil
            end }
        end,
    }
"#;

struct Battery {
    host: PluginHost,
    files: Fixture,
}

#[derive(Debug, PartialEq)]
enum Change<'a> {
    Alert(&'a str),
    Dismiss(&'a str),
    EndLevel,
}
use Change::{Alert, Dismiss, EndLevel};

impl Battery {
    fn start(initial: &str, expected: &[Change<'_>]) -> (Self, Vec<HostCommand>) {
        Self::load(fixture(), initial, expected)
    }

    fn load(files: Fixture, initial: &str, expected: &[Change<'_>]) -> (Self, Vec<HostCommand>) {
        let island = files.dir.join("plugins/island");
        fs::create_dir(&island).unwrap();
        fs::write(
            island.join("power.lua"),
            POWER.replace("INITIAL_SAMPLE", &format!("{initial:?}")),
        )
        .unwrap();
        let b = Self {
            host: files.start(),
            files,
        };
        let startup = b.sync(expected);
        (b, startup)
    }

    fn send(&self, name: &str, value: Option<&str>) {
        assert!(self.host.send(
            "battery",
            PluginEvent::Custom {
                name: name.into(),
                payload: value.map(|s| s.as_bytes().to_vec())
            }
        ));
    }

    #[track_caller]
    fn sync(&self, expected: &[Change<'_>]) -> Vec<HostCommand> {
        self.send("test.sync", None);
        let commands = through_receipt(&self.host);
        let changes: Vec<_> = commands
            .iter()
            .filter_map(|cmd| match cmd {
                HostCommand::Upsert(s) => {
                    assert_eq!(s.id, id("level"));
                    assert_eq!((s.channel.as_ref(), s.priority), ("level", 30));
                    None
                }
                HostCommand::End(key) => {
                    assert_eq!(*key, id("level"));
                    Some(EndLevel)
                }
                HostCommand::Alert(s) => {
                    assert_eq!(s.id, id(&s.channel));
                    Some(Alert(&s.channel))
                }
                HostCommand::Dismiss(key) => {
                    assert_eq!(key.plugin.as_ref(), "battery");
                    Some(Dismiss(&key.id))
                }
                HostCommand::Transient(_) | HostCommand::UpdateTransient(_) => {
                    panic!("电量插件不应发布临时岛")
                }
            })
            .collect();
        assert_eq!(changes, expected);
        commands
    }

    #[track_caller]
    fn sample(&self, value: &str, expected: &[Change<'_>]) -> Vec<HostCommand> {
        self.send("test.sample", Some(value));
        self.send("island.power", None);
        self.sync(expected)
    }

    fn end(&self, alert: AlertSnapshot, reason: AlertEndReason) {
        let ended = StageEvent::AlertEnded(alert.id, alert.revision, reason);
        assert!(self.host.route(ended));
        self.sync(&[]);
    }

    fn click_dismiss(&self, alert: &AlertSnapshot, expanded: &Layout) {
        let button = dismiss_button(expanded);
        assert!(self.host.route(StageEvent::Click {
            serial: 1,
            owner: Owner::Alert(alert.id.clone()),
            node: button.id.clone(),
            path: button.path.clone(),
            toggle: None,
        }));
        self.sync(&[Dismiss(&alert.channel)]);
    }

    fn settings(
        &mut self,
        low: impl Into<toml::Value>,
        critical: impl Into<toml::Value>,
        changes: &[Change<'_>],
    ) -> Vec<HostCommand> {
        let settings = toml::Table::from_iter([
            ("low".into(), low.into()),
            ("critical".into(), critical.into()),
        ]);
        // SAFETY: A replacement would load only this fixture's trusted script and module.
        let update = unsafe { self.host.update_settings("battery", settings, None) }.unwrap();
        assert_eq!(update, SettingsUpdate::Applied);
        self.sync(changes)
    }

    fn unload(mut self) {
        let marker = self.files.dir.join("plugins/cancelled");
        assert!(!marker.exists(), "watch was cancelled before unload");
        unload(&mut self.host);
        assert_eq!(fs::read(marker).unwrap(), b"cancel\n");
    }
}

fn compact(views: &ActivityViews, anchor: Option<&Layout>) -> Layout {
    layout::compact(views, 1920., CompactKind::Single, anchor, &Monospace)
}

#[track_caller]
fn text_at<'a>(layout: &'a Layout, slot: Slot, value: &str) -> &'a Primitive {
    layout
        .primitives
        .iter()
        .find(|p| {
            p.path.slot == slot
                && matches!(&p.paint, Paint::Text(t) if t.text.content.as_ref() == value)
        })
        .unwrap_or_else(|| panic!("missing {value:?} in {slot:?}"))
}

fn alert(commands: Vec<HostCommand>, pct: u8) -> AlertSnapshot {
    let a = commands
        .into_iter()
        .find_map(|cmd| match cmd {
            HostCommand::Alert(s) => Some(*s),
            _ => None,
        })
        .expect("battery Alert");
    text_at(
        &compact(&a.views, None),
        Slot::CompactTrailing,
        &format!("{pct}%"),
    );
    let expanded = layout::expanded(&a.views, a.views.expanded.size, 1920., &Monospace);
    assert!(expanded.has_elements());
    if a.channel.as_ref() == "low" {
        text_at(&expanded, Slot::Center, &format!("剩余 {pct}%"));
        assert_eq!((a.duration, a.ttl), (None, DEFAULT_ALERT_TTL));
        assert_eq!(a.accent, Some(Color::SEMANTIC_WARNING));
    }
    a
}

fn check_level(commands: &[HostCommand], pct: u8) -> Layout {
    let mut levels = commands.iter().filter_map(|cmd| match cmd {
        HostCommand::Upsert(s) => Some(s),
        _ => None,
    });
    let s = levels.next().expect("level Activity");
    assert!(levels.next().is_none(), "duplicate level Activity");
    assert_eq!(s.views.expanded.size, ExpandedSize::M);
    let source = compact(&s.views, None);
    assert!(
        source
            .primitives
            .iter()
            .any(|p| p.path.slot == Slot::CompactLeading && matches!(p.paint, Paint::Symbol(_)))
    );
    text_at(&source, Slot::CompactTrailing, &format!("{pct}%"));
    let expanded = layout::expanded(&s.views, ExpandedSize::M, 1920., &Monospace);
    assert!(compact(&s.views, Some(&expanded)).primitives.is_empty());
    assert!(layout::minimal(&s.views, None, &Monospace).has_elements());
    assert!(
        layout::minimal(&s.views, Some(&expanded), &Monospace)
            .primitives
            .is_empty()
    );
    expanded
}

fn dismiss_button(expanded: &Layout) -> &Primitive {
    expanded
        .buttons()
        .find(|b| b.id == NodeId::Stable(Identity::Key("dismiss".into())))
        .expect("dismiss button")
}

fn check_critical_layout(a: &AlertSnapshot) -> Layout {
    assert_eq!(a.views.expanded.size, ExpandedSize::L);
    let trailing = a
        .views
        .expanded
        .trailing
        .as_ref()
        .expect("critical trailing Slot");
    let ViewKind::Text(metric) = &trailing.kind else {
        panic!("critical percentage")
    };
    assert_eq!(
        (&*metric.content, metric.color),
        ("8%", Some(Color::SEMANTIC_DESTRUCTIVE))
    );
    // 用户在横幅与强提醒间切换时，复用同一份快照，徽标与关闭按钮按实际 Slot 排版。
    for (tier, width, side, radius, glyph, row) in [
        (ExpandedSize::L, 1920., 56., 16., 24., 340.),
        (ExpandedSize::L, 320., 56., 16., 24., 248.),
        (ExpandedSize::Xl, 1920., 64., 20., 28., 432.),
    ] {
        let layout = layout::expanded(&a.views, tier, width, &Monospace);
        let badge = layout
            .primitives
            .iter()
            .find(|p| p.path.slot == Slot::Leading)
            .unwrap();
        assert_eq!(
            (badge.rect.width, badge.rect.height, badge.radius),
            (side, side, radius)
        );
        assert!(
            matches!(&badge.paint, Paint::Symbol(s) if s.badge.is_some() && s.size == Some(glyph))
        );
        let button = dismiss_button(&layout);
        assert!(matches!(&button.paint, Paint::Button(b) if b.enabled() && b.accent.is_none()));
        assert_eq!((button.rect.width, button.rect.height), (row, 38.));
    }
    let expanded = layout::expanded(&a.views, ExpandedSize::Xl, 1920., &Monospace);
    assert!(
        expanded
            .primitives
            .iter()
            .any(|p| p.path.slot == Slot::Bottom
                && matches!(p.paint, Paint::Progress(_))
                && p.rect == Rect::new(24., 100., 432., 6.))
    );
    let button = dismiss_button(&expanded);
    assert_eq!(button.rect, Rect::new(24., 202., 432., 38.));
    assert_eq!(
        text_at(&expanded, Slot::Bottom, "知道了")
            .parent_button
            .as_ref(),
        Some(&button.id)
    );
    text_at(&expanded, Slot::Bottom, "请保存正在处理的工作");
    expanded
}

#[test]
fn absent_or_unknown_battery_is_silent_and_withdraws_existing_publications() {
    let (b, startup) = Battery::start("absent 20", &[]);
    preview::check(&b.host, "battery", "level", "电池供电");
    preview::check(&b.host, "battery", "charging", "已连接电源");
    preview::check(&b.host, "battery", "low", "电量偏低");
    preview::check(&b.host, "battery", "critical", "电量告急");
    assert!(startup.is_empty());
    assert!(b.sample("dc ?", &[]).is_empty());
    check_level(&b.sample("dc 80", &[]), 80);
    let low = alert(b.sample("dc 20", &[Alert("low")]), 20);
    assert!(b.sample("error", &[]).is_empty());
    let recovered = alert(b.sample("dc 19", &[Alert("low")]), 19);
    assert_eq!(recovered.id, low.id);
    b.sample("absent 19", &[EndLevel, Dismiss("low")]);
    b.sample("dc 80", &[]);
    b.sample("dc 10", &[Alert("critical")]);
    b.sample("dc ?", &[EndLevel, Dismiss("critical")]);
    assert!(b.sample("dc ?", &[]).is_empty());
    b.unload();
}

#[test]
fn plugged_samples_show_the_supply_state_in_level_and_charging() {
    let (b, _) = Battery::start("dc 80", &[]);
    let idle = "电源供电，未在充电";
    for (sample, pct, sub, alert_sub) in [
        ("idle 80", 80, idle, idle),
        ("ac-discharging 80", 80, "供电不足，电池仍在放电", idle),
        ("ac 80", 80, "正在充电", "正在充电"),
        ("ac 100", 100, "电池已充满", "电池已充满"),
    ] {
        let commands = b.sample(sample, &[Alert("charging")]);
        let expanded = check_level(&commands, pct);
        text_at(&expanded, Slot::Center, "电源已接通");
        text_at(&expanded, Slot::Center, sub);
        let charging = alert(commands, pct);
        text_at(
            &compact(&charging.views, None),
            Slot::CompactLeading,
            "已连接电源",
        );
        let expanded = layout::expanded(&charging.views, ExpandedSize::S, 1920., &Monospace);
        text_at(&expanded, Slot::Center, alert_sub);
        b.sample("dc 80", &[Dismiss("charging")]);
    }
    b.unload();
}

#[test]
fn level_only_publishes_when_the_displayed_estimate_or_other_state_changes() {
    let (b, startup) = Battery::start("dc 80 3661", &[]);
    let expanded = check_level(&startup, 80);
    text_at(&expanded, Slot::Center, "预计剩余 1 小时 1 分");
    assert!(b.sample("dc 80 3660", &[]).is_empty());
    let expanded = check_level(&b.sample("dc 80 3660 saver", &[]), 80);
    text_at(&expanded, Slot::Bottom, "节电模式已开启");
    let expanded = check_level(&b.sample("dc 80 3659 saver", &[]), 80);
    text_at(&expanded, Slot::Center, "预计剩余 1 小时 0 分");
    b.unload();
}

#[test]
fn acknowledging_a_cold_start_critical_latches_low_until_it_rearms() {
    let (b, startup) = Battery::start("dc 10", &[Alert("critical")]);
    let critical = alert(startup, 10);
    let expanded = layout::expanded(&critical.views, ExpandedSize::Xl, 1920., &Monospace);
    b.click_dismiss(&critical, &expanded);
    b.sample("dc 11", &[]);
    b.sample("dc 22", &[]);
    b.sample("dc 20", &[]);
    b.sample("dc 23", &[]);
    let low = alert(b.sample("dc 20", &[Alert("low")]), 20);
    let expanded = layout::expanded(&low.views, ExpandedSize::S, 1920., &Monospace);
    b.click_dismiss(&low, &expanded);
    b.sample("dc 19", &[]);
    b.unload();
}

#[test]
fn low_rearms_at_23_and_critical_can_be_acknowledged_by_its_layout_key() {
    let (b, startup) = Battery::start("ac 80", &[]);
    check_level(&startup, 80);
    b.sample("dc 80", &[]);
    let first = alert(b.sample("dc 20", &[Alert("low")]), 20);
    let updated = alert(b.sample("dc 19", &[Alert("low")]), 19);
    assert_eq!(first.id, updated.id);
    assert_ne!(first.revision, updated.revision);
    b.end(updated, AlertEndReason::Timeout);
    for sample in ["dc 18", "dc 21", "dc 20", "dc 22", "dc 20", "dc 23"] {
        b.sample(sample, &[]);
    }
    b.sample("dc 20", &[Alert("low")]);
    b.sample("dc 21", &[]);
    b.sample("dc 23", &[]);
    let first = alert(
        b.sample("dc 10 300", &[Dismiss("low"), Alert("critical")]),
        10,
    );
    let expanded = layout::expanded(&first.views, ExpandedSize::Xl, 1920., &Monospace);
    text_at(&expanded, Slot::Bottom, "预计剩余 5 分钟");
    let updated = alert(b.sample("dc 8", &[Alert("critical")]), 8);
    assert_eq!(first.id, updated.id);
    assert_ne!(first.revision, updated.revision);
    b.click_dismiss(&updated, &check_critical_layout(&updated));
    b.sample("dc 7", &[]);

    let charging = alert(b.sample("ac 7", &[Alert("charging")]), 7);
    b.end(charging, AlertEndReason::Suppressed);
    b.sample("ac 8", &[]);
    b.sample("dc 8", &[Alert("critical")]);
    b.sample("dc 11", &[]);
    b.sample("ac 8", &[Dismiss("critical"), Alert("charging")]);
    b.sample("dc 20", &[Dismiss("charging"), Alert("low")]);
    b.sample("ac 20", &[Dismiss("low"), Alert("charging")]);
    b.unload();
}

#[test]
fn live_settings_reclassify_the_current_sample_and_move_the_critical_rearm_boundary() {
    let (mut b, _) = Battery::start("dc 80", &[]);
    let low = alert(b.sample("dc 20", &[Alert("low")]), 20);
    b.sample("dc 21", &[]);
    let updated = alert(b.settings(25, 10, &[Alert("low")]), 21);
    assert_eq!(low.id, updated.id);
    let critical = alert(b.settings(25, 21, &[Dismiss("low"), Alert("critical")]), 21);
    b.end(critical, AlertEndReason::Timeout);
    for sample in ["dc 20", "dc 23", "dc 21", "dc 24"] {
        b.sample(sample, &[]);
    }
    b.sample("dc 21", &[Alert("critical")]);
    b.unload();
}

#[test]
fn header_defaults_recover_invalid_thresholds_and_equal_thresholds_fire_only_critical() {
    let files = fixture();
    fs::write(
        files.dir.join("config.toml"),
        "[plugins.battery.settings]\nlow = false\ncritical = 'bad'\n",
    )
    .unwrap();
    let (mut b, startup) = Battery::load(files, "dc 50", &[]);
    let check = |commands: &[HostCommand], low, critical| {
        let expanded = check_level(commands, 50);
        text_at(&expanded, Slot::Bottom, &format!("低电量提醒 {low}%"));
        text_at(&expanded, Slot::Bottom, &format!("告急提醒 {critical}%"));
    };
    check(&startup, 20, 10);
    check(&b.settings(10, 10, &[]), 10, 10);
    b.sample("dc 11", &[]);
    b.sample("dc 10", &[Alert("critical")]);
    b.unload();
}

#[test]
fn lowering_a_threshold_withdraws_the_alert_and_preserves_hysteresis() {
    let (mut b, _) = Battery::start("dc 80", &[]);
    b.sample("dc 10", &[Alert("critical")]);
    b.settings(20, 8, &[Dismiss("critical")]);
    b.sample("dc 8", &[]);
    b.sample("dc 11", &[]);
    b.sample("dc 8", &[Alert("critical")]);
    b.sample("dc ?", &[EndLevel, Dismiss("critical")]);
    let restored = b.sample("dc 7", &[]);
    assert!(matches!(restored.as_slice(), [HostCommand::Upsert(_)]));

    b.sample("dc 23", &[]);
    b.sample("dc 20", &[Alert("low")]);
    b.settings(18, 8, &[Dismiss("low")]);
    b.sample("dc 18", &[]);
    b.unload();
}
