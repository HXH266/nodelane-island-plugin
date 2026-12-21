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
    stage::{CanvasHover, StageEvent},
    view::{CanvasOp, ViewKind},
};
use island_script::{PluginEvent, PluginHost, UnloadResult};
use prefs::page;
use std::fs;
use support::{Fixture, next};

const WATCH: &str = r#"
[plugins.stocks.settings]
provider = "tencent"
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
    elseif arg == "rich" then
        return '{"sz000001":["51","平安银行","000001","10.10","10.00","10.02","1528000","","",'
            ..'"10.09","400","10.08","300","10.07","200","10.06","200","10.05","100",'
            ..'"10.10","200","10.11","100","10.12","100","10.13","200","10.14","200",'
            ..'"","20261217100000","0.10","1.00","10.25","9.95","","1528000","154200","0.79","4.35",'
            ..'"","","","","","1960.50","","11.00","9.00","","","10.06"]}'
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
    elseif cmd == "expect_sina" then assert(pending.sina and urls.sina == arg, tostring(urls.sina))
    elseif cmd == "expect_sina_fb" then assert(pending.sina_fb and urls.sina_fb == arg, tostring(urls.sina_fb))
    elseif cmd == "no_qt" then assert(not pending.quotes)
    elseif cmd == "no_sina" then assert(not pending.sina)
    elseif cmd == "no_min" then assert(not pending.minutes)
    elseif cmd == "idle" then assert(not next(pending))
    elseif cmd == "lunch" then assert(not pending.quotes and not pending.sina and not pending.minutes)
    elseif cmd == "fail" then take("quotes")(nil, "timeout")
    elseif cmd == "fail_sina" then take("sina")(nil, "timeout")
    elseif cmd == "fail_minutes" then take("minutes")(nil, "timeout")
    elseif cmd == "minutes" then take(cmd)({status = 200, body = arg})
    elseif cmd == "sina" or cmd == "sina_alert" then
        take("sina")({status = 200, body = arg})
        if cmd == "sina_alert" then return end
    elseif cmd == "sina_fb" then take("sina_fb")({status = 200, body = arg})
    elseif cmd == "quotes_raw" then take("quotes")({status = 200, body = arg})
    elseif cmd == "late" then assert(late.minutes)({status = 200, body = arg})
    elseif cmd == "quote_bj" then
        take("quotes")({status = 200, body = '{"bj430047":'..quote("诺思兰德","430047",arg,8.17,"20261217100000")..'}'})
    elseif cmd == "quotes" or cmd == "alert" then
        take("quotes")({status = 200, body = quotes(arg)})
        if cmd == "alert" then return end
    else error(cmd) end
    island.activity { id = "receipt" }
end)
return { request_async = function(opts, done)
    assert(not opts.body and opts.timeout_ms <= 10000)
    local query = opts.url:match("^https://qt%.gtimg%.cn/utf8/q=([%w,_.]+)&fmt=json$")
    if query then
        urls[#urls + 1] = query
        return register("quotes", done)
    end
    local sina = opts.url:match("^https://hq%.sinajs%.cn/list=([%w,_$]+)$")
    if sina then
        assert(opts.headers and opts.headers.Referer == "https://finance.sina.com.cn")
        if pending.sina then
            urls.sina_fb = sina
            return register("sina_fb", done)
        end
        urls.sina = sina
        return register("sina", done)
    end
    local api, code = opts.url:match("^https://web%.ifzq%.gtimg%.cn/appstock/app/(%a+)/query%?code=([%w.]+)$")
    if code then
        assert(api == (code:match("^us") and "UsMinute" or "minute"))
        urls[#urls + 1] = code
        return register("minutes", done)
    end
    local cn_min = opts.url:match("^https://cn%.finance%.sina%.com%.cn/minline/getMinlineData%?symbol=([%w]+)&version=7%.11%.0$")
    local hk_min = opts.url:match("^https://stock%.finance%.sina%.com%.cn/hkstock/api/openapi%.php/HK_StockService%.getHKMinline%?symbol=([%w]+)$")
    local us_min, us_scale = opts.url:match("^https://stock%.finance%.sina%.com%.cn/usstock/api/json_v2%.php/US_MinKService%.getMinK%?symbol=([%w.]+)&type=([15])$")
    if us_min then assert(us_scale == ((us_min == ".inx" or us_min == ".dji") and "5" or "1")) end
    local nf_min = opts.url:match("^https://stock2%.finance%.sina%.com%.cn/futures/api/json%.php/InnerFuturesNewService%.getMinLine%?symbol=([A-Z0-9]+)$")
    local hf_min = opts.url:match("^https://stock2%.finance%.sina%.com%.cn/futures/api/json%.php/GlobalFuturesService%.getGlobalFuturesMinLine%?symbol=([A-Z0-9]+)&type=1d$")
    local fcode = cn_min or hk_min or us_min or nf_min or hf_min
    assert(fcode and opts.headers and opts.headers.Referer == "https://finance.sina.com.cn", opts.url)
    urls[#urls + 1] = fcode
    return register("minutes", done)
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

fn hover_chart(host: &PluginHost, v: &Layout, point: Option<(f32, f32)>) {
    let canvas = v
        .primitives
        .iter()
        .find(|p| {
            p.path.slot == Slot::Bottom
                && matches!(&p.paint, Paint::Canvas(c) if (c.width, c.height) == (320., 118.))
        })
        .expect("缺少详情分时画布");
    assert!(host.route(StageEvent::CanvasHover(CanvasHover {
        owner: Owner::Activity(activity_id()),
        node: canvas.id.clone(),
        path: canvas.path.clone(),
        point,
    })));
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
    let f = fixture(
        "[plugins.stocks.settings]\nprovider='tencent'\nwatchlist=[{id='bank',code='000001'}]",
    );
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
    // 首屏九宫格热力砖块一次容纳最多 9 只自选，不预先发分时请求；4 只标的同屏直接可见。
    let ov = view_after(&host, "no_min");
    assert!(
        has(&ov, "自选总览") && has(&ov, "涨 2") && has(&ov, "BJ920001") && has(&ov, "暂无报价")
    );
    click(&host, &ov, "查看平安银行");
    let bank = view_after(&host, "expect sz000001");
    // 详情页内无需退回总览，直接点下一只自选切换到沪深300ETF 并撤回上一只分时请求。
    click(&host, &bank, "下一只自选");
    let fund = view_after(&host, "expect sh510300");
    assert!(has(&fund, "4.030") && has(&fund, "SH510300") && has(&fund, "2/4"));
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
    click(&host, &v, "返回自选总览");
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看BJ920001");
    let missing = view_after(&host, "no_min");
    assert!(has(&missing, "BJ920001") && has(&missing, "暂无报价"));
    click(&host, &missing, "返回自选总览");
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看平安银行");
    view_after(&host, "expect sz000001");
    present(&host, None);
    assert!(step(&host, "late {}").is_none());
    // 重新展开回到首屏自选总览。
    present(&host, Some(Presentation::Expanded));
    let v = view_after(&host, "no_min");
    assert!(has(&v, "自选总览"));
    click(&host, &v, "刷新行情");
    step(&host, "expect sz000001,sh510300,sh000001,bj920001");
    // 设置清空同时撤回两种请求和计时器。再次启用，在请求中直接卸载。
    activity::change(&mut host, "watchlist=[]".parse().unwrap());
    assert!(has(&view_after(&host, "idle"), "还没有自选"));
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
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看平安银行");
    assert!(has(&view_after(&host, "expect sz000001"), "正在获取分时"));
    let empty = view_after(
        &host,
        r#"minutes {"code":0,"data":{"sz000001":{"data":{"date":"20261217","data":[]}}}}"#,
    );
    assert!(has(&empty, "暂无分时"));
    click(&host, &empty, "返回自选总览");
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看沪深300ETF");
    let fund = view_after(&host, "expect sh510300");
    click(&host, &fund, "返回自选总览");
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看平安银行");
    // 一分钟内切回不重发请求，仍应显示空态。
    assert!(has(&view_after(&host, "no_min"), "暂无分时"));
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn mixed_watchlist_uses_each_markets_session_and_minute_axis() {
    let f = fixture(
        r#"[plugins.stocks.settings]
provider = "tencent"
watchlist = [
    {id="hk",code="0700.HK",upper="10.3"}, {id="us",code="brk.b"}, {id="cn",code="000001"},
    {id="alias",code="hk00700"}, {id="class",code="BRK-B.US"}, {id="bad",code="AAPL,TSLA"}
]"#,
    );
    let mut host = f.start();
    step(&host, "expect r_hk00700,r_usBRK.B,sz000001");
    let v = view_after(&host, "quotes mixed");
    assert!(has(&v, "腾讯控股") && has(&v, "HKD") && has(&v, "10.150") && has(&v, "伯克希尔B"));
    present(&host, Some(Presentation::Expanded));
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看腾讯控股");
    step(&host, "expect hk00700");
    let v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"hk00700":{"data":{"date":"20261217","data":["0930 10 1","1200 10.1 2","1300 10.1 2","1600 10.15 3"]}}}}"#,
    );
    assert!(has(&v, "00700.HK") && has(&v, "12:00 / 13:00") && has(&v, "16:00"));
    click(&host, &v, "下一只自选");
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
    // 返回总览：北京 11:45 只有港股还在交易，不能把其他市场当缺报，也不应重拉美股分时。
    click(&host, &v, "返回自选总览");
    let _ = view_after(&host, "no_min");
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
    let f = fixture(
        "[plugins.stocks.settings]\nprovider='tencent'\nwatchlist=[{id='us',code='usBRK.B'}]",
    );
    let mut host = f.start();
    step(&host, "quotes us 10.00 2026-12-16 16:04:26");
    step(&host, "tick 1797523185");
    let ov = view_after(&host, "quotes us 10.00 2026-12-17 10:59:45");
    click(&host, &ov, "查看伯克希尔B");
    let v = view_after(&host, "no_min");
    click(&host, &v, "今日盯住涨跌幅 3%");
    let a = triggered(&host, "us 10.31 2026-12-17 11:00:00");
    let v = banner(&a);
    assert!(has(&v, "涨幅达 3%") && has(&v, "USD") && has(&v, "11:00 ET"));
    step(&host, "tick 1797541320");
    step(&host, "lunch");
    let v = view_after(&host, "tick 1797570000");
    let _ = button(&v, "今日盯住涨跌幅 3%");
    assert!(has(&v, "盯盘") && has(&v, "盘前"));
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn us_open_follows_both_daylight_saving_changes() {
    let f = fixture(
        "[plugins.stocks.settings]\nprovider='tencent'\nwatchlist=[{id='us',code='BRK.B.US'}]",
    );
    let mut host = f.start();
    step(&host, "fail");
    step(&host, "fail_sina");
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
    click(&host, &v, "查看沪深300ETF");
    let v = view_after(&host, "tick");
    click(&host, &v, "今日盯住涨跌幅 3%");
    view_after(&host, "quotes 10.00 4.000");
    let a = triggered(&host, "10.20 4.120");
    assert!(has(&banner(&a), "2 只自选触发提醒"));
    assert!(host.route(StageEvent::AlertEnded(
        a.id,
        a.revision,
        AlertEndReason::Activated(1)
    )));
    let v = view_after(&host, "tick");
    assert!(has(&v, "SZ000001") && has(&v, "总览"));
    step(&host, "quotes 10.00 4.000");
    step(&host, "tick");
    step(&host, "quotes 10.21 4.130");
    // 同方向二次越界、主备源均请求失败、缺行及恢复首笔均不应触发。
    step(&host, "tick");
    assert!(step(&host, "fail").is_none());
    step(&host, "expect_sina sz000001,sh510300,sh000001,bj920001");
    let failed = view_after(&host, "fail_sina");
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
        serial: 1,
        owner: Owner::Alert(a.id),
        node: b.id.clone(),
        path: b.path.clone(),
        toggle: None,
    }));
    let lunch = view_after(&host, "tick 1797478500");
    assert!(has(&lunch, "午休") && has(&lunch, "静音"));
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
    assert!(has(&v, "提醒"));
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
    let p = page(&s);
    assert_eq!(collection(&p).0.len(), 6);
    assert_eq!(
        writes.try_recv().unwrap().settings["watchlist"][5]["code"].as_str(),
        Some("688001")
    );
    // 验证代码速查标签页、期货代码校验与别名去重。
    assert_eq!(p.tabs[1].title, "代码速查");
    assert!(!p.tabs[1].children.is_empty());
    press(&s, &p, "添加自选");
    let mut v = page(&s);
    for bad in [
        "FG705", "AU2713", "ZZ0", "BAD.F", "DX.F", "SB.F", "ZC0", "WH0",
    ] {
        v = change(&s, rows(&v), "证券代码", SettingValue::String(bad.into()));
        press(&s, &v, "保存");
        v = page(&s);
        assert!(
            notice(rows(&v), "请检查") && writes.try_recv().is_err(),
            "{bad}"
        );
    }
    v = change(
        &s,
        rows(&v),
        "证券代码",
        SettingValue::String("WTI.F".into()),
    );
    press(&s, &v, "保存");
    let _ = page(&s);
    assert_eq!(
        writes.try_recv().unwrap().settings["watchlist"][6]["code"].as_str(),
        Some("WTI.F")
    );
    activity::change(
        &mut host,
        "watchlist=[{id='wti',code='WTI.F'}]".parse().unwrap(),
    );
    let p = page(&s);
    press(&s, &p, "添加自选");
    let v = page(&s);
    let v = change(
        &s,
        rows(&v),
        "证券代码",
        SettingValue::String("CL.F".into()),
    );
    press(&s, &v, "保存");
    let v = page(&s);
    assert!(notice(rows(&v), "请检查") && writes.try_recv().is_err());
    drop(s);
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

fn send_sina(host: &PluginHost, cmd: &str, body: &[u8]) {
    let mut payload = format!("{cmd} ").into_bytes();
    payload.extend_from_slice(body);
    assert!(host.send(
        "stocks",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(payload),
        }
    ));
}

fn chart_paths(v: &Layout) -> usize {
    v.primitives
        .iter()
        .find_map(|p| match &p.paint {
            Paint::Canvas(c)
                if p.path.slot == Slot::Bottom && (c.width, c.height) == (320., 118.) =>
            {
                Some(
                    c.ops
                        .iter()
                        .filter(|op| matches!(op, CanvasOp::Path { .. }))
                        .count(),
                )
            }
            _ => None,
        })
        .unwrap_or(0)
}

#[test]
fn futures_gbk_settlement_vwap_and_dual_source_alerts() {
    let f = fixture(
        r#"[plugins.stocks.settings]
provider = "tencent"
watchlist = [
    {id="bank", code="000001", upper="10.20"},
    {id="gold", code="au0", upper="800"},
    {id="dup_gold", code="nf_AU0"},
    {id="bond", code="T0"},
    {id="oil", code="WTI.F"},
    {id="dup_oil", code="hf_CL"},
    {id="idx", code="IF2701"},
]"#,
    );
    let mut host = f.start();
    // 2026-12-17 10:00 北京时间：股票与四只期货同时开市，分两路并行查询。
    step(&host, "expect sz000001");
    step(&host, "expect_sina nf_AU0,nf_T0,hf_CL,nf_IF2701");

    // 真实 GBK 字节串：黄金连续、10年期国债期货连续、纽约原油、沪深300指数期货2701。
    // AU0 昨收 797.50 高于现价 794.08，但昨结 790.60 低于现价，须按昨结算 +0.44%。
    let mut sina1 = Vec::new();
    sina1.extend_from_slice(b"var hq_str_nf_AU0=\"\xbb\xc6\xbd\xf0\xc1\xac\xd0\xf8,100000,798.520,805.000,792.820,797.500,794.060,794.100,794.080,0.000,790.600,1,1,168580,267185,\xbb\xa6,\xbb\xc6\xbd\xf0,2026-12-17,1\";\n");
    sina1.extend_from_slice(b"var hq_str_nf_T0=\"110.700,110.800,110.580,110.615,11254,0,38970,110.615,0,113,108,0,0,110.500,110.795,39968,110.610,1,0,0,0,0,0,0,0,0,110.615,1,0,0,0,0,0,0,0,0,2026-12-17,10:00:00,300,1,,,,,,,,,110.646,10\xc4\xea\xc6\xda\xb9\xfa\xd5\xae\xc6\xda\xbb\xf5\xc1\xac\xd0\xf8\";\n");
    sina1.extend_from_slice(b"var hq_str_hf_CL=\"80.50,,80.49,80.51,81.10,79.80,10:00:00,80.00,80.20,0,1,1,2026-12-17,\xc5\xa6\xd4\xbc\xd4\xad\xd3\xcd,0\";\n");
    sina1.extend_from_slice(b"var hq_str_nf_IF2701=\"3980.0,3995.2,3941.0,3965.8,3266,0,6301,3965.8,0,4357,3565,0,0,3950.0,3960.0,6000,3965.6,1,0,0,0,0,0,0,0,0,3966.0,1,0,0,0,0,0,0,0,0,2026-12-17,10:00:00,300,1,,,,,,,,,3968.2,\xbb\xa6\xc9\xee300\xd6\xb8\xca\xfd\xc6\xda\xbb\xf5\";\n");

    // 第一路回执尚未完成整轮，等第二路新浪回执到达后一次性发布。
    assert!(step(&host, "quotes 10.10 4.000").is_none());
    send_sina(&host, "sina", &sina1);
    let HostCommand::Upsert(first) = next(&host) else {
        panic!("缺少首轮合并行情")
    };
    assert!(first.active);
    assert!(matches!(next(&host), HostCommand::Upsert(r) if r.id.id.as_ref() == "receipt"));

    present(&host, Some(Presentation::Expanded));
    let ov = view_after(&host, "no_min");
    assert!(has(&ov, "自选总览") && has(&ov, "涨 5") && has(&ov, "IF2701"));
    click(&host, &ov, "查看平安银行");
    let _ = view_after(&host, "expect sz000001");
    // 股票分时含填充面 + 价格单线（2 个 Path），期货另叠画均价线（3 个 Path）。
    let v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"sz000001":{"data":{"date":"20261217","data":["0930 10.05 10","1000 10.10 12"]}}}}"#,
    );
    assert_eq!(chart_paths(&v), 2);
    assert!(has(&v, "昨收"));

    // 详情页直接点下一只自选切到沪金主连：验证昨结标签、+0.44%、CNY、提醒铃铛，以及分时填充 + 均价线 + 价格线（3 个 Path）。
    click(&host, &v, "下一只自选");
    let v = view_after(&host, "expect AU0");
    assert!(
        has(&v, "沪金主连")
            && has(&v, "AU0")
            && has(&v, "CNY")
            && has(&v, "昨结")
            && has(&v, "+0.44%")
            && has(&v, "提醒")
            && has(&v, "2/5")
    );
    let v = view_after(
        &host,
        r#"minutes [["21:00","792.000","791.800","100","1000","797.500","2026-12-17"],["02:30","793.000","792.400","80","1000"],["09:00","793.500","792.900","90","1000"],["10:00","794.080","793.300","120","1000"]]"#,
    );
    assert_eq!(chart_paths(&v), 3);
    assert!(has(&v, "21:00") && has(&v, "02:30 / 09:00") && has(&v, "15:00"));

    // 详情页直接点下一只自选切到 10年国债主连：验证三位小数、±0.5% 快捷档位与 15:15 收盘轴。
    click(&host, &v, "下一只自选");
    let v = view_after(&host, "expect T0");
    let _ = button(&v, "今日盯住涨跌幅 0.5%");
    assert!(has(&v, "110.615") && has(&v, "3/5"));
    let v = view_after(
        &host,
        r#"minutes [["09:30","110.580","110.590","50","1000","110.795","2026-12-17"],["10:00","110.615","110.602","60","1000"]]"#,
    );
    assert_eq!(chart_paths(&v), 3);
    assert!(has(&v, "15:15"));
    click(&host, &v, "今日盯住涨跌幅 0.5%");

    // 详情页继续点下一只自选切到 WTI原油（CL.F + USD + ±2% 快捷档位 + 外盘双线分时）。
    let v = view_after(&host, "delay 15");
    click(&host, &v, "下一只自选");
    let v = view_after(&host, "expect CL");
    let _ = button(&v, "今日盯住涨跌幅 2%");
    assert!(has(&v, "WTI原油") && has(&v, "CL.F") && has(&v, "USD") && has(&v, "4/5"));
    let v = view_after(
        &host,
        r#"minutes {"minLine_1d":[["2026-12-17","80.00","cme","","07:00","80.20","0","0","80.20","2026-12-17 07:00:00"],["10:00","80.50","0","0","80.35","2026-12-17 10:00:00"]]}"#,
    );
    assert_eq!(chart_paths(&v), 3);
    assert!(has(&v, "07:00") && has(&v, "北京时间") && has(&v, "06:00"));

    // 下一轮 10:00:15：腾讯股票（平安银行涨至 10.20）与新浪期货（沪金涨至 800、国债涨幅达 0.5%）同轮跨源合并提醒！
    step(&host, "tick");
    assert!(host.send(
        "stocks",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(b"alert 10.25 4.000".to_vec()),
        }
    ));
    let mut sina2 = Vec::new();
    sina2.extend_from_slice(b"var hq_str_nf_AU0=\"\xbb\xc6\xbd\xf0\xc1\xac\xd0\xf8,100015,798.520,805.000,792.820,797.500,800.100,800.200,800.200,0.000,790.600,1,1,168580,268000,\xbb\xa6,\xbb\xc6\xbd\xf0,2026-12-17,1\";\n");
    sina2.extend_from_slice(b"var hq_str_nf_T0=\"110.700,111.100,110.580,111.060,12000,0,38970,111.060,0,113,108,0,0,110.500,110.795,39968,111.055,1,0,0,0,0,0,0,0,0,111.060,1,0,0,0,0,0,0,0,0,2026-12-17,10:00:15,300,1,,,,,,,,,110.800,10\xc4\xea\xc6\xda\xb9\xfa\xd5\xae\xc6\xda\xbb\xf5\xc1\xac\xd0\xf8\";\n");
    sina2.extend_from_slice(b"var hq_str_hf_CL=\"80.55,,80.54,80.56,81.10,79.80,10:00:15,80.00,80.20,0,1,1,2026-12-17,\xc5\xa6\xd4\xbc\xd4\xad\xd3\xcd,0\";\n");
    sina2.extend_from_slice(b"var hq_str_nf_IF2701=\"3980.0,3995.2,3941.0,3966.0,3300,0,6301,3966.0,0,4357,3565,0,0,3950.0,3960.0,6000,3965.8,1,0,0,0,0,0,0,0,0,3966.2,1,0,0,0,0,0,0,0,0,2026-12-17,10:00:15,300,1,,,,,,,,,3968.2,\xbb\xa6\xc9\xee300\xd6\xb8\xca\xfd\xc6\xda\xbb\xf5\";\n");
    send_sina(&host, "sina_alert", &sina2);
    assert!(matches!(next(&host), HostCommand::Upsert(s) if s.active));
    let HostCommand::Alert(a) = next(&host) else {
        panic!("缺少跨源合并提醒")
    };
    assert!(has(&banner(&a), "3 只自选触发提醒"));
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn futures_night_session_crosses_midnight_and_early_break() {
    let f = fixture(
        r#"[plugins.stocks.settings]
provider = "tencent"
watchlist = [{id="gold", code="AU0"}, {id="bond", code="T0"}, {id="bank", code="000001"}]"#,
    );
    let mut host = f.start();
    // 10:00 先拿到首笔有效报价，10:20 北京时间（1797474000）商品期货进入 10:15-10:30 早休，只有 T0 与 A 股在盘中。
    step(&host, "expect sz000001");
    assert!(step(&host, "quotes 10.05 4.000").is_none());
    let mut init_sina = Vec::new();
    init_sina.extend_from_slice(b"var hq_str_nf_AU0=\"\xbb\xc6\xbd\xf0\xc1\xac\xd0\xf8,100000,798.000,802.000,796.000,0.000,800.000,800.100,800.000,0.000,795.000,1,1,170000,50000,\xbb\xa6,\xbb\xc6\xbd\xf0,2026-12-17,1\";\n");
    init_sina.extend_from_slice(b"var hq_str_nf_T0=\"110.700,110.800,110.580,110.600,11254,0,38970,110.600,0,113,108,0,0,110.500,110.795,39968,110.610,1,0,0,0,0,0,0,0,0,110.600,1,0,0,0,0,0,0,0,0,2026-12-17,10:00:00,300,1,,,,,,,,,110.646,10\xc4\xea\xc6\xda\xb9\xfa\xd5\xae\xc6\xda\xbb\xf5\xc1\xac\xd0\xf8\";");
    send_sina(&host, "sina", &init_sina);
    let _ = next(&host);
    let _ = next(&host);
    step(&host, "tick 1797474000");
    step(&host, "expect sz000001");
    step(&host, "expect_sina nf_T0");
    assert!(step(&host, "quotes 10.10 4.000 20261217102000").is_none());
    let mut t0_body = Vec::new();
    t0_body.extend_from_slice(b"var hq_str_nf_T0=\"110.700,110.800,110.580,110.620,11254,0,38970,110.620,0,113,108,0,0,110.500,110.795,39968,110.610,1,0,0,0,0,0,0,0,0,110.620,1,0,0,0,0,0,0,0,0,2026-12-17,10:20:00,300,1,,,,,,,,,110.646,10\xc4\xea\xc6\xda\xb9\xfa\xd5\xae\xc6\xda\xbb\xf5\xc1\xac\xd0\xf8\";");
    send_sina(&host, "sina", &t0_body);
    let HostCommand::Upsert(s) = next(&host) else {
        panic!()
    };
    assert!(has(&expanded(&s), "早休"));
    let _ = next(&host);

    // 周五 2026-12-18 23:50:00 北京时间（UTC 1797609000）：仅 AU0 夜盘开市，不请求腾讯。
    step(&host, "tick 1797609000");
    step(&host, "no_qt");
    step(&host, "expect_sina nf_AU0");
    let mut night1 = Vec::new();
    night1.extend_from_slice(b"var hq_str_nf_AU0=\"\xbb\xc6\xbd\xf0\xc1\xac\xd0\xf8,235000,798.000,802.000,796.000,0.000,800.000,800.100,800.000,0.000,800.000,1,1,170000,50000,\xbb\xa6,\xbb\xc6\xbd\xf0,2026-12-18,1\";");
    send_sina(&host, "sina", &night1);
    let HostCommand::Upsert(s) = next(&host) else {
        panic!()
    };
    let v = expanded(&s);
    assert!(s.active && has(&v, "夜盘") && has(&v, "23:50"));
    let _ = next(&host);

    // 开启 ±2% 快捷提醒，在 23:50:15 涨至 816（+2.00%）触发提醒。
    click(&host, &v, "查看沪金主连");
    let v = view_after(&host, "no_min");
    click(&host, &v, "今日盯住涨跌幅 2%");
    let _ = next(&host);
    step(&host, "tick 1797609015");
    let mut night2 = Vec::new();
    night2.extend_from_slice(b"var hq_str_nf_AU0=\"\xbb\xc6\xbd\xf0\xc1\xac\xd0\xf8,235015,798.000,816.500,796.000,0.000,816.000,816.100,816.000,0.000,800.000,1,1,170000,52000,\xbb\xa6,\xbb\xc6\xbd\xf0,2026-12-18,1\";");
    send_sina(&host, "sina_alert", &night2);
    assert!(matches!(next(&host), HostCommand::Upsert(s) if s.active));
    let HostCommand::Alert(a) = next(&host) else {
        panic!("缺少夜盘提醒")
    };
    assert!(has(&banner(&a), "沪金主连") && has(&banner(&a), "涨幅达 2%"));

    // 跨过北京零点到周六 00:15:00（UTC 1797610500），模拟新浪夜盘日期仍停在周五 2026-12-18、时间变为 001500。
    // 须识别为新鲜夜盘报价（00:15），且同一交易节内涨回并再次超过 +2% 不会重复弹窗。
    present(&host, Some(Presentation::Expanded));
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看沪金主连");
    let _ = view_after(&host, "expect AU0");
    // 周五夜盘分时首项交易日为下周一 2026-12-21。
    let v = view_after(
        &host,
        r#"minutes [["21:00","798.500","798.500","100","1000","794.080","2026-12-21"],["00:15","818.000","810.200","90","1000"]]"#,
    );
    assert_eq!(chart_paths(&v), 3);

    step(&host, "tick 1797610500");
    let mut night3 = Vec::new();
    night3.extend_from_slice(b"var hq_str_nf_AU0=\"\xbb\xc6\xbd\xf0\xc1\xac\xd0\xf8,001500,798.000,820.000,796.000,0.000,818.000,818.100,818.000,0.000,800.000,1,1,170000,60000,\xbb\xa6,\xbb\xc6\xbd\xf0,2026-12-18,1\";");
    send_sina(&host, "sina", &night3);
    let HostCommand::Upsert(s) = next(&host) else {
        panic!()
    };
    assert!(
        s.active
            && has(&expanded(&s), "夜盘")
            && has(&expanded(&s), "00:15")
            && has(&expanded(&s), "提醒")
    );
    assert!(matches!(next(&host), HostCommand::Upsert(r) if r.id.id.as_ref() == "receipt"));
    // 超过 60 秒后详情态自动刷新分时；收起面板即取消该分时请求。
    step(&host, "expect AU0");
    present(&host, None);

    // 周日 21:05（UTC 1797771900）：周日晚无夜盘，三市场全部休市不发请求。
    step(&host, "tick 1797771900");
    step(&host, "lunch");

    // 周一 18:05（UTC 1797847500）：切入下一交易节，临时 ±2% 盯盘自动清空并显示待夜盘。
    let v = view_after(&host, "tick 1797847500");
    let _ = button(&v, "今日盯住涨跌幅 2%");
    assert!(has(&v, "盯盘") && has(&v, "待夜盘"));
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

fn has_on_page(v: &Layout, page: u8, text: &str) -> bool {
    v.primitives.iter().any(|p| {
        p.page == Some(page) && matches!(&p.paint, Paint::Text(t) if t.text.content.contains(text))
    })
}

#[test]
fn depth_bento_gauges_across_stocks_and_futures() {
    let f = fixture(
        r#"[plugins.stocks.settings]
provider = "tencent"
watchlist = [{id="bank", code="000001"}, {id="gold", code="AU0"}, {id="bond", code="T0"}]"#,
    );
    let mut host = f.start();
    step(&host, "expect sz000001");
    step(&host, "expect_sina nf_AU0,nf_T0");

    assert!(step(&host, "quotes rich").is_none());
    let mut sina = Vec::new();
    sina.extend_from_slice(b"var hq_str_nf_AU0=\"\xbb\xc6\xbd\xf0\xc1\xac\xd0\xf8,100000,792.200,800.400,789.800,797.500,798.500,798.540,798.520,0.000,790.600,18,11,168580,267185,\xbb\xa6,\xbb\xc6\xbd\xf0,2026-12-17,1,0,0,0,0,0,0,0,0,795.400,798.480,22,798.460,20,798.440,14,798.420,12,798.560,13,798.580,10,798.600,12,798.620,8\";\n");
    sina.extend_from_slice(b"var hq_str_nf_T0=\"110.700,110.800,110.580,110.615,11254,0,38970,110.615,0,113.000,108.000,0,0,110.500,110.795,39968,110.610,1,0,0,0,0,0,0,0,0,110.615,1,0,0,0,0,0,0,0,0,2026-12-17,10:00:00,300,1,,,,,,,,,110.646,10\xc4\xea\xc6\xda\xb9\xfa\xd5\xae\xc6\xda\xbb\xf5\xc1\xac\xd0\xf8\";\n");
    send_sina(&host, "sina", &sina);
    let _ = next(&host);
    let _ = next(&host);

    present(&host, Some(Presentation::Expanded));
    let ov = view_after(&host, "no_min");
    assert!(
        has(&ov, "自选总览")
            && has(&ov, "平安银行")
            && has(&ov, "沪金主连")
            && has(&ov, "10年国债主连")
            && has(&ov, "均795.40")
    );
    for p in &ov.primitives {
        if p.path.slot == Slot::Bottom {
            assert!(
                p.rect.x >= 19.5 && p.rect.right() <= 460.5 && p.rect.bottom() <= 240.5,
                "总览图元越界: {:?}",
                p.rect
            );
        }
    }
    click(&host, &ov, "查看平安银行");
    let _ = view_after(&host, "expect sz000001");
    let stock_v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"sz000001":{"data":{"date":"20261217","data":["0930 10.02 10","0945 10.06 12","1000 10.10 15"]}}}}"#,
    );
    // 详情仅含两页（第 1 页高幅交互分时图、第 2 页盘面深度），所有图元严格位于 480×260 展开卡片内容区内。
    assert!(
        stock_v
            .primitives
            .iter()
            .any(|p| matches!(p.paint, Paint::PageIndicator { count: 2, .. }))
    );
    assert!(stock_v.primitives.iter().all(|p| p.page != Some(2)));
    for p in &stock_v.primitives {
        if p.page.is_some() {
            assert!(
                p.rect.x >= 19.5 && p.rect.right() <= 460.5 && p.rect.bottom() <= 240.5,
                "图元越界: {:?} {:?}",
                p.page,
                p.rect
            );
        }
    }
    for expected in [
        "振幅 3.00%",
        "委比 +20%",
        "15.42亿",
        "152.8万手",
        "0.79%",
        "10.06",
        "+0.40%",
        "4.35",
        "1960.5亿",
    ] {
        assert!(has_on_page(&stock_v, 1, expected), "缺少 {expected}");
    }

    click(&host, &stock_v, "返回自选总览");
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看沪金主连");
    let _ = view_after(&host, "expect AU0");
    let gold_v = view_after(
        &host,
        r#"minutes [["21:00","792.000","791.800","100","1000","797.500","2026-12-17"],["02:30","793.000","792.400","80","1000"],["09:00","796.100","794.000","90","1000"],["10:00","798.520","795.400","120","1000"]]"#,
    );
    assert!(
        has(&gold_v, "均 795.40")
            && has_on_page(&gold_v, 1, "结算均价")
            && has_on_page(&gold_v, 1, "795.40")
            && has_on_page(&gold_v, 1, "+3.12")
            && has_on_page(&gold_v, 1, "+0.39%")
            && has_on_page(&gold_v, 1, "26.72万手")
            && has_on_page(&gold_v, 1, "16.86万手")
            && has_on_page(&gold_v, 1, "18 / 11")
            && has_on_page(&gold_v, 1, "86 / 54")
            && has_on_page(&gold_v, 1, "委比 +23%")
    );

    // 验证画布 on_hover(x, y) 十字准星查价：移入首点显示 21:00 / 792.00 / 均 791.80；同一分钟内微移不重复推送；移出恢复实时价 798.52。
    hover_chart(&host, &gold_v, Some((0.02, 0.4)));
    let HostCommand::Upsert(h1) = next(&host) else {
        panic!("缺少悬停更新")
    };
    let hv1 = expanded(&h1);
    assert!(
        has(&hv1, "分时 21:00")
            && has(&hv1, "792.00")
            && has(&hv1, "+0.18%")
            && has(&hv1, "+1.40")
            && has(&hv1, "均 791.80")
    );
    hover_chart(&host, &hv1, Some((0.025, 0.7)));
    assert!(host.try_recv().is_none(), "同分时点微移不应重复触发重绘");
    hover_chart(&host, &hv1, Some((0.62, 0.5)));
    let HostCommand::Upsert(h2) = next(&host) else {
        panic!("缺少第二处悬停更新")
    };
    let hv2 = expanded(&h2);
    assert!(
        has(&hv2, "分时 09:00")
            && has(&hv2, "796.10")
            && has(&hv2, "+0.70%")
            && has(&hv2, "均 794.00")
    );
    hover_chart(&host, &hv2, None);
    let HostCommand::Upsert(h_exit) = next(&host) else {
        panic!("缺少移出恢复更新")
    };
    let hv_exit = expanded(&h_exit);
    assert!(
        !has(&hv_exit, "分时 09:00")
            && has(&hv_exit, "798.52")
            && has(&hv_exit, "+1.00%")
            && has(&hv_exit, "均 795.40")
    );

    click(&host, &hv_exit, "返回自选总览");
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看10年国债主连");
    let bond_v = view_after(&host, "expect T0");
    assert!(
        has_on_page(&bond_v, 1, "日增仓")
            && has_on_page(&bond_v, 1, "-998手")
            && has_on_page(&bond_v, 1, "113.000")
            && has_on_page(&bond_v, 1, "108.000")
    );
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn sina_default_stocks_dual_source_fallback_interval_and_sticky_decimals() {
    let f = fixture(
        r#"[plugins.stocks.settings]
interval = 2
watchlist = [
    {id="bank", code="000001"},
    {id="hk", code="00700"},
    {id="us", code="BRK.B"},
    {id="spx", code="INX"},
    {id="halt", code="430047"},
    {id="gold", code="AU0"},
]"#,
    );
    let mut host = f.start();
    // 默认新浪源将沪深京、港股、美股（含 30 列标普指数）与期货合并为单次请求。
    step(&host, "no_qt");
    step(
        &host,
        "expect_sina sz000001,rt_hk00700,gb_brk$b,gb_inx,bj430047,nf_AU0",
    );

    // 平安银行首笔带三位小数 10.125；标普 500 为 30 列快照且时间先切到美东新日盘前；北交所 430047 返回全 0.000 自动回退腾讯。
    let mut sina1 = Vec::new();
    sina1.extend_from_slice(b"var hq_str_sz000001=\"\xc6\xbd\xb0\xb2\xd2\xf8\xd0\xd0,10.020,10.000,10.125,10.250,9.950,10.120,10.130,152800000,1542000000.000,40000,10.120,30000,10.110,20000,10.100,20000,10.090,10000,10.080,20000,10.130,10000,10.140,10000,10.150,20000,10.160,20000,10.170,2026-12-17,10:00:00,00\";\n");
    sina1.extend_from_slice(b"var hq_str_rt_hk00700=\"TENCENT,\xcc\xda\xd1\xb6\xbf\xd8\xb9\xc9,343.400,342.000,347.600,339.000,341.000,-1.000,-0.292,341.000,341.200,6627108527.740,19393266,12.410,0.000,631.641,333.000,2026/12/17,10:00:00\";\n");
    sina1.extend_from_slice(b"var hq_str_gb_brk$b=\"\xb2\xae\xbf\xcb\xcf\xa3\xb6\xfbB,577.4000,1.90,2026-12-17 05:00:00,10.7800,569.4900,577.6350,567.3800,596.9200,464.0100,2507800,4310602,1225996522109,53.75,16.150000,0,0,0,0,2124519594,69,0,0,0,,Dec 16 04:00PM EST,566.6200,0,1,2026,1416155211.0000\";\n");
    sina1.extend_from_slice(b"var hq_str_gb_inx=\"\xb1\xea\xc6\xd5500\xd6\xb8\xca\xfd,7310.6299,1.58,2026-12-17 05:05:00,114.0300,7199.2598,7312.3301,7181.0601,7844.5200,6316.9102,1420282443,3400786586,0,0.00,--,0,0,0,0,0,0,0,0,0,,Dec 16 04:05PM EST,7196.6001,0,1,2026\";\n");
    sina1.extend_from_slice(b"var hq_str_bj430047=\"\xc5\xb5\xcb\xbc\xc0\xbc\xb5\xc2,0.000,0.000,0.000,0.000,0.000,0.000,0.000,0,0.000,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,2026-12-17,09:00:00,00\";\n");
    sina1.extend_from_slice(b"var hq_str_nf_AU0=\"\xbb\xc6\xbd\xf0\xc1\xac\xd0\xf8,100000,792.200,800.400,789.800,797.500,798.500,798.540,798.520,0.000,790.600,18,11,168580,267185,\xbb\xa6,\xbb\xc6\xbd\xf0,2026-12-17,1\";\n");
    send_sina(&host, "sina", &sina1);
    assert!(matches!(next(&host), HostCommand::Upsert(r) if r.id.id.as_ref() == "receipt"));
    step(&host, "expect bj430047");
    let v = view_after(&host, "quote_bj 8.17");
    // 校验 2 秒刷新间隔生效，且首笔三位小数 10.125 正常显示，北交所停牌回退腾讯拿到 8.17。
    step(&host, "delay 2");
    assert!(
        has(&v, "平安银行") && has(&v, "10.125") && has(&v, "腾讯控股") && has(&v, "伯克希尔B")
    );

    // 下一轮 2 秒轮询：平安银行新快照变为两位小数 10.200（源端 10.20），须单调保持三位小数显示为 10.200！
    step(&host, "tick");
    // 盘中仅开市的沪深京、港股和沪金参与轮询（美股在 10:00 北京时间休市，不再重复请求）。
    step(&host, "expect_sina sz000001,rt_hk00700,bj430047,nf_AU0");
    let mut sina2 = Vec::new();
    sina2.extend_from_slice(b"var hq_str_sz000001=\"\xc6\xbd\xb0\xb2\xd2\xf8\xd0\xd0,10.020,10.000,10.200,10.250,9.950,10.190,10.200,160000000,1620000000.000,40000,10.190,30000,10.180,20000,10.170,20000,10.160,10000,10.150,20000,10.200,10000,10.210,10000,10.220,20000,10.230,20000,10.240,2026-12-17,10:00:02,00\";\n");
    sina2.extend_from_slice(b"var hq_str_rt_hk00700=\"TENCENT,\xcc\xda\xd1\xb6\xbf\xd8\xb9\xc9,343.400,342.000,347.600,339.000,341.500,-0.500,-0.146,341.400,341.600,6627108527.740,19393266,12.410,0.000,631.641,333.000,2026/12/17,10:00:02\";\n");
    sina2.extend_from_slice(b"var hq_str_bj430047=\"\xc5\xb5\xcb\xbc\xc0\xbc\xb5\xc2,8.170,8.170,8.180,8.200,8.150,8.170,8.180,10000,81800.000,100,8.170,0,0,0,0,0,0,0,0,100,8.180,0,0,0,0,0,0,0,0,2026-12-17,10:00:02,00\";\n");
    sina2.extend_from_slice(b"var hq_str_nf_AU0=\"\xbb\xc6\xbd\xf0\xc1\xac\xd0\xf8,100002,792.200,800.400,789.800,797.500,798.500,798.540,798.520,0.000,790.600,18,11,168580,267185,\xbb\xa6,\xbb\xc6\xbd\xf0,2026-12-17,1\";\n");
    send_sina(&host, "sina", &sina2);
    let HostCommand::Upsert(s) = next(&host) else {
        panic!()
    };
    let _ = next(&host);
    let v = expanded(&s);
    assert!(has(&v, "10.200") && has(&v, "+2.00%"));

    // 展开首屏查看九宫格全表，点击进入详情态优先拉取新浪 A 股分时；若新浪分时超时，自动回退腾讯分时并保持三位小数不回退。
    present(&host, Some(Presentation::Expanded));
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看平安银行");
    let bank_detail = view_after(&host, "expect sz000001");
    assert!(has(&bank_detail, "10.200") && has(&bank_detail, "+0.200"));
    assert!(step(&host, "fail_minutes").is_none());
    step(&host, "expect sz000001");
    let v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"sz000001":{"data":{"date":"20261217","data":["0930 10.05 10","1000 10.20 15"]}}}}"#,
    );
    assert_eq!(chart_paths(&v), 2);

    // 详情内直接点下一只自选切到腾讯控股验证新浪港股分时及 HKD 深度。
    click(&host, &v, "下一只自选");
    let _ = view_after(&host, "expect 00700");
    let hk_v = view_after(
        &host,
        r#"minutes {"result":{"status":{"code":0},"data":[{"m":"09:30:00","p":"343.4","avg_p":"343.4"},{"m":"10:00:00","p":"341.5","avg_p":"342.1"}]}}"#,
    );
    assert_eq!(chart_paths(&hk_v), 2);
    assert!(has(&hk_v, "HKD") && has_on_page(&hk_v, 1, "342.100"));

    // 详情内继续点下一只自选切到伯克希尔B验证新浪美股北京时间快照已换算为美东 16:00 ET，且第 2 页含总市值与市盈率。
    click(&host, &hk_v, "下一只自选");
    let _ = view_after(&host, "expect brk.b");
    let us_v = view_after(
        &host,
        r#"minutes [{"d":"2026-12-16 09:30:00","c":"569.4900"},{"d":"2026-12-16 16:00:00","c":"577.4000"}]"#,
    );
    assert_eq!(chart_paths(&us_v), 2);
    assert!(
        has(&us_v, "16:00 ET")
            && has(&us_v, "USD")
            && has_on_page(&us_v, 1, "1.23万亿")
            && has_on_page(&us_v, 1, "16.15")
    );

    // 详情内继续点下一只自选切到标普500指数：验证 30 列快照、type=5 五分钟线及美股休市/盘前回退展示上一交易日分时；主备分时皆失败时不锁死 60 秒缓存。
    click(&host, &us_v, "下一只自选");
    let _ = view_after(&host, "expect .inx");
    assert!(step(&host, "fail_minutes").is_none());
    step(&host, "expect us.INX");
    let spx_fail = view_after(&host, "fail_minutes");
    assert!(has(&spx_fail, "暂无分时") && has(&spx_fail, "7310.63"));
    present(&host, None);
    present(&host, Some(Presentation::Expanded));
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看标普500指数");
    let _ = view_after(&host, "expect .inx");
    let spx_v = view_after(
        &host,
        r#"minutes [{"d":"2026-12-15 09:30:00","c":"7199.2600"},{"d":"2026-12-15 16:00:00","c":"7310.6299"}]"#,
    );
    assert_eq!(chart_paths(&spx_v), 2);
    click(&host, &spx_v, "返回自选总览");
    let _ = next(&host);

    // 动态调整刷新间隔为 5 秒，且当新浪快照整体超时时，所有股票自动回退腾讯恢复报价。
    present(&host, None);
    activity::change(&mut host, "interval=5".parse().unwrap());
    step(
        &host,
        "expect_sina sz000001,rt_hk00700,gb_brk$b,gb_inx,bj430047,nf_AU0",
    );
    assert!(step(&host, "fail_sina").is_none());
    step(
        &host,
        "expect sz000001,r_hk00700,r_usBRK.B,r_us.INX,bj430047",
    );
    let fb_v = view_after(&host, "quotes 10.22 4.000");
    step(&host, "delay 5");
    // 回退腾讯收到两位小数 "10.22" 后，平安银行仍保持三位小数 "10.220"！
    assert!(has(&fb_v, "10.220"));
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn qa_edge_cases_concurrent_fallback_hk_index_units_close_skew_and_minute_throttle() {
    // 1. 腾讯源下股票 + 期货并发请求时，若腾讯返回 HTTP 200 空对象 "{}"，不得因 pending_sina 仍在途而漏掉回退。
    let f = fixture(
        r#"[plugins.stocks.settings]
provider = "tencent"
interval = 2
watchlist = [
    {id="bank", code="000001"},
    {id="hsi", code="HSI"},
    {id="oil", code="CL.F"},
]"#,
    );
    let mut host = f.start();
    step(&host, "expect sz000001,r_hkHSI");
    step(&host, "expect_sina hf_CL");
    // 腾讯返回 HTTP 200 "{}"（无有效股票行），此时 hf_CL 的 pending_sina 尚未返回，仍须并发向新浪回退请求股票。
    assert!(step(&host, "quotes_raw {}").is_none());
    step(&host, "expect_sina_fb sz000001,rt_hkHSI");

    // 平安银行一字涨停（卖盘为空 0.000，买一封单 50000 手 -> 委比 +100% / 卖 —）；恒指千港元成交额 ×1000 = 2135亿。
    let mut fb_body = Vec::new();
    fb_body.extend_from_slice(b"var hq_str_sz000001=\"\xc6\xbd\xb0\xb2\xd2\xf8\xd0\xd0,11.000,10.000,11.000,11.000,10.800,11.000,0.000,10000000,110000000.000,5000000,11.000,0,0,0,0,0,0,0,0,0,0.000,0,0,0,0,0,0,0,0,2026-12-17,10:00:00,00\";\n");
    fb_body.extend_from_slice(b"var hq_str_rt_hkHSI=\"HSI,\xba\xe3\xc9\xfa\xd6\xb8\xca\xfd,22043.610,21872.670,22194.420,21929.930,22006.641,133.970,0.610,0.000,0.000,213456564.276,12967509041,0.000,0.000,28056.100,21714.370,2026/12/17,10:00:00\";\n");
    send_sina(&host, "sina_fb", &fb_body);
    let _ = next(&host);
    let mut hf_body = Vec::new();
    hf_body.extend_from_slice(b"var hq_str_hf_CL=\"80.50,,80.49,80.51,81.10,79.80,10:00:00,80.00,80.20,0,1,1,2026-12-17,\xc5\xa6\xd4\xbc\xd4\xad\xd3\xcd,0\";\n");
    send_sina(&host, "sina", &hf_body);
    let _ = next(&host);
    let _ = next(&host);

    // 展开首屏点击进入详情验证涨停单边盘口（买 11.00 / 委比 +100% / 卖 —）。
    present(&host, Some(Presentation::Expanded));
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看平安银行");
    let _ = view_after(&host, "expect sz000001");
    let limit_up_v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"sz000001":{"data":{"date":"20261217","data":["0930 11.00 10","1000 11.00 20"]}}}}"#,
    );
    assert!(
        has_on_page(&limit_up_v, 1, "买 11.00")
            && has_on_page(&limit_up_v, 1, "委比 +100%")
            && has_on_page(&limit_up_v, 1, "卖 —")
    );

    // 2. 返回总览切到 WTI 原油：{"minLine_1d":[]} 合法空分时应保持 60 秒节流（2 秒轮询不风暴重试）；
    //    60 秒后拿到有效分时，再过 60 秒遇到临时网络超时时保留已有分时曲线不闪空，并在下一次轮询立即重试。
    click(&host, &limit_up_v, "返回自选总览");
    let ov = view_after(&host, "no_min");
    click(&host, &ov, "查看WTI原油");
    let _ = view_after(&host, "expect CL");
    let empty_hf = view_after(&host, r#"minutes {"minLine_1d":[]}"#);
    assert!(has(&empty_hf, "暂无分时"));
    step(&host, "tick 1797472802");
    step(&host, "expect sz000001,r_hkHSI");
    step(&host, "expect_sina hf_CL");
    assert!(step(&host, "quotes_raw {}").is_none());
    send_sina(&host, "sina_fb", &fb_body);
    let _ = next(&host);
    send_sina(&host, "sina", &hf_body);
    let _ = next(&host);
    let _ = next(&host);
    // 仅过 2 秒，不得重复请求 CL 分时！
    step(&host, "no_min");

    // 推进到 +65 秒（10:01:05，UTC 1797472865）：触发分时刷新并渲染 3 条曲线。
    step(&host, "tick 1797472865");
    assert!(step(&host, "quotes_raw {}").is_none());
    send_sina(&host, "sina_fb", &fb_body);
    let _ = next(&host);
    let mut hf_body2 = Vec::new();
    hf_body2.extend_from_slice(b"var hq_str_hf_CL=\"80.60,,80.59,80.61,81.10,79.80,10:01:05,80.00,80.20,0,1,1,2026-12-17,\xc5\xa6\xd4\xbc\xd4\xad\xd3\xcd,0\";\n");
    send_sina(&host, "sina", &hf_body2);
    let _ = next(&host);
    let _ = next(&host);
    step(&host, "expect CL");
    let ok_hf = view_after(
        &host,
        r#"minutes {"minLine_1d":[["2026-12-17","80.00","cme","","07:00","80.20","0","0","80.20","2026-12-17 07:00:00"],["10:01","80.60","0","0","80.40","2026-12-17 10:01:00"]]}"#,
    );
    assert_eq!(chart_paths(&ok_hf), 3);

    // 再推进 +65 秒（10:02:10，UTC 1797472930）：分时接口临时超时，须保留当节 3 条曲线，并在下一轮 2 秒 tick 立即重试。
    step(&host, "tick 1797472930");
    assert!(step(&host, "quotes_raw {}").is_none());
    send_sina(&host, "sina_fb", &fb_body);
    let _ = next(&host);
    send_sina(&host, "sina", &hf_body2);
    let _ = next(&host);
    let _ = next(&host);
    step(&host, "expect CL");
    let kept_hf = view_after(&host, "fail_minutes");
    assert_eq!(chart_paths(&kept_hf), 3);
    step(&host, "tick 1797472932");
    assert!(step(&host, "quotes_raw {}").is_none());
    send_sina(&host, "sina_fb", &fb_body);
    let _ = next(&host);
    send_sina(&host, "sina", &hf_body2);
    let _ = next(&host);
    let _ = next(&host);
    step(&host, "expect CL");
    let _ = view_after(
        &host,
        r#"minutes {"minLine_1d":[["2026-12-17","80.00","cme","","07:00","80.20","0","0","80.20","2026-12-17 07:00:00"],["10:02","80.60","0","0","80.42","2026-12-17 10:02:00"]]}"#,
    );

    // 3. 推进到港股收盘后（北京时间 18:35:00，UTC 1797503700）：验证腾讯恒指万港元成交额 ×10000 = 2135亿、
    //    固定 2 位小数（不被 "22006.640" 污染为 3 位），以及切回新浪源时容许同交易日收盘时间戳倒退 >90 秒（18:31 -> 16:09）。
    present(&host, None);
    step(&host, "tick 1797503700");
    // 18:35 仅外盘 CL.F 开市；手动切换 provider 或刷新以触发港股收盘快照。
    send_sina(&host, "sina", &hf_body2);
    let _ = next(&host);
    let _ = next(&host);
    present(&host, Some(Presentation::Expanded));
    let cur_v = view_after(&host, "no_min");
    click(&host, &cur_v, "查看恒生指数");
    let _ = view_after(&host, "expect hkHSI");
    let hsi_v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"hkHSI":{"data":{"date":"20261217","data":["0930 22043.61 0","1600 22006.64 0"]}}}}"#,
    );
    click(&host, &hsi_v, "刷新行情");
    step(&host, "expect sz000001,r_hkHSI");
    step(&host, "expect_sina hf_CL");
    let qt_hsi = r#"{"r_hkHSI":["100","恒生指数","HSI","22006.640","21872.670","22043.610","21345656.4276","0","0","22006.640","0","0","0","0","0","0","0","0","0","22006.640","0","0","0","0","0","0","0","0","0","0.0","2026/12/17 18:31:43","133.970","0.61","22194.420","21929.930","22006.640","21345656.4276","21345656.428","0","0","","0","0","1.21","0","0","Hang Seng Index","0","28056.100","21714.370"]}"#;
    let _ = step(&host, &format!("quotes_raw {qt_hsi}"));
    send_sina(&host, "sina", &hf_body2);
    let _ = next(&host);
    let _ = next(&host);
    step(&host, "expect hkHSI");
    let hsi_qt_v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"hkHSI":{"data":{"date":"20261217","data":["0930 22043.61 0","1600 22006.64 0"]}}}}"#,
    );
    assert!(
        has(&hsi_qt_v, "22006.64")
            && !has(&hsi_qt_v, "22006.640")
            && has_on_page(&hsi_qt_v, 1, "2134.6亿")
            && !has_on_page(&hsi_qt_v, 1, "万股")
    );

    // 切换为新浪行情：新浪恒指收盘时间为 16:09:42（比腾讯 18:31:43 早 8521 秒），且平安银行带昨收 >0 的停牌零现价回退腾讯，新浪鉴权失败亦能整批回退。
    activity::change(&mut host, "provider='sina'".parse().unwrap());
    step(&host, "expect_sina sz000001,rt_hkHSI,hf_CL");
    let mut sina_close = Vec::new();
    // 平安银行昨收 10.000 > 0，但现价 0.000（停牌无成交）-> 单独回退腾讯。
    sina_close.extend_from_slice(b"var hq_str_sz000001=\"\xc6\xbd\xb0\xb2\xd2\xf8\xd0\xd0,0.000,10.000,0.000,0.000,0.000,0.000,0.000,0,0.000,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,2026-12-17,15:00:00,00\";\n");
    sina_close.extend_from_slice(b"var hq_str_rt_hkHSI=\"HSI,\xba\xe3\xc9\xfa\xd6\xb8\xca\xfd,22043.610,21872.670,22194.420,21929.930,22006.641,133.970,0.610,0.000,0.000,213456564.276,12967509041,0.000,0.000,28056.100,21714.370,2026/12/17,16:09:42\";\n");
    sina_close.extend_from_slice(&hf_body2);
    send_sina(&host, "sina", &sina_close);
    let _ = next(&host);
    step(&host, "expect sz000001");
    assert!(step(&host, "quotes 10.15 4.000 20261217150000").is_some());
    let hsi_sina_v = view_after(
        &host,
        r#"minutes {"result":{"status":{"code":0},"data":[{"m":"09:30:00","p":"22043.61","avg_p":"22043.61"},{"m":"16:00:00","p":"22006.64","avg_p":"22010.00"}]}}"#,
    );
    // 休市同交易日跨源不判失败（无“上次报价”），恒指保持 2 位小数、2135亿成交额、129.7亿股成交量，且指数不显示“分时均价”。
    assert!(
        !has(&hsi_sina_v, "上次报价")
            && has(&hsi_sina_v, "收盘")
            && has(&hsi_sina_v, "16:09")
            && has(&hsi_sina_v, "22006.64")
            && has_on_page(&hsi_sina_v, 1, "2134.6亿")
            && has_on_page(&hsi_sina_v, 1, "129.7亿股")
            && has_on_page(&hsi_sina_v, 1, "52周高 / 低")
            && !has_on_page(&hsi_sina_v, 1, "分时均价")
    );

    // 4. 新浪返回 HTTP 200 sys_auth="FAILED" 时，所有股票整批回退腾讯。
    click(&host, &hsi_sina_v, "刷新行情");
    present(&host, None);
    let _ = step(&host, "expect_sina sz000001,rt_hkHSI,hf_CL");
    send_sina(&host, "sina", b"var hq_str_sys_auth=\"FAILED\";\n");
    let _ = next(&host);
    step(&host, "expect sz000001,r_hkHSI");
    assert!(step(&host, "quotes 10.15 4.000 20261217150000").is_some());
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}

#[test]
fn overview_pager_restoration_alert_jump_and_hover_cleanup_on_collapse() {
    let f = fixture(
        r#"[plugins.stocks.settings]
provider = "tencent"
watchlist = [
    {id = "s1", code = "000001", upper = "10.20"},
    {id = "s2", code = "510300"},
    {id = "s3", code = "sh000001"},
    {id = "s4", code = "600519"},
    {id = "s5", code = "601318"},
    {id = "s6", code = "000858"},
    {id = "s7", code = "300750"},
    {id = "s8", code = "600036"},
    {id = "s9", code = "002594"},
    {id = "s10", code = "920001"},
]"#,
    );
    let mut host = f.start();
    step(&host, "quotes 10.10 4.030");

    // 1. 九宫格每页 9 只：第 10 只标的（BJ920001）位于第 2 页；在详情页首尾循环切换上一只/下一只，点返回记住回到第 2 页（initial_page == 1）。
    present(&host, Some(Presentation::Expanded));
    let ov = view_after(&host, "no_min");
    assert!(has_on_page(&ov, 0, "SH600519") && has_on_page(&ov, 1, "BJ920001"));
    click(&host, &ov, "查看BJ920001");
    let detail_10 = view_after(&host, "no_min");
    assert!(has(&detail_10, "10/10"));
    click(&host, &detail_10, "下一只自选");
    let detail_1 = view_after(&host, "expect sz000001");
    assert!(has(&detail_1, "1/10"));
    click(&host, &detail_1, "上一只自选");
    let detail_back_10 = view_after(&host, "no_min");
    assert!(has(&detail_back_10, "10/10"));
    click(&host, &detail_back_10, "返回自选总览");
    let restored = step(&host, "no_min").expect("缺少返回总览快照");
    assert!(matches!(
        &restored.views.expanded.bottom.as_ref().unwrap().kind,
        ViewKind::Pager {
            initial_page: 1,
            ..
        }
    ));

    // 2. 在详情悬停查价期间收起面板，重新展开时须清空悬停读数并回到首屏总览。
    let ov2 = expanded(&restored);
    click(&host, &ov2, "查看平安银行");
    let _ = view_after(&host, "expect sz000001");
    let bank_v = view_after(
        &host,
        r#"minutes {"code":0,"data":{"sz000001":{"data":{"date":"20261217","data":["0930 10.02 10","1000 10.10 15"]}}}}"#,
    );
    hover_chart(&host, &bank_v, Some((0.02, 0.5)));
    let HostCommand::Upsert(hovered) = next(&host) else {
        panic!("缺少悬停快照")
    };
    assert!(has(&expanded(&hovered), "分时 09:30") && has(&expanded(&hovered), "10.02"));
    present(&host, None);
    present(&host, Some(Presentation::Expanded));
    let re_ov = view_after(&host, "no_min");
    assert!(has(&re_ov, "自选总览") && !has(&re_ov, "分时 09:30"));
    click(&host, &re_ov, "查看平安银行");
    let re_bank = view_after(&host, "no_min");
    assert!(!has(&re_bank, "分时 09:30") && has(&re_bank, "10.10"));

    // 3. 收起状态下触发提醒横幅并点击激活，随后展开面板须直达触发标的详情页并拉取分时。
    present(&host, None);
    let a = triggered(&host, "10.25 4.030");
    assert!(host.route(StageEvent::AlertEnded(
        a.id,
        a.revision,
        AlertEndReason::Activated(1)
    )));
    let _ = next(&host);
    present(&host, Some(Presentation::Expanded));
    // 平安银行分时在 60 秒内已缓存，直达详情页应直接看到昨收与分时画布，而非首屏总览。
    let jumped = view_after(&host, "no_min");
    assert!(!has(&jumped, "自选总览") && has(&jumped, "昨收") && chart_paths(&jumped) == 2);
    assert_eq!(host.unload("stocks"), UnloadResult::Exited);
}
