//! 验证 island.apps 原生模块的参数校验、中英文验证码提取、前台检测、非法唤醒拦截、异步图标解析缓存与卸载线程回收。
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
fn dll_validates_inputs_extracts_codes_resolves_apps_and_joins_worker_on_unload() {
    let fixture = Fixture::new();
    if !appdata::isolated(&fixture.dir).unwrap() {
        return;
    }
    let module = fixture.dir.join("plugins/island");
    fs::create_dir(&module).unwrap();
    fs::copy(
        cdylib::build(&["apps"], false).join("island_apps.dll"),
        module.join("apps.dll"),
    )
    .unwrap();

    fixture.plugin(
        "appscheck",
        r#"
        local apps = require "island.apps"

        -- 参数类型与空串、NUL 注入校验
        assert(not pcall(apps.verification_code, 42))
        assert(not pcall(apps.is_foreground, ""))
        assert(not pcall(apps.is_foreground, "bad\0id"))
        assert(not pcall(apps.activate, ""))
        assert(not pcall(apps.resolve, "", function() end))
        assert(not pcall(apps.resolve, "MSEdge", "not_fn"))

        -- 拦截 URI / 路径越界 / UNC / 通配符注入，不触发外部程序或浏览器
        assert(apps.activate("https://example.invalid") == false)
        assert(apps.activate("../evil") == false)
        assert(apps.activate("-flag") == false)
        assert(apps.activate([[\\server\share\app.exe]]) == false)
        assert(apps.activate("Microsoft.*") == false)
        assert(apps.is_foreground("NonExistent.Island.TestApp", "不存在的测试应用") == false)

        -- 中英文验证码提取与错误码、邮编、时间量词噪声排除
        assert(apps.verification_code("【GitHub】您的登录验证码为 482910，5分钟内有效") == "482910")
        assert(apps.verification_code("G-731904 is your Google verification code.") == "731904")
        assert(apps.verification_code("客服电话 13800138000，单号 202612198899") == nil)
        assert(apps.verification_code("Build failed: exit code is 1001") == nil)
        assert(apps.verification_code("Your postal code is 100080") == nil)
        assert(apps.verification_code("Reply within 15min to verify your email") == nil)
        assert(apps.verification_code("Your code is 2026.04.18") == nil)

        -- 线性时间正则匹配与非法正则语法错误回传
        assert(apps.regex_match("(促销|限时特惠)", "【商城】限时特惠开启") == true)
        assert(apps.regex_match([[\b(P0|URGENT)\b]], "网关 urgent 告警", false) == true)
        assert(apps.regex_match([[\b(P0|URGENT)\b]], "网关 urgent 告警", true) == false)
        local bad_ok, bad_err = apps.regex_match("(未闭合", "文本")
        assert(bad_ok == nil and type(bad_err) == "string" and bad_err ~= "")
        assert(not pcall(apps.regex_match, 123, "abc"))

        -- 异步 STA 工作线程解析与二次同步内存缓存命中
        local notepad = [[{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe]]
        local missing = "NonExistent.Island.TestApp"
        local done = {}

        local function check_finish()
          if done.notepad and done.missing then
            -- 第二次解析应直接命中内存缓存（含 120s 负缓存），同步执行回调
            local sync_hits = 0
            assert(apps.resolve(notepad, function(info)
              assert(info.source == notepad)
              sync_hits = sync_hits + 1
            end))
            assert(apps.resolve(missing, function(info)
              assert(info.source == missing and info.icon == nil)
              sync_hits = sync_hits + 1
            end))
            assert(sync_hits == 2)

            -- 幂等关闭工作线程
            apps.close()
            apps.close()
            island.activity { id = "ready" }
          end
        end

        assert(apps.resolve(notepad, function(info)
          assert(info.source == notepad)
          if info.icon then
            -- PNG 文件头魔数校验
            assert(info.icon:sub(1, 8) == "\137PNG\r\n\26\n")
          end
          done.notepad = true
          check_finish()
        end))

        assert(apps.resolve(missing, function(info)
          assert(info.source == missing and info.name == nil and info.icon == nil)
          done.missing = true
          check_finish()
        end))
    "#,
    );

    let mut host = fixture.start();
    assert!(matches!(next(&host), HostCommand::Upsert(s) if s.id.id.as_ref() == "ready"));
    assert_eq!(host.unload("appscheck"), UnloadResult::Exited);
}
