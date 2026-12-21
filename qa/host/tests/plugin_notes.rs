//! 用 0.4.7 宿主路由正文、分页与提醒，SQLite 仅写入隔离的本机目录。
#[allow(dead_code)]
#[path = "common/activity.rs"]
mod activity;
#[path = "common/appdata.rs"]
mod appdata;
#[allow(dead_code)]
#[path = "common/inbox.rs"]
mod inbox;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use activity::{button, change, click, expanded, present};
use island_core::{
    activity::{
        ActivityId, ActivitySnapshot, AlertSnapshot, ExpandedSize, HostCommand, Presentation,
    },
    arbiter::Owner,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Slot, ViewPath},
    stage::{PageChange, StageEvent, TextEdit},
    view::{EditorEvent, ViewKind},
};
use island_script::{PluginHost, UnloadResult};
use std::{env, fs, path::PathBuf, time::Duration};
use support::Fixture;

const SOURCE: &str = include_str!("../../../plugins/notes/init.lua");

fn activity_id() -> ActivityId {
    ActivityId::new("notes", "notes")
}

fn setup() -> Option<Fixture> {
    let files = Fixture::shadow();
    if !appdata::isolated(&files.dir).unwrap() {
        return None;
    }
    let plugins = files.dir.join("plugins");
    fs::write(plugins.join("notes.lua"), SOURCE).unwrap();
    fs::create_dir(plugins.join("notes.store")).unwrap();
    fs::copy(
        "../../plugins/notes/assets/icon.png",
        plugins.join("notes.store/icon.png"),
    )
    .unwrap();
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
fn text_left(view: &Layout, label: &str) -> f32 {
    view.primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::Text(t) if &*t.text.content == label))
        .unwrap_or_else(|| panic!("缺少文字 {label}"))
        .rect
        .x
}

#[track_caller]
fn body(s: &ActivitySnapshot) -> &str {
    match &s.views.expanded.bottom.as_ref().unwrap().kind {
        ViewKind::TextEditor { content, .. } => content,
        _ => panic!("没有正文编辑框"),
    }
}

fn edit(host: &PluginHost, view: &Layout, text: &str, kind: EditorEvent) {
    let editor = view
        .primitives
        .iter()
        .find(|p| p.path.slot == Slot::Bottom)
        .unwrap();
    assert!(matches!(&editor.paint, Paint::ScrollText(r) if r.editor.is_some()));
    assert!(host.route(StageEvent::TextEditor(TextEdit {
        id: activity_id(),
        node: editor.id.clone(),
        path: editor.path.clone(),
        text: text.into(),
        selection: Default::default(),
        kind,
    })));
}

fn commit(host: &PluginHost, view: &Layout, text: &str) {
    edit(host, view, text, EditorEvent::Commit);
}

#[track_caller]
fn tap(host: &PluginHost, s: &ActivitySnapshot, label: &str) -> Box<ActivitySnapshot> {
    click(host, &expanded(s), label);
    next(host)
}

fn hold(host: &PluginHost, view: &Layout, label: &str) -> Box<ActivitySnapshot> {
    let target = button(view, label);
    let Paint::Button(b) = &target.paint else {
        unreachable!()
    };
    assert!(host.route(StageEvent::ButtonHold {
        serial: 1,
        owner: Owner::Activity(activity_id()),
        node: target.id.clone(),
        path: target.path.clone(),
        hold: b.hold.unwrap(),
        repeat: None,
    }));
    next(host)
}

fn choose_kind(host: &PluginHost, view: &Layout, label: &str) -> Box<ActivitySnapshot> {
    let option = view
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::Choice(c) if &*c.label == label))
        .unwrap();
    assert!(host.route(StageEvent::Click {
        serial: 1,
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
    assert!(
        matches!(&empty.views.expanded.bottom.as_ref().unwrap().kind,
        ViewKind::TextEditor { options, .. } if options.autofocus && options.style.multiline)
    );
    preview::check(&host, "notes", "notes", "产品评审");
    preview::check(&host, "notes", "due", "下楼跑步");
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
    let view = expanded(&list);
    assert_eq!(text_left(&view, "评审会"), text_left(&view, "B306 '📝'"));
    assert_eq!(text_left(&view, "评审会"), text_left(&view, "带平板"));
    assert_eq!(
        button(&view, "编辑 评审会").rect.x,
        button(&view, "完成 带平板").rect.x
    );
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
    let view = expanded(&past);
    assert_eq!(text_left(&view, "已完成 · 1"), text_left(&view, "带平板"));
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
    let empty = next(&host);
    edit(&host, &expanded(&empty), "", EditorEvent::Focus);
    let focused = next(&host);
    let draft = expanded(&focused);
    assert!(focused.views.expanded.background.is_some());
    assert!(
        draft
            .primitives
            .iter()
            .any(|p| matches!(&p.paint, Paint::Text(t) if &*t.text.content == "编辑中"))
    );
    // 同一个原生编辑框保留草稿、选区和撤销栈。
    assert_eq!(focused.views.expanded.bottom, empty.views.expanded.bottom);
    let text = "行李清单\n充电器\n雨伞\n耳机\n水杯\n眼罩";
    // 鼠标按下触发提交，松开时仍要点到原地的图钉，不能因为正文变长而错位。
    commit(&host, &draft, text);
    let committed = next(&host);
    edit(&host, &draft, text, EditorEvent::Blur);
    let saved = next(&host);
    assert!(saved.views.expanded.background.is_none());
    assert_eq!(saved.views.expanded.bottom, committed.views.expanded.bottom);
    assert_eq!(
        button(&draft, "置顶 新记录").rect,
        button(&expanded(&saved), "置顶 行李清单").rect
    );
    click(&host, &draft, "置顶 新记录");
    let pinned = next(&host);
    assert_eq!(compact(&pinned), "行李清单");
    let list = tap(&host, &pinned, "返回列表");
    let opened = tap(&host, &list, "打开 行李清单");
    assert_eq!(opened.views.expanded.size, ExpandedSize::Xl);
    edit(&host, &expanded(&opened), text, EditorEvent::Focus);
    let focused = next(&host);
    assert!(focused.views.expanded.background.is_some());
    // 确认直接回列表，旧编辑框的 Blur 不会再投递。
    edit(&host, &expanded(&focused), text, EditorEvent::Submit);
    let opened = tap(&host, &next(&host), "打开 行李清单");
    assert!(opened.views.expanded.background.is_none());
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
    for n in 1..=28 {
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
        if n == 4 {
            let list = tap(&host, &draft, "返回列表");
            let view = expanded(&list);
            assert_eq!(button(&view, "打开 记录 2").page, Some(0));
            assert_eq!(button(&view, "打开 记录 1").page, Some(1));
            draft = tap(&host, &list, "新建");
        }
    }
    let list = tap(&host, &draft, "返回列表");
    assert_eq!(compact(&list), "28");
    let view = expanded(&list);
    assert_eq!(button(&view, "更早记录").page, Some(7));
    assert_eq!(button(&view, "打开 记录 6").page, Some(7));
    let older = tap(&host, &list, "更早记录");
    // 末组五条记录与返回入口共用两页，翻页时不再单独替换顶行。
    let pager = older.views.expanded.bottom.as_ref().unwrap();
    let ViewKind::Pager {
        pages, generation, ..
    } = &pager.kind
    else {
        panic!("缺少分页器")
    };
    assert_eq!(pages.len(), 2);
    let view = expanded(&older);
    assert_eq!(button(&view, "打开 记录 5").page, Some(0));
    assert_eq!(button(&view, "打开 记录 2").page, Some(1));
    assert_eq!(button(&view, "较新记录").page, Some(1));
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
    let detail = tap(&host, &older, "打开 记录 2");
    edit(&host, &expanded(&detail), "记录 2", EditorEvent::Submit);
    let last = next(&host);
    let picker = hold(&host, &expanded(&last), "打开 记录 2");
    let scheduled = tap(&host, &picker, "保存");
    // 编辑和新增提醒都要回到原页，不能因提醒改变整组的档位或行距。
    for snapshot in [&last, &scheduled] {
        assert!(matches!(
            &snapshot.views.expanded.bottom.as_ref().unwrap().kind,
            ViewKind::Pager {
                initial_page: 1,
                ..
            }
        ));
        assert_eq!(snapshot.views.expanded.size, ExpandedSize::L);
        let view = expanded(snapshot);
        let left = text_left(&view, "随手记");
        for n in 1..=5 {
            assert_eq!(text_left(&view, &format!("记录 {n}")), left);
        }
        let first = button(&view, "打开 记录 5").rect;
        let second = button(&view, "打开 记录 4").rect;
        assert_eq!(button(&view, "打开 记录 2").rect.y, first.y);
        assert_eq!(button(&view, "打开 记录 1").rect.y, second.y);
        assert!((0.0..=2.0).contains(&(second.y - first.bottom())));
    }
    let pinned = tap(&host, &scheduled, "置顶 记录 1");
    assert_eq!(compact(&pinned), "记录 1");
    let view = expanded(&pinned);
    assert_eq!(button(&view, "打开 记录 1").path.slot, Slot::Center);
    assert_eq!(button(&view, "打开 记录 28").page, Some(0));
    let older = tap(&host, &pinned, "更早记录");
    let view = expanded(&older);
    assert_eq!(button(&view, "打开 记录 1").path.slot, Slot::Center);
    assert_eq!(button(&view, "打开 记录 2").page, Some(1));
    // 短页只有一条记录和导航，首行仍贴顶，提醒和置顶不改变标题列。
    assert_eq!(
        button(&view, "打开 记录 2").rect.y,
        button(&view, "打开 记录 5").rect.y
    );
    assert_eq!(text_left(&view, "记录 1"), text_left(&view, "记录 2"));
    let newer = tap(&host, &older, "较新记录");
    let task = hold(&host, &expanded(&newer), "新建");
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

// 从周一 23:55 推进本地时间。模拟睡眠后延迟投递，启动即到期的回调仍由真实消息泵派发。
fn start_at(files: &Fixture, minutes: u32) -> PluginHost {
    let clock = r#"
local time, after = os.time, island.after
local now = time { year = 2026, month = 12, day = 28, hour = 23, min = 55, sec = 0 } + OFFSET
os.time = function(d) if d then return time(d) end; return now end
local pending
island.after = function(ms, callback)
  if ms == 0 then return after(ms, callback) end
  assert(not pending and ms > 0)
  pending = callback
  return { cancel = function() pending = nil end }
end
island.on("step", function(delta)
  if delta == "idle" then assert(not pending)
  else
    now = now + tonumber(delta) * 60
    local fire = assert(pending)
    pending = nil
    fire()
  end
  island.activity { id = "receipt" }
end)
"#;
    let mut source = SOURCE.to_owned();
    source.insert_str(
        source.find("]]").unwrap() + 2,
        &clock.replace("OFFSET", &(minutes * 60).to_string()),
    );
    fs::write(files.dir.join("plugins/notes.lua"), source).unwrap();
    files.start()
}

fn action(host: &PluginHost, alert: &AlertSnapshot, key: &str) -> Box<ActivitySnapshot> {
    assert_eq!(&*alert.channel, "due");
    assert_eq!(alert.duration, Some(Duration::from_secs(12)));
    inbox::press(
        host,
        Owner::Alert(alert.id.clone()),
        &inbox::expanded(&alert.views),
        key,
    );
    assert_eq!(support::next(host), HostCommand::Dismiss(alert.id.clone()));
    next(host)
}

#[test]
fn once_snoozes_across_midnight_and_restarts_without_replaying() {
    let Some(files) = setup() else { return };
    let mut host = start_at(&files, 0);
    let empty = next(&host);
    let task = choose_kind(&host, &expanded(&empty), "待办");
    let before = expanded(&task);
    commit(&host, &before, "收衣服");
    let saved = expanded(&next(&host));
    assert_eq!(
        button(&before, "编辑提醒 新记录").rect,
        button(&saved, "编辑提醒 收衣服").rect
    );
    click(&host, &before, "编辑提醒 新记录");
    let picker = next(&host);
    assert_eq!(picker.views.expanded.size, ExpandedSize::Xl);
    let once = tap(&host, &picker, "10 分钟后");
    let detail = tap(&host, &once, "保存");
    let list = tap(&host, &detail, "返回列表");
    let picker = tap(&host, &list, "编辑提醒 收衣服 仅下次 明天 00:05");
    let changed = tap(&host, &picker, "小时增加");
    tap(&host, &changed, "取消设置");
    assert_eq!(host.unload("notes"), UnloadResult::Exited);

    let mut host = start_at(&files, 9);
    let list = next(&host);
    button(&expanded(&list), "编辑提醒 收衣服 仅下次 今天 00:05");
    let commands = inbox::step(&host, "1");
    let [HostCommand::Alert(reminder), HostCommand::Upsert(_)] = &commands[..] else {
        panic!("单次提醒异常：{commands:?}")
    };
    let later = action(&host, reminder, "later");
    button(&expanded(&later), "编辑提醒 收衣服 仅下次 今天 00:15");
    assert_eq!(host.unload("notes"), UnloadResult::Exited);

    // 宿主退出期间到期，重启补发一次。首屏快照可能与消费提醒后的快照合并。
    let mut host = start_at(&files, 21);
    let alert = loop {
        match support::next(&host) {
            HostCommand::Upsert(_) => continue,
            HostCommand::Alert(a) => break a,
            cmd => panic!("补发失败：{cmd:?}"),
        }
    };
    assert!(
        inbox::step(&host, "idle")
            .iter()
            .all(|cmd| matches!(cmd, HostCommand::Upsert(_)))
    );
    let done = action(&host, &alert, "ack");
    assert!(!done.active);
    assert_eq!(body(&done), "");
    assert_eq!(host.unload("notes"), UnloadResult::Exited);
    let mut host = start_at(&files, 30);
    let empty = next(&host);
    assert_eq!(body(&empty), "");
    button(&expanded(&empty), "已完成");
    assert!(inbox::step(&host, "idle").is_empty());
    assert_eq!(host.unload("notes"), UnloadResult::Exited);
}

#[test]
fn weekly_completion_keeps_pin_and_advances_once_after_sleep() {
    let Some(files) = setup() else { return };
    let mut host = start_at(&files, 0);
    let empty = next(&host);
    let task = choose_kind(&host, &expanded(&empty), "待办");
    let pinned = tap(&host, &task, "置顶 新记录");
    commit(&host, &expanded(&pinned), "跑步");
    let list = tap(&host, &next(&host), "返回列表");
    let mut picker = hold(&host, &expanded(&list), "打开 跑步");
    for label in ["10 分钟后", "每周一", "每周三", "每周五"] {
        picker = tap(&host, &picker, label);
    }
    let list = tap(&host, &picker, "保存");
    let wednesday = "编辑提醒 跑步 每周一、三、五 12月30日 00:05";
    button(&expanded(&list), wednesday);
    let early = tap(&host, &list, "完成 跑步");
    button(
        &expanded(&early),
        "编辑提醒 跑步 每周一、三、五 1月1日 00:05",
    );
    let restored = tap(&host, &early, "恢复 跑步");
    button(&expanded(&restored), wednesday);
    assert_eq!(host.unload("notes"), UnloadResult::Exited);

    let mut host = start_at(&files, 0);
    let list = next(&host);
    button(&expanded(&list), wednesday);
    // 一次跨过周三、周五两轮，下一次仍按周一而非按唤醒当天起算。
    let commands = inbox::step(&host, "4445");
    let [HostCommand::Alert(alert), HostCommand::Upsert(_)] = &commands[..] else {
        panic!("每周提醒异常：{commands:?}")
    };
    let done = action(&host, alert, "ack");
    assert_eq!(compact(&done), "跑步");
    button(&expanded(&done), "恢复 跑步");
    let monday = "编辑提醒 跑步 每周一、三、五 1月4日 00:05";
    button(&expanded(&done), monday);
    assert_eq!(host.unload("notes"), UnloadResult::Exited);

    let mut host = start_at(&files, 4445);
    let list = next(&host);
    button(&expanded(&list), "恢复 跑步");
    let picker = tap(&host, &list, monday);
    let cleared = tap(&host, &picker, "关闭提醒");
    button(&expanded(&cleared), "完成 跑步");
    assert_eq!(compact(&cleared), "跑步");
    assert!(inbox::step(&host, "idle").is_empty());
    assert_eq!(host.unload("notes"), UnloadResult::Exited);
}
