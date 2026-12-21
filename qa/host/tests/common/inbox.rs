//! 在只装一个消息插件的夹具中回放事件，点击宿主实际排版的按钮。
use crate::support::next;
use island_core::{
    activity::{ActivityId, ActivitySnapshot, ActivityViews, HostCommand},
    arbiter::Owner,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Primitive},
    stage::StageEvent,
};
use island_script::{PluginEvent, PluginHost};

// 三个通知夹具共用同一张 1×1 红色 PNG，交给宿主真实解码。
pub const AVATAR: &str = r#"
local png = string.char(137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,1,0,0,0,1,8,6,0,0,0,
    31,21,196,137,0,0,0,13,73,68,65,84,120,156,99,248,207,192,240,31,0,5,0,1,
    255,137,153,61,29,0,0,0,0,73,69,78,68,174,66,96,130)
"#;

fn plugin(host: &PluginHost) -> &str {
    let [spec] = host.plugins() else {
        panic!("应只加载一个消息插件")
    };
    &spec.id
}

pub fn step(host: &PluginHost, input: &str) -> Vec<HostCommand> {
    let event = PluginEvent::Custom {
        name: "step".into(),
        payload: Some(input.as_bytes().to_vec()),
    };
    assert!(host.send(plugin(host), event));
    // 同一批可能更新多次；收到夹具回执后再读取最后一份快照。
    let mut out = Vec::new();
    loop {
        match next(host) {
            HostCommand::Upsert(s) if &*s.id.id == "receipt" => return out,
            HostCommand::Alert(a) if &*a.id.plugin == "host" => panic!("插件回调失败：{input}"),
            cmd => out.push(cmd),
        }
    }
}

pub fn activity(commands: &[HostCommand]) -> &ActivitySnapshot {
    commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            HostCommand::Upsert(s) if &*s.id.id == "inbox" => Some(s.as_ref()),
            _ => None,
        })
        .expect("缺少收件箱快照")
}

pub fn compact(views: &ActivityViews, anchor: Option<&Layout>) -> Layout {
    layout::compact(views, 1280., CompactKind::Single, anchor, &Monospace)
}

pub fn expanded(views: &ActivityViews) -> Layout {
    layout::expanded(views, views.expanded.size, 1280., &Monospace)
}

pub fn click(host: &PluginHost, view: &Layout, key: &str) {
    let id = ActivityId::new(plugin(host), "inbox");
    press(host, Owner::Activity(id), view, key);
}

pub fn button<'a>(view: &'a Layout, key: &str) -> &'a Primitive {
    view.buttons()
        .find(|p| p.id == NodeId::Stable(Identity::Key(key.into())))
        .unwrap_or_else(|| panic!("缺少按钮 {key}"))
}

pub fn press(host: &PluginHost, owner: Owner, view: &Layout, key: &str) {
    let button = button(view, key);
    assert!(host.route(StageEvent::Click {
        serial: 1,
        owner,
        node: button.id.clone(),
        path: button.path.clone(),
        toggle: None,
    }));
}
