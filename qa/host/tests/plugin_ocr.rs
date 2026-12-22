//! 真实宿主和快捷命令，模拟框选、下载事件和剪贴板。
#[allow(dead_code)]
#[path = "common/forms.rs"]
mod forms;
#[allow(dead_code)]
#[path = "common/inbox.rs"]
mod inbox;
#[path = "common/prefs.rs"]
mod prefs;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use inbox::{compact, expanded, press};
use island_core::{
    Stage,
    activity::{ActivitySnapshot, HostCommand},
    arbiter::Owner,
    geometry::Viewport,
    layout::{Identity, Layout, Monospace, NodeId, Paint},
    prefs::PrefsNode,
    stage::{Foreground, Input, StageEvent},
    view::Rect,
};
use island_script::{PluginHost, SettingsUpdate, UnloadResult};
use std::{fs, os::windows::fs::OpenOptionsExt, path::Path, process::Command, time::Duration};
use support::Fixture;

fn open() -> (Fixture, PluginHost) {
    let f = Fixture::new();
    let src = Path::new("../../plugins/ocr");
    let dir = f.dir.join("plugins/ocr");
    fs::create_dir_all(dir.join("ocr.store")).unwrap();
    for (from, to) in [
        ("assets/icon.png", "ocr.store/icon.png"),
        ("init.lua", "init.lua"),
        ("view.lua", "view.lua"),
        ("tests/worker.lua", "worker.lua"),
    ] {
        fs::copy(src.join(from), dir.join(to)).unwrap();
    }
    let host = f.start();
    assert_eq!(&*host.plugins()[0].commands[0].id, "capture");
    preview::check(&host, "ocr", "default", "已复制");
    preview::check(&host, "ocr", "feedback", "已复制");
    (f, host)
}

fn hotkey(host: &PluginHost) {
    assert!(host.route(StageEvent::Command {
        plugin: "ocr".into(),
        generation: host.generation("ocr").unwrap().handle,
        id: "capture".into(),
        serial: 1,
    }));
}

fn activity(commands: &[HostCommand]) -> &ActivitySnapshot {
    commands
        .iter()
        .rev()
        .find_map(|c| match c {
            HostCommand::Upsert(s) => Some(s.as_ref()),
            _ => None,
        })
        .expect("没有更新主岛")
}

fn shows(layout: &Layout, expected: &str) -> bool {
    layout
        .primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.contains(expected)))
}

fn visible(stage: &mut Stage<Monospace>, now: &mut Duration, text: &str) {
    // 等待动效结束，检查宿主实际绘制的可见文字。
    for _ in 0..60 {
        *now += Duration::from_millis(16);
        stage.advance(0.016, *now);
    }
    let mut drawn = false;
    stage.draw_commands(|cmd| {
        drawn |= cmd.opacity > 0.9
            && matches!(cmd.paint, Paint::Text(t) if t.text.content.contains(text));
    });
    assert!(drawn, "未绘制 {text}");
}

fn step(host: &PluginHost, input: &str) -> Vec<HostCommand> {
    let commands = inbox::step(host, input);
    // 框选和识别只更新主岛；新任务可撤回上一次的横幅。
    assert!(
        commands
            .iter()
            .all(|c| matches!(c, HostCommand::Upsert(_) | HostCommand::Dismiss(_)))
    );
    commands
}

fn notice(host: &PluginHost, expected: &str) -> HostCommand {
    let cmd = support::next(host);
    let HostCommand::Alert(alert) = &cmd else {
        panic!("没有识别结果通知：{cmd:?}")
    };
    assert_eq!(&*alert.channel, "feedback");
    let banner = expanded(&alert.views);
    assert!(shows(&banner, expected));
    assert!(!shows(&banner, "NodeLane"));
    cmd
}

#[test]
fn download_progress_cancel_retry_switch_and_unload() {
    let (f, mut host) = open();
    step(&host, "3");
    let session = host.router().open_preferences("ocr").unwrap().unwrap();
    forms::press(&session, &prefs::page(&session), "下载模型");
    let snapshots = step(&host, "bytes");
    assert!(activity(&snapshots).active);
    let page = prefs::page(&session);
    assert!(forms::section(&page).iter().any(|n| matches!(
        n.content(), PrefsNode::Meter(m) if m.value == 0.5 && m.text.as_ref().unwrap().contains("50%")
            && m.sub.as_deref() == Some("3.0 / 6.0 MB")
    )));
    // 用户点下取消时，下一份进度快照可能已经到达。
    step(&host, "bytes");
    forms::press(&session, &page, "取消下载");
    step(&host, "late");
    let stopped = step(&host, "partial");
    assert!(!activity(&stopped).active);
    assert!(shows(&expanded(&activity(&stopped).views), "模型不完整"));
    forms::press(&session, &prefs::page(&session), "下载模型");
    step(&host, "6");
    step(&host, "3");
    forms::press(&session, &prefs::page(&session), "重试下载");
    step(&host, "bytes");
    // SAFETY: 只更新本测试插件的配置，所有 I/O 均为合成事件。
    let changed = unsafe {
        host.update_settings(
            "ocr",
            toml::toml! { size = "small"
            models = "C:\\models" },
            None,
        )
    };
    assert_eq!(changed.unwrap(), SettingsUpdate::Applied);
    step(&host, "late");
    step(&host, "0");
    hotkey(&host);
    let scan = step(&host, "lines");
    assert!(shows(&expanded(&activity(&scan).views), "2/4 行"));
    assert_eq!(host.unload("ocr"), UnloadResult::Exited);
    assert_eq!(
        fs::read_to_string(f.dir.join("plugins/ocr/cancelled")).unwrap(),
        "select-region:small:C:\\models"
    );
}

#[test]
fn deletion_rechecks_partial_failure_and_allows_manual_download() {
    let (_f, mut host) = open();
    step(&host, "0");
    let session = host.router().open_preferences("ocr").unwrap().unwrap();
    forms::press(&session, &prefs::page(&session), "删除模型");
    hotkey(&host);
    let busy = step(&host, "deleting");
    assert!(shows(&expanded(&activity(&busy).views), "正在删除模型"));
    let page = prefs::page(&session);
    assert!(
        matches!(forms::rows(&page)[0].content(), PrefsNode::Section { actions, .. } if actions.is_empty())
    );
    step(&host, "5");
    step(&host, "partial");
    let page = prefs::page(&session);
    assert!(forms::section(&page).iter().any(|n| matches!(
        n.content(), PrefsNode::Badge(b) if b.text.contains("删除失败")
    )));
    forms::press(&session, &page, "删除模型");
    step(&host, "deleting");
    let deleted = step(&host, "0");
    assert!(shows(
        &expanded(&activity(&deleted).views),
        "Tiny 模型已删除"
    ));
    let page = prefs::page(&session);
    assert!(
        matches!(forms::rows(&page)[0].content(), PrefsNode::Section { actions, .. } if actions.len() == 1)
    );
    forms::press(&session, &page, "下载模型");
    step(&host, "bytes");
    step(&host, "0");
    hotkey(&host);
    step(&host, "load");
    assert_eq!(host.unload("ocr"), UnloadResult::Exited);
}

#[test]
fn main_button_starts_capture_and_cancel_ignores_late_results() {
    let (_f, mut host) = open();
    let ready = step(&host, "0");
    let main = activity(&ready);
    press(
        &host,
        Owner::Activity(main.id.clone()),
        &compact(&main.views, None),
        "trigger",
    );
    let scan = step(&host, "lines");
    let pending = activity(&scan);
    assert_eq!(pending.id, main.id);
    press(
        &host,
        Owner::Activity(pending.id.clone()),
        &expanded(&pending.views),
        "cancel",
    );
    assert!(!activity(&step(&host, "late")).active);
    hotkey(&host);
    step(&host, "2");
    assert!(step(&host, "copies 0").is_empty());
    assert_eq!(host.unload("ocr"), UnloadResult::Exited);
}

#[test]
fn fullscreen_selection_recovers_progress_and_draws_result_banner() {
    let (_f, mut host) = open();
    let screen = Rect::new(0., 0., 1280., 720.);
    let viewport = Viewport {
        monitor: screen,
        work: screen,
    };
    let mut main = Stage::new(viewport, false, Monospace);
    let mut now = Duration::ZERO;
    main.handle(
        Input::Configure("ocr".into(), host.plugins()[0].policy.clone()),
        now,
    );
    for cmd in step(&host, "0") {
        main.handle(Input::Command(cmd), now);
    }
    hotkey(&host);
    main.handle(Input::Foreground(Foreground::Fullscreen), now);
    now += Duration::from_millis(300);
    main.expire(now);
    assert!(main.arbiter().hidden());
    main.handle(Input::Foreground(Foreground::Normal), now);

    // 松开鼠标后，第一份进度比宿主退出全屏隐藏更早。
    for (event, label) in [
        ("load", "正在加载模型"),
        ("detect", "正在定位文字"),
        ("lines", "识别中 50%"),
    ] {
        let updates = step(&host, event);
        let snapshot = activity(&updates);
        assert!(snapshot.active && shows(&compact(&snapshot.views, None), label));
        for cmd in updates {
            main.handle(Input::Command(cmd), now);
        }
    }
    visible(&mut main, &mut now, "识别中 50%");
    for cmd in step(&host, "text") {
        main.handle(Input::Command(cmd), now);
    }
    main.handle(Input::Command(notice(&host, "2 行 · 29 字")), now);
    visible(&mut main, &mut now, "已复制到剪贴板");
    step(&host, "copies 1");
    assert_eq!(host.unload("ocr"), UnloadResult::Exited);
}

#[test]
fn fast_copy_precedes_the_banner_without_a_presentation_event() {
    let (_f, mut host) = open();
    step(&host, "0");
    hotkey(&host);
    hotkey(&host);
    let done = step(&host, "text");
    assert!(shows(
        &compact(&activity(&done).views, None),
        "已复制 29 字"
    ));
    assert!(!shows(&expanded(&activity(&done).views), "NodeLane"));
    assert!(step(&host, "copies 1").is_empty());
    notice(&host, "已复制到剪贴板");
    assert_eq!(host.unload("ocr"), UnloadResult::Exited);
}

#[test]
fn failures_explain_what_happened_without_overwriting_the_clipboard() {
    let (_f, mut host) = open();
    step(&host, "0");
    for (code, message) in [
        ("7", "无法截取该区域"),
        ("8", "模型推理失败"),
        ("empty", "未识别到文字"),
    ] {
        hotkey(&host);
        step(&host, code);
        notice(&host, message);
        step(&host, "copies 0");
    }
    hotkey(&host);
    step(&host, "busy");
    step(&host, "text");
    notice(&host, "已识别，复制失败");
    step(&host, "copies 1");
    assert_eq!(host.unload("ocr"), UnloadResult::Exited);
}

#[test]
#[ignore = "先运行 plugins/ocr/stage.ps1，在隔离目录验证删除范围和文件占用"]
fn staged_deletion_is_scoped_and_retryable() {
    let f = Fixture::shadow();
    let dir = &f.dir;
    let det = dir.join("PP-OCRv6_det_small.onnx");
    let rec = dir.join("PP-OCRv6_rec_small.onnx");
    let keep = [
        dir.join("PP-OCRv6_det_tiny.onnx"),
        dir.join("PP-OCRv6_rec_medium.onnx"),
        dir.join("PP-OCRv6_rec_small.onnx.bak"),
    ];
    for path in [&det, &rec].into_iter().chain(&keep) {
        fs::write(path, "cache").unwrap();
    }
    let delete = |size: &str| {
        Command::new("../../plugins/ocr/target/dev/ocr/helpers/ocr_helper.exe")
            .args(["--delete-models", "--size", size, "--models"])
            .arg(dir)
            .status()
            .unwrap()
            .code()
    };
    assert_eq!(delete("unknown"), Some(1));
    assert!(det.exists() && rec.exists());
    // 不共享删除权限，模拟第二个文件被其他进程占用。
    let lock = fs::File::options()
        .read(true)
        .share_mode(1)
        .open(&rec)
        .unwrap();
    assert_eq!(delete("small"), Some(5));
    assert!(!det.exists() && rec.exists());
    drop(lock);
    assert_eq!(delete("small"), Some(0));
    assert!(!rec.exists());
    assert_eq!(delete("small"), Some(0));
    fs::create_dir(&det).unwrap();
    assert_eq!(delete("small"), Some(5));
    assert!(det.is_dir());
    for path in keep {
        assert_eq!(fs::read_to_string(path).unwrap(), "cache");
    }
}

#[test]
#[ignore = "先运行 plugins/ocr/stage.ps1，从 ModelScope 下载 Tiny 到隔离目录"]
fn staged_helper_downloads_repairs_recognizes_and_deletes() {
    let f = Fixture::shadow();
    let src = Path::new("../../plugins/ocr/target/dev/ocr");
    let dir = f.dir.join("plugins/ocr");
    for name in [
        "init.lua",
        "view.lua",
        "worker.lua",
        "ocr.store/icon.png",
        "island/clipboard.dll",
        "helpers/ocr_helper.exe",
        "helpers/onnxruntime.dll",
    ] {
        let dest = dir.join(name);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(src.join(name), dest).unwrap();
    }
    let models = f.dir.join("模型 缓存");
    fs::create_dir(&models).unwrap();
    let det = models.join("PP-OCRv6_det_tiny.onnx");
    let rec = models.join("PP-OCRv6_rec_tiny.onnx");
    // 长度正确但内容无效，不能被当作可直接推理的模型。
    fs::write(&det, vec![0; 1_829_618]).unwrap();
    fs::write(
        f.dir.join("config.toml"),
        format!("[plugins.ocr.settings]\nmodels='{}\\'\n", models.display()),
    )
    .unwrap();
    let mut host = f.start();
    let mut progress = false;
    loop {
        let cmd = host.recv_timeout(Duration::from_secs(45)).unwrap();
        let HostCommand::Upsert(s) = cmd else {
            panic!("辅助进程启动失败：{cmd:?}")
        };
        let layout = expanded(&s.views);
        if shows(&layout, "模型不完整") {
            press(&host, Owner::Activity(s.id.clone()), &layout, "download");
        } else if shows(&layout, " / 6.3 MB") {
            progress = true;
        } else if shows(&layout, "模型已就绪") {
            break;
        } else if layout
            .buttons()
            .any(|b| b.id == NodeId::Stable(Identity::Key("download".into())))
        {
            panic!("模型下载失败：{:?}", s.views.expanded.center);
        }
    }
    assert!(progress);
    assert!(fs::read(&det).unwrap().iter().any(|&b| b != 0));
    assert_eq!(fs::metadata(&rec).unwrap().len(), 4_489_813);
    // 用修复后的缓存离线识别深色样本，检查中文词间空格、换行及连续数字。
    let text = f.dir.join("结果.txt");
    let status = Command::new(dir.join("helpers/ocr_helper.exe"))
        .arg("--models")
        .arg(&models)
        .args(["--image", "../../plugins/ocr/tests/dark.png", "--out"])
        .arg(&text)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        fs::read_to_string(text).unwrap(),
        "NodeLane Island 2026\n截图识别 测试 12345"
    );
    let session = host.router().open_preferences("ocr").unwrap().unwrap();
    forms::press(&session, &prefs::page(&session), "删除模型");
    loop {
        let page = prefs::page(&session);
        if let Some(badge) = forms::section(&page)
            .iter()
            .find_map(|n| match n.content() {
                PrefsNode::Badge(b) => Some(b),
                _ => None,
            })
        {
            assert_eq!(badge.text, "Tiny 模型已删除");
            break;
        }
    }
    assert!(!det.exists() && !rec.exists());
    assert_eq!(host.unload("ocr"), UnloadResult::Exited);
}
