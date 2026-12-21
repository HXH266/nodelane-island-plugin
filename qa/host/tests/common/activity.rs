//! 回放单个常驻活动，按无障碍名称点击宿主实际排版的按钮。
use crate::{activity_id, support::next};
use island_core::{
    activity::{ActivitySnapshot, HostCommand, Presentation},
    arbiter::Owner,
    layout::{self, Layout, Monospace, Paint, Primitive},
    stage::StageEvent,
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate};

pub fn present(host: &PluginHost, mode: Option<Presentation>) {
    let id = activity_id();
    assert!(host.send(&id.plugin, PluginEvent::Presentation(id.id, mode)));
}

#[track_caller]
pub fn change(host: &mut PluginHost, edits: toml::Table) {
    let spec = &host.plugins()[0];
    let mut values = spec.settings.clone();
    values.extend(edits);
    let settings = spec.validate_settings(&values).unwrap();
    // SAFETY: 仅回推同一隔离夹具中已通过插件声明校验的设置。
    assert_eq!(
        unsafe { host.update_settings(&activity_id().plugin, settings, None) }.unwrap(),
        SettingsUpdate::Applied
    );
}

#[track_caller]
pub fn step(host: &PluginHost, input: &str) -> Option<Box<ActivitySnapshot>> {
    let id = activity_id();
    let event = PluginEvent::Custom {
        name: "step".into(),
        payload: Some(input.as_bytes().to_vec()),
    };
    assert!(host.send(&id.plugin, event));
    // 一次操作可能先发布忙碌态，收到回执后只取本批最后一份快照。
    let mut latest = None;
    loop {
        match next(host) {
            HostCommand::Upsert(s) if s.id.id.as_ref() == "receipt" => return latest,
            HostCommand::Upsert(s) => {
                assert_eq!(s.id, id);
                latest = Some(s);
            }
            _ => panic!("{} 回调失败：{input}", id.plugin),
        }
    }
}

pub fn expanded(s: &ActivitySnapshot) -> Layout {
    layout::expanded(&s.views, s.views.expanded.size, 1280., &Monospace)
}

#[track_caller]
pub fn view_after(host: &PluginHost, input: &str) -> Layout {
    expanded(&step(host, input).expect("缺少活动快照"))
}

pub fn button<'a>(view: &'a Layout, label: &str) -> &'a Primitive {
    view.buttons()
        .find(
            |p| matches!(&p.paint, Paint::Button(b) if b.accessible_name.as_deref() == Some(label)),
        )
        .unwrap_or_else(|| panic!("缺少按钮 {label}"))
}

pub fn click(host: &PluginHost, view: &Layout, label: &str) {
    let button = button(view, label);
    assert!(host.route(StageEvent::Click {
        serial: 1,
        owner: Owner::Activity(activity_id()),
        node: button.id.clone(),
        path: button.path.clone(),
        toggle: None,
    }));
}
