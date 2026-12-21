//! 真实插件线程与模块。登录、网络及账号切换只回放隔离样例。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/inbox.rs"]
mod inbox;
#[path = "common/prefs.rs"]
mod prefs;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "使用通用夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use inbox::{AVATAR, activity as inbox_activity, click, compact, expanded, press, step};
use island_core::{
    activity::{AlertEndReason, AlertSnapshot, ExpandedSize, HostCommand},
    arbiter::Owner,
    layout::{self, Identity, Layout, Monospace, NodeId, Paint, Slot},
    prefs::{ActionId, PrefsInput, PrefsNode, PrefsPage, SelectValue, SettingValue},
    stage::StageEvent,
    view::{Color, Key, ViewKind},
};
use island_script::{PluginEvent, PluginHost, PluginRouter, PrefsSession, UnloadResult, discover};
use prefs::page as prefs_page;
use std::{fs, path::PathBuf, sync::LazyLock};
use support::Fixture;

const SIGNED: &str = "account = { slot = 'demo' }";
const PROFILE: &str = r#"profile {"uid":"1","name":"微光","level":2,"coin":398}"#;
const NO_MESSAGES: &str = "at=false\nreply=false\nmessage=false\nsystem=false";
const UNSIGNED: &str = r#"attendance {"signed":false}"#;
const COUNTS: &str = r#"counts {"at":1,"reply":1,"message":1}"#;
const QUIET: &str = r#"counts {"at":0,"reply":0,"message":0}"#;
const EMPTY: &str = r#"{"items":[]}"#;
const AT: &str = r#"at {"items":[{"id":"22","uid":"2","actor":"星夜","kind":"at","title":"冬夜星图","unread":true,"post":"500","floor":"13","comment_id":"123"}]}"#;
const REPLY: &str = r#"reply {"items":[{"id":"33","uid":"2","actor":"星夜","kind":"reply","title":"冬夜星图","unread":true,"post":"500","floor":"13","comment_id":"123"}]}"#;
const MESSAGE: &str = r#"message {"items":[{"id":"99","actor":"来信","uid":"2","receiver":"1","title":"一起看星星吗？","unread":true,"kind":"message"}]}"#;
const POSTS: &str = r#"posts <rss xmlns:dc="urn:test"><channel><item>
    <link>https://www.nodeseek.com/post-101-1</link><dc:creator>小云</dc:creator>
    <category><![CDATA[trade]]></category><title>VPS [云] 小机</title>
</item></channel></rss>"#;
const GRAY: u8 = 128;

fn install(native: bool) -> Fixture {
    const LIBS: [&str; 2] = ["json", "nodeseek"];
    static DLL: LazyLock<PathBuf> = LazyLock::new(|| cdylib::build(&LIBS, false));
    let f = Fixture::new();
    f.install_modules(&DLL, if native { &LIBS } else { &["json"] });
    if !native {
        // 会话由夹具回放，RSS、原帖和头像通过同一入口加载真实解析器。
        fs::copy(
            DLL.join("island_nodeseek.dll"),
            f.dir.join("plugins/island_nodeseek.dll"),
        )
        .unwrap();
    }
    fs::write(
        f.dir.join("plugins/nodeseek.lua"),
        include_bytes!("../../../plugins/nodeseek/init.lua"),
    )
    .unwrap();
    f
}

fn files(settings: &str) -> Fixture {
    let f = install(false);
    let mock = [
        AVATAR,
        include_str!("../../../plugins/nodeseek/tests/nodeseek.lua"),
    ]
    .concat();
    fs::write(f.dir.join("plugins/island/nodeseek.lua"), mock).unwrap();
    fs::write(
        f.dir.join("config.toml"),
        format!("[plugins.nodeseek.settings]\n{settings}"),
    )
    .unwrap();
    f
}

fn inbox(commands: &[HostCommand]) -> Layout {
    expanded(&inbox_activity(commands).views)
}

fn has(v: &Layout, text: &str) -> bool {
    v.primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.contains(text)))
}

fn faces(v: &Layout) -> Vec<u8> {
    v.primitives
        .iter()
        .filter_map(|p| match &p.paint {
            Paint::Image(image, _) => {
                if image.bgra[0] == GRAY {
                    assert_eq!(&*image.bgra, &[GRAY, GRAY, GRAY, 255]);
                    assert_eq!(p.rect.width, p.rect.height);
                    assert_eq!(p.radius, p.rect.width / 2.);
                }
                Some(image.bgra[0])
            }
            _ => None,
        })
        .collect()
}

fn alert<'a>(cmds: &'a [HostCommand], kind: &str) -> &'a AlertSnapshot {
    let alert = cmds
        .iter()
        .find_map(|cmd| match cmd {
            HostCommand::Alert(a) if &*a.channel == kind => Some(a.as_ref()),
            _ => None,
        })
        .expect("缺少提醒");
    assert!(alert.clickable);
    alert
}

fn check_sender(cmds: &[HostCommand], kind: &str, name: &str, expected: &[u8]) {
    let v = &alert(cmds, kind).views;
    let (peek, banner) = (compact(v, None), expanded(v));
    for view in [&peek, &banner] {
        assert!(has(view, name) && !has(view, "NodeSeek"));
        assert_eq!(faces(view), expected, "{kind}: {name}");
    }
    assert!(peek.buttons().next().is_none());
    let close = banner.buttons().next().unwrap();
    assert_eq!(close.path.slot, Slot::Trailing);
    assert!(
        matches!(&close.paint, Paint::Button(b) if b.accessible_name.as_deref() == Some("忽略这条消息"))
    );
}

fn channels(commands: &[HostCommand]) -> Vec<&str> {
    commands
        .iter()
        .filter_map(|cmd| match cmd {
            HostCommand::Alert(s) => Some(s.channel.as_ref()),
            _ => None,
        })
        .collect()
}

fn configure(host: &mut PluginHost, names: &[&str], enabled: bool) {
    let mut settings = host.plugins()[0].settings.clone();
    for &name in names {
        settings.insert(name.into(), enabled.into());
    }
    // SAFETY: 只修改当前临时目录内可信测试插件的渠道设置。
    unsafe { host.update_settings("nodeseek", settings, None) }.unwrap();
}

fn messages(host: &PluginHost, start: &str, body: &str) -> Vec<HostCommand> {
    step(host, start);
    step(host, AT);
    step(host, REPLY);
    step(host, body)
}

fn empty_round(host: &PluginHost) -> Vec<HostCommand> {
    step(host, PROFILE);
    step(host, &format!("at {EMPTY}"));
    step(host, &format!("reply {EMPTY}"));
    step(host, &format!("message {EMPTY}"))
}

fn window_closed(host: &PluginHost) {
    assert!(host.send(
        "nodeseek",
        PluginEvent::Custom {
            name: "island.nodeseek.closed".into(),
            payload: None
        }
    ));
}

#[test]
fn background_checks_use_counts_then_only_unread_lists() {
    let f = files(SIGNED);
    let mut host = f.start();
    assert!(!inbox_activity(&empty_round(&host)).active);
    step(&host, "timer 60000");
    step(&host, "absent profile");
    step(&host, QUIET);
    for kind in ["at", "reply", "message"] {
        step(&host, &format!("absent {kind}"));
    }
    for id in ["99", "100"] {
        step(&host, "timer 60000");
        step(&host, r#"counts {"at":0,"reply":0,"message":1}"#);
        step(&host, "absent at");
        step(&host, "absent reply");
        let cmds = step(&host, &MESSAGE.replace("99", id));
        assert_eq!(channels(&cmds), ["message"]);
        assert!(inbox_activity(&cmds).active);
    }
    step(&host, "timer 60000");
    assert!(has(
        &inbox(&step(&host, "counts blocked")),
        "请完成网站验证"
    ));
    step(&host, "idle");
    step(&host, "webviews 0");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn old_unread_has_no_alert_and_new_comments_are_combined() {
    let f = files(SIGNED);
    let mut host = f.start();
    step(&host, PROFILE);
    assert!(step(&host, "face1 png").is_empty());
    step(&host, &format!("at {EMPTY}"));
    step(&host, &format!("reply {EMPTY}"));
    let cmds = step(&host, MESSAGE);
    assert!(channels(&cmds).is_empty());
    assert!(has(&inbox(&cmds), "1 条未读"));
    let activity = inbox_activity(&cmds);
    assert!(activity.active);
    let ViewKind::Pager { open_from, .. } = &activity.views.expanded.bottom.as_ref().unwrap().kind
    else {
        panic!("没有最近消息")
    };
    let pill = compact(&activity.views, None);
    let [photo, dot] = pill.primitives.as_slice() else {
        panic!("收起时只应有头像和红点")
    };
    assert!(
        matches!(dot.paint, Paint::Progress(p) if p.color == Some(Color::SEMANTIC_DESTRUCTIVE))
    );
    assert_eq!(dot.rect.right(), photo.rect.right());
    assert_eq!(dot.rect.y, photo.rect.y);
    let badge = Key::from("counter");
    assert_eq!(dot.id, NodeId::Stable(Identity::Key(badge.clone())));
    assert_eq!(open_from.get(&badge), Some(&Key::from("recent")));
    assert!(!compact(&activity.views, Some(&inbox(&cmds))).has_elements());
    // 本人红色 PNG 在首批消息到齐前已加载，三个视图都应使用它。
    let minimal = layout::minimal(&activity.views, None, &Monospace);
    assert_eq!(faces(&pill), [0]);
    assert_eq!(faces(&minimal), [0]);
    assert_eq!(faces(&inbox(&cmds)), [0, GRAY]);
    step(&host, "face2 403");
    let mut overview = inbox(&cmds);
    for kind in ["at", "posts"] {
        click(&host, &overview, kind);
        let empty = step(&host, "absent posts");
        let card = &inbox_activity(&empty).views.expanded;
        assert_eq!(card.size, ExpandedSize::S);
        assert!(card.bottom.is_none());
        let view = inbox(&empty);
        assert!(has(&view, "暂无未读消息"));
        click(&host, &view, "back");
        overview = inbox(&step(&host, "absent posts"));
    }
    step(&host, "absent face2");
    step(&host, "timer 60000");
    let cmds = messages(&host, COUNTS, MESSAGE);
    assert_eq!(channels(&cmds), ["at"]);
    assert!(has(&inbox(&cmds), "2 条未读"));
    click(&host, &inbox(&cmds), "at");
    let rows = inbox(&step(&host, "absent posts"));
    assert!(has(&rows, "冬夜星图") && has(&rows, "1 条未读"));
    step(&host, "fail-open");
    click(&host, &rows, "comment:123");
    let failed = inbox(&step(&host, "opened"));
    assert!(has(&failed, "无法打开默认浏览器") && has(&failed, "•  星夜"));
    click(&host, &failed, "comment:123");
    let cmds = step(&host, "opened post:500:13");
    let read = inbox(&cmds);
    assert!(has(&read, "暂无未读消息") && !has(&read, "•  星夜"));
    assert!(inbox_activity(&cmds).active, "私信仍未读");
    click(&host, &read, "comment:123");
    assert!(step(&host, "opened post:500:13").is_empty());
    window_closed(&host);
    step(&host, "absent profile");
    step(&host, "webviews 0");
    step(&host, "timer 60000");
    let repeat = messages(&host, COUNTS, MESSAGE);
    assert!(repeat.is_empty(), "重复回执不能恢复已读消息");
    click(&host, &read, "back");
    let overview = inbox(&step(&host, "absent posts"));
    assert!(has(&overview, "1 条未读"));
    click(&host, &overview, "read");
    assert!(!inbox_activity(&step(&host, "absent posts")).active);
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn dismiss_ignores_only_the_displayed_message_without_opening_the_browser() {
    let f = files(SIGNED);
    let mut host = f.start();
    let initial = compact(&inbox_activity(&empty_round(&host)).views, None);
    assert_eq!(initial.primitives.len(), 1);
    assert_eq!(faces(&initial), [GRAY]);
    assert!(initial.size.width <= 46.);
    step(&host, "timer 60000");
    let body = r#"message {"items":[
        {"id":"2","actor":"小林","uid":"2","receiver":"1","title":"新消息","unread":true,"kind":"message"},
        {"id":"1","actor":"小云","uid":"3","receiver":"1","title":"另一条","unread":true,"kind":"message"}
    ]}"#;
    let poll = || {
        step(&host, r#"counts {"at":0,"reply":0,"message":2}"#);
        step(&host, body)
    };
    let batch = poll();
    assert_eq!(
        compact(&inbox_activity(&batch).views, None).size,
        initial.size
    );
    let a = alert(&batch, "message");
    let banner = expanded(&a.views);
    assert!(has(&banner, "小林") && has(&banner, "共 2 条"));
    press(&host, Owner::Alert(a.id.clone()), &banner, "dismiss");
    let dismissed = step(&host, "opened");
    assert!(dismissed.contains(&HostCommand::Dismiss(a.id.clone())));
    let list = inbox(&dismissed);
    assert!(has(&list, "1 条未读") && has(&list, "•  小云") && !has(&list, "•  小林"));
    assert!(channels(&step(&host, "face2 pixel")).is_empty());
    step(&host, "timer 60000");
    assert!(poll().is_empty());
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn avatars_follow_each_sender_despite_rejection_and_out_of_order_replies() {
    let f = files(SIGNED);
    let mut host = f.start();
    empty_round(&host);
    step(&host, "timer 60000");
    step(&host, COUNTS);
    step(&host, AT);
    step(
        &host,
        r#"reply {"items":[{"id":"1","kind":"reply","actor":"回信","uid":"3","title":"话题","post":"12","unread":true}]}"#,
    );
    let cmds = step(&host, &MESSAGE.replace(r#""uid":"2""#, r#""uid":"4""#));
    assert!(step(&host, "face2 403").is_empty());
    assert!(step(&host, "face3 <html>verification</html>").is_empty());
    check_sender(&step(&host, "face4 pixel"), "message", "来信", &[4]);
    assert_eq!(
        faces(&inbox(&step(&host, "face1 pixel"))),
        [1, 4, GRAY, GRAY]
    );
    step(&host, "timer 60000");
    step(&host, QUIET);
    step(&host, "absent face2");
    click(&host, &inbox(&cmds), "refresh");
    empty_round(&host);
    step(&host, "absent face1");
    step(&host, "absent face4");
    check_sender(&step(&host, "face3 pixel"), "reply", "回信", &[3]);
    let at = step(&host, "face2 pixel");
    check_sender(&at, "at", "星夜", &[2]);
    assert_eq!(faces(&inbox(&at)), [1, 4, 3, 2]);
    click(&host, &inbox(&at), "at");
    assert_eq!(faces(&inbox(&step(&host, "absent face2"))), [2]);
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn avatar_checks_mime_and_size_before_decoding_and_recovers_on_refresh() {
    let f = files(SIGNED);
    let mut host = f.start();
    let mut view = inbox(&messages(&host, PROFILE, MESSAGE));
    for arg in ["mime", "missing", "large", "broken"] {
        assert!(step(&host, &format!("face1 {arg}")).is_empty());
        click(&host, &view, "refresh");
        view = inbox(&empty_round(&host));
        assert_eq!(faces(&view), [GRAY, GRAY, GRAY]);
    }
    assert_eq!(faces(&inbox(&step(&host, "face1 svg"))), [0xab, GRAY, GRAY]);
    let list = inbox(&step(&host, "face2 pixel"));
    click(&host, &list, "system");
    click(&host, &inbox(&step(&host, "absent face2")), "back");
    assert_eq!(faces(&inbox(&step(&host, "absent face2"))), [0xab, 2, 2]);
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn corrected_comment_uid_updates_only_its_live_alert_from_cache() {
    for invalid in ["", r#""uid":"1","#] {
        let f = files(SIGNED);
        let mut host = f.start();
        empty_round(&host);
        step(&host, "face1 pixel");
        step(&host, "timer 60000");
        step(&host, COUNTS);
        step(&host, &AT.replace(r#""uid":"2","#, invalid));
        step(&host, &format!("reply {EMPTY}"));
        check_sender(&step(&host, MESSAGE), "at", "星夜", &[GRAY]);
        // 私信已缓存同一个 UID，回复补齐评论者时只更新原提及。
        assert_eq!(channels(&step(&host, "face2 pixel")), ["message"]);
        step(&host, "timer 60000");
        step(&host, COUNTS);
        step(&host, &format!("at {EMPTY}"));
        step(&host, REPLY);
        let corrected = step(&host, MESSAGE);
        assert_eq!(channels(&corrected), ["at"]);
        check_sender(&corrected, "at", "星夜", &[2]);
        assert_eq!(faces(&inbox(&corrected)), [1, 2, 2]);
        step(&host, "absent face2");
        assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
    }
}

#[test]
fn keyword_posts_are_newer_than_baseline_and_use_literal_titles() {
    let f = files(&format!(
        "{SIGNED}\npost_rules = [{{id='one', scope='all', keywords=['vps [云]']}}]"
    ));
    let mut host = f.start();
    empty_round(&host);
    assert!(channels(&step(&host, POSTS)).is_empty());
    step(&host, "absent post101");
    for (id, title, expected) in [
        ("102", "vps 云", false),
        ("103", "VPS [云] 笔记", true),
        ("103", "VPS [云] 新标题", false),
        ("100", "VPS [云] 旧帖", false),
    ] {
        step(&host, "timer 60000");
        step(&host, QUIET);
        let cmds = step(
            &host,
            &POSTS.replace("101", id).replace("VPS [云] 小机", title),
        );
        assert_eq!(
            channels(&cmds),
            if expected { vec!["posts"] } else { vec![] }
        );
        if expected {
            assert!(step(&host, "post103 403").is_empty());
        }
        step(&host, &format!("absent post{id}"));
    }
    // 订阅与登录会话独立，RSS 失败不能暂停私信。
    step(&host, "timer 60000");
    step(&host, QUIET);
    assert!(has(&inbox(&step(&host, "posts 403")), "新帖订阅暂不可用"));
    step(&host, "timer 60000");
    assert_eq!(
        channels(&messages(&host, COUNTS, MESSAGE)),
        ["at", "message"]
    );
    step(&host, "absent posts");
    step(&host, "webviews 0");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn rss_rules_keep_keywords_with_their_boards_and_reset_on_a_board_change() {
    let f = files(&format!(
        "{SIGNED}\n{NO_MESSAGES}\npost_rules = [
            {{id='a', scope='selected', categories=['trade','tech'], keywords=[' VPS ', '主机']}},
            {{id='b', scope='selected', categories=['photo-share'], keywords=['相册']}},
            {{id='c', scope='all', keywords=['抽奖']}}
        ]"
    ));
    let mut host = f.start();
    step(&host, PROFILE);
    assert!(!inbox_activity(&step(&host, POSTS)).active);
    step(&host, "face1 pixel");
    for (id, board, title, expected) in [
        ("102", "daily", "VPS", false),
        ("103", "trade", "相册", false),
        ("104", "tech", "vPs 方案", true),
        ("105", "trade", "主机", true),
        ("106", "photo-share", "相册", true),
        ("107", "dev", "抽奖", true),
        ("108", "trade", "VPS 主机抽奖", true),
        ("109", "promotion", "抽奖", false),
        ("110", "", "抽奖", false),
    ] {
        step(&host, "timer 60000");
        let xml = POSTS
            .replace("101", id)
            .replace("trade", board)
            .replace("VPS [云] 小机", title);
        let cmds = step(&host, &xml);
        if expected {
            assert_eq!(channels(&cmds), ["posts"]);
            let a = alert(&cmds, "posts");
            let v = expanded(&a.views);
            assert!(has(&v, title) && !has(&v, "共 2 条"));
            step(&host, &format!("post{id} 403"));
        } else {
            assert!(channels(&cmds).is_empty());
            step(&host, &format!("absent post{id}"));
        }
    }
    let mut settings = host.plugins()[0].settings.clone();
    settings["post_rules"][0]["categories"] = vec!["daily"].into();
    // SAFETY: 只替换本测试临时插件的板块，保留同一组关键词。
    unsafe { host.update_settings("nodeseek", settings.clone(), None) }.unwrap();
    let daily = POSTS.replace("trade", "daily");
    let baseline = step(&host, &daily.replace("101", "111"));
    assert!(channels(&baseline).is_empty() && !inbox_activity(&baseline).active);
    step(&host, "timer 60000");
    assert_eq!(
        channels(&step(&host, &daily.replace("101", "112"))),
        ["posts"]
    );
    settings["post_rules"] = toml::Value::Array(vec![]);
    // SAFETY: 仅清除夹具的规则，检查订阅和未读一同停止。
    unsafe { host.update_settings("nodeseek", settings, None) }.unwrap();
    assert!(!inbox_activity(&step(&host, "absent posts")).active);
    step(&host, "absent post112");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn keyword_posts_reuse_sender_avatars_and_only_the_opened_post_is_read() {
    let f = files(&format!(
        "{SIGNED}\n{NO_MESSAGES}\npost_rules = [{{id='one', scope='all', keywords=['vps']}}]"
    ));
    let mut host = f.start();
    step(&host, PROFILE);
    step(&host, POSTS);
    step(&host, "face1 pixel");
    step(&host, "timer 60000");
    let posts = step(
        &host,
        r#"posts <rss xmlns:dc="urn:test"><channel>
        <item><link>https://www.nodeseek.com/post-103-1</link><dc:creator>小云</dc:creator>
            <title>VPS 甲</title><category>trade</category><pubDate>Fri, 15 Jan 2027 07:55:00 GMT</pubDate></item>
        <item><link>https://www.nodeseek.com/post-102-1</link><dc:creator>小云</dc:creator>
            <title>VPS 乙</title><category>tech</category></item>
        </channel></rss>"#,
    );
    check_sender(&posts, "posts", "小云", &[GRAY]);
    // 两个原帖的 temp-script 都指向小云（UID 7），先返回的旧帖拿到头像。
    step(
        &host,
        "post102 eyJwYWdlVHlwZSI6InBvc3QiLCJwb3N0RGF0YSI6eyJwb3N0SWQiOjEwMiwib3AiOnsidWlkIjo3LCJuYW1lIjoi5bCP5LqRIn19fQ==",
    );
    assert!(channels(&step(&host, "face7 pixel")).is_empty());
    let filled = step(
        &host,
        "post103 eyJwYWdlVHlwZSI6InBvc3QiLCJwb3N0RGF0YSI6eyJwb3N0SWQiOjEwMywib3AiOnsidWlkIjo3LCJuYW1lIjoi5bCP5LqRIn19fQ==",
    );
    step(&host, "absent face7");
    check_sender(&filled, "posts", "小云", &[7]);
    assert_eq!(faces(&inbox(&filled)), [1, 7, 7]);
    let a = alert(&filled, "posts");
    let expanded = expanded(&a.views);
    assert!(has(&expanded, "共 2 条") && has(&expanded, "5 分钟前"));
    assert!(has(&compact(&a.views, None), "5 分钟前"));
    assert!(host.route(StageEvent::AlertEnded(
        a.id.clone(),
        a.revision,
        AlertEndReason::Activated(1)
    )));
    let list = inbox(&step(&host, "opened post:103"));
    assert!(has(&list, "1 条未读"));
    click(&host, &list, "posts");
    let category = inbox(&step(&host, "absent face7"));
    click(&host, &category, "posts:102");
    assert!(!inbox_activity(&step(&host, "opened post:102")).active);
    step(&host, "timer 60000");
    step(&host, &POSTS.replace("101", "104"));
    // 楼主为本人时也复用已加载的头像，不拿本人的头像替代其他作者。
    let own = step(
        &host,
        "post104 eyJwYWdlVHlwZSI6InBvc3QiLCJwb3N0RGF0YSI6eyJwb3N0SWQiOjEwNCwib3AiOnsidWlkIjoxLCJuYW1lIjoi5bCP5LqRIn19fQ==",
    );
    check_sender(&own, "posts", "小云", &[1]);
    assert_eq!(faces(&inbox(&own)), [1, 7, 7]);
    step(&host, "absent face1");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn private_messages_respect_recipient_and_recover_after_failure() {
    let f = files(SIGNED);
    let mut host = f.start();
    empty_round(&host);
    step(&host, "timer 60000");
    let bad = step(&host, "counts network");
    assert!(has(&inbox(&bad), "同步失败"));
    step(&host, "timer 120000");
    let cmds = messages(
        &host,
        COUNTS,
        r#"message {"items":[
        {"id":"1","actor":"小林","uid":"2","receiver":"3","title":"他人","unread":true,"kind":"message"},
        {"id":"2","actor":"自己","uid":"1","receiver":"1","title":"自己","unread":true,"kind":"message"},
        {"id":"3","actor":"已读","uid":"2","receiver":"1","title":"已读","unread":false,"kind":"message"},
        {"id":"4","actor":"丢失","uid":"2","title":"未知","unread":true,"kind":"message"},
        {"id":"5","actor":"小鸟","uid":"3","receiver":"1","title":"记得带伞","unread":true,"kind":"message","created_at":1799992800},
        {"id":"6","actor":"系统通知","uid":"4","receiver":"1","title":"社区活动","unread":true,"kind":"system"}
    ]}"#,
    );
    assert_eq!(channels(&cmds), ["at", "message", "system"]);
    let message = alert(&cmds, "message");
    let v = expanded(&message.views);
    assert!(has(&v, "小鸟") && has(&v, "记得带伞") && has(&v, "2 小时前"));
    assert!(has(&inbox(&cmds), "3 条未读"));
    assert_eq!(v.buttons().count(), 1);
    let system = alert(&cmds, "system");
    assert!(host.route(StageEvent::AlertEnded(
        system.id.clone(),
        system.revision,
        AlertEndReason::Timeout
    )));
    assert!(step(&host, "opened").is_empty());
    assert!(host.route(StageEvent::AlertEnded(
        message.id.clone(),
        message.revision,
        AlertEndReason::Activated(1)
    )));
    assert!(has(&inbox(&step(&host, "opened message:3")), "2 条未读"));
    step(&host, "webviews 0");
    click(&host, &inbox(&cmds), "refresh");
    let swap = step(&host, r#"profile {"uid":"4","name":"晚霞"}"#);
    assert!(swap.iter().any(|c| matches!(c, HostCommand::End(_))));
    step(&host, AT);
    step(&host, REPLY);
    let fresh = step(&host, MESSAGE);
    assert!(channels(&fresh).is_empty());
    assert!(has(&inbox(&fresh), "晚霞") && has(&inbox(&fresh), "1 条未读"));
    assert!(step(&host, "!face1 pixel").is_empty());
    assert!(step(&host, "!face2 pixel").is_empty());
    assert_eq!(faces(&inbox(&step(&host, "face4 pixel"))), [4, GRAY]);
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn switching_channels_cancels_partial_batches_and_resets_only_their_baseline() {
    let f = files(SIGNED);
    let mut host = f.start();
    empty_round(&host);
    step(&host, "timer 60000");
    step(&host, COUNTS);
    step(&host, AT);
    step(&host, "pending reply");
    configure(&mut host, &["message"], false);
    step(&host, &format!("!{REPLY}"));
    let batch = messages(&host, COUNTS, MESSAGE);
    assert_eq!(channels(&batch), ["at"]);
    assert!(has(&inbox(&batch), "1 条未读"));
    configure(&mut host, &["message"], true);
    let first = messages(&host, COUNTS, MESSAGE);
    assert!(channels(&first).is_empty());
    assert!(has(&inbox(&first), "2 条未读"));
    configure(&mut host, &["message", "system", "at", "reply"], false);
    step(&host, "absent counts");
    step(&host, "timer 28800000");
    step(&host, "absent at");
    step(&host, "absent reply");
    step(&host, "absent message");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

fn account(session: &PrefsSession, text: &str, i: usize) -> ActionId {
    section_action(session, 0, text, i)
}

fn section_action(session: &PrefsSession, section: usize, text: &str, i: usize) -> ActionId {
    loop {
        let page = prefs_page(session);
        let PrefsNode::Section {
            actions,
            description,
            ..
        } = page.tabs[0].children[section].content()
        else {
            panic!("缺少设置区")
        };
        if description.as_ref().is_some_and(|d| d.contains(text)) {
            return actions[i].on_click.clone();
        }
    }
}

#[test]
fn automatic_sign_in_defaults_to_random_and_rolls_over_at_beijing_midnight() {
    let f = files(&format!("{SIGNED}\n{NO_MESSAGES}"));
    let mut host = f.start();
    step(&host, "daily");
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, "absent sign_fixed");
    step(&host, r#"sign_random {"signed":true,"gain":7,"coin":405}"#);
    let card = inbox(&step(
        &host,
        r#"profile {"uid":"1","name":"微光","level":3,"coin":405}"#,
    ));
    for text in ["微光", "Lv.3", "鸡腿 405", "今日签到 +7"] {
        assert!(has(&card, text), "{text}");
    }
    click(&host, &card, "refresh");
    step(&host, PROFILE);
    step(&host, "absent attendance");
    step(&host, "absent sign_random");
    // 合成时钟从北京时间 16:00 开始，消息全关也要在零点重新查当天流水。
    step(&host, "advance 28800");
    step(&host, "timer 28800000");
    step(&host, PROFILE);
    let card = inbox(&step(&host, r#"attendance {"signed":true,"gain":0}"#));
    assert!(has(&card, "今日签到 +0") && !has(&card, "今日签到 +7"));
    step(&host, "absent sign_random");
    step(&host, "webviews 0");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn manual_fixed_sign_in_reads_the_real_gain_after_an_uncertain_reply() {
    let f = files(&format!(
        "{SIGNED}\n{NO_MESSAGES}\nauto_sign=false\nsign_mode='fixed'"
    ));
    let mut host = f.start();
    step(&host, "daily");
    step(&host, PROFILE);
    let card = inbox(&step(&host, UNSIGNED));
    assert!(has(&card, "今日未签到"));
    step(&host, "absent sign_fixed");
    step(&host, "absent sign_random");
    let page = host.router().open_preferences("nodeseek").unwrap().unwrap();
    let sign = section_action(&page, 1, "今日未签到", 0);
    assert!(page.action(sign, None));
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, "sign_fixed network");
    step(&host, r#"attendance {"signed":true,"gain":5}"#);
    let card = inbox(&step(
        &host,
        r#"profile {"uid":"1","name":"微光","level":2,"coin":403}"#,
    ));
    assert!(has(&card, "鸡腿 403") && has(&card, "今日签到 +5"));
    account(&page, "鸡腿 403", 0);
    step(&host, "absent sign_fixed");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn sign_in_failure_does_not_stop_messages_or_replay_the_write() {
    let f = files(&format!("{SIGNED}\nsign_mode='fixed'"));
    let mut host = f.start();
    step(&host, "daily");
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, "attempts 20833:1:");
    step(&host, "sign_fixed timeout");
    step(&host, "attendance network");
    step(&host, AT);
    step(&host, REPLY);
    let card = inbox(&step(&host, MESSAGE));
    assert!(has(&card, "签到未确认") && has(&card, "2 条未读"));
    step(&host, "advance 900");
    step(&host, "timer 60000");
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, "absent sign_fixed");
    step(&host, "pending at");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn sign_in_never_follows_a_change_of_account_in_the_same_refresh() {
    let f = files(&format!("{SIGNED}\n{NO_MESSAGES}"));
    let mut host = f.start();
    step(&host, "daily");
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, r#"sign_random {"signed":true,"gain":7,"coin":405}"#);
    step(
        &host,
        r#"profile {"uid":"2","name":"云海","level":1,"coin":33}"#,
    );
    let card = inbox(&step(&host, UNSIGNED));
    assert!(has(&card, "云海") && has(&card, "今日未签到") && !has(&card, "微光"));
    step(&host, "absent sign_random");
    // 手动操作也只授权给点击时显示的账号。
    let page = host.router().open_preferences("nodeseek").unwrap().unwrap();
    let sign = section_action(&page, 1, "今日未签到", 0);
    assert!(page.action(sign, None));
    step(
        &host,
        r#"profile {"uid":"3","name":"星河","level":2,"coin":76}"#,
    );
    let card = inbox(&step(&host, UNSIGNED));
    assert!(has(&card, "星河") && has(&card, "鸡腿 76"));
    step(&host, "attempts 20833:1:");
    step(&host, "absent sign_random");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn uncertain_writes_survive_reload_and_allow_explicit_retry_and_next_day() {
    let f = files(&format!("{SIGNED}\n{NO_MESSAGES}"));
    let mut host = f.start();
    step(&host, "daily");
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, "sign_random timeout");
    step(&host, UNSIGNED);
    step(&host, "attempts 20833:1:");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);

    let mut host = f.start();
    // 新 VM 仅恢复上次凭据槽中的值，模拟网站尚未记账。
    step(&host, "daily 20833:1:");
    step(&host, PROFILE);
    let card = inbox(&step(&host, UNSIGNED));
    assert!(has(&card, "签到未确认"));
    step(&host, "absent sign_random");
    let page = host.router().open_preferences("nodeseek").unwrap().unwrap();
    let sign = section_action(&page, 1, "签到未确认", 0);
    assert!(page.action(sign, None));
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, r#"sign_random {"signed":true,"gain":7}"#);
    step(&host, PROFILE);
    step(&host, "advance 28800");
    step(&host, "timer 28800000");
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, "pending sign_random");
    step(&host, "attempts 20834:1:");
    let logout = account(&page, "已登录", 1);
    assert!(page.action(logout, None));
    step(&host, "logout {}");
    step(&host, "attempts");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn profile_retry_keeps_confirmed_gain_without_another_write() {
    let f = files(&format!("{SIGNED}\n{NO_MESSAGES}"));
    let mut host = f.start();
    step(&host, "daily");
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, "sign_random network");
    step(&host, r#"attendance {"signed":true,"gain":7}"#);
    let card = inbox(&step(&host, "profile timeout"));
    assert!(has(&card, "今日签到 +7") && !has(&card, "鸡腿 398"));
    step(&host, "advance 60");
    step(&host, "timer 60000");
    let card = inbox(&step(
        &host,
        r#"profile {"uid":"1","name":"微光","level":3,"coin":405}"#,
    ));
    assert!(has(&card, "鸡腿 405") && has(&card, "Lv.3") && has(&card, "今日签到 +7"));
    step(&host, "absent sign_random");
    step(&host, "absent attendance");
    step(&host, "timer 28740000");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn unreadable_ledger_or_failed_attempt_storage_prevents_sign_in() {
    let f = files(&format!("account = {{slot = 'fail'}}\n{NO_MESSAGES}"));
    let mut host = f.start();
    step(&host, "daily");
    step(&host, PROFILE);
    let card = inbox(&step(&host, "attendance invalid"));
    assert!(has(&card, "签到未确认"));
    step(&host, "absent sign_random");
    step(&host, "advance 900");
    step(&host, "timer 900000");
    step(&host, PROFILE);
    let card = inbox(&step(&host, UNSIGNED));
    assert!(has(&card, "签到未确认"));
    step(&host, "absent sign_random");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn changing_settings_discards_a_late_sign_in_and_preserves_the_server_limit() {
    let f = files(SIGNED);
    let mut host = f.start();
    step(&host, "daily");
    step(&host, PROFILE);
    step(&host, UNSIGNED);
    step(&host, "pending sign_random");
    configure(&mut host, &["auto_sign"], false);
    step(
        &host,
        r#"!sign_random {"signed":true,"gain":99,"coin":999}"#,
    );
    step(&host, PROFILE);
    let card = inbox(&step(&host, "attendance limited 1200000"));
    assert!(has(&card, "请求受限") && !has(&card, "+99"));
    step(&host, "waiting yes");
    step(&host, "absent sign_random");
    step(&host, "absent at");
    step(&host, "timer 1200000");
    step(&host, PROFILE);
    step(&host, r#"attendance {"signed":true,"gain":6}"#);
    step(&host, "absent sign_random");
    step(&host, "webviews 0");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

fn editable(f: &Fixture) -> PluginHost {
    let spec = discover(&f.dir).unwrap().plugins.remove(0);
    let defaults = spec.settings.clone();
    let mut router = PluginRouter::default();
    router.set_draft_writer(move |draft| {
        let mut settings = defaults.clone();
        settings.extend(draft.settings.clone());
        if draft.settings.contains_key("post_rules") {
            assert!(draft.secrets.is_empty());
            return Ok(settings);
        }
        assert_eq!(draft.secrets.len(), 1);
        assert!(!draft.settings.to_string().contains("v2:"));
        if let Some(value) = draft.secrets.values().next().unwrap() {
            assert_eq!(value.len(), 39);
            assert!(value.starts_with(b"v2:"));
        }
        Ok(settings)
    });
    let mut host = PluginHost::with_router(router).unwrap();
    // SAFETY: 仅加载本地临时目录中的已知夹具。
    unsafe { host.load(spec, None) }.unwrap();
    host
}

#[test]
fn post_editor_offers_all_or_nine_fixed_boards_without_a_login() {
    let f = files("");
    let mut host = editable(&f);
    let s = host.router().open_preferences("nodeseek").unwrap().unwrap();
    let page = prefs_page(&s);
    let PrefsNode::Section { actions, .. } = page.tabs[1].children[1].content() else {
        panic!("缺少监控规则")
    };
    assert!(s.action(actions[0].on_click.clone(), None));
    let change = |p: &PrefsPage, i: usize, value| {
        let PrefsNode::Input { on_change, .. } = p.subview.as_ref().unwrap().children[i].content()
        else {
            panic!("缺少规则字段")
        };
        assert!(s.action(on_change.clone(), Some(value)));
        prefs_page(&s)
    };
    let tags = |values: &[&str]| {
        SettingValue::Array(
            values
                .iter()
                .map(|v| SettingValue::String((*v).into()))
                .collect(),
        )
    };
    let edit = change(&prefs_page(&s), 0, tags(&["云", "VPS"]));
    let fields = &edit.subview.as_ref().unwrap().children;
    assert_eq!(fields.len(), 2);
    assert!(matches!(fields[1].content(), PrefsNode::Input {
        field: PrefsInput::Select { value: SelectValue::String(scope), .. }, ..
    } if scope == "all"));
    let edit = change(&edit, 1, SettingValue::String("selected".into()));
    let draft = edit.subview.as_ref().unwrap();
    let PrefsNode::Input {
        field: PrefsInput::MultiSelect { options, .. },
        ..
    } = draft.children[2].content()
    else {
        panic!("缺少板块多选")
    };
    assert_eq!(
        options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
        [
            "日常", "技术", "情报", "测评", "交易", "拼车", "Dev", "贴图", "曝光"
        ]
    );
    // 指定板块后不能把空选区保存为全站监控。
    assert!(s.action(draft.footer_actions[0].on_click.clone(), None));
    let edit = change(&prefs_page(&s), 2, tags(&["trade", "photo-share"]));
    assert!(
        s.action(
            edit.subview.as_ref().unwrap().footer_actions[0]
                .on_click
                .clone(),
            None
        )
    );
    let saved = prefs_page(&s);
    let PrefsNode::Section { children, .. } = saved.tabs[1].children[1].content() else {
        panic!()
    };
    let PrefsNode::Collection { items, .. } = children[0].content() else {
        panic!()
    };
    assert_eq!(items[0].title, "云、VPS");
    assert_eq!(items[0].subtitle.as_deref(), Some("交易、贴图"));
    step(&host, "idle");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn login_completion_starts_sync_without_waiting_for_the_timer() {
    let f = files("");
    let mut host = editable(&f);
    let page = host.router().open_preferences("nodeseek").unwrap().unwrap();
    assert!(page.action(account(&page, "自动同步", 0), None));
    account(&page, "自动关闭窗口", 1);
    step(&host, "authorization unavailable");
    window_closed(&host);
    step(&host, "absent profile");
    assert!(page.action(account(&page, "无法完成授权", 0), None));
    account(&page, "自动关闭窗口", 1);
    step(&host, "authorization accepted");
    window_closed(&host);
    account(&page, "登录成功，正在同步", 1);
    step(&host, "pending profile");
    step(&host, "absent timer");
    empty_round(&host);
    account(&page, "已登录", 1);
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn previews_use_no_credentials_and_logout_ignores_late_callbacks() {
    let f = files("");
    let mut host = editable(&f);
    step(&host, "idle");
    for (c, t) in [
        ("inbox", "未读"),
        ("at", "@我的"),
        ("reply", "回复"),
        ("message", "私信"),
        ("system", "系统"),
        ("posts", "新帖"),
    ] {
        preview::check(&host, "nodeseek", c, t);
    }
    step(&host, "idle");
    let s = host.router().open_preferences("nodeseek").unwrap().unwrap();
    assert!(s.action(account(&s, "Edge WebView2", 0), None));
    account(&s, "完成登录", 1);
    step(&host, "opened login");
    step(&host, "timer 60000");
    step(&host, "absent profile");
    step(&host, "authorization accepted");
    // 登录结束事件丢失时定时复核，仍须有原生模块的成功回执。
    step(&host, "timer 60000");
    empty_round(&host);
    step(&host, "authorized");
    let clear = account(&s, "已登录", 1);
    step(&host, "timer 60000");
    assert!(s.action(clear, None));
    account(&s, "正在清除", 0);
    let late = step(&host, &format!("!{COUNTS}"));
    assert!(matches!(late.as_slice(), [HostCommand::End(_)]));
    assert!(step(&host, "!face1 pixel").is_empty());
    step(&host, "logout network");
    window_closed(&host);
    step(&host, "idle");
    assert!(s.action(account(&s, "请重试", 0), None));
    account(&s, "正在清除", 0);
    drop(s);
    assert!(channels(&step(&host, "logout {}")).is_empty());
    step(&host, "idle");
    step(&host, "webviews 1");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn access_errors_discard_partial_results_and_stop_until_user_action() {
    for (error, status) in [
        ("expired", "请重新登录"),
        ("blocked", "请完成网站验证"),
        ("unauthorized", "请登录并同步"),
    ] {
        let f = files(SIGNED);
        let mut host = f.start();
        empty_round(&host);
        step(&host, "timer 60000");
        step(&host, COUNTS);
        step(&host, AT);
        let commands = step(&host, &format!("reply {error}"));
        assert!(channels(&commands).is_empty());
        // 同 ID 的结束和暂停快照允许合并，最终只能显示暂停原因，不能残留账号内容。
        let paused = inbox(&commands);
        assert!(has(&paused, status) && !has(&paused, "微光") && !has(&paused, "冬夜星图"));
        assert!(!has(&paused, "NodeSeek"));
        assert!(!has(
            &compact(&inbox_activity(&commands).views, None),
            "NodeSeek"
        ));
        configure(&mut host, &["at"], false);
        window_closed(&host);
        step(&host, "idle");
        step(&host, "webviews 0");
        if error == "blocked" {
            let page = host.router().open_preferences("nodeseek").unwrap().unwrap();
            assert!(page.action(account(&page, "网站要求验证", 0), None));
            step(&host, "opened verify");
            step(&host, "authorization cancelled");
            window_closed(&host);
            step(&host, "idle");
            step(&host, "webviews 1");
        }
        assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
    }
}

#[test]
fn avatar_retry_after_delays_only_pictures_and_recovers_on_normal_sync() {
    for response in ["face1 429", "face1 503"] {
        let f = files(SIGNED);
        let mut host = f.start();
        empty_round(&host);
        step(&host, "timer 60000");
        assert!(step(&host, response).is_empty());
        let cmds = messages(&host, COUNTS, MESSAGE);
        assert_eq!(channels(&cmds), ["at", "message"]);
        step(&host, "absent face2");
        step(&host, "advance 1199");
        click(&host, &inbox(&cmds), "refresh");
        empty_round(&host);
        step(&host, "absent face1");
        step(&host, "advance 1");
        step(&host, "timer 60000");
        step(&host, QUIET);
        step(&host, "face1 503 plain");
        check_sender(&step(&host, "face2 pixel"), "message", "来信", &[2]);
        step(&host, "timer 60000");
        step(&host, QUIET);
        assert_eq!(faces(&inbox(&step(&host, "face1 pixel"))), [1, 2, 2]);
        assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
    }
}

#[test]
fn retry_after_stops_the_batch_and_outlasts_settings_and_stale_clicks() {
    let f = files(SIGNED);
    let mut host = f.start();
    let old = inbox(&empty_round(&host));
    click(&host, &old, "refresh");
    step(&host, PROFILE);
    let commands = step(&host, "at limited 1200000");
    assert!(has(&inbox(&commands), "请求受限"));
    step(&host, "waiting yes");
    step(&host, "!timer 1200000");
    step(&host, "absent reply");
    step(&host, "absent face1");
    click(&host, &old, "refresh");
    configure(&mut host, &["at"], false);
    window_closed(&host);
    step(&host, "absent profile");
    step(&host, "absent face1");
    step(&host, "timer 1200000");
    step(&host, "waiting no");
    step(&host, COUNTS);
    step(&host, REPLY);
    assert_eq!(channels(&step(&host, MESSAGE)), ["reply", "message"]);
    step(&host, "webviews 0");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn stored_retry_after_survives_restart_without_locking_on_clock_rollback() {
    for slot in ["limited", "rollback", "invalid"] {
        let f = files(&format!("account = {{slot = '{slot}'}}"));
        let mut host = f.start();
        if slot == "limited" {
            step(&host, "absent profile");
            step(&host, "timer 1201000");
        }
        step(&host, "waiting no");
        empty_round(&host);
        step(&host, "webviews 0");
        assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
    }
}

#[test]
fn failed_logout_always_allows_retry_and_warns_if_markers_cannot_be_saved() {
    for (settings, storage_failure) in [
        ("account = {slot = 'retry'}", false),
        ("account = {slot = 'demo', clear = true}", false),
        ("account = {slot = 'fail'}", true),
    ] {
        let f = files(settings);
        let mut host = f.start();
        let s = host.router().open_preferences("nodeseek").unwrap().unwrap();
        let warning = if storage_failure {
            empty_round(&host);
            assert!(s.action(account(&s, "已登录", 1), None));
            step(&host, "logout network");
            "可能恢复原会话"
        } else {
            "登录资料需清除"
        };
        step(&host, "idle");
        assert!(s.action(account(&s, warning, 0), None));
        step(&host, "logout {}");
        step(&host, "idle");
        drop(s);
        assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
    }
}

#[test]
fn disabling_messages_hides_a_private_preview_even_for_a_system_nickname() {
    let f = files(&format!("{SIGNED}\nmessage = false"));
    let mut host = f.start();
    empty_round(&host);
    step(&host, "timer 60000");
    step(&host, COUNTS);
    step(&host, &format!("at {EMPTY}"));
    step(&host, &format!("reply {EMPTY}"));
    let cmds = step(
        &host,
        r#"message {"items":[
        {"id":"700","actor":"系统通知","uid":"4","receiver":"1","title":"不会显示的私信","unread":true,"kind":"system"},
        {"id":"701","actor":"伙伴","uid":"2","receiver":"1","title":"不会显示的私信","unread":true,"kind":"message"}
    ]}"#,
    );
    assert_eq!(channels(&cmds), ["system"]);
    let HostCommand::Alert(a) = &cmds[0] else {
        panic!()
    };
    let layout = expanded(&a.views);
    assert!(has(&layout, "打开网页查看系统消息"));
    assert!(!has(&layout, "不会显示的私信"));
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn native_modules_load_and_reload_without_a_login_or_connection() {
    let f = install(true);
    let mut host = f.start();
    let wait_until_ready = |host: &PluginHost| {
        // 首次加载 DLL 不计入宿主的 300 ms 预览预算。
        let page = host.router().open_preferences("nodeseek").unwrap().unwrap();
        account(&page, "Edge WebView2", 0);
    };
    wait_until_ready(&host);
    preview::check(&host, "nodeseek", "inbox", "未读");
    let spec = discover(&f.dir).unwrap().plugins.remove(0);
    // SAFETY: 仅重载当前测试自行构建的可信 DLL 和未配置账号的实际插件。
    assert_eq!(
        unsafe { host.reload(spec, None) }.unwrap(),
        UnloadResult::Exited
    );
    wait_until_ready(&host);
    preview::check(&host, "nodeseek", "message", "私信");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}
