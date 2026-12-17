//! 真实宿主、表单和 JSON DLL；按交易所当地时间回放行情，无需等开盘。
#[path = "common/activity.rs"]
mod activity;
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/forms.rs"]
mod forms;
#[path = "common/prefs.rs"]
mod prefs;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "复用插件目录与有界等待")]
#[path = "runtime/support.rs"]
mod support;

use activity::{button, click, expanded, present, step, view_after};
use forms::{change, collection, notice, press, rows};
use island_core::{
    activity::{ActivityId, AlertEndReason, AlertSnapshot, HostCommand, Presentation},
    arbiter::Owner,
    layout::{self, CompactKind, Layout, Monospace, Paint, Slot},
    prefs::SettingValue,
    stage::StageEvent,
    view::ViewKind,
};
use island_script::{PluginEvent, PluginHost, UnloadResult};
use prefs::page;
use std::fs;
use support::{Fixture, next};

const WATCH: &str = r#"
[plugins.stocks.settings]
watchlist = [
    {id = "bank", code = "000001", upper = "10.20", lower = "9.80", swing = "2"},
    {id = "etf", code = "510300"},
    {id = "index", code = "sh000001"},
    {id = "bj", code = "920001"},
    {id = "off", code = "600519", enabled = false},
]
"#;

const HTTP: &str = r#"
local now, pending, late, urls, delay = 1797472800, {}, {}, {}
os.time = function() return now end
local function register(key, fn)
    assert(not pending[key], key)
    pending[key] = fn
    return function() late[key], pending[key] = fn, nil end
end
island.after = function(ms, fn)
    assert(ms > 0)
    delay = ms / 1000
    return { cancel = register("tick", fn) }
end
local function take(key)
    local fn = assert(pending[key], key)
    pending[key] = nil
    return fn
end
-- 保留报价接口中间的空字段，避免用压缩过的数组掩盖下标错误。
local function quote(name, code, last, base, stamp, unit)
    local pct = ("%.2f"):format((last/base - 1)*100)
    local tail = unit == "HKD" and ',"10.100"'..(',""'):rep(39)..',"HKD"' or unit == "USD" and ',"USD"' or ''
    return ('["1","%s","%s","%s","%s","%s","100",%s"%s","0","%s","12.00","3.00"%s]')
        :format(name,code,last,base,base,('\"\",'):rep(23),stamp,pct,tail)
end
local function quotes(arg)
    local last, etf, stamp = arg:match("^(%S+) (%S+)%s*(.*)$")
    if last == "us" then
        return '{"r_usBRK.B":'..quote("伯克希尔B","BRK.B.N",etf,10,stamp,"USD")..'}'
    elseif last == "hk" then
        return '{"r_hk00700":'..quote("腾讯控股","00700",etf,10,stamp,"HKD")..'}'
    elseif arg == "mixed" then
        return '{"sz000001":'..quote("平安银行","000001","10.10",10,"20261217100000")
            ..',"r_hk00700":'..quote("腾讯控股","00700","10.150",10,"2026/12/17 10:00:00","HKD")
            ..',"r_usBRK.B":'..quote("伯克希尔B","BRK.B.N","10.23",10,"2026-12-16 16:04:26","USD")..'}'
    end
    if stamp == "" then stamp = os.date("!%Y%m%d%H%M%S",now+28800) end
    local bank = last == "-" and "null" or quote("平安银行","000001",last,10,stamp)
    local fund = quote("沪深300ETF","510300",etf,4,stamp)
    return '{"sz000001":'..bank..',"sh510300":'..fund..'}'
end
island.on("step", function(input)
    local cmd, arg = input:match("^(%S+)%s*(.*)$")
    if cmd == "tick" then now = tonumber(arg) or now + delay; take("tick")()
    elseif cmd == "delay" then assert(delay == tonumber(arg))
    elseif cmd == "expect" then assert(urls[#urls] == arg, urls[#urls])
    elseif cmd == "idle" then assert(not next(pending))
    elseif cmd == "lunch" then assert(not pending.quotes and not pending.minutes)
    elseif cmd == "fail" then take("quotes")(nil, "timeout")
    elseif cmd == "minutes" then take(cmd)({status = 200, body = arg})
    elseif cmd == "late" then assert(late.minutes)({status = 200, body = arg})
    elseif cmd == "quotes" or cmd == "alert" then
        take("quotes")({status = 200, body = quotes(arg)})
        if cmd == "alert" then return end
    else error(cmd) end
    island.activity { id = "receipt" }
end)
return { request_async = function(opts, done)
    local query = opts.url:match("^https://qt%.gtimg%.cn/utf8/q=([%w,_.]+)&fmt=json$")
    local api, code = opts.url:match("^https://web%.ifzq%.gtimg%.cn/appstock/app/(%a+)/query%?code=([%w.]+)$")
    if code then assert(api == (code:match("^us") and "UsMinute" or "minute")) end
    assert((query or code) and not opts.body and opts.timeout_ms <= 10000)
    urls[#urls + 1] = query or code
    return register(query and "quotes" or "minutes", done)
end }
"#;

fn activity_id() -> ActivityId {
    ActivityId::new("stocks", "quotes")
}

fn fixture(settings: &str) -> Fixture {
    let f = Fixture::new();
    fs::write(f.dir.join("config.toml"), settings).unwrap();
    f.install_with_http("stocks", Some(HTTP));
    f.install_modules(&cdylib::build(&["json"], false), &["json"]);
    f
}

fn has(v: &Layout, text: &str) -> bool {
    v.primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.contains(text)))
}

fn triggered(host: &PluginHost, prices: &str) -> AlertSnapshot {
    step(host, "tick");
    assert!(host.send(
        "stocks",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(format!("alert {prices}").into_bytes()),
        }
    ));
    assert!(matches!(next(host), HostCommand::Upsert(s) if s.active));
    let HostCommand::Alert(a) = next(host) else {
        panic!("缺少预警")
    };
    assert_eq!(a.channel.as_ref(), "threshold");
    assert!(a.clickable);
    *a
}

fn banner(a: &AlertSnapshot) -> Layout {
    layout::expanded(&a.views, a.views.expanded.size, 1280., &Monospace)
}

#[test]
fn vertical_preserves_hundredths_across_the_ten_percent_boundary() {
    let f = fixture("[plugins.stocks.settings]\nwatchlist=[{id='bank',code='000001'}]");
    let mut host = f.start();
    for (price, expected) in [
        ("9.995", &["0.05", "%"][..]),
        ("10.126", &["1.26", "%"]),
        ("10.999", &["9.99", "%"]),
        ("11.002", &["10", ".02", "%"]),
    ] {
        let q = step(&host, &format!("quotes {price} 4.000")).unwrap();
        let ViewKind::VStack(column) = &q.views.compact_vertical.as_ref().unwrap().kind else {
            panic!("缺少竖排报价")
        };
        let lines: Vec<_> = column
            .children
            .iter()
            .filter_map(|v| match &v.kind {
                ViewKind::Text(t) => Some(t.content.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(lines, expected);
        step(&host, "tick");
    }
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn quotes_selection_minute_cancellation_and_unload() {
    let f = fixture(WATCH);
    let mut host = f.start();
    let initial = step(&host, "expect sz000001,sh510300,sh000001,bj920001").unwrap();
    assert!(!initial.active);
    preview::check(&host, "stocks", "quotes", "上证指数");
    preview::check(&host, "stocks", "threshold", "涨幅达 1%");
    let q = step(&host, "quotes 10.10 4.030").unwrap();
    assert!(q.active);
    step(&host, "delay 15");
    let compact = layout::compact(&q.views, 1280., CompactKind::Single, None, &Monospace);
    assert!(has(&compact, "平安银行") && has(&compact, "+1.00%"));
    step(&host, "expect sz000001,sh510300,sh000001,bj920001");
    present(&host, Some(Presentation::Expanded));
    let v = view_after(&host, "expect sz000001");
    click(&host, &v, "关注沪深300ETF");
    let fund = view_after(&host, "expect sh510300");
    assert!(has(&fund, "4.030") && has(&fund, "SH510300"));
    assert!(step(&host, "late {}").is_none());
    let v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"sh510300":{"data":{"date":"20261217","data":["0930 4.01 100","0931 4.03 120"]}}}}"#,
    );
    assert!(
        v.primitives
            .iter()
            .any(|p| p.path.slot == Slot::Bottom && matches!(p.paint, Paint::Canvas(_)))
    );
    click(&host, &v, "下一组自选");
    let missing = view_after(&host, "expect sh510300");
    assert!(has(&missing, "BJ920001") && has(&missing, "暂无报价"));
    click(&host, &missing, "上一组自选");
    view_after(&host, "expect sz000001");
    present(&host, None);
    assert!(step(&host, "late {}").is_none());
    present(&host, Some(Presentation::Expanded));
    let v = view_after(&host, "expect sz000001");
    click(&host, &v, "刷新行情");
    step(&host, "expect sz000001,sh510300,sh000001,bj920001");
    // 设置清空同时撤回两种请求和计时器。再次启用，在请求中直接卸载。
    activity::change(&mut host, "watchlist=[]".parse().unwrap());
    assert!(has(&view_after(&host, "idle"), "还没有自选股"));
    activity::change(
        &mut host,
        "watchlist=[{id='a',code='600519'}]".parse().unwrap(),
    );
    step(&host, "expect sh600519");
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn empty_minutes_survive_switching_away_and_back() {
    let f = fixture(WATCH);
    let mut host = f.start();
    step(&host, "quotes 10.10 4.030");
    present(&host, Some(Presentation::Expanded));
    assert!(has(&view_after(&host, "expect sz000001"), "正在获取分时"));
    let empty = view_after(
        &host,
        r#"minutes {"code":0,"data":{"sz000001":{"data":{"date":"20261217","data":[]}}}}"#,
    );
    assert!(has(&empty, "暂无分时"));
    click(&host, &empty, "关注沪深300ETF");
    let fund = view_after(&host, "expect sh510300");
    click(&host, &fund, "关注平安银行");
    // 一分钟内切回不重发请求，仍应显示空态。
    assert!(has(&view_after(&host, "expect sh510300"), "暂无分时"));
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn mixed_watchlist_uses_each_markets_session_and_minute_axis() {
    let f = fixture(
        r#"[plugins.stocks.settings]
watchlist = [
    {id="hk",code="0700.HK",upper="10.3"}, {id="us",code="brk.b"}, {id="cn",code="000001"},
    {id="alias",code="hk00700"}, {id="class",code="BRK-B.US"}, {id="bad",code="AAPL,TSLA"}
]"#,
    );
    let mut host = f.start();
    step(&host, "expect r_hk00700,r_usBRK.B,sz000001");
    let v = view_after(&host, "quotes mixed");
    assert!(has(&v, "00700.HK") && has(&v, "HKD") && has(&v, "10.150"));
    present(&host, Some(Presentation::Expanded));
    step(&host, "expect hk00700");
    let v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"hk00700":{"data":{"date":"20261217","data":["0930 10 1","1200 10.1 2","1300 10.1 2","1600 10.15 3"]}}}}"#,
    );
    assert!(has(&v, "12:00 / 13:00") && has(&v, "16:00"));
    click(&host, &v, "关注伯克希尔B");
    let v = view_after(&host, "expect usBRK.B");
    assert!(has(&v, "BRK.B.US") && has(&v, "USD") && has(&v, "16:04 ET") && has(&v, "收盘"));
    // 391 个点含正午与收盘；复用 A 股的午休或长度上限都会让整张图消失。
    let lines = (570..=960)
        .map(|m| format!(r#""{:02}{:02} 10.23 1""#, m / 60, m % 60))
        .collect::<Vec<_>>()
        .join(",");
    let v = view_after(
        &host,
        &r#"minutes {"code":0,"data":{"usBRK.B":{"data":{"date":"20261216","data":[LINES]}}}}"#
            .replace("LINES", &lines),
    );
    assert!(has(&v, "美东时间") && has(&v, "16:00"));
    // 北京 11:45 只有港股还在交易，不能把其他市场当缺报，也不应重拉美股分时。
    step(&host, "tick 1797479100");
    step(&host, "expect r_hk00700");
    let v = view_after(&host, "quotes hk 10.200 2026/12/17 11:45:00");
    assert!(has(&v, "收盘") && has(&v, "10.23") && has(&v, "+1.00%"));
    step(&host, "lunch");
    let a = triggered(&host, "hk 10.300 2026/12/17 11:45:15");
    assert!(has(&banner(&a), "涨至 10.3") && has(&banner(&a), "HKD"));
    step(&host, "tick 1797480120");
    step(&host, "lunch");
    step(&host, "tick 1797494760");
    step(&host, "expect r_hk00700");
    // 按盘价高于最高成交价 12.00，最近成交价仍在区间内。
    let v = view_after(&host, "quotes hk 12.320 2026/12/17 16:06:00");
    assert!(has(&v, "+23.20%"));
    step(&host, "tick 1797495120");
    step(&host, "lunch");
    step(&host, "tick 1797517800");
    step(&host, "expect r_usBRK.B");
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn us_alerts_survive_beijing_midnight_and_expire_at_eastern_midnight() {
    let f = fixture("[plugins.stocks.settings]\nwatchlist=[{id='us',code='usBRK.B'}]");
    let mut host = f.start();
    step(&host, "quotes us 10.00 2026-12-16 16:04:26");
    step(&host, "tick 1797523185");
    let v = view_after(&host, "quotes us 10.00 2026-12-17 10:59:45");
    click(&host, &v, "今日盯住涨跌幅 3%");
    let a = triggered(&host, "us 10.31 2026-12-17 11:00:00");
    let v = banner(&a);
    assert!(has(&v, "涨幅达 3%") && has(&v, "USD") && has(&v, "11:00 ET"));
    step(&host, "tick 1797541320");
    step(&host, "lunch");
    let v = view_after(&host, "tick 1797570000");
    assert!(has(&v, "±3%") && has(&v, "盘前"));
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn us_open_follows_both_daylight_saving_changes() {
    let f = fixture("[plugins.stocks.settings]\nwatchlist=[{id='us',code='BRK.B.US'}]");
    let mut host = f.start();
    step(&host, "fail");
    // 均为周五或周一 13:30 UTC。冬令时还要一小时开盘，夏令时正好开盘。
    for (tick, day, summer) in [
        (1772803800, "2026-03-06", false),
        (1773063000, "2026-03-09", true),
        (1793367000, "2026-10-30", true),
        (1793626200, "2026-11-02", false),
    ] {
        step(&host, &format!("tick {tick}"));
        if !summer {
            step(&host, "lunch");
            step(&host, "delay 3600");
            step(&host, "tick");
        }
        let q = step(&host, &format!("quotes us 10.00 {day} 09:30:00")).unwrap();
        assert!(q.active && has(&expanded(&q), "盘中"));
    }
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn threshold_edges_grouping_quiet_day_and_recovery() {
    let f = fixture(WATCH);
    let mut host = f.start();
    let v = view_after(&host, "quotes 10.30 4.000");
    click(&host, &v, "关注沪深300ETF");
    let v = view_after(&host, "tick");
    click(&host, &v, "今日盯住涨跌幅 3%");
    view_after(&host, "quotes 10.00 4.000");
    let a = triggered(&host, "10.20 4.120");
    assert!(has(&banner(&a), "2 只自选触发提醒"));
    assert!(host.route(StageEvent::AlertEnded(
        a.id,
        a.revision,
        AlertEndReason::Activated
    )));
    let v = view_after(&host, "tick");
    assert!(has(&v, "SZ000001"));
    step(&host, "quotes 10.00 4.000");
    step(&host, "tick");
    step(&host, "quotes 10.21 4.130");
    // 同方向二次越界、请求失败、缺行及恢复首笔均不应触发。
    step(&host, "tick");
    let failed = view_after(&host, "fail");
    assert!(has(&failed, "上次报价") && has(&failed, "10.21"));
    step(&host, "tick");
    step(&host, "quotes - 4.000");
    step(&host, "tick");
    step(&host, "quotes 9.70 4.000");
    step(&host, "tick");
    step(&host, "quotes 10.00 4.000");
    let a = triggered(&host, "9.80 4.000");
    let v = banner(&a);
    assert!(has(&v, "跌至 9.8") && has(&v, "跌幅达 2%"));
    let b = button(&v, "今日静音");
    assert!(host.route(StageEvent::Click {
        owner: Owner::Alert(a.id),
        node: b.id.clone(),
        path: b.path.clone(),
        toggle: None,
    }));
    let lunch = view_after(&host, "tick 1797478500");
    assert!(has(&lunch, "午休") && has(&lunch, "已静音"));
    step(&host, "lunch");
    step(&host, "delay 5100");
    step(&host, "tick 1797559200");
    let stale = step(&host, "quotes 10.50 4.200 20261217150000").unwrap();
    assert!(!stale.active && has(&expanded(&stale), "休市或未更新"));
    step(&host, "delay 60");
    step(&host, "tick");
    let future = view_after(&host, "quotes 10.60 4.200 20261219100500");
    assert!(has(&future, "上次报价") && !has(&future, "10.60"));
    step(&host, "tick");
    let v = view_after(&host, "quotes 10.00 4.000");
    assert!(has(&v, "提醒中"));
    let a = triggered(&host, "10.25 4.150");
    let v = banner(&a);
    assert!(has(&v, "平安银行") && has(&v, "涨至 10.2") && has(&v, "涨幅达 2%"));
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn discreet_mode_and_watchlist_form_validation() {
    let f = fixture(&format!("{WATCH}discreet=true"));
    let (mut host, writes) = f.start_with_drafts();
    let q = step(&host, "quotes 10.10 4.000").unwrap();
    let compact = layout::compact(&q.views, 1280., CompactKind::Single, None, &Monospace);
    assert!(has(&compact, "+1.00%") && !has(&compact, "平安银行") && !has(&compact, "10.10"));
    let a = triggered(&host, "10.20 4.000");
    let v = banner(&a);
    assert!(has(&v, "触发提醒") && !has(&v, "平安银行") && !has(&v, "10.2"));
    let s = host.router().open_preferences("stocks").unwrap().unwrap();
    press(&s, &page(&s), "添加自选");
    let edit = |name: &str, value: &str| {
        change(
            &s,
            rows(&page(&s)),
            name,
            SettingValue::String(value.into()),
        )
    };
    let v = edit("证券代码", "SZ000001");
    press(&s, &v, "保存");
    let v = page(&s);
    assert!(notice(rows(&v), "请检查") && writes.try_recv().is_err());
    let v = change(
        &s,
        rows(&v),
        "证券代码",
        SettingValue::String("688001".into()),
    );
    let v = change(
        &s,
        rows(&v),
        "价格涨至",
        SettingValue::String("20.5".into()),
    );
    let v = change(&s, rows(&v), "价格跌至", SettingValue::String("21".into()));
    press(&s, &v, "保存");
    let v = page(&s);
    assert!(notice(rows(&v), "请检查") && writes.try_recv().is_err());
    let v = change(
        &s,
        rows(&v),
        "价格跌至",
        SettingValue::String("18.50".into()),
    );
    press(&s, &v, "保存");
    assert_eq!(collection(&page(&s)).0.len(), 6);
    assert_eq!(
        writes.try_recv().unwrap().settings["watchlist"][5]["code"].as_str(),
        Some("688001")
    );
    drop(s);
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}
