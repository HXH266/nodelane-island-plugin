//! 真实宿主、JSON 模块和隔离的本机记录，回放赛程、提醒和比分。
#[path = "common/appdata.rs"]
mod appdata;
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/prefs.rs"]
mod prefs;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "复用隔离的插件目录")]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    DockPosition, Stage,
    activity::{ActivitySnapshot, ActivityViews, HostCommand},
    geometry::Viewport,
    layout::{self, CompactKind, Layout, Monospace, Paint, TextMeasurer},
    prefs::{PrefsInput, PrefsNode, SettingValue},
    stage::{Gesture, Input, StageEvent},
    view::{Rect, TextStyle},
};
use island_script::{PluginEvent, PluginHost, PluginRouter, UnloadResult, discover};
use std::{collections::HashMap, fs, sync::mpsc, time::Duration};
use support::Fixture;

fn setup(settings: &str, live: bool) -> Option<Fixture> {
    let f = Fixture::shadow();
    if !live && !appdata::isolated(&f.dir).unwrap() {
        return None;
    }
    let dir = f.dir.join("plugins/football");
    fs::create_dir_all(dir.join("island")).unwrap();
    fs::create_dir(dir.join("football.store")).unwrap();
    fs::copy(
        "../../plugins/football/assets/icon.png",
        dir.join("football.store/icon.png"),
    )
    .unwrap();
    fs::copy(
        cdylib::build(&["json"], false).join("island_json.dll"),
        dir.join("island/json.dll"),
    )
    .unwrap();
    for file in fs::read_dir("../../plugins/football").unwrap() {
        let file = file.unwrap();
        if file.path().extension().is_some_and(|ext| ext == "lua") {
            fs::copy(file.path(), dir.join(file.file_name())).unwrap();
        }
    }
    let path = dir.join("init.lua");
    let mut entry = fs::read_to_string(&path).unwrap();
    let start = entry.find("]]").unwrap() + 2;
    let replay = if live {
        // 手动联网检查不读取使用者的预约；常规回放在隔离进程中使用真实存储。
        "package.loaded.store = { load = function() return {} end }"
    } else {
        include_str!("../../../plugins/football/tests/replay.lua")
    };
    entry.insert_str(start, &format!("\ndo\n{replay}\nend\n"));
    fs::write(path, entry).unwrap();
    fs::write(
        f.dir.join("config.toml"),
        format!("[plugins.football.settings]\n{settings}"),
    )
    .unwrap();
    Some(f)
}

fn text(view: Layout) -> String {
    view.primitives
        .iter()
        .filter_map(|p| match &p.paint {
            Paint::Text(t) => Some(t.text.content.as_ref()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn expanded(views: &ActivityViews) -> String {
    text(layout::expanded(
        views,
        views.expanded.size,
        1280.,
        &Monospace,
    ))
}

fn compact(s: &ActivitySnapshot) -> String {
    text(layout::compact(
        &s.views,
        1280.,
        CompactKind::Single,
        None,
        &Monospace,
    ))
}

fn stage(
    host: &PluginHost,
    s: &ActivitySnapshot,
    dock: DockPosition,
    height: f32,
) -> Stage<Monospace> {
    let screen = Rect::new(0., 0., 1280., height);
    let mut stage = Stage::new(
        Viewport {
            monitor: screen,
            work: screen,
        },
        false,
        Monospace,
    );
    let now = Duration::ZERO;
    stage.handle(Input::DockPosition(dock), now);
    stage.handle(
        Input::Configure("football".into(), host.plugins()[0].policy.clone()),
        now,
    );
    stage.handle(
        Input::Command(HostCommand::Upsert(Box::new(s.clone()))),
        now,
    );
    stage
}

fn check_motion(host: &PluginHost, s: &ActivitySnapshot) {
    let v = &s.views;
    let full = layout::expanded(v, v.expanded.size, 1280., &Monospace);
    assert!(!layout::minimal(v, Some(&full), &Monospace).has_elements());
    assert!(
        !layout::compact(v, 1280., CompactKind::Single, Some(&full), &Monospace).has_elements()
    );
    for dock in [DockPosition::TopCenter, DockPosition::LeftCenter] {
        // 先让常驻胶囊落稳，再真实点击。只检查展开终态无法区分移动和淡入。
        let mut stage = stage(host, s, dock, 720.);
        for frame in 1..=20 {
            stage.advance(0.05, Duration::from_millis(frame * 50));
        }
        let mut start = HashMap::new();
        stage.draw_commands(|c| {
            if c.opacity > 0. {
                start.insert(c.node.clone(), c.rect.midpoint());
            }
        });
        assert!(start.len() >= 4, "{dock:?} 未显示对阵：{start:?}");
        let point = stage.frame().blobs[0].contour.center;
        stage.handle(Input::Down(point, Gesture::Left), Duration::from_secs(1));
        stage.handle(Input::Up(point), Duration::from_secs(1));
        stage.advance(0.05, Duration::from_millis(1050));
        stage.draw_commands(|c| {
            if c.migrating && c.opacity > 0. && start.get(c.node) != Some(&c.rect.midpoint()) {
                start.remove(c.node);
            }
        });
        assert!(start.is_empty(), "{dock:?} 未随展开移动：{start:?}");
    }
}

fn open(host: &PluginHost, s: &ActivitySnapshot, height: f32) -> (Stage<Monospace>, Duration) {
    let mut stage = stage(host, s, DockPosition::TopCenter, height);
    let mut now = Duration::ZERO;
    stage.handle(Input::OpenActivity(s.id.clone(), false), now);
    for _ in 0..20 {
        now += Duration::from_millis(50);
        stage.advance(0.05, now);
    }
    (stage, now)
}

#[track_caller]
fn click(host: &PluginHost, s: &ActivitySnapshot, label: &str) {
    let (mut stage, now) = open(host, s, 720.);
    tap(host, &mut stage, now, label);
}

// 预排布局包含隐藏页；在宿主展开后的实际可见页上命中控件。
#[track_caller]
fn tap(host: &PluginHost, stage: &mut Stage<Monospace>, now: Duration, label: &str) {
    let mut point = None;
    stage.draw_commands(|c| {
        if c.interactive
            && matches!(c.paint, Paint::Button(b) if b.accessible_name.as_deref() == Some(label))
        {
            point = Some(c.rect.midpoint());
        }
    });
    let point = point.unwrap_or_else(|| panic!("当前页无法点击 {label}"));
    stage.handle(Input::Down(point, Gesture::Left), now);
    stage.handle(Input::Up(point), now);
    let event = stage
        .drain_events()
        .find(|e| matches!(e, StageEvent::Click { .. }))
        .unwrap();
    assert!(host.route(event));
}

fn step(host: &PluginHost, input: &str) -> Vec<HostCommand> {
    assert!(host.send(
        "football",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(input.as_bytes().to_vec()),
        }
    ));
    let mut cmds = vec![];
    loop {
        match support::next(host) {
            HostCommand::Upsert(s) if &*s.id.id == "receipt" => return cmds,
            HostCommand::Alert(a) if &*a.id.plugin == "host" => panic!("回调失败：{input}"),
            cmd => cmds.push(cmd),
        }
    }
}

#[track_caller]
fn snapshot(cmds: &[HostCommand], channels: &[&str]) -> Box<ActivitySnapshot> {
    let mut alerts = vec![];
    let mut last = None;
    for cmd in cmds {
        match cmd {
            HostCommand::Upsert(s) if &*s.id.id == "main" => last = Some(s),
            HostCommand::Alert(a) => alerts.push(a.channel.as_ref()),
            c => panic!("意外的命令 {c:?}"),
        }
    }
    assert_eq!(alerts, channels);
    last.expect("缺少赛况快照").clone()
}

#[test]
fn booking_spoiler_mask_and_dedup_survive_reload() {
    let Some(f) = setup("", false) else { return };
    let mut host = f.start();
    let pre = snapshot(&step(&host, "feed pre"), &[]);
    assert!(!pre.active);
    let v = expanded(&pre.views);
    assert!(!v.contains("3 – 1") && v.contains("待定"), "{v}");
    click(&host, &pre, "提醒皇家马德里对巴塞罗那");
    let booked = snapshot(&step(&host, "read"), &[]);
    assert!(expanded(&booked.views).contains("已约"));
    click(&host, &booked, "隐藏本场比分");
    let hidden = snapshot(&step(&host, "read"), &[]);
    assert!(expanded(&hidden.views).contains("揭晓本场"));
    let sent = step(&host, "tick 30");
    let kickoff = snapshot(&sent, &["kickoff"]);
    assert!(kickoff.active);
    assert!(!expanded(&kickoff.views).contains("通知"));
    let default_duration = Some(Duration::from_secs(8));
    assert!(matches!(sent.last(), Some(HostCommand::Alert(a)) if a.duration == default_duration));
    assert_eq!(host.unload("football"), UnloadResult::Exited);

    let mut host = f.start();
    snapshot(&step(&host, "feed pre"), &[]);
    assert!(snapshot(&step(&host, "tick 30"), &[]).active);
    step(&host, "tick 1000");
    let live = snapshot(&step(&host, "feed live"), &[]);
    check_motion(&host, &live);
    let masked = compact(&live);
    assert!(masked.contains("比分已隐藏") && !masked.contains("3 – 1"));
    click(&host, &live, "揭晓皇家马德里对巴塞罗那");
    let shown = snapshot(&step(&host, "read"), &[]);
    check_motion(&host, &shown);
    let score = compact(&shown);
    assert!(
        score.contains("3 – 1") && score.contains("90+3′"),
        "{score}"
    );
    step(&host, "tick 30");
    snapshot(&step(&host, "malformed"), &[]);
    step(&host, "tick 60");
    snapshot(&step(&host, "fail"), &[]);
    let stale = snapshot(&step(&host, "tick 30"), &[]);
    let old = compact(&stale);
    assert!(old.contains("分钟前") && !old.contains("90+3′"));
    click(&host, &stale, "刷新赛程");
    let final_score = snapshot(&step(&host, "feed final"), &[]);
    assert!(expanded(&final_score.views).contains("完场"));
    assert_eq!(host.unload("football"), UnloadResult::Exited);
}

#[test]
fn resident_match_moves_and_custom_lead_replaces_default() {
    let Some(f) = setup(
        "auto='all'\nlead=14\n[plugins.football.channels.scores]\nresident='always'",
        false,
    ) else {
        return;
    };
    let mut host = f.start();
    let pre = snapshot(&step(&host, "feed pre"), &[]);
    check_motion(&host, &pre);
    preview::check(&host, "football", "kickoff", "还剩 14 分钟");
    // 还剩 15 分钟时胶囊按需激活，预约按自定义的 14 分钟提醒。
    assert!(snapshot(&step(&host, "tick 30"), &[]).active);
    step(&host, "tick 30");
    snapshot(&step(&host, "feed pre"), &[]);
    snapshot(&step(&host, "tick 30"), &["kickoff"]);
    assert_eq!(host.unload("football"), UnloadResult::Exited);
}

#[test]
fn time_picker_reschedules_the_previous_day_across_new_year() {
    let Some(f) = setup("auto='all'\nevening=true", false) else {
        return;
    };
    let spec = discover(&f.dir).unwrap().plugins.remove(0);
    let (send, saved) = mpsc::channel();
    // 通过偏好页回调和 Header 校验写回，再把生效值交给运行中的插件。
    let router = PluginRouter::with_config_writer(move |spec, key, value| {
        let mut settings = spec.settings.clone();
        settings.insert(key.into(), value.unwrap());
        let valid = spec.validate_settings(&settings).unwrap();
        send.send(valid.clone()).unwrap();
        Ok(valid[key].clone())
    });
    let mut host = PluginHost::with_router(router).unwrap();
    // SAFETY: 仅加载隔离目录中的本仓库插件及 JSON 模块。
    unsafe { host.load(spec, None) }.unwrap();
    let booked = snapshot(&step(&host, "evening"), &[]);
    assert!(expanded(&booked.views).contains("12/31 21:00 通知"));
    let session = host.router().open_preferences("football").unwrap().unwrap();
    let page = prefs::page(&session);
    let PrefsNode::Section { children, .. } = page.tabs[0].children[1].content() else {
        panic!("缺少提醒设置")
    };
    assert!(children.iter().any(
        |n| matches!(n.content(), PrefsNode::ManagedSetting { key } if key == "alert_duration")
    ));
    let picker = children
        .iter()
        .find(|n| n.id() == Some("evening_time"))
        .unwrap();
    let PrefsNode::Input {
        field: PrefsInput::TimePicker { value, .. },
        on_change,
        ..
    } = picker.content()
    else {
        panic!("缺少时间选择器")
    };
    assert!(!picker.disabled() && value == "21:00");
    assert!(session.action(
        on_change.clone(),
        Some(SettingValue::String("22:37".into()))
    ));
    let settings = saved.recv_timeout(Duration::from_secs(5)).unwrap();
    // SAFETY: 只应用上面通过该插件 Header 校验的配置。
    unsafe { host.update_settings("football", settings, None) }.unwrap();
    let updated = snapshot(&step(&host, "evening custom"), &[]);
    assert!(expanded(&updated.views).contains("12/31 22:37 通知"));
    assert_eq!(host.unload("football"), UnloadResult::Exited);
}

#[test]
fn grouped_kickoff_changes_previews_and_settings() {
    let Some(f) = setup(
        "teams=['83','86','1068']\nauto='teams'\nalert_duration=17",
        false,
    ) else {
        return;
    };
    let mut host = f.start();
    let first = snapshot(&step(&host, "feed many"), &[]);
    // 288 DIP 工作区会把 XL 行距压至 4 DIP，最容易暴露翻页盖住按钮的问题。
    let (mut stage, mut now) = open(&host, &first, 288.);
    let mut before = HashMap::new();
    stage.draw_commands(|c| {
        if c.interactive {
            before.insert(c.node.clone(), c.rect);
        }
    });
    // 在两页同时滑动的中间帧检查位置和点击，翻页落稳后两份重复的操作栏也会重合。
    let point = stage.frame().blobs.last().unwrap().contour.center;
    stage.handle(Input::Wheel { point, delta: -120 }, now);
    now += Duration::from_millis(50);
    stage.advance(0.05, now);
    let mut page_top = None;
    let mut toolbar_bottom = 0f32;
    let mut fixed = 0;
    stage.draw_commands(|c| {
        if matches!(c.paint, Paint::Button(_) | Paint::Choice(_)) {
            if let Some(clip) = c.page_clip {
                page_top = Some(clip.y);
            } else {
                assert!(c.interactive);
                assert_eq!(before.get(c.node), Some(&c.rect));
                toolbar_bottom = toolbar_bottom.max(c.rect.bottom());
                fixed += 1;
            }
        }
    });
    assert!(
        page_top.expect("赛程未翻页") >= toolbar_bottom,
        "翻页盖住操作栏"
    );
    assert_eq!(fixed, 6, "西甲、我的、切组、刷新、防剧透和设置应固定");
    tap(&host, &mut stage, now, "更晚比赛");
    let later = snapshot(&step(&host, "read"), &[]);
    let v = &later.views;
    let full = layout::expanded(v, v.expanded.size, 1280., &Monospace);
    // 只测左侧对阵按钮，右侧可能是提醒、揭晓或不可点击的状态。
    let rows: Vec<_> = full
        .buttons()
        .filter(|p| p.page == Some(0) && p.rect.x == 24.)
        .map(|p| (p.rect.y, p.rect.height))
        .collect();
    assert_eq!(rows, [(130., 30.), (170., 30.), (210., 30.)]);
    let fixed: Vec<_> = full.buttons().filter(|p| p.page.is_none()).collect();
    assert_eq!(fixed.len(), 7, "中间组应同时显示两个切组箭头");
    let toolbar_y = fixed[0].rect.midpoint().y;
    for p in fixed {
        assert_eq!(p.rect.midpoint().y, toolbar_y, "操作栏按钮未对齐");
        if let Paint::Choice(c) = &p.paint {
            // Windows 渲染分段选项时还要从单元格宽度扣除左右各 6 DIP。
            let label = Monospace.measure(&c.label, TextStyle::Label, f32::MAX, 1);
            assert!(p.rect.width >= label.width + 12., "{} 被截断", c.label);
        } else {
            assert!(p.rect.width >= 30. && p.rect.height >= 30., "{p:?}");
        }
    }
    assert!(text(full).contains("桑坦德"));
    click(&host, &later, "更晚比赛");
    let last = snapshot(&step(&host, "read"), &[]);
    let short = layout::expanded(&last.views, last.views.expanded.size, 1280., &Monospace);
    let only = short.buttons().find(|p| p.page == Some(0)).unwrap();
    assert_eq!(only.rect.y, rows[0].0, "不足三场时首行不应下移");
    click(&host, &last, "更早比赛");
    let middle = snapshot(&step(&host, "read"), &[]);
    click(&host, &middle, "更早比赛");
    let earlier = snapshot(&step(&host, "read"), &[]);
    assert!(expanded(&earlier.views).contains("已约"));
    let session = host.router().open_preferences("football").unwrap().unwrap();
    let page = prefs::page(&session);
    let PrefsNode::Input {
        field: PrefsInput::MultiSelect { options, .. },
        ..
    } = page.tabs[0].children[0].content()
    else {
        panic!("缺少球队多选")
    };
    assert_eq!(options.len(), 20);
    drop(session);
    for (channel, label) in [
        ("scores", "皇家马德里"),
        ("kickoff", "即将开球"),
        ("change", "开球改期"),
    ] {
        preview::check(&host, "football", channel, label);
    }
    let cmds = step(&host, "tick 30");
    let mut screen = snapshot(&cmds, &["kickoff"]);
    let HostCommand::Alert(a) = cmds.last().unwrap() else {
        panic!()
    };
    assert!(expanded(&a.views).contains("等 2 场"));
    assert_eq!(a.duration, Some(Duration::from_secs(17)));
    for (arg, expected) in [("move", 1), ("off", 2), ("off", 0), ("cancel", 2)] {
        click(&host, &screen, "刷新赛程");
        let changes = step(&host, &format!("feed {arg}"));
        screen = snapshot(&changes, &vec!["change"; expected]);
        for cmd in changes {
            if let HostCommand::Alert(a) = cmd {
                assert_eq!(a.duration, Some(Duration::from_secs(17)));
            }
        }
    }
    assert_eq!(host.unload("football"), UnloadResult::Exited);
}

#[test]
fn pending_kickoff_and_manual_opt_out_override_team_rules() {
    let Some(f) = setup("teams=['83','86','1068']\nauto='teams'\nhide=true", false) else {
        return;
    };
    let mut host = f.start();
    let error = snapshot(&step(&host, "fail"), &[]);
    assert!(expanded(&error.views).contains("赛程获取失败"));
    click(&host, &error, "刷新赛程");
    let pending = snapshot(&step(&host, "feed tbd"), &[]);
    click(&host, &pending, "取消预约维戈塞尔塔对马德里竞技");
    let opt_out = snapshot(&step(&host, "read"), &[]);
    assert!(expanded(&opt_out.views).contains("马竞 提醒"));
    // 待定场次的占位时间进入窗口，已取消的另一场也不能报。
    let due = snapshot(&step(&host, "tick 30"), &[]);
    click(&host, &due, "刷新赛程");
    let confirmed = snapshot(&step(&host, "feed pre"), &["change"]);
    click(&host, &confirmed, "刷新赛程");
    let live = snapshot(&step(&host, "feed live"), &[]);
    assert!(!expanded(&live.views).contains("3 – 1"));
    click(&host, &live, "揭晓皇家马德里对巴塞罗那");
    let revealed = snapshot(&step(&host, "read"), &[]);
    let screen = expanded(&revealed.views);
    assert!(screen.contains("3 – 1") && screen.contains("塞尔塔 已隐藏 马竞"));
    // 带未完成的 HTTP 请求卸载。
    click(&host, &revealed, "刷新赛程");
    step(&host, "read");
    assert_eq!(host.unload("football"), UnloadResult::Exited);
}

#[test]
#[ignore = "手动检查 ESPN 当月和下月的真实 HTTP 响应"]
fn espn_scoreboard() {
    let Some(f) = setup("", true) else { return };
    let mut host = f.start();
    assert!(matches!(support::next(&host), HostCommand::Upsert(_)));
    let Some(HostCommand::Upsert(s)) = host.recv_timeout(Duration::from_secs(15)) else {
        panic!("未收到 ESPN 赛程")
    };
    let screen = expanded(&s.views);
    assert!(
        !screen.contains("失败") && !screen.contains("同步中"),
        "{screen}"
    );
    println!("{}", compact(&s));
    assert_eq!(host.unload("football"), UnloadResult::Exited);
}
