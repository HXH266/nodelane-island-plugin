#[allow(dead_code, reason = "共享夹具还支持原生模块测试")]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{ActivityId, HostCommand, Presentation},
    arbiter::Owner,
    layout::{self, Identity, Layout, Monospace, NodeId, Paint},
    stage::StageEvent,
    view::ViewKind,
};
use island_script::{PluginEvent, PluginHost, UnloadResult};
use support::{Fixture, next};

const MAPS: &str = "download:maps";
const APP: &str = "build:app";
const ALBUM: &str = "export:album";

#[track_caller]
fn task(host: &PluginHost, id: &str, status: &str, progress: Option<f32>) -> Layout {
    let command = next(host);
    let HostCommand::Upsert(s) = command else {
        panic!("expected {id}, got {command:?}");
    };
    assert_eq!(s.id, ActivityId::new("tasks", id));
    assert_eq!(s.channel.as_ref(), "task");
    let ViewKind::Text(text) = &s.views.compact_trailing.as_ref().unwrap().kind else {
        panic!("missing Compact status");
    };
    assert_eq!(text.content.as_ref(), status);
    let layout = layout::expanded(&s.views, s.views.expanded.size, 1920., &Monospace);
    let bar = layout.primitives.iter().find_map(|p| match p.paint {
        Paint::Progress(bar) => Some(bar.value),
        _ => None,
    });
    assert_eq!(bar, progress);
    layout
}

#[track_caller]
fn click(host: &PluginHost, id: &str, layout: &Layout, key: &str) {
    let node = NodeId::Stable(Identity::Key(key.into()));
    let button = layout.buttons().find(|p| p.id == node).expect(key);
    assert!(host.route(StageEvent::Click {
        serial: 1,
        owner: Owner::Activity(ActivityId::new("tasks", id)),
        node,
        path: button.path.clone(),
        toggle: None,
    }));
}

fn alert(host: &PluginHost, id: &str, channel: &str) {
    let HostCommand::Alert(a) = next(host) else {
        panic!("expected {channel} Alert");
    };
    assert_eq!(a.id, ActivityId::new("tasks", &format!("{id}:{channel}")));
    assert_eq!(a.channel.as_ref(), channel);
    assert!(a.views.compact_trailing.is_some() && a.views.expanded.center.is_some());
}

fn end(host: &PluginHost, id: &str) {
    assert_eq!(next(host), HostCommand::End(ActivityId::new("tasks", id)));
}

#[test]
fn task_snapshots_keep_batches_and_attempts_separate() {
    let files = Fixture::new();
    std::fs::write(
        files.dir.join("plugins/tasks.lua"),
        include_bytes!("../../../sdk/examples/tasks.lua"),
    )
    .unwrap();
    let mut host = files.start();
    // 10/10 MB + 0/90 MB 按总量加权；构建总量未知，相册混合了张数和字节数。
    let running = task(&host, MAPS, "10%", Some(0.1));
    let build = task(&host, APP, "正在编译", None);
    let failed = task(&host, ALBUM, "1 项失败", None);
    for layout in [&build, &failed] {
        assert!(
            layout.primitives.iter().any(
                |p| matches!(&p.paint, Paint::Text(t) if t.text.content.contains("1/2 项完成"))
            )
        );
    }
    alert(&host, ALBUM, "failed");
    click(&host, APP, &build, "app:cancel");
    end(&host, APP);

    click(&host, MAPS, &running, "map:pause");
    let busy = task(&host, MAPS, "正在暂停", Some(0.1));
    assert_eq!(busy.buttons().count(), 1);
    click(&host, MAPS, &running, "map:cancel");
    click(&host, MAPS, &busy, "map:paused");
    let paused = task(&host, MAPS, "已暂停", Some(0.1));
    click(&host, MAPS, &paused, "map:resume");
    let resumed = task(&host, MAPS, "10%", Some(0.1));
    click(&host, MAPS, &resumed, "map:verify");
    let verifying = task(&host, MAPS, "正在校验", Some(1.));
    click(&host, MAPS, &verifying, "map:verified");
    end(&host, MAPS);
    alert(&host, MAPS, "success");

    click(&host, ALBUM, &failed, "video:1:retry");
    assert_eq!(
        next(&host),
        HostCommand::Dismiss(ActivityId::new("tasks", "export:album:failed"))
    );
    let retry = task(&host, ALBUM, "1 项重试中", None);
    // 旧回执不能结束新一轮；展开时再次失败只更新 Activity，旧按钮也不能移除新失败项。
    let exported = |attempt: &[u8]| {
        let event = PluginEvent::Custom {
            name: "tasks.exported".into(),
            payload: Some(attempt.to_vec()),
        };
        assert!(host.send("tasks", event));
    };
    exported(b"video:1");
    let expanded = PluginEvent::Presentation(ALBUM.into(), Some(Presentation::Expanded));
    assert!(host.send("tasks", expanded));
    click(&host, ALBUM, &retry, "video:2:fail");
    let again = task(&host, ALBUM, "1 项失败", None);
    click(&host, ALBUM, &failed, "video:1:remove");
    click(&host, ALBUM, &again, "video:2:retry");
    task(&host, ALBUM, "1 项重试中", None);
    exported(b"video:3");
    end(&host, ALBUM);
    alert(&host, ALBUM, "success");
    assert_eq!(host.unload("tasks"), UnloadResult::Exited);
}
