//! 用开发版宿主实际路由正文提交和控件操作，SQLite 仅写入隔离的本机目录。
#[allow(dead_code)]
#[path = "common/activity.rs"]
mod activity;
#[path = "common/appdata.rs"]
mod appdata;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use activity::{button, change, click, expanded, present};
use island_core::{
    activity::{ActivityId, ActivitySnapshot, ExpandedSize, HostCommand, Presentation},
    arbiter::Owner,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Slot, ViewPath},
    stage::{PageChange, StageEvent, TextEdit},
    view::ViewKind,
};
use island_script::{PluginHost, UnloadResult};
use std::{env, fs, path::PathBuf};
use support::Fixture;

fn activity_id() -> ActivityId {
    ActivityId::new("notes", "notes")
}

fn setup() -> Option<Fixture> {
    let files = Fixture::shadow();
    if !appdata::isolated(&files.dir).unwrap() {
        return None;
    }
    fs::copy("../../dev/notes.lua", files.dir.join("plugins/notes.lua")).unwrap();
    Some(files)
}

#[track_caller]
fn next(host: &PluginHost) -> Box<ActivitySnapshot> {
    match support::next(host) {
        HostCommand::Upsert(s) if s.id == activity_id() => s,
        other => panic!("随手记发布失败：{other:?}"),
    }
}

fn compact(s: &ActivitySnapshot) -> String {
    layout::compact(&s.views, 1280., CompactKind::Single, None, &Monospace)
        .primitives
        .iter()
        .filter_map(|p| match &p.paint {
            Paint::Text(t) => Some(t.text.content.as_ref()),
            _ => None,
        })
        .collect()
}

#[track_caller]
fn body(s: &ActivitySnapshot) -> &str {
    match &s.views.expanded.bottom.as_ref().unwrap().kind {
        ViewKind::TextEditor { content, .. } => content,
        _ => panic!("没有正文编辑框"),
    }
}

fn commit(host: &PluginHost, view: &Layout, text: &str) {
    let editor = view
        .primitives
        .iter()
        .find(|p| p.path.slot == Slot::Bottom)
        .unwrap();
    assert!(matches!(&editor.paint, Paint::ScrollText(r) if r.editor.is_some()));
    assert!(host.route(StageEvent::TextCommitted(TextEdit {
        id: activity_id(),
        node: editor.id.clone(),
        path: editor.path.clone(),
        text: text.into(),
    })));
}

#[track_caller]
fn tap(host: &PluginHost, s: &ActivitySnapshot, label: &str) -> Box<ActivitySnapshot> {
    click(host, &expanded(s), label);
    next(host)
}

fn choose_kind(host: &PluginHost, view: &Layout, label: &str) -> Box<ActivitySnapshot> {
    let option = view
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::Choice(c) if &*c.label == label))
        .unwrap();
    assert!(host.route(StageEvent::Click {
        owner: Owner::Activity(activity_id()),
        node: option.id.clone(),
        path: option.path.clone(),
        toggle: None,
    }));
    next(host)
}

#[test]
fn capture_pin_and_restore_across_restart() {
    let Some(files) = setup() else { return };
    let mut host = files.start();
    let empty = next(&host);
    assert!(!empty.active);
    assert_eq!(body(&empty), "");
    preview::check(&host, "notes", "notes", "产品评审");
    present(&host, Some(Presentation::Expanded));
    let draft = expanded(&empty);
    commit(&host, &draft, " 　\n");
    assert_eq!(body(&next(&host)), "");
    let pinned = tap(&host, &empty, "置顶 新记录");
    assert!(!pinned.active);
    commit(&host, &draft, "评审会\nB306 '📝'");
    let note = next(&host);
    assert!(note.active);
    assert_eq!(compact(&note), "评审会");
    present(&host, Some(Presentation::Compact));
    let one = next(&host);
    assert_eq!(one.views.expanded.size, ExpandedSize::S);
    present(&host, Some(Presentation::Expanded));
    let new = tap(&host, &one, "新建");
    // 旧文档迟到的提交不能写入同一位置的新便签。
    commit(&host, &draft, "迟到的旧正文");
    let view = expanded(&new);
    assert_eq!(body(&choose_kind(&host, &view, "待办")), "");
    commit(&host, &view, "带平板");
    let saved = next(&host);
    assert_eq!(compact(&saved), "评审会");
    let list = tap(&host, &saved, "返回列表");
    let swapped = tap(&host, &list, "置顶 带平板");
    assert_eq!(compact(&swapped), "带平板");
    change(&mut host, toml::toml! {show_pin = false});
    assert_eq!(compact(&next(&host)), "1");
    assert_eq!(host.unload("notes"), UnloadResult::Exited);

    let mut host = files.start();
    let list = next(&host);
    assert_eq!(compact(&list), "带平板");
    present(&host, Some(Presentation::Expanded));
    let completed = tap(&host, &list, "完成 带平板");
    assert!(!completed.active);
    assert_eq!(compact(&completed), "1");
    assert_eq!(
        button(&expanded(&completed), "恢复 带平板").rect,
        button(&expanded(&list), "完成 带平板").rect
    );
    // 立即撤勾应回到原来的置顶状态；从历史恢复则不抢图钉。
    let reverted = tap(&host, &completed, "恢复 带平板");
    assert_eq!(compact(&reverted), "带平板");
    tap(&host, &reverted, "完成 带平板");
    present(&host, Some(Presentation::Compact));
    let left = next(&host);
    assert_eq!(left.views.expanded.size, ExpandedSize::S);
    let past = tap(&host, &left, "已完成");
    let detail = tap(&host, &past, "打开 带平板");
    let restored = tap(&host, &detail, "恢复待办");
    assert!(restored.active);
    assert_eq!(compact(&restored), "1");
    let original = tap(&host, &restored, "打开 评审会");
    assert_eq!(body(&original), "评审会\nB306 '📝'");
    let deleted = tap(&host, &original, "删除");
    let undone = tap(&host, &deleted, "撤销删除");
    assert_eq!(body(&tap(&host, &undone, "打开 评审会")), body(&original));
    assert_eq!(host.unload("notes"), UnloadResult::Exited);
}

#[test]
fn pin_while_typing_and_undo_the_last_deletion() {
    let Some(files) = setup() else { return };
    let mut host = files.start();
    let draft = expanded(&next(&host));
    let text = "行李清单\n充电器\n雨伞\n耳机\n水杯\n眼罩";
    // 鼠标按下触发提交，松开时仍要点到原地的图钉，不能因为正文变长而错位。
    commit(&host, &draft, text);
    click(&host, &draft, "置顶 新记录");
    let saved = next(&host);
    assert_eq!(
        button(&draft, "置顶 新记录").rect,
        button(&expanded(&saved), "置顶 行李清单").rect
    );
    let pinned = next(&host);
    assert_eq!(compact(&pinned), "行李清单");
    let list = tap(&host, &pinned, "返回列表");
    let opened = tap(&host, &list, "打开 行李清单");
    assert_eq!(opened.views.expanded.size, ExpandedSize::Xl);
    let todo = choose_kind(&host, &expanded(&opened), "待办");
    commit(&host, &expanded(&todo), "");
    let kept = next(&host);
    assert_eq!(body(&kept), text);
    let empty = tap(&host, &kept, "删除");
    assert_eq!(body(&empty), "");
    let restored = tap(&host, &empty, "撤销删除");
    assert_eq!(compact(&restored), "行李清单");
    let done = tap(&host, &restored, "完成 行李清单");
    assert!(!done.active);
    assert_eq!(host.unload("notes"), UnloadResult::Exited);
}

#[test]
fn continuous_capture_reaches_older_groups_and_keeps_the_pin_visible() {
    let Some(files) = setup() else { return };
    let mut host = files.start();
    let mut draft = next(&host);
    present(&host, Some(Presentation::Expanded));
    for n in 1..=26 {
        let before = expanded(&draft);
        commit(&host, &before, &format!("记录 {n}"));
        let saved = next(&host);
        // 模拟在输入时按下「＋」触发失焦，松开仍命中同一个入口。
        assert_eq!(
            button(&before, "新建").rect,
            button(&expanded(&saved), "新建").rect
        );
        click(&host, &before, "新建");
        draft = next(&host);
        assert_eq!(body(&draft), "");
    }
    let list = tap(&host, &draft, "返回列表");
    assert_eq!(compact(&list), "26");
    let older = tap(&host, &list, "更早记录");
    // 余下五条分成 3 + 2。翻页时顶行也换内容，不能把第二页首条藏在固定标题后。
    let pager = older.views.expanded.bottom.as_ref().unwrap();
    let ViewKind::Pager {
        pages, generation, ..
    } = &pager.kind
    else {
        panic!("缺少分页器")
    };
    assert!(host.route(StageEvent::PageChanged(PageChange {
        id: activity_id(),
        node: NodeId::Stable(Identity::Key(pager.common.key.clone().unwrap())),
        path: ViewPath {
            slot: Slot::Bottom,
            children: [].into(),
            generation: *generation
        },
        index: 1,
        key: pages[1].common.key.clone(),
    })));
    let last = next(&host);
    assert_eq!(
        button(&expanded(&last), "打开 记录 2").path.slot,
        Slot::Center
    );
    assert_eq!(button(&expanded(&last), "打开 记录 1").page, Some(1));
    let pinned = tap(&host, &last, "置顶 记录 1");
    assert_eq!(compact(&pinned), "记录 1");
    let view = expanded(&pinned);
    assert_eq!(button(&view, "打开 记录 1").path.slot, Slot::Center);
    assert_eq!(button(&view, "打开 记录 26").page, Some(0));
    let add = button(&view, "新建");
    let Paint::Button(b) = &add.paint else {
        unreachable!()
    };
    assert!(host.route(StageEvent::ButtonHold {
        owner: Owner::Activity(activity_id()),
        node: add.id.clone(),
        path: add.path.clone(),
        hold: b.hold.unwrap(),
        repeat: None,
    }));
    let task = next(&host);
    commit(&host, &expanded(&task), "下班取快递");
    let list = tap(&host, &next(&host), "返回列表");
    assert_eq!(button(&expanded(&list), "完成 下班取快递").page, Some(0));
    assert_eq!(compact(&list), "记录 1");
    assert_eq!(host.unload("notes"), UnloadResult::Exited);
}

#[test]
fn write_failure_preserves_draft_and_last_saved_record() {
    let Some(files) = setup() else { return };
    let mut host = files.start();
    let draft = expanded(&next(&host));
    commit(&host, &draft, "昨天");
    let saved = next(&host);
    let journal = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap())
        .join("Island/state/notes.sqlite3-journal");
    // 阻止 SQLite 创建回滚日志，模拟写入失败，无须改动本机目录权限。
    fs::create_dir(&journal).unwrap();
    commit(&host, &expanded(&saved), "今天");
    let blocked = next(&host);
    fs::remove_dir(journal).unwrap();
    let mut reader = files.start();
    let before = next(&reader);
    assert_eq!(body(&tap(&reader, &before, "打开 昨天")), "昨天");
    assert_eq!(reader.unload("notes"), UnloadResult::Exited);
    assert_eq!(body(&tap(&host, &blocked, "重试")), "今天");
    assert_eq!(host.unload("notes"), UnloadResult::Exited);
    let mut reopened = files.start();
    let after = next(&reopened);
    assert_eq!(body(&tap(&reopened, &after, "打开 今天")), "今天");
    assert_eq!(reopened.unload("notes"), UnloadResult::Exited);
}
