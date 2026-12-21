#[path = "../common/native.rs"]
mod native;
use super::support::*;
use island_core::{
    activity::{
        ActivityId, ActivitySnapshot, ActivityViews, AlertSnapshot, ChannelPolicy,
        DEFAULT_ACTIVITY_CHANNEL, ExpandedSize, HostCommand,
    },
    arbiter::Owner,
    layout::{self, Monospace},
    prefs::PreviewRequest,
    stage::StageEvent,
    view::{Color, SymbolId, View, ViewKind},
};
use island_script::{PluginHost, SettingsUpdate, UnloadResult, discover};
use std::{fs, path::Path};

fn activity(host: &PluginHost) -> ActivitySnapshot {
    match next(host) {
        HostCommand::Upsert(snapshot) => *snapshot,
        other => panic!("expected Upsert, received {other:?}"),
    }
}

fn alert(host: &PluginHost) -> AlertSnapshot {
    match next(host) {
        HostCommand::Alert(snapshot) => *snapshot,
        other => panic!("expected Alert, received {other:?}"),
    }
}

fn text(view: &Option<View>) -> &str {
    let ViewKind::Text(text) = &view.as_ref().expect("text Slot").kind else {
        panic!("expected text in {view:?}");
    };
    &text.content
}

#[test]
fn quickstart_settings_update_the_activity_and_its_preview() {
    let f = Fixture::new();
    fs::copy(
        "../../sdk/examples/my-status.lua",
        f.dir.join("plugins/my-status.lua"),
    )
    .unwrap();
    let mut host = f.start();
    let first = activity(&host);
    assert_eq!(first.id, ActivityId::new("my-status", "main"));
    assert_eq!(&*first.channel, DEFAULT_ACTIVITY_CHANNEL);
    assert_eq!(text(&first.views.compact_trailing), "就绪");

    // 首次发布早于顶层监听器注册；收到预览才说明入口已执行完毕。
    let router = host.router();
    let preview = || {
        let request = PreviewRequest::Activity {
            channel: first.channel.to_string(),
        };
        router
            .request_preview("my-status", request)
            .unwrap()
            .wait()
            .unwrap()
            .views
    };
    assert_eq!(preview(), first.views);
    let settings = host.plugins()[0]
        .validate_settings(&toml::toml! { message = "忙碌" })
        .unwrap();
    // SAFETY: 临时目录只含快速上手示例，设置已按它的 Header 校验。
    let update = unsafe { host.update_settings("my-status", settings, None) }.unwrap();
    assert_eq!(update, SettingsUpdate::Applied);
    let updated = activity(&host);
    assert_eq!(updated.id, first.id);
    assert_eq!(text(&updated.views.compact_trailing), "忙碌");
    assert_eq!(preview(), updated.views);
    assert_eq!(host.unload("my-status"), UnloadResult::Exited);
    assert_eq!(next(&host), HostCommand::End(first.id));
}

fn button(owner: Owner, views: &ActivityViews, index: usize) -> StageEvent {
    let layout = layout::expanded(views, views.expanded.size, 1280., &Monospace);
    let b = layout.buttons().nth(index).expect("button in Expanded");
    StageEvent::Click {
        serial: 1,
        owner,
        node: b.id.clone(),
        path: b.path.clone(),
        toggle: None,
    }
}

fn pomodoro_icon(snapshot: &ActivitySnapshot) -> SymbolId {
    let ViewKind::HStack(stack) = &snapshot.views.expanded.bottom.as_ref().unwrap().kind else {
        panic!("expected action row");
    };
    let ViewKind::Button { child, .. } = &stack.children[0].kind else {
        panic!("expected playback button");
    };
    let ViewKind::Symbol(symbol) = &child.kind else {
        panic!("expected playback symbol");
    };
    symbol.id
}

#[test]
fn pomodoro_example_pauses_resumes_finishes_and_publishes_done() {
    let f = Fixture::new();
    fs::write(
        f.dir.join("plugins/pomodoro.lua"),
        include_bytes!("../../../../sdk/examples/pomodoro.lua"),
    )
    .unwrap();
    fs::write(
        f.dir.join("config.toml"),
        "[plugins.pomodoro.settings]\nminutes = 0.016666666666666666\n",
    )
    .unwrap();
    let host = f.start();
    let initial = activity(&host);
    assert_eq!(initial.id, ActivityId::new("pomodoro", "main"));
    assert_eq!((&*initial.channel, initial.priority), ("timer", 60));
    let accent = Some(Color::rgb(0xff9f0a));
    assert_eq!(
        initial.views.compact_leading,
        Some(View::symbol_with("Clock", None, accent).key("icon"))
    );
    assert_eq!(text(&initial.views.compact_trailing), "00:01");
    assert_eq!(initial.views.expanded.size, ExpandedSize::M);
    let expanded = layout::expanded(&initial.views, ExpandedSize::M, 1280., &Monospace);
    let minimal = layout::minimal(&initial.views, None, &Monospace);
    assert_eq!(minimal.primitives.len(), 2);
    assert!(
        layout::minimal(&initial.views, Some(&expanded), &Monospace)
            .primitives
            .is_empty()
    );
    assert_eq!(text(&initial.views.expanded.center), "00:01");
    assert_eq!(pomodoro_icon(&initial), SymbolId::parse("Pause").unwrap());
    let spec = host.plugins().iter().find(|p| p.id == "pomodoro").unwrap();
    assert_eq!(
        (spec.api, spec.name.as_str(), spec.version.as_str()),
        (1, "番茄钟", "0.1.0")
    );
    assert_eq!(spec.settings["accent"].as_str(), Some("#FF9F0A"));
    assert_eq!(spec.settings["minutes"].as_float(), Some(1. / 60.));
    assert_eq!(
        spec.policy.channels["timer"],
        ChannelPolicy::DEFAULT_ACTIVITY
    );
    assert_eq!(spec.policy.channels["done"], ChannelPolicy::DEFAULT_ALERT);

    let click = button(Owner::Activity(initial.id.clone()), &initial.views, 0);
    assert!(host.route(click.clone()));
    let paused = activity(&host);
    assert_eq!(
        paused.views.compact_leading,
        Some(View::symbol_with("Pause", None, accent).key("icon"))
    );
    assert_eq!(pomodoro_icon(&paused), SymbolId::parse("Play").unwrap());
    assert_eq!(text(&paused.views.expanded.center), "00:01");
    // 旧的暂停点击晚到，不能触发同一位置上的继续动作。
    assert!(host.route(click));
    assert!(host.route(button(Owner::Activity(paused.id.clone()), &paused.views, 0)));
    assert_eq!(
        pomodoro_icon(&activity(&host)),
        SymbolId::parse("Pause").unwrap()
    );
    assert_eq!(next(&host), HostCommand::End(initial.id));
    let done = alert(&host);
    assert_eq!((&*done.id.plugin, &*done.channel), ("pomodoro", "done"));
    assert!(!done.id.id.is_empty());
    assert_eq!(done.duration, None);
    assert_eq!(done.views.expanded.size, ExpandedSize::S);
    assert_eq!(text(&done.views.expanded.center), "专注完成");
}

#[test]
fn native_counter_example_posts_from_its_worker_and_releases_its_dll_on_unload() {
    let f = Fixture::new();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/examples/native_counter");
    let plugin = f.dir.join("plugins/counter");
    let native = f.dir.join("generation 1");
    fs::create_dir(&plugin).unwrap();
    fs::create_dir(&native).unwrap();
    fs::copy(example.join("init.lua"), plugin.join("init.lua")).unwrap();
    native::build_examples(&native, false).unwrap();
    let mut host = PluginHost::new().unwrap();
    let spec = discover(&f.dir).unwrap().plugins.pop().unwrap();
    // SAFETY: The Lua entry point and the DLL are the unmodified SDK example.
    unsafe { host.load(spec, Some(&native)) }.unwrap();
    let first = activity(&host);
    assert_eq!(first.id, ActivityId::new("native-counter", "main"));
    assert_eq!(text(&first.views.compact_trailing), "0");
    let click = button(Owner::Activity(first.id.clone()), &first.views, 0);
    for count in ["1", "2"] {
        assert!(host.route(click.clone()));
        let updated = activity(&host);
        assert_eq!(updated.id, first.id);
        assert_eq!(text(&updated.views.compact_trailing), count);
        assert_eq!(text(&updated.views.expanded.center), count);
    }
    assert_eq!(host.unload("native-counter"), UnloadResult::Exited);
    assert_eq!(next(&host), HostCommand::End(first.id));
    fs::remove_file(native.join("counter.dll")).expect("the native worker and VM released the DLL");
}

#[test]
fn power_ffi_example_publishes_the_win32_reading() {
    let f = Fixture::new();
    fs::write(
        f.dir.join("plugins/power_ffi.lua"),
        include_bytes!("../../../../sdk/examples/power_ffi.lua"),
    )
    .unwrap();
    let host = f.start();
    let snapshot = activity(&host);
    assert_eq!(snapshot.id, ActivityId::new("power-ffi", "main"));
    assert_eq!(
        (&*snapshot.channel, snapshot.priority, snapshot.accent),
        (DEFAULT_ACTIVITY_CHANNEL, 50, None)
    );
    assert_eq!(snapshot.views.compact_leading, snapshot.views.minimal);
    assert!(
        matches!(&snapshot.views.minimal.unwrap().kind, ViewKind::Symbol(s)
            if ["BatteryCharging", "Battery"].iter().any(|n| Some(s.id) == SymbolId::parse(n)))
    );
    let level = text(&snapshot.views.compact_trailing);
    assert!(
        matches!(level, "无电池" | "未知")
            || level
                .strip_suffix('%')
                .and_then(|p| p.parse::<u8>().ok())
                .is_some_and(|p| p <= 100),
        "{level}"
    );
}
