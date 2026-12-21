//! 真实 VM 和 JSON / UTF-8 模块，合成选区、密钥、剪贴板与 HTTP 回执。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "只使用插件夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{ExpandedSize, HostCommand, TransientSnapshot},
    arbiter::Owner,
    layout::{self, Identity, Layout, Monospace, NodeId, Paint, Slot},
    prefs::{PluginIcon, SettingType},
    stage::StageEvent,
    view::ViewKind,
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate, UnloadResult};
use std::{fs, path::PathBuf, sync::LazyLock};
use support::{Fixture, next};

const GOOGLE: &str = r#"reply {"src":"en","sentences":[{"trans":"蓝色的"},{"trans":"风筝🚀"},{"src_translit":"kite"}]}"#;
const DEEPL: &str = r#"reply {"translations":[{"detected_source_language":"ZH","text":"A blue kite rises above the trees."}]}"#;

fn open(settings: &str) -> (Fixture, PluginHost) {
    const LIBS: [&str; 2] = ["json", "utf8"];
    static DLL: LazyLock<PathBuf> = LazyLock::new(|| cdylib::build(&LIBS, false));
    let f = Fixture::new();
    f.install_modules(&DLL, &LIBS);
    fs::write(
        f.dir.join("plugins/island/selection.lua"),
        include_bytes!("../../../plugins/translate/tests/translate.lua"),
    )
    .unwrap();
    fs::write(
        f.dir.join("plugins/translate.lua"),
        include_bytes!("../../../plugins/translate/init.lua"),
    )
    .unwrap();
    fs::write(
        f.dir.join("config.toml"),
        format!("[plugins.translate.settings]\n{settings}"),
    )
    .unwrap();
    let host = f.start();
    (f, host)
}

fn trace(f: &Fixture) -> String {
    fs::read_to_string(f.dir.join("plugins/events")).unwrap()
}

fn step(host: &PluginHost, input: &str) -> Vec<HostCommand> {
    assert!(host.send(
        "translate",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(input.as_bytes().to_vec()),
        }
    ));
    let mut out = Vec::new();
    loop {
        match next(host) {
            HostCommand::Upsert(s) if s.id.id.as_ref() == "receipt" => return out,
            HostCommand::Alert(_) => panic!("插件或模拟回调出错"),
            command => out.push(command),
        }
    }
}

fn select(host: &PluginHost) -> Box<TransientSnapshot> {
    let [command]: [_; 1] = step(host, "select A").try_into().unwrap();
    let HostCommand::Transient(s) = command else {
        panic!("未显示划词入口")
    };
    s
}

fn expand(host: &PluginHost) -> Box<TransientSnapshot> {
    let s = select(host);
    assert!(host.route(StageEvent::TransientExpanded(s.id.clone())));
    s
}

fn request(host: &PluginHost) -> Box<TransientSnapshot> {
    let s = expand(host);
    assert!(step(host, "read").is_empty());
    s
}

fn layout(s: &TransientSnapshot) -> Layout {
    layout::expanded(&s.views, s.views.expanded.size, 1920., &Monospace)
}

fn updated(command: HostCommand) -> Box<TransientSnapshot> {
    let HostCommand::UpdateTransient(s) = command else {
        panic!("未更新临时岛")
    };
    s
}

fn check(s: &TransientSnapshot, expected: &str) {
    let view = layout(s);
    let mut text = view.primitives.iter().filter_map(|p| match &p.paint {
        Paint::Text(t) => Some(&t.text.content),
        Paint::ScrollText(t) => Some(&t.content),
        _ => None,
    });
    assert!(text.clone().all(|s| !s.contains("private detail")));
    assert!(text.any(|s| s.contains(expected)), "未找到 {expected}");
}

fn reply(host: &PluginHost, input: &str) -> Box<TransientSnapshot> {
    let [command]: [_; 1] = step(host, input).try_into().unwrap();
    updated(command)
}

#[test]
fn google_reads_and_copies_only_on_explicit_actions() {
    let (f, mut host) = open("");
    let s = select(&host);
    let spec = &host.plugins()[0];
    assert_eq!(spec.icon, PluginIcon::parse("translate.store/icon.png"));
    let provider = spec.schema.get("provider").unwrap();
    let SettingType::Select { options, .. } = &provider.kind else {
        panic!("缺少翻译服务选择")
    };
    assert_eq!(options[0].label, "Google · 免密钥");
    assert_eq!(options[1].label, "微软翻译 · 免密钥");
    assert_eq!(options[2].label, "DeepL API");
    assert_eq!(options.len(), 3);
    assert!(provider.description.as_ref().unwrap().contains("非官方"));
    preview::check(&host, "translate", "default", "A blue kite rises.");
    let ViewKind::Text(mark) = &s.views.compact_leading.as_ref().unwrap().kind else {
        panic!("缺少文字入口")
    };
    assert_eq!(mark.content.as_ref(), "译");
    assert!(s.views.compact_trailing.is_none());
    assert!(!f.dir.join("plugins/events").exists());
    assert!(host.route(StageEvent::TransientExpanded(s.id.clone())));
    assert!(step(&host, "read").is_empty());
    check(&s, "正在翻译");
    let mut result = reply(&host, GOOGLE);
    assert_eq!(result.id, s.id);
    check(&result, "蓝色的风筝🚀");
    check(&result, "英语 → 简体中文");
    check(&result, "雪 +");

    for failure in ["busy", "clipboard"] {
        step(&host, &format!("fail {failure}"));
        result = click(&host, &result, "copy");
        check(&result, "复制失败");
        assert_eq!(body(&result), "蓝色的风筝🚀");
    }
    step(&host, "fail none");
    let source = click(&host, &result, "toggle");
    check(&click(&host, &source, "copy"), "已复制");
    step(&host, "copied 蓝色的风筝🚀");
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(trace(&f), "read\nrequest\ncopy\ncopy\ncopy\nstop\n");
}

#[test]
fn microsoft_translates_both_targets_without_accessing_secrets() {
    for (target, language, translated, pair) in [
        ("zh", "en", "蓝色的风筝🚀", "英语 → 简体中文"),
        ("en", "zh-Hans", "Blue kite", "简体中文 → 英语"),
    ] {
        let (f, mut host) = open(&format!(
            "provider='microsoft'\ntarget='{target}'\ndeepl_key='custom'"
        ));
        let pending = select(&host);
        preview::check(&host, "translate", "default", "微软翻译");
        assert!(!f.dir.join("plugins/events").exists());
        check(&pending, "微软翻译");
        assert!(host.route(StageEvent::TransientExpanded(pending.id)));
        assert!(step(&host, "read").is_empty());
        let response = format!(
            r#"reply [{{"detectedLanguage":{{"language":"{language}"}},"translations":[{{"text":"{translated}"}}]}}]"#
        );
        let result = reply(&host, &response);
        assert_eq!(body(&result), translated);
        check(&result, pair);
        assert_eq!(body(&click(&host, &result, "toggle")), "雪 +\n🚀&%?\"");
        assert_eq!(host.unload("translate"), UnloadResult::Exited);
        assert_eq!(trace(&f), "read\nrequest\nstop\n");
    }
}

#[test]
fn microsoft_rejects_malformed_translation() {
    let (f, mut host) = open("provider='microsoft'");
    request(&host);
    check(
        &reply(&host, r#"reply [{"translations":[false]}]"#),
        "译文无效",
    );
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(trace(&f), "read\nrequest\nstop\n");
}

fn live_translation(provider: &str) {
    let (f, mut host) = open(&format!("provider='{provider}'"));
    step(&host, "live");
    request(&host);
    let result = updated(
        host.recv_timeout(std::time::Duration::from_secs(12))
            .unwrap(),
    );
    assert!(
        result.views.expanded.bottom.is_some(),
        "{provider} 未返回译文：{}",
        trace(&f)
    );
    assert!(body(&result).contains("风筝"), "{provider} 译文不符");
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
}

#[test]
#[ignore = "向微软翻译发送固定英文例句"]
fn live_microsoft() {
    live_translation("microsoft");
}

#[test]
#[ignore = "向 Google 翻译发送固定英文例句"]
fn live_google() {
    live_translation("google");
}

#[test]
fn changing_copy_permission_cancels_the_old_read_and_requires_another_click() {
    let (f, mut host) = open("");
    let mut active = expand(&host);
    for enabled in [true, false] {
        // SAFETY: 只热更新合成选区夹具；没有系统剪贴板或真实按键。
        let result = unsafe {
            host.update_settings(
                "translate",
                toml::toml! { provider = "google"
                    target = "zh"
                    deepl_key = ""
                    copy_fallback = enabled
                },
                None,
            )
        };
        assert_eq!(result.unwrap(), SettingsUpdate::Applied);
        assert_eq!(next(&host), HostCommand::End(active.id));
        assert!(step(&host, "late_read").is_empty());
        active = select(&host);
        assert!(!trace(&f).contains("request"));
        assert!(host.route(StageEvent::TransientExpanded(active.id.clone())));
    }
    assert!(step(&host, "read").is_empty());
    check(&reply(&host, GOOGLE), "蓝色的风筝🚀");
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(
        trace(&f),
        "read\ncancel_read\nstop\ncompat\nread\ncancel_read\nstop\nread\nrequest\nstop\n"
    );
}

#[test]
fn deepl_uses_only_its_credential_slot_and_the_matching_endpoint() {
    for (key, target, slot) in [("free:fx", "en", ""), ("pro", "zh", "custom")] {
        let (f, mut host) = open(&format!(
            "provider='deepl'\ntarget='{target}'\ndeepl_key='{slot}'"
        ));
        assert!(step(&host, &format!("key {key}")).is_empty());
        request(&host);
        let translated = reply(&host, DEEPL);
        check(&translated, "A blue kite");
        assert_eq!(translated.views.expanded.size, ExpandedSize::M);
        assert_eq!(host.unload("translate"), UnloadResult::Exited);
        assert_eq!(trace(&f), "secret\nread\nrequest\nstop\n");
    }
    for mode in ["missing", "invalid", "error"] {
        let (f, mut host) = open("provider='deepl'");
        if mode != "missing" {
            step(&host, &format!("key {mode}"));
        }
        expand(&host);
        check(&updated(next(&host)), "配置密钥");
        assert_eq!(host.unload("translate"), UnloadResult::Exited);
        assert_eq!(trace(&f), "secret\nstop\n");
    }
}

#[test]
fn dismissal_selection_change_settings_and_unload_invalidate_late_callbacks() {
    let (f, mut host) = open("");
    let stale = expand(&host);
    reply(&host, "more");
    step(&host, "revoke");
    assert_eq!(step(&host, GOOGLE), [HostCommand::End(stale.id)]);
    assert_eq!(trace(&f), "read\nrequest\n");

    let first = request(&host);
    assert!(host.route(StageEvent::TransientEnded(first.id)));
    let second = request(&host);
    assert!(step(&host, &GOOGLE.replace("reply", "late")).is_empty());
    let switched = step(&host, "select B");
    let [HostCommand::End(old), HostCommand::Transient(third)] = &switched[..] else {
        panic!("换选区未撤回旧入口并发布新入口")
    };
    assert_eq!(*old, second.id);
    assert_ne!(third.id, second.id);
    assert!(host.route(StageEvent::TransientExpanded(third.id.clone())));
    assert!(step(&host, "key pro").is_empty());
    // SAFETY: 只热更新当前测试加载的插件与合成模块。
    let changed = unsafe {
        host.update_settings(
            "translate",
            toml::toml! { provider = "deepl"
                target = "en"
                deepl_key = ""
            },
            None,
        )
    };
    assert_eq!(changed.unwrap(), SettingsUpdate::Applied);
    assert_eq!(next(&host), HostCommand::End(third.id.clone()));
    assert!(step(&host, "late_read").is_empty());
    let reading = expand(&host);
    assert!(step(&host, "select A").is_empty());
    assert!(host.route(StageEvent::TransientEnded(reading.id)));
    assert!(step(&host, "late_read").is_empty());
    request(&host);
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(
        trace(&f),
        concat!(
            "read\nrequest\nread\nrequest\ncancel\nread\nrequest\ncancel\nread\ncancel_read\n",
            "secret\nread\ncancel_read\nsecret\nread\nrequest\nstop\ncancel\n"
        )
    );
}

#[test]
fn errors_do_not_retry_forward_or_disclose_raw_responses() {
    let (f, mut host) = open("");
    let failures = [
        ("status 302", "服务不可用"),
        ("error timeout", "请求超时"),
        ("error private detail", "连接失败"),
        ("reply private detail", "译文无效"),
        (r#"reply {"sentences":[{"trans":42}]}"#, "译文无效"),
        (
            r#"reply {"sentences":[{"trans":"part"},null,{"trans":"missing"}]}"#,
            "译文无效",
        ),
        ("large 1048576", "服务响应过大"),
    ];
    for (input, message) in failures {
        let s = request(&host);
        check(&reply(&host, input), message);
        assert!(host.route(StageEvent::TransientEnded(s.id)));
    }
    for failure in ["start", "throw", "read"] {
        step(&host, &format!("fail {failure}"));
        let s = expand(&host);
        if failure == "read" {
            check(&updated(next(&host)), "选区读取失败");
        } else {
            check(&reply(&host, "read"), "请求失败");
        }
        assert!(host.route(StageEvent::TransientEnded(s.id)));
    }
    step(&host, "fail none");
    request(&host);
    assert_eq!(body(&reply(&host, "large 65537")).len(), 65537);
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(trace(&f).matches("request").count(), failures.len() + 3);
    assert!(!trace(&f).contains("secret"));
}

fn press(host: &PluginHost, s: &TransientSnapshot, key: &str) {
    let view = layout(s);
    let button = view
        .buttons()
        .find(|p| p.id == NodeId::Stable(Identity::Key(key.into())))
        .unwrap();
    assert!(host.route(StageEvent::Click {
        serial: 1,
        owner: Owner::Activity(s.id.clone()),
        node: button.id.clone(),
        path: button.path.clone(),
        toggle: None,
    }));
}

fn click(host: &PluginHost, s: &TransientSnapshot, key: &str) -> Box<TransientSnapshot> {
    press(host, s, key);
    updated(next(host))
}

#[test]
fn retry_waits_for_the_same_selection_and_never_republishes_or_sends_after_revocation() {
    let (f, mut host) = open("");
    let s = request(&host);
    let error = reply(&host, "status 429");
    step(&host, "checking");
    press(&host, &error, "resume");
    assert!(step(&host, "checking").is_empty());
    assert_eq!(trace(&f), "read\nrequest\n");
    assert_eq!(reply(&host, "select A").id, s.id);
    assert!(step(&host, "select A").is_empty());
    assert_eq!(trace(&f), "read\nrequest\nrequest\n");
    let error = reply(&host, "error timeout");
    step(&host, "checking");
    press(&host, &error, "resume");
    assert_eq!(step(&host, "select"), [HostCommand::End(s.id)]);
    let closed = expand(&host);
    step(&host, "checking");
    assert!(step(&host, "read").is_empty());
    assert!(host.route(StageEvent::TransientEnded(closed.id)));
    assert!(step(&host, "verified").is_empty());
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(trace(&f), "read\nrequest\nrequest\nread\nstop\n");
}

fn body(s: &TransientSnapshot) -> &str {
    let ViewKind::ScrollText { content, .. } = &s.views.expanded.bottom.as_ref().unwrap().kind
    else {
        panic!("正文不可滚动")
    };
    content
}

#[test]
fn trailing_toggle_switches_documents_without_interrupting_the_next_request() {
    let (f, mut host) = open("target='en'");
    let pending = expand(&host);
    check(&pending, "英语");
    assert_eq!(layout(&pending).buttons().count(), 0);
    step(&host, "sample 蓝色");
    reply(&host, "more");
    let first = reply(
        &host,
        r#"reply {"src":"zh","sentences":[{"trans":"Blue"}]}"#,
    );
    step(&host, "sample 风筝");
    assert!(step(&host, "read").is_empty());
    let source = click(&host, &first, "toggle");
    assert_eq!(body(&source), "蓝色");
    let full = reply(
        &host,
        r#"reply {"src":"zh","sentences":[{"trans":" kite"}]}"#,
    );
    assert_eq!(body(&full), "蓝色风筝");
    let translated = click(&host, &full, "toggle");
    assert_eq!(body(&translated), "Blue kite");
    for (s, label, name) in [(&full, "译", "显示译文"), (&translated, "原", "显示原文")] {
        let view = layout(s);
        let buttons: Vec<_> = view.buttons().collect();
        assert_eq!(buttons.len(), 2);
        assert!(buttons.iter().all(|p| p.path.slot == Slot::Trailing));
        assert!(
            matches!(&buttons[0].paint, Paint::Button(b) if b.accessible_name.as_deref() == Some(name))
        );
        assert!(view.primitives.iter().any(|p| p.path.slot == Slot::Trailing
            && matches!(&p.paint, Paint::Text(t) if t.text.content.as_ref() == label)));
        let left = |slot| {
            view.primitives
                .iter()
                .find(|p| p.path.slot == slot)
                .unwrap()
                .rect
                .x
        };
        assert_eq!(left(Slot::Leading), left(Slot::Bottom));
    }
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(trace(&f), "read\nrequest\nread\nrequest\nstop\n");
}

#[test]
fn deepl_retries_the_failed_read_or_request_without_resending_finished_blocks() {
    let (f, mut host) = open("provider='deepl'\ntarget='en'");
    step(&host, "key free:fx");
    expand(&host);
    step(&host, "sample \n \r\n");
    reply(&host, "more");
    let original = "e\u{301} ✨\u{2028}第一段。\r\n\r\n";
    step(&host, &format!("sample {original}"));
    assert!(step(&host, "more").is_empty());
    assert!(step(&host, "select A").is_empty());
    for (status, message) in [
        ("status 403", "检查偏好中的密钥"),
        ("status 456", "翻译额度"),
    ] {
        let error = reply(&host, status);
        check(&error, message);
        click(&host, &error, "resume");
    }
    let first = reply(&host, DEEPL);
    let failed = reply(&host, "read unavailable");
    check(&failed, "选区读取失败");
    assert_eq!(body(&failed), body(&first));
    click(&host, &failed, "resume");
    step(&host, "sample 第二段。");
    assert!(step(&host, "read").is_empty());
    let last = reply(
        &host,
        r#"reply {"translations":[{"text":"It flies.\n\n📖"}]}"#,
    );
    assert_eq!(
        body(&last),
        "\n \r\nA blue kite rises above the trees.\r\n\r\nIt flies.\n\n📖"
    );
    let source = click(&host, &last, "toggle");
    assert_eq!(body(&source), format!("\n \r\n{original}第二段。"));
    assert_eq!(trace(&f).matches("request").count(), 4);
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
}

#[test]
fn rate_limit_retains_partial_result_and_manual_resume_completes_over_one_mebibyte() {
    let (f, mut host) = open("");
    expand(&host);
    let part = "长".repeat(4093) + "🪁\n";
    assert_eq!(part.encode_utf16().count(), 4096);
    let start = part.replace('长', "首");
    step(&host, &format!("sample {start}"));
    let translated = "译".repeat(4093) + "🚀";
    let response = format!(r#"reply {{"src":"en","sentences":[{{"trans":"{translated}"}}]}}"#);
    check(&reply(&host, "more"), "第 1 段");
    let first = reply(&host, &response.replace('译', "初"));
    check(&first, "已译 1 段");
    assert!(
        layout(&first)
            .primitives
            .iter()
            .any(|p| p.id == NodeId::Stable(Identity::Key("copy".into()))
                && matches!(&p.paint, Paint::Button(state) if state.disabled))
    );
    step(&host, &format!("sample {part}"));
    assert!(step(&host, "more").is_empty());
    let failed = reply(&host, "status 429");
    check(&failed, "请求受限");
    check(&failed, "第 2 段");
    assert_eq!(body(&failed), body(&first));
    assert_eq!(trace(&f), "read\nrequest\nread\nrequest\n");

    click(&host, &failed, "resume");
    let mut last = reply(&host, &response);
    for n in 2..86 {
        assert!(step(&host, if n == 85 { "read" } else { "more" }).is_empty());
        last = reply(&host, &response);
    }
    let line = translated + "\n";
    let expected = line.replace('译', "初") + &line.repeat(85);
    assert!(expected.len() > 1024 * 1024);
    assert_eq!(last.views.expanded.size, ExpandedSize::Xl);
    assert_eq!(body(&last), expected);
    let narrow = layout::expanded(&last.views, ExpandedSize::Xl, 384., &Monospace);
    assert!(narrow.primitives.iter().any(|p| {
        matches!(&p.paint, Paint::ScrollText(run)
            if run.content.as_ref() == expected && run.lines.last() == Some(&expected.len())
                && run.max_scroll(p.rect.height) > 0.)
    }));
    let source = click(&host, &last, "toggle");
    assert_eq!(body(&source), start + &part.repeat(85));
    let copy = click(&host, &source, "copy");
    check(&copy, "已复制");
    step(&host, &format!("copied {expected}"));
    let translation = click(&host, &copy, "toggle");
    assert_eq!(body(&translation), expected);
    assert_eq!(trace(&f).matches("request").count(), 87);
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
}
