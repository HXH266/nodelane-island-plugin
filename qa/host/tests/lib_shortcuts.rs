//! 验证 island.shortcuts 原生模块的参数校验、路径类型判断、异步 Shell 图标提取与卸载线程回收。
#[path = "common/appdata.rs"]
mod appdata;
#[path = "common/cdylib.rs"]
mod cdylib;
#[allow(dead_code, reason = "仅使用插件夹具与有界命令接收")]
#[path = "runtime/support.rs"]
mod support;

use island_core::activity::HostCommand;
use island_script::UnloadResult;
use std::fs;
use support::{Fixture, next};

#[test]
fn dll_validates_inputs_extracts_shell_icons_and_joins_worker_on_unload() {
    let fixture = Fixture::new();
    if !appdata::isolated(&fixture.dir).unwrap() {
        return;
    }
    let module = fixture.dir.join("plugins/island");
    fs::create_dir(&module).unwrap();
    fs::copy(
        cdylib::build(&["shortcuts"], false).join("island_shortcuts.dll"),
        module.join("shortcuts.dll"),
    )
    .unwrap();

    let target = fixture.dir.to_string_lossy();
    let script = r#"
        local target = [[__TARGET__]]
        local shortcuts = require "island.shortcuts"

        -- 参数类型、空串与 NUL 校验
        assert(not pcall(shortcuts.open, ""))
        assert(not pcall(shortcuts.open, 42))
        assert(not pcall(shortcuts.open, "bad\0target"))
        assert(not pcall(shortcuts.path_kind, ""))
        assert(not pcall(shortcuts.path_kind, "bad\0path"))
        assert(not pcall(shortcuts.icon, "", function() end))
        assert(not pcall(shortcuts.icon, target, "not_fn"))

        -- 文件系统类型判断与缺失目标不触发系统弹窗
        assert(shortcuts.path_kind(target) == "folder")
        local missing = target .. "\\missing-9f8e7d.bin"
        assert(shortcuts.path_kind(missing) == "missing")
        local opened, err = shortcuts.open(missing)
        assert(opened == nil and err == "failed")

        -- 异步 STA 工作线程提取文件夹图标，返回标准 PNG 字节
        local done = {}
        local function finish()
          if done.icon and done.missing then
            shortcuts.close()
            shortcuts.close()
            island.activity { id = "icons-done" }
          end
        end

        assert(shortcuts.icon(target, function(info)
          assert(info.path == target and info.kind == "folder")
          assert(info.error == nil)
          assert(info.icon and info.icon:sub(1, 8) == "\137PNG\r\n\26\n")
          done.icon = true
          finish()
        end))

        assert(shortcuts.icon(missing, function(info)
          assert(info.path == missing and info.kind == "missing")
          assert(info.icon == nil and info.error == "missing")
          done.missing = true
          finish()
        end))
    "#
    .replace("__TARGET__", &target);
    fixture.plugin("shortcutscheck", &script);

    let mut host = fixture.start();
    assert!(
        matches!(next(&host), HostCommand::Upsert(s) if s.id.id.as_ref() == "icons-done"),
        "expected icon callbacks to complete"
    );
    assert_eq!(host.unload("shortcutscheck"), UnloadResult::Exited);
}
