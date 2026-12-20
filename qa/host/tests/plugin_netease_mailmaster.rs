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

use inbox::{button, click, expanded};
use island_core::{activity::HostCommand, layout::Layout};
use island_script::{PluginHost, UnloadResult};
use std::{fs, path::Path};
use support::{Fixture, next};

const ID: &str = "netease-mailmaster";

fn inbox(host: &PluginHost) -> Layout {
    loop {
        match next(host) {
            HostCommand::Upsert(s) if s.id.plugin.as_ref() == ID => {
                // 首次读取之前可能先收到未激活的启动快照。
                if s.active {
                    return expanded(&s.views);
                }
            }
            other => panic!("收件箱发布失败：{other:?}"),
        }
    }
}

#[test]
fn preview_page_select_and_recheck_before_marking() -> Result<(), Box<dyn std::error::Error>> {
    let files = Fixture::shadow();
    let src = Path::new("../../plugins").join(ID);
    let dir = files.dir.join("plugins").join(ID);
    let assets = dir.join(format!("{ID}.store"));
    fs::create_dir_all(&assets)?;
    fs::copy(src.join("assets/icon.png"), assets.join("icon.png"))?;
    for file in fs::read_dir(&src)? {
        let file = file?;
        if file.path().extension().is_some_and(|ext| ext == "lua") {
            fs::copy(file.path(), dir.join(file.file_name()))?;
        }
    }
    let init = dir.join("init.lua");
    let mut entry = fs::read_to_string(&init)?;
    let fixture = fs::read_to_string(src.join("tests/host.lua"))?;
    entry.insert_str(entry.find("]]").unwrap() + 2, &format!("\n{fixture}\n"));
    fs::write(init, entry)?;

    let mut host = files.start();
    let first = inbox(&host);
    assert!(host.plugins()[0].decode_icon(32.)?.is_some());
    for (channel, text) in [
        ("inbox", "周五的设计评审"),
        ("arrival", "周五的设计评审"),
        ("seen", "已标为已读"),
        ("error", "未能打开邮箱大师"),
    ] {
        preview::check(&host, ID, channel, text);
    }
    let session = host.router().open_preferences(ID)?.unwrap();
    assert!(format!("{:?}", prefs::page(&session)).contains("fixture@163.com"));
    drop(session);
    click(&host, &first, "next:1");
    click(&host, &inbox(&host), "read:1:4");
    let detail = inbox(&host);
    button(&detail, "reply:1:4");
    click(&host, &detail, "list");
    click(&host, &inbox(&host), "seen:1:4");
    assert!(
        matches!(next(&host), HostCommand::Alert(a) if &*a.channel == "error" && &*a.id.plugin == ID)
    );
    assert_eq!(host.unload(ID), UnloadResult::Exited);
    Ok(())
}
