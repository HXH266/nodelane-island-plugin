--[[
==IslandPlugin==
@id          stocks
@name        股票与期货
@description 轮播自选股票、指数与期货，展开查看当日涨跌、分时走势和盘口深度，设置到价和涨跌幅提醒
@version     0.6.0
@author      NodeLane
@api         1
@min_host    0.4.12
@icon        stocks.store/icon.png
@tags        财经 A股 港股 美股 期货 盯盘 自选 行情
==/IslandPlugin==

==Settings==
[watchlist]
type = "custom"
label = "自选列表"
default = [
    { id = "shanghai", code = "sh000001" },
    { id = "shenzhen", code = "sz399001" },
    { id = "chinext", code = "sz399006" },
]

[provider]
type = "select"
label = "股票数据源"
description = "所选源请求失败时自动切换备用源；全球指数和期货固定使用新浪行情。"
default = "sina"
options = [
    { value = "sina", label = "新浪行情" },
    { value = "tencent", label = "腾讯行情" },
]

[interval]
type = "select"
label = "盘中刷新间隔"
description = "仅查询正在开市的市场；休市不轮询，节假日或连续无新报价时自动降为 60 秒。展开时分时图仍按每分钟更新。"
default = 15
options = [
    { value = 2, label = "2 秒" },
    { value = 5, label = "5 秒" },
    { value = 15, label = "15 秒" },
    { value = 30, label = "30 秒" },
]

[columns]
type = "select"
label = "自选总览每行显示"
default = 1
options = [
    { value = 1, label = "1 只 · 完整" },
    { value = 2, label = "2 只" },
    { value = 3, label = "3 只" },
]

[header_height]
type = "slider"
label = "展开态顶栏高度"
description = "总览和详情共用。顶栏不超过 48 DIP 时，总览每页最多显示 4 行，否则显示 3 行。"
default = 44
min = 44
max = 64
step = 4
unit = "DIP"

[auto_rotate]
type = "toggle"
label = "自动轮播自选"
description = "收起时按自选顺序循环显示，展开时暂停。关闭后停在当前标的，点选其他自选可切换。"
default = true

[rotate_interval]
type = "slider"
label = "轮播间隔"
default = 5
min = 2
max = 60
step = 1
unit = "秒"

[discreet]
type = "toggle"
label = "低调模式"
description = "收起时只显示方向与当日涨跌幅，没有当日行情时显示状态。提醒隐藏名称、代码和价格。"
default = false
==/Settings==

==Channels==
quotes = { kind = "activity", label = "自选行情", resident = "on_demand", description = "按需时，有有效盘中报价才自动显示。午休和收盘后仍可查看当日涨跌。" }
threshold = { kind = "alert", label = "到价与涨跌幅", level = "banner", description = "只提醒已设置的条件。点提醒切换关注的标的。" }
==/Channels==
]]
local ffi = require "ffi"
local ui, p, f = island.ui, require "island.presentation", require "island.forms"
local http, json = require "island.http", require "island.json"
local sessions = require "sessions"
local red, green, blue, amber, amber_text, gray = "#FF626D", "#36D69B", "#6AB6FF", "#F6C85FA8", "#F6C85FE0", p.color.secondary
local rows, focus, poll_sec, stock_src, mode, act, alert = {}, 1, 15, "sina"
local detail, detail_page, hover_idx, alert_jump = false, 1, false, false
local pending_qt, pending_sina, minutes, timer, rotation, refresh, open_detail, step_detail, cancel_minutes

ffi.cdef [[
    int __stdcall MultiByteToWideChar(uint32_t page, uint32_t flags, const char *bytes, int count,
                                      uint16_t *wide, int capacity);
    int __stdcall WideCharToMultiByte(uint32_t page, uint32_t flags, const uint16_t *wide, int count,
                                      char *bytes, int capacity, const char *fallback, int *used);
]]
local kernel = ffi.load("kernel32")
local wide_buf, utf8_buf = ffi.new("uint16_t[96]"), ffi.new("char[288]")

local function gbk_to_utf8(s)
    if type(s) ~= "string" or s == "" or #s > 80 then return end
    local wn = kernel.MultiByteToWideChar(936, 8, s, #s, wide_buf, 96)
    if wn <= 0 then return end
    local un = kernel.WideCharToMultiByte(65001, 0, wide_buf, wn, utf8_buf, 288, nil, nil)
    if un > 0 then return ffi.string(utf8_buf, un) end
end

local function civil_ts(y, m, d, hh, mm, ss)
    y = y - (m <= 2 and 1 or 0)
    local era = math.floor(y / 400)
    local yoe = y - era * 400
    local doy = math.floor((153 * (m + (m > 2 and -3 or 9)) + 2) / 5) + d - 1
    local doe = yoe * 365 + math.floor(yoe / 4) - math.floor(yoe / 100) + doy
    return (era * 146097 + doe - 719468) * 86400 + hh * 3600 + mm * 60 + ss
end

local function is_us_dst(utc)
    -- 美东夏令时从三月第二个周日 07:00 UTC 到十一月首个周日 06:00 UTC，不依赖电脑时区。
    local d = os.date("!*t", utc)
    local sunday = d.day - d.wday + 1
    if d.wday == 1 and d.hour < (d.month == 3 and 7 or 6) then sunday = sunday - 7 end
    return d.month > 3 and d.month < 11 or d.month == 3 and sunday >= 8 or d.month == 11 and sunday < 1
end

local function eastern(utc)
    return utc - (is_us_dst(utc) and 4 or 5) * 3600
end

local function is_uk_dst(utc)
    -- 英国夏令时从三月最后一个周日 01:00 UTC 到十月最后一个周日 01:00 UTC。
    local d = os.date("!*t", utc)
    local sunday = d.day - d.wday + 1
    if d.wday == 1 and d.hour < 1 then sunday = sunday - 7 end
    return d.month > 3 and d.month < 10 or d.month == 3 and sunday >= 25 or d.month == 10 and sunday < 25
end

local function london(utc)
    return utc + (is_uk_dst(utc) and 1 or 0) * 3600
end

-- 交易所时段（当地分钟）。夜盘跨零点时段在分时归一化中用 +1440 表示次日凌晨。
local cn = { kind = "stock", quick = 3, segs = {{570, 690}, {780, 900}},
    axis = {"09:30", "11:30 / 13:00", "15:00"}, stamp = "^(%d%d%d%d)(%d%d)(%d%d)(%d%d)(%d%d)(%d%d)$" }
local hk = { kind = "stock", quick = 3, segs = {{570, 720}, {780, 960}}, extra = 10,
    axis = {"09:30", "12:00 / 13:00", "16:00"}, stamp = "^(%d%d%d%d)/(%d%d)/(%d%d) (%d%d):(%d%d):(%d%d)$" }
local us = { kind = "stock", quick = 3, segs = {{570, 960}},
    axis = {"09:30", "美东时间", "16:00"}, stamp = "^(%d%d%d%d)%-(%d%d)%-(%d%d) (%d%d):(%d%d):(%d%d)$" }
-- 新浪日本指数快照和分时都用北京时间（东京时间减一小时）。
local jp = { kind = "stock", global = true, quick = 3, segs = {{480, 630}, {690, 870}},
    axis = {"08:00", "10:30 / 11:30", "14:30"} }
local jp_symbols = { N225 = "gi_NKY", TOPIX = "gi_TOPIX" }

local cffex_idx = { kind = "nf", cffex = true, quick = 2, segs = {{570, 690}, {780, 900}},
    axis = {"09:30", "11:30 / 13:00", "15:00"} }
local cffex_bond = { kind = "nf", cffex = true, quick = 0.5, segs = {{570, 690}, {780, 915}},
    axis = {"09:30", "11:30 / 13:00", "15:15"} }
local cn_day = { kind = "nf", quick = 3, segs = {{540, 615}, {630, 690}, {810, 900}},
    axis = {"09:00", "11:30 / 13:30", "15:00"} }
local cn_23 = { kind = "nf", quick = 3, night = {1260, 1380}, pivot = 1080,
    segs = {{1260, 1380}, {540, 615}, {630, 690}, {810, 900}}, axis = {"21:00", "23:00 / 09:00", "15:00"} }
local cn_01 = { kind = "nf", quick = 2, night = {1260, 1500}, pivot = 1080,
    segs = {{1260, 1500}, {540, 615}, {630, 690}, {810, 900}}, axis = {"21:00", "01:00 / 09:00", "15:00"} }
local cn_0230 = { kind = "nf", quick = 2, night = {1260, 1590}, pivot = 1080,
    segs = {{1260, 1590}, {540, 615}, {630, 690}, {810, 900}}, axis = {"21:00", "02:30 / 09:00", "15:00"} }

local hf_cme = { kind = "hf", quick = 2, zone = "cme", span = 1380 }
local hf_ice = { kind = "hf", quick = 2, zone = "ldn", span = 1320 }
local hf_lme = { kind = "hf", quick = 2, zone = "ldn", span = 1080 }
local hf_hsi = { kind = "hf", quick = 2, night = {1035, 1620}, pivot = 1005,
    segs = {{1035, 1620}, {555, 720}, {780, 990}}, axis = {"17:15", "03:00 / 09:15", "16:30"} }
local hf_a50 = { kind = "hf", quick = 2, night = {1020, 1755}, pivot = 1005,
    segs = {{1020, 1755}, {540, 995}}, axis = {"17:00", "05:15 / 09:00", "16:35"} }

-- 旧自选和手填代码不依赖联网解析。这里仅保留兼容时段、简称、单位及快捷档位，
-- 搜索新增的品种走交易所时段和快照验证，不要求在这些表里登记。
local nf_defs = {}
for _, group in ipairs {
    { cffex_idx, nil, "IF:沪深300 IH:上证50 IC:中证500 IM:中证1000" },
    { cffex_bond, "CNY", "TS:2年国债 TF:5年国债 T:10年国债 TL:30年国债" },
    { cn_0230, "CNY", "AU:沪金 AG:沪银 SC:原油" },
    { cn_01, "CNY", "CU:沪铜 BC:国际铜 AL:沪铝 AD:铝合金 AO:氧化铝 ZN:沪锌 PB:沪铅 NI:沪镍 SN:沪锡 SS:不锈钢" },
    { cn_23, "CNY", "RB:螺纹钢 HC:热卷 BU:沥青 FU:燃油 LU:低硫燃油 RU:橡胶 NR:20号胶 BR:合成橡胶 SP:纸浆 OP:双胶纸 CM:瓦楞纸 "
        .. "I:铁矿石 J:焦炭 JM:焦煤 A:豆一 B:豆二 M:豆粕 Y:豆油 P:棕榈油 C:玉米 CS:淀粉 L:塑料 V:PVC PP:聚丙烯 EB:苯乙烯 EG:乙二醇 PG:液化气 RR:粳米 BZ:纯苯 "
        .. "TA:PTA MA:甲醇 FG:玻璃 SA:纯碱 SH:烧碱 PX:对二甲苯 PR:瓶片 PF:短纤 PL:丙烯 SO:葵花油 CF:棉花 CY:棉纱 SR:白糖 OI:菜油 RM:菜粕" },
    { cn_day, "CNY", "LC:碳酸锂 SI:工业硅 PS:多晶硅 PT:广期铂 PD:广期钯 LI:氢氧化锂 WR:线材 LH:生猪 LG:原木 JD:鸡蛋 FB:纤维板 BB:胶合板 "
        .. "AP:苹果 CJ:红枣 PK:花生 UR:尿素 SF:硅铁 SM:锰硅 RS:菜籽" },
    { cn_day, nil, "EC:欧线" },
} do
    for var, short in group[3]:gmatch("([A-Z]+):(%S+)") do
        nf_defs[var] = { market = group[1], unit = group[2], short = short }
    end
end

local hf_defs = {}
for _, group in ipairs {
    { hf_cme, "USD", "GC:纽约黄金 SI:纽约白银 HG:美铜 XPT:纽约铂金 XPD:纽约钯金 CL:WTI原油 NG:美天然气 "
        .. "S:美豆 C:美玉米 W:美麦 BO:美豆油 SM:美豆粕 CT:美棉 KC:美咖啡" },
    { hf_cme, nil, "NQ:纳指100期货 ES:标普期货 YM:道指期货 NK:日经期货" },
    { hf_ice, "USD", "OIL:布伦特原油" },
    { hf_lme, "USD", "CAD:伦铜 AHD:伦铝 ZSD:伦锌 NID:伦镍 PBD:伦铅 SND:伦锡" },
    { hf_hsi, nil, "HSI:恒指期货" },
    { hf_a50, nil, "CHA50CFD:富时A50:A50.F" },
} do
    for entry in group[3]:gmatch("%S+") do
        local sym, short, disp = entry:match("^([A-Z0-9]+):([^:]+):?(.*)$")
        hf_defs[sym] = { market = group[1], unit = group[2], short = short, disp = disp ~= "" and disp or (sym .. ".F") }
    end
end

local hf_alias = {
    WTI = "CL", USOIL = "CL", BRENT = "OIL", UKOIL = "OIL",
    A50 = "CHA50CFD", CN50 = "CHA50CFD", CHA50 = "CHA50CFD",
    XAU = "GC", XAG = "SI", ZS = "S", ZC = "C", ZW = "W",
    LMECU = "CAD", LMEAL = "AHD", LMEZN = "ZSD", LMENI = "NID", LMEPB = "PBD", LMESN = "SND",
}

-- 同一标的的不同写法共用分时、提醒和去重键。六位数字仍按沪深京原规则识别。
local function symbol(value)
    if type(value) ~= "string" or #value > 32 then return end
    local raw = value:match("^%s*(.-)%s*$")
    local prefix, code = raw:lower():match("^(%a*)(%d%d%d%d%d%d)$")
    if code then
        if prefix == "" then
            if code:match("^[56]") then prefix = "sh"
            elseif code:match("^[48]") or code:match("^92") then prefix = "bj"
            elseif code:match("^[013]") then prefix = "sz" end
        end
        if prefix == "sh" or prefix == "sz" or prefix == "bj" then return prefix .. code end
        return
    end
    local s = raw:upper()
    local hk_num = s:match("^HK%.?(%d+)$") or s:match("^(%d+)%.HK$") or s:match("^(%d%d%d%d%d?)$")
    if hk_num and #hk_num <= 5 and tonumber(hk_num) > 0 then return ("hk%05d"):format(tonumber(hk_num)) end
    local hk_idx = s:match("^HK%.?([A-Z]+)$") or s:match("^([A-Z]+)%.HK$") or s
    if hk_idx == "HSI" or hk_idx == "HSTECH" or hk_idx == "HSCEI" then return "hk" .. hk_idx end
    if jp_symbols[s] then return jp_symbols[s] end
    local gi = s:match("^GI_([A-Z0-9]+)$")
    if gi then return "gi_" .. gi end

    -- 仅放行指定的裸代码，避免把 CL、SI、ES 等美股误认成期货；显式 NQ.US 仍走美股。
    if s == "CHA50CFD" or s == "NQ" then return "hf_" .. s end
    local hf_raw = s:match("^HF_([A-Z0-9]+)$") or s:match("^([A-Z0-9]+)%.F$")
    if hf_raw then
        local target = hf_alias[hf_raw] or hf_raw
        if hf_defs[target] or s:match("^HF_") then return "hf_" .. target end
        return
    end

    -- 国内期货：品种字母 + 0（主连）或 4 位年月（如 AU2702、FG2705、IF2701），兼容 nf_ 前缀。
    local nf_body = s:match("^NF_([A-Z]+%d+)$") or s
    local nf_var, nf_tail = nf_body:match("^([A-Z][A-Z]?)(%d+)$")
    if nf_var and (nf_defs[nf_var] or s:match("^NF_")) then
        local month = nf_tail:match("^%d%d(%d%d)$")
        if nf_tail == "0" or (month and month >= "01" and month <= "12") then
            return "nf_" .. nf_var .. nf_tail
        end
        return
    end

    -- 仅把显式的 usAAPL、US.AAPL 和 AAPL.US 识别为带市场标记，保留 USB、USO 等完整代码。
    local ticker = raw:match("^us([A-Z].*)$") or s:match("^US%.(.+)$") or s:match("^(.+)%.US$") or s
    ticker = ticker:upper():gsub("%-", ".")
    local idx = ticker:gsub("^%.", "")
    if idx == "DJI" or idx == "INX" or idx == "IXIC" or idx == "NDX" then return "us." .. idx end
    if #ticker <= 5 and ticker:match("^[A-Z]+$") or #ticker <= 6 and ticker:match("^[A-Z]+%.[A-Z]$") then
        return "us" .. ticker
    end
end

local function display(code, ticker)
    if code:sub(1, 3) == "gi_" then
        if type(ticker) == "string" and #ticker <= 24 and ticker:match("^[A-Z0-9]+$") then return ticker end
        return code == "gi_NKY" and "N225" or code:sub(4)
    end
    if code:sub(1, 3) == "nf_" then return code:sub(4) end
    if code:sub(1, 3) == "hf_" then
        local def = hf_defs[code:sub(4)]
        return def and def.disp or (code:sub(4) .. ".F")
    end
    local prefix = code:sub(1, 2)
    if prefix == "hk" or prefix == "us" then return code:sub(3):gsub("^%.", "") .. "." .. prefix:upper() end
    return code:upper()
end

-- 所有标的都有新浪代码，仅双源标的提供腾讯代码，首选源和失败回退共用这一判断。
local function meta_for(code, info)
    local kind = code:sub(1, 3)
    if kind == "gi_" or kind == "nf_" or kind == "hf_" then
        -- 动态标的按保存时的源代码加载，目录更新不得悄悄替换已设提醒的合约。
        local market = type(info) == "table" and info.key == code and sessions.market(code, info) or nil
        if kind == "gi_" then
            if market then market.global = true
            elseif code == "gi_NKY" or code == "gi_TOPIX" then market = jp end
            return market, "znb_" .. code:sub(4)
        end
        local def
        if kind == "nf_" then def = nf_defs[code:match("^nf_([A-Z]+)")]
        else def = hf_defs[code:sub(4)] end
        if def then
            if not market or market.cffex ~= def.market.cffex then market = def.market
            else market.quick = def.market.quick end
        end
        return market, code, nil, def
    end
    local prefix = code:sub(1, 2)
    local market = prefix == "hk" and hk or prefix == "us" and us or cn
    -- 腾讯港美股批量报价用 r_ 前缀；新浪实时港股用 rt_hk，美股用小写 gb_ 且类别股点号转 $。
    local qt_key = market == cn and code or "r_" .. code
    local sina_key
    if market == cn then sina_key = code
    elseif market == hk then sina_key = "rt_" .. code
    else
        local sub = code:sub(3):lower()
        sina_key = "gb_" .. (sub:sub(1, 1) == "." and sub:sub(2) or sub:gsub("%.", "$"))
    end
    return market, sina_key, qt_key
end

local function limit(value, max)
    if type(value) ~= "string" or #value > 10 or not value:match("^%d+%.?%d*$") then return end
    local n = tonumber(value)
    if n and n > 0 and n <= max and not value:find("%.%d%d%d%d") then return n end
end

local function rules(v)
    return limit(v.upper, 999999), limit(v.lower, 999999), limit(v.swing, 100)
end

local function saved_name(v)
    if type(v.name) == "string" and #v.name <= 240 and v.name:find("%S") and not v.name:find("%c") then return v.name end
end

local function validate(v)
    local code = symbol(v.code)
    if not code or not meta_for(code, v.info) then return { code = "请检查代码，或在自选列表中搜索添加" } end
    local saved = false
    for _, other in ipairs(island.settings.watchlist) do
        if other.id == v.id then saved = true
        elseif symbol(other.code) == code then return { code = "已在自选中" } end
    end
    if not saved and #island.settings.watchlist >= 24 then return "最多添加 24 只自选" end
    local upper, lower, swing = rules(v)
    if v.upper ~= "" and not upper then return { upper = "请输入正数，最多三位小数" } end
    if v.lower ~= "" and not lower then return { lower = "请输入正数，最多三位小数" } end
    if lower and upper and lower >= upper then return { lower = "下限必须低于上限" } end
    if v.swing ~= "" and (not swing or v.swing:find("%.%d%d%d")) then
        return { swing = "请输入大于 0 且不超过 100 的百分数，最多两位小数" }
    end
end

local watchlist = f.entities {
    key = "watchlist", title = "自选与提醒", add_label = "手动输入代码", add_style = "secondary",
    reorderable = true, toggleable = true,
    item = function(v)
        local code, labels = symbol(v.code), {}
        if not code then return { title = "请检查代码" } end
        local name, upper, lower, swing = saved_name(v), rules(v)
        for _, row in ipairs(rows) do
            if row.code == code and row.q then name = row.q.name end
        end
        name = (name and name .. "   " or "") .. display(code, v.ticker)
        if upper then labels[#labels + 1] = "涨至 " .. upper end
        if lower then labels[#labels + 1] = "跌至 " .. lower end
        if swing then labels[#labels + 1] = "±" .. swing .. "%" end
        return { title = name, subtitle = #labels > 0 and table.concat(labels, "   ") or "仅看行情" }
    end,
    editor = f.form { title = "自选与提醒", validate = validate, fields = {
        f.text("code", "证券代码", { required = true, placeholder = "如 600519、00700、AAPL、AU0、IF2701、GC.F",
            disabled_when = saved_name }),
        f.text("upper", "价格涨至", { placeholder = "按报价币种，留空不提醒" }),
        f.text("lower", "价格跌至", { placeholder = "按报价币种，留空不提醒" }),
        f.text("swing", "日涨跌幅达到（%）", { placeholder = "如 3 表示上涨或下跌 3%，留空关闭" }),
    } },
}
local verify
island.preferences { mount = function(ctx)
    local search, list, close = require("search")(ctx, watchlist, symbol, display, gbk_to_utf8, verify)
    local page
    page = f.page { close = close, tabs = {
    { id = "watch", title = "自选列表", children = {
        function() return search(page.actions) end, list,
        island.prefs.settings_section { keys = { "columns", "header_height", "auto_rotate", "rotate_interval",
            "discreet", "provider", "interval" } },
        island.prefs.row { title = "在线搜索",
            description = "搜索词会发给新浪、腾讯和东方财富，结果合并官网补充目录。添加时验证行情和交易时段，添加后可在「自选与提醒」中编辑提醒。" },
        island.prefs.row { title = "股票、指数与国内外期货可混排，最多 24 只",
            description = "A 股如 600519（上证指数 sh000001），港股如 00700，美股如 AAPL。日本指数填 N225、TOPIX。国内期货主连填 0、合约填 4 位年月（如 AU0、FG2705、IF2701）；外盘期货加 .F（如 GC.F、CL.F、A50.F），纳指 100 期货也可直接填 NQ。" },
        island.prefs.row { title = "按各市场交易节轮询，期货按昨结计涨跌幅",
            description = "沪深京、港美股支持新浪与腾讯双源自动回退，全球指数和期货查新浪行情。首次报价不提醒，每个条件每个方向每交易节最多一次。无条件时点铃铛可按品种档位临时盯盘（国债 ±0.5%、股指与贵金属及外盘 ±2%、其余 ±3%）。" },
    } },
    { id = "codes", title = "代码速查", children = {
        island.prefs.row { title = "沪深京、港股、美股与全球指数",
            description = "沪深京：600519、510300、920001；指数：sh000001（上证）、sz399001（深成）、sz399006（创业板）。港股：00700、HSI、HSTECH。美股：AAPL、BRK.B、IXIC、NDX、INX、DJI。日本指数：N225 日经 225、TOPIX 东证指数（北京时间）。" },
        island.prefs.row { title = "国内期货 · 金属、能源与黑色（0 为主连，或填 4 位年月如 AU2702）",
            description = "贵金属与有色：AU0 沪金、AG0 沪银、CU0 沪铜、AL0 沪铝、AD0 铝合金、AO0 氧化铝、ZN0 沪锌、NI0 沪镍、SN0 沪锡。能源与黑色：SC0 原油、FU0 燃油、LU0 低硫燃油、RB0 螺纹钢、HC0 热卷、I0 铁矿石、J0 焦炭、JM0 焦煤、EC0 集运欧线。" },
        island.prefs.row { title = "国内期货 · 化工、新能源、农产品与中金所",
            description = "化工与广期：TA0 PTA、MA0 甲醇、FG0 玻璃、SA0 纯碱、SH0 烧碱、RU0 橡胶、V0 PVC、PP0 聚丙烯、LC0 碳酸锂、SI0 工业硅、PS0 多晶硅。农产品：M0 豆粕、Y0 豆油、P0 棕榈油、OI0 菜油、RM0 菜粕、C0 玉米、CF0 棉花、SR0 白糖、LH0 生猪、AP0 苹果。中金所：IF0 沪深300、IH0 上证50、IC0 中证500、IM0 中证1000、TS0/TF0/T0/TL0 国债。" },
        island.prefs.row { title = "常用外盘期货（加 .F 后缀，兼容 hf_ 前缀）",
            description = "贵金属与有色：GC.F 纽约黄金、SI.F 纽约白银、HG.F 美铜、XPT.F 铂金、XPD.F 钯金、CAD.F 伦铜、AHD.F 伦铝、NID.F 伦镍。能源与农产品：CL.F（或 WTI.F）WTI 原油、OIL.F（或 BRENT.F）布伦特原油、NG.F 美天然气、S.F 美豆、C.F 美玉米、W.F 美麦。股指：A50.F 富时中国 A50、HSI.F 恒指期货、NQ（或 NQ.F）纳指 100 期货、ES.F 标普期货、YM.F 道指期货、NK.F 日经期货。" },
    } },
    } }(ctx)
    return page
end }

local function market_clock(market, utc)
    if market.zone then
        -- CME 按美东 18:00 切交易节（+6h 对齐零点）；ICE / LME 按伦敦 01:00 切交易节（-1h 对齐零点）。
        local bj = utc + 8 * 3600
        local shifted = market.zone == "cme" and (eastern(utc) + 6 * 3600) or (london(utc) - 3600)
        local h = os.date("!*t", shifted)
        local sec = shifted % 86400
        local workday = h.wday > 1 and h.wday < 7
        local finish = market.span * 60 + 60
        local live = workday and sec < finish
        local label = live and "盘中" or workday and "盘间" or "休市"
        local wait = live and (finish - sec) or (86400 - sec)
        return { day = os.date("!%Y%m%d", bj), session = os.date("!%Y%m%d", shifted),
            ts = bj, seg_start = bj - sec, live = live, label = label, wait = wait }
    end

    return sessions.clock(market, market == us and eastern(utc) or utc + 8 * 3600)
end

local function clock(market, utc)
    local now = market_clock(market, utc)
    -- 行情源在时段结束后仍有一分钟补报末笔。按时退出盘中，补报不触发提醒。
    if now.live then
        if now.wait > 60 then
            now.wait = now.wait - 60
        else
            now.live, now.closing = false, true
            now.label = market_clock(market, utc + now.wait).label
        end
    end
    return now
end

local function quote_session(market, ts)
    if market.zone then
        local utc = ts - 8 * 3600
        local shifted = market.zone == "cme" and (eastern(utc) + 6 * 3600) or (london(utc) - 3600)
        return os.date("!%Y%m%d", shifted)
    end
    return sessions.session(market, ts)
end

local function decode(reply)
    if not reply or reply.status ~= 200 then return end
    local data = json.decode(reply.body)
    if type(data) == "table" then return data end
end

local function price(value)
    local n = tonumber(value)
    if n and n > 0 and n < 1000000 then return n end
end

local function pos_num(value)
    local n = tonumber(value)
    if n and n > 0 and n < 1e16 then return n end
end

local function decimals(value)
    return tostring(value):match("%.%d%d%d$") and 3 or 2
end

local function fut_decimals(...)
    for i = 1, select("#", ...) do
        local s = select(i, ...)
        if type(s) == "string" and s:match("%.%d%d[1-9]") then return 3 end
    end
    return 2
end

local function valid_ymd_hms(Y, M, D, hh, mm, ss)
    local y, m, d, h, mi, s = tonumber(Y), tonumber(M), tonumber(D), tonumber(hh), tonumber(mm), tonumber(ss)
    -- Windows 的 os.date 不接受越界时间；无效日期也不能滚入下一交易日。
    if y and y >= 1971 and y <= 2999 and m and m >= 1 and m <= 12 and d and d >= 1 and d <= 31
        and h and h <= 23 and mi and mi <= 59 and s and s <= 59 then
        if d > 28 and os.date("!*t", civil_ts(y, m, d, 0, 0, 0)).month ~= m then return end
        return y, m, d, h, mi, s
    end
end

local function quote(row, v)
    -- 腾讯 JSON 沿用行情串的字段次序，Lua 下标从 1 开始。停牌空价、错码和残缺行单独丢弃。
    if type(v) ~= "table" or type(v[3]) ~= "string" or #v[3] > 16 or type(v[2]) ~= "string" or #v[2] > 80
        or not v[2]:find("%S") or v[2]:find("%c") or type(v[31]) ~= "string" then return end
    local market, code = row.market, row.code:sub(3)
    -- 仅去掉交易所后缀，保留 BRK.B 的类别和 .IXIC 的前导点。
    if v[3] ~= code and not (market == us and v[3]:match("^(.+)%.[A-Z]+$") == code) then return end
    local y, m, d, hh, mm, ss = valid_ymd_hms(v[31]:match(market.stamp))
    local last, prev, open, high, low = price(v[4]), price(v[5]), price(v[6]), price(v[34]), price(v[35])
    -- 港股按盘价可能高于当日最高成交价或低于最低成交价，改用最近成交价核对高低区间。
    local trade = market == hk and price(v[36]) or last
    local pct, volume = tonumber(v[33]), tonumber(v[7])
    if not y or not last or not prev or not open or not high
        or not low or low > trade or high < trade or not (pct and pct >= -100 and pct < math.huge)
        or not (volume and volume > 0) then return end
    -- 美股低价股可能用未舍入价格计算涨跌幅，容许现价和昨收各半个末位的误差。
    local ratio, tolerance = 1 + pct / 100, prev * 0.0002
    local d4 = decimals(v[4])
    if market == us then
        tolerance = tolerance + (10^(-d4) + ratio * 10^(-decimals(v[5]))) / 2
    end
    if math.abs(last - prev * ratio) > tolerance then return end
    -- 港股另有人民币及美元柜台，指数不标货币。
    local unit = market == hk and code:match("^%d") and v[76] or market == us and code:sub(1, 1) ~= "." and v[36]
    if unit ~= "HKD" and unit ~= "USD" and unit ~= "CNY" then unit = nil end
    local is_idx = market == cn and ((row.code:sub(1, 2) == "sh" and code:match("^000"))
        or code:match("^399") or code:match("^899"))
        or market == hk and not code:match("^%d")
        or market == us and code:sub(1, 1) == "."
    local is_fund = market == cn and not is_idx and (row.code:match("^sh5") or row.code:match("^sz1"))
    local digits = is_idx and 2 or is_fund and 3 or math.max(d4, decimals(v[5]), decimals(v[6]), decimals(v[34]), decimals(v[35]))
    local bid, ask, bid_vol, ask_vol, book_b, book_a
    if not is_idx then
        bid, bid_vol = price(v[10]), pos_num(v[11])
        ask, ask_vol = price(v[20]), pos_num(v[21])
        if market == cn then
            local sb, sa = 0, 0
            for idx = 11, 19, 2 do sb = sb + (pos_num(v[idx]) or 0) end
            for idx = 21, 29, 2 do sa = sa + (pos_num(v[idx]) or 0) end
            if sb + sa > 0 then book_b, book_a = sb, sa end
        end
    end
    local turnover = pos_num(v[38])
    if (market == cn or (market == hk and is_idx)) and turnover then turnover = turnover * 10000 end
    local mcap = not is_idx and pos_num(v[46])
    if mcap then mcap = mcap * 1e8 end
    local wk52_h = market ~= cn and price(v[49]) or nil
    local wk52_l = market ~= cn and price(v[50]) or nil
    if wk52_h and wk52_l and wk52_h <= wk52_l then wk52_h, wk52_l = nil, nil end
    local ts = civil_ts(y, m, d, hh, mm, ss)
    local day = ("%04d%02d%02d"):format(y, m, d)
    return { name = v[2], last = last, prev = prev, open = open, high = high, low = low, pct = pct,
        amp = (high - low) / prev * 100,
        vol = not (market == hk and is_idx) and (market == cn and volume or pos_num(v[37]) or volume) or nil,
        turnover = not (market == us and is_idx) and turnover or nil,
        turnover_rate = not is_idx and market ~= hk and pos_num(v[39]) or nil,
        pe = not is_idx and pos_num(v[40]) or nil, mcap = mcap,
        avg = market == cn and not is_idx and price(v[52]) or nil,
        limit_up = market == cn and not is_idx and price(v[48]) or nil,
        limit_down = market == cn and not is_idx and price(v[49]) or nil,
        wk52_h = wk52_h, wk52_l = wk52_l,
        bid = bid, ask = ask, bid_vol = bid_vol, ask_vol = ask_vol, book_b = book_b, book_a = book_a,
        day = day, session = day, ts = ts, time = ("%02d:%02d"):format(hh, mm) .. (market == us and " ET" or ""),
        digits = digits, unit = unit, is_idx = is_idx, src = "qt" }
end

local function split_csv(s)
    local out, pos = {}, 1
    while true do
        local at = s:find(",", pos, true)
        if not at then out[#out + 1] = s:sub(pos); return out end
        out[#out + 1] = s:sub(pos, at - 1)
        pos = at + 1
    end
end

local function parse_sina_body(reply)
    if not reply or reply.status ~= 200 or type(reply.body) ~= "string" or #reply.body > 262144 then return end
    local map = {}
    for key, val in reply.body:gmatch('hq_str_([%w_$]+)="([^"\r\n]*)"') do
        if val ~= "" then map[key] = split_csv(val) end
    end
    return map
end

local function sina_stock_quote(row, f)
    if type(f) ~= "table" then return end
    local market, code = row.market, row.code:sub(3)
    local name, last, prev, open, high, low, ts, day, time, digits, unit, is_idx
    local vol, turnover, turnover_rate, pe, mcap, wk52_h, wk52_l, bid, ask, bid_vol, ask_vol, book_b, book_a
    if market == cn then
        if #f < 32 then return end
        name = gbk_to_utf8(f[1])
        open, prev, last, high, low = price(f[2]), price(f[3]), price(f[4]), price(f[5]), price(f[6])
        local Y, M, D = f[31]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
        local hh, mm, ss = f[32]:match("^(%d%d):(%d%d):(%d%d)$")
        local y, m, d, h, mi, s = valid_ymd_hms(Y, M, D, hh, mm, ss)
        local raw_vol = pos_num(f[9])
        if not y or not raw_vol then return end
        is_idx = (row.code:sub(1, 2) == "sh" and code:match("^000"))
            or code:match("^399") or code:match("^899")
        -- 新浪仅上证指数按手返回成交量，其余沪深京个股、基金与深市指数均为股。
        local lot_div = row.code:match("^sh000") and 1 or 100
        vol, turnover = raw_vol / lot_div, pos_num(f[10])
        if not is_idx then
            bid, ask = price(f[7]), price(f[8])
            local b1, a1 = pos_num(f[11]), pos_num(f[21])
            bid_vol, ask_vol = b1 and b1 / 100, a1 and a1 / 100
            local sb, sa = 0, 0
            for idx = 11, 19, 2 do sb = sb + (pos_num(f[idx]) or 0) end
            for idx = 21, 29, 2 do sa = sa + (pos_num(f[idx]) or 0) end
            if sb + sa > 0 then book_b, book_a = sb / 100, sa / 100 end
        end
        local is_fund = not is_idx and (row.code:match("^sh5") or row.code:match("^sz1"))
        digits = is_idx and 2 or is_fund and 3 or fut_decimals(f[4], f[3], f[2], f[5], f[6])
        ts = civil_ts(y, m, d, h, mi, s)
        day, time = ("%04d%02d%02d"):format(y, m, d), ("%02d:%02d"):format(h, mi)
    elseif market == hk then
        if #f < 19 then return end
        name = gbk_to_utf8(f[2])
        open, prev, high, low, last = price(f[3]), price(f[4]), price(f[5]), price(f[6]), price(f[7])
        local Y, M, D = f[18]:match("^(%d%d%d%d)/(%d%d)/(%d%d)$")
        local hh, mm, ss = f[19]:match("^(%d%d):(%d%d):(%d%d)$")
        local y, m, d, h, mi, s = valid_ymd_hms(Y, M, D, hh, mm, ss)
        vol = pos_num(f[13])
        if not y or not vol then return end
        is_idx = not code:match("^%d")
        if not is_idx then bid, ask, unit, pe = price(f[10]), price(f[11]), "HKD", pos_num(f[14]) end
        turnover = pos_num(f[12])
        if is_idx and turnover then turnover = turnover * 1000 end
        wk52_h, wk52_l = price(f[16]), price(f[17])
        digits = not is_idx and 3 or 2
        ts = civil_ts(y, m, d, h, mi, s)
        day, time = ("%04d%02d%02d"):format(y, m, d), ("%02d:%02d"):format(h, mi)
    elseif market.global then
        -- 全球指数第 5、6 列可能为空或过时，取第 7、8 列的日期和时间；不要求成交量。
        if #f < 12 then return end
        name = gbk_to_utf8(f[1])
        last, open, prev, high, low = price(f[2]), price(f[9]), price(f[10]), price(f[11]), price(f[12])
        local Y, M, D = f[7]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
        local hh, mm, ss = f[8]:match("^(%d%d):(%d%d):(%d%d)$")
        local y, m, d, h, mi, s = valid_ymd_hms(Y, M, D, hh, mm, ss)
        if not y then return end
        digits, is_idx = 2, true
        ts = civil_ts(y, m, d, h, mi, s)
        day, time = ("%04d%02d%02d"):format(y, m, d), ("%02d:%02d"):format(h, mi)
    else
        -- 标普与道指快照为 30 列（省略末尾成交额），个股与纳指为 31–38 列。
        if #f < 27 then return end
        name = gbk_to_utf8(f[1])
        last, open, high, low, prev = price(f[2]), price(f[6]), price(f[7]), price(f[8]), price(f[27])
        local Y, M, D, hh, mm, ss = f[4]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d) (%d%d):(%d%d):(%d%d)$")
        local y, m, d, h, mi, s = valid_ymd_hms(Y, M, D, hh, mm, ss)
        vol = pos_num(f[11])
        if not y or not vol then return end
        is_idx = code:sub(1, 1) == "."
        if not is_idx then
            unit, mcap, pe, turnover = "USD", pos_num(f[13]), pos_num(f[15]), pos_num(f[31])
            local shares = pos_num(f[20])
            if shares and shares > 0 then turnover_rate = vol / shares * 100 end
        end
        wk52_h, wk52_l = price(f[9]), price(f[10])
        digits = last and last < 1 and fut_decimals(f[2], f[27], f[6], f[7], f[8]) or 2
        -- 新浪美股快照时间固定为北京时间，换算回美东时钟以对齐交易日与提醒去重。
        ts = eastern(civil_ts(y, m, d, h, mi, s) - 8 * 3600)
        local et = os.date("!*t", ts)
        day = ("%04d%02d%02d"):format(et.year, et.month, et.day)
        time = ("%02d:%02d ET"):format(et.hour, et.min)
    end
    if not name or #name > 80 or not name:find("%S") or name:find("%c")
        or not last or not prev or not open or not high or not low or high < low then return end
    high, low = math.max(high, last), math.min(low, last)
    if wk52_h and wk52_l and wk52_h <= wk52_l then wk52_h, wk52_l = nil, nil end
    local pct = (last - prev) / prev * 100
    return { name = name, last = last, prev = prev, open = open, high = high, low = low, pct = pct,
        amp = (high - low) / prev * 100, vol = vol, turnover = turnover, turnover_rate = turnover_rate,
        pe = pe, mcap = mcap, wk52_h = wk52_h, wk52_l = wk52_l,
        bid = bid, ask = ask, bid_vol = bid_vol, ask_vol = ask_vol, book_b = book_b, book_a = book_a,
        day = day, session = quote_session(market, ts), ts = ts, time = time, digits = digits, unit = unit, is_idx = is_idx, src = "sina" }
end

local function clean_future_name(row, raw_gbk)
    local decoded = gbk_to_utf8(raw_gbk)
    if not decoded or not decoded:find("%S") or decoded:find("%c") then return end
    local def = row.def
    if row.market.kind == "hf" then return def and def.short or decoded end
    local var, tail = row.code:sub(4):match("^([A-Z]+)(%d+)$")
    if def and def.short then
        if tail == "0" then return def.short .. "主连" end
        return def.short:find("%d$") and (var .. tail) or (def.short .. tail)
    end
    return (decoded:gsub("指数期货", ""):gsub("期货", ""):gsub("连续$", "主连"))
end

local function sina_quote(row, f)
    if type(f) ~= "table" then return end
    local market = row.market
    local raw_name, Y, M, D, hh, mm, ss, last, prev, open, high, low, digits
    local vol, oi, oi_diff, avg, bid, ask, bid_vol, ask_vol, book_b, book_a, limit_up, limit_down
    if market.kind == "hf" then
        if #f < 14 then return end
        raw_name = f[14]
        Y, M, D = f[13]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
        hh, mm, ss = f[7]:match("^(%d%d):(%d%d):(%d%d)$")
        last, prev, open, high, low = price(f[1]), price(f[8]), price(f[9]), price(f[5]), price(f[6])
        bid, ask, bid_vol, ask_vol = price(f[3]), price(f[4]), pos_num(f[11]), pos_num(f[12])
        oi, vol = pos_num(f[10]), pos_num(f[15])
        digits = fut_decimals(f[1], f[8], f[9], f[5], f[6])
    elseif market.cffex then
        if #f < 50 then return end
        raw_name = f[50] ~= "" and f[50] or f[#f]
        Y, M, D = f[37]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
        hh, mm, ss = f[38]:match("^(%d%d):(%d%d):(%d%d)$")
        open, high, low, last, prev = price(f[1]), price(f[2]), price(f[3]), price(f[4]), price(f[14])
        vol, oi = pos_num(f[5]), pos_num(f[7])
        local prev_oi = pos_num(f[16])
        if oi and prev_oi then oi_diff = oi - prev_oi end
        limit_up, limit_down = price(f[10]), price(f[11])
        bid, bid_vol = price(f[17]), pos_num(f[18])
        ask, ask_vol = price(f[27]), pos_num(f[28])
        avg = price(f[49])
        digits = row.def and row.def.market == cffex_bond and row.code:sub(4, 5) ~= "TL" and 3
            or fut_decimals(f[4], f[14], f[1], f[2], f[3])
    else
        if #f < 18 then return end
        raw_name = f[1]
        Y, M, D = f[18]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
        hh, mm, ss = f[2]:match("^(%d?%d)(%d%d)(%d%d)$")
        open, high, low, last, prev = price(f[3]), price(f[4]), price(f[5]), price(f[9]), price(f[11])
        local raw_vol = tonumber(f[15])
        if not (raw_vol and raw_vol >= 0) then return end
        vol, oi = pos_num(f[15]), pos_num(f[14])
        bid, ask, bid_vol, ask_vol = price(f[7]), price(f[8]), pos_num(f[12]), pos_num(f[13])
        avg = price(f[28])
        if #f >= 44 then
            local sb, sa = bid_vol or 0, ask_vol or 0
            for idx = 30, 36, 2 do sb = sb + (pos_num(f[idx]) or 0) end
            for idx = 38, 44, 2 do sa = sa + (pos_num(f[idx]) or 0) end
            if sb + sa > 0 then book_b, book_a = sb, sa end
        end
        digits = fut_decimals(f[9], f[11], f[3], f[4], f[5])
    end
    if not book_b and ((bid_vol or 0) + (ask_vol or 0) > 0) then
        book_b, book_a = bid_vol or 0, ask_vol or 0
    end
    local name = clean_future_name(row, raw_name)
    local y, m, d, h, mi, s = valid_ymd_hms(Y, M, D, hh, mm, ss)
    if not name or not y or not last or not prev or not open or not high or not low or high < low then return end
    high, low = math.max(high, last), math.min(low, last)
    local ts = civil_ts(y, m, d, h, mi, s)
    -- 夜盘跨零点后若源端日期仍挂在前一自然日，按当前时钟补齐一天。
    if market.night and h < 6 and row.now then
        local diff = row.now.ts - ts
        if diff >= 86100 and diff <= 90000 then ts = ts + 86400 end
    end
    local pct = (last - prev) / prev * 100
    local day = os.date("!%Y%m%d", ts)
    return { name = name, last = last, prev = prev, open = open, high = high, low = low, pct = pct,
        amp = (high - low) / prev * 100, vol = vol, oi = oi, oi_diff = oi_diff, avg = avg,
        limit_up = limit_up, limit_down = limit_down,
        bid = bid, ask = ask, bid_vol = bid_vol, ask_vol = ask_vol, book_b = book_b, book_a = book_a,
        day = day, session = quote_session(market, ts), ts = ts, time = ("%02d:%02d"):format(h, mi),
        digits = digits, unit = row.def and row.def.unit, src = "sina" }
end

local function parse_sina(row, fields)
    if row.market.kind == "stock" then return sina_stock_quote(row, fields) end
    return sina_quote(row, fields)
end

local function instrument(code, info)
    local market, sina_key, qt_key, def = meta_for(code, info)
    if not market then return end
    return { code = code, market = market, sina_key = sina_key, qt_key = qt_key, def = def }
end

local function quote_options(qt, codes)
    return {
        url = qt and ("https://qt.gtimg.cn/utf8/q=" .. codes .. "&fmt=json")
            or ("https://hq.sinajs.cn/list=" .. codes),
        headers = not qt and { Referer = "https://finance.sina.com.cn" } or nil, timeout_ms = 6000,
    }
end

-- 搜索命中不代表可报价。先获取交易时段，再用日常轮询的解析器校验真实行情。
-- 验证任务独立于全表轮询，不能更新自选价格或触发提醒。
verify = function(code, done)
    local stopped, cancel
    local function check(info)
        if stopped then return end
        if info then info.key, info.checked = code, os.time() end
        local row = instrument(code, info)
        if not row then return done() end
        row.now = clock(row.market, os.time())
        local function request(qt, fallback)
            local function receive(reply)
                if stopped then return end
                local q
                if qt then
                    local data = decode(reply)
                    q = data and quote(row, data[row.qt_key])
                else
                    local data = parse_sina_body(reply)
                    q = data and parse_sina(row, data[row.sina_key])
                end
                -- 周末、长假可以用最近收盘；避免把多年未更新的退市记录当作可用标的。
                if q and q.ts <= row.now.ts + 60 and q.ts >= row.now.ts - 15 * 86400 then
                    done(q, info)
                elseif fallback then request(not qt, false)
                else done() end
            end
            cancel = http.request_async(quote_options(qt, qt and row.qt_key or row.sina_key), receive)
            if not cancel then receive() end
        end
        request(row.qt_key and stock_src == "tencent", row.qt_key ~= nil)
    end
    if code:sub(3, 3) == "_" then
        -- 启动失败时 fetch 可同步调用 check 并开始后续报价请求。
        local stop = sessions.fetch(code, check)
        cancel = cancel or stop
    else check() end
    return function()
        stopped = true
        if cancel then cancel() end
    end
end

local function current(q, now)
    return q and now.live and q.ts >= now.seg_start and now.ts - q.ts <= 120
end

-- 自动上岛、轮询和提醒只认新鲜的盘中报价。
local function trading(row)
    return not row.failed and current(row.q, row.now)
end

local function has_change(row)
    local now = row.now
    if now.live then return trading(row) end
    -- 午休和收盘保留本交易节涨跌；周末夜盘可能与周一同节，全天休市时不能沿用。
    return row.q and now.label ~= "休市" and row.q.session == now.session
end

local function enabled(row)
    return not row.muted and (row.upper or row.lower or row.swing or row.quick)
end

local function crossed(row, old)
    local q, now = row.q, row.now
    -- 仅比较同一交易时段的连续有效快照。每个方向独立去重，来回穿线不会反复弹出。
    if not enabled(row) or not trading(row) or not current(old, now) or q.ts <= old.ts then return end
    local reasons = {}
    local function hit(key, before, after, threshold, label)
        if threshold and not row.sent[key] and before < threshold and after >= threshold then
            row.sent[key] = true
            reasons[#reasons + 1] = label .. math.abs(threshold) .. (key:find("pct") and "%" or "")
        end
    end
    local swing = row.swing or row.quick and row.market.quick
    hit("upper", old.last, q.last, row.upper, "涨至 ")
    hit("lower", -old.last, -q.last, row.lower and -row.lower, "跌至 ")
    hit("pctUp", old.pct, q.pct, swing, "涨幅达 ")
    -- 跌幅取涨跌幅的相反数，仍与正阈值比较，不能把涨幅回落当作下跌。
    hit("pctDown", -old.pct, -q.pct, swing, "跌幅达 ")
    if #reasons > 0 then return reasons end
end

local function tint(change)
    return change > 0 and red or change < 0 and green or "#CAD2DF"
end

local function percent(value)
    return string.format(value == 0 and "%.2f%%" or "%+.2f%%", value)
end

local function amount(q, value)
    return string.format(q.digits == 3 and "%.3f" or "%.2f", value)
end

local function change_amount(q, value)
    return (value > q.prev and "+" or "") .. amount(q, value - q.prev)
end

local function compact_num(value, unit)
    if not value then return "—" end
    local abs, s = math.abs(value), nil
    if abs >= 1e12 then s = string.format("%.2f万亿", value / 1e12)
    elseif abs >= 1e10 then s = string.format("%.1f亿", value / 1e8)
    elseif abs >= 1e8 then s = string.format("%.2f亿", value / 1e8)
    elseif abs >= 1e6 then s = string.format("%.1f万", value / 1e4)
    elseif abs >= 1e4 then s = string.format("%.2f万", value / 1e4)
    elseif math.floor(value) == value then s = string.format("%.0f", value)
    else s = string.format("%.2f", value) end
    return unit and unit ~= "" and (s .. unit) or s
end

local function signed_compact(value, unit)
    if not value then return "—" end
    return (value > 0 and "+" or "") .. compact_num(value, unit)
end

local function text(value, style, color, key)
    return ui.text(value, { style = style, color = color, key = key,
        transition = key and "numeric" or "fade" })
end

local function direction(q, color, code)
    return ui.canvas(22, 20, function(g)
        local stroke = { color = color, width = 2 }
        if q.pct == 0 then g:line(3, 10, 19, 10, stroke); return end
        local d = q.pct > 0 and 1 or -1
        g:path({{2,10+6*d},{8,10-d},{12,10+2*d},{20,10-6*d}}, stroke)
        g:path({{13,10-6*d},{20,10-6*d},{20,10}}, stroke)
    end, { key = code .. ":direction" })
end

local function vertical(row, mark, color)
    local column = { spacing = 0, mark }
    -- 侧边 22 DIP 能放下 9.99。较长读数在小数点前换行，百分号独占一行，避免把尾数读成涨跌幅。
    local value = string.format("%.2f", math.abs(row.q.pct))
    if #value > 4 then
        local whole, at = value:sub(1, -4), #column + 1
        for i = #whole, 1, -3 do
            table.insert(column, at, text(whole:sub(math.max(1, i - 2), i), "caption", color))
        end
        value = value:sub(-3)
    end
    column[#column + 1] = text(value, "caption", color, row.code .. ":vertical")
    column[#column + 1] = text("%", "caption", color)
    return ui.vstack(column)
end

local function notice(hits, discreet)
    local q, more = hits[1].row.q, #hits > 1
    local color = more and blue or tint(q.pct)
    local name = discreet and "自选行情" or q.name
    local title, detail
    if more or discreet then
        title = text(more and #hits .. " 只自选触发提醒" or "自选触发提醒", "title")
        detail = discreet and "点按切换关注" or name .. "  ·  " .. hits[2].row.q.name
    else
        -- 长名称优先截断，留出完整的触发条件；同时到价和达幅时各占一行。
        local reasons = hits[1].reasons
        title = ui.hstack { spacing = 6, text(name, "title"),
            ui.text(reasons[1], { style = "label", shrink = false }) }
        local price_str = amount(q, q.last) .. (q.unit and " " .. q.unit or "")
        detail = (reasons[2] or price_str) .. "    " .. percent(q.pct) .. "    " .. q.time
    end
    return {
        compact = { leading = ui.hstack { spacing = 5, ui.symbol("Bell", { color = color }),
            text(more and #hits .. " 只自选" or name, "label") },
            trailing = text(more and "触发提醒" or percent(q.pct), "metric", color) },
        expanded = { size = "s", leading = p.badge("Bell", color),
            center = ui.vstack { align = "start", spacing = 4, title, text(detail, "metric", color) },
            trailing = ui.button(text("今日静音", "label"), function()
                for _, hit in ipairs(hits) do hit.row.muted = true end
                act:set {}
            end, { key = "mute:" .. hits[1].row.code, frame = { w = 84, h = 36 } }),
        },
    }
end

-- 横轴按各市场全天有效交易分钟归一化，压掉早休、午休与日夜盘间隔。
local function stock_series(reply, row)
    local body = decode(reply)
    local stock = body and body.code == 0 and type(body.data) == "table" and body.data[row.code]
    local data = type(stock) == "table" and stock.data
    if type(data) ~= "table" or data.date ~= row.q.day or type(data.data) ~= "table" then return end
    if #data.data == 0 then return nil, true end
    local points, span = {}, sessions.span(row.market)
    for i, line in ipairs(data.data) do
        if i > span + #row.market.segs or type(line) ~= "string" then return end
        local h, m, value = line:match("^(%d%d)(%d%d) ([%d.]+) ")
        local n = price(value)
        if not h or m > "59" or not n then return end
        local x = sessions.x(row.market, h * 60 + m, true)
        if not x or (i > 1 and x < points[i - 1][1]) then return end
        points[i] = { x, n, false, h .. ":" .. m .. (row.market == us and " ET" or "") }
    end
    if #points > 0 then return points, true end
end

local function sina_minute_list(body)
    local res = type(body) == "table" and body.result
    local st = type(res) == "table" and res.status
    local list = type(res) == "table" and res.data
    if type(st) == "table" and tonumber(st.code) == 0 and type(list) == "table" then return list end
end

local function sina_cn_hk_series(reply, row)
    local list = sina_minute_list(decode(reply))
    if not list then return end
    if #list == 0 then return nil, true end
    local points, last_hm = {}, 0
    local keep_avg = not row.q.is_idx
    for _, item in ipairs(list) do
        if #points >= 600 then break end
        if type(item) == "table" and type(item.m) == "string" then
            local h, mi = item.m:match("^(%d%d):(%d%d)")
            local n, avg = price(item.p), keep_avg and price(item.avg_p) or nil
            if h and mi <= "59" and n then
                local hm = h * 60 + mi
                if row.market == hk and hm > 960 and hm <= 970 then hm = 960 end
                local x = sessions.x(row.market, hm)
                if x and (#points == 0 or x >= points[#points][1]) then
                    points[#points + 1], last_hm = { x, n, avg or false, h .. ":" .. mi }, hm
                end
            end
        end
    end
    local q_hm = math.floor((row.q.ts % 86400) / 60)
    if #points > 0 and last_hm <= q_hm + 15
        and math.abs(points[#points][2] - row.q.last) <= math.max(row.q.prev, row.q.last) * 0.5 then
        return points, true
    end
    return nil, true
end

local function sina_us_series(reply, row)
    local list = decode(reply)
    if type(list) ~= "table" then return end
    if #list == 0 then return nil, true end
    local target = row.q.day
    local function collect(day)
        local points = {}
        for _, item in ipairs(list) do
            if type(item) == "table" and type(item.d) == "string" then
                local Y, M, D, h, mi = item.d:match("^(%d%d%d%d)%-(%d%d)%-(%d%d) (%d%d):(%d%d):")
                if Y and (Y .. M .. D) == day then
                    local n = price(item.c)
                    if n and mi <= "59" then
                        local x = sessions.x(row.market, h * 60 + mi)
                        if x and (#points == 0 or x >= points[#points][1]) then
                            points[#points + 1] = { x, n, false, h .. ":" .. mi .. " ET" }
                        end
                    end
                end
            end
        end
        return points
    end
    local points = collect(target)
    -- 美股盘前快照时间可能先切入新自然日，尚未开市时回退展示序列末条对应的上一完整交易日分时。
    local tail = list[#list]
    local tail_ymd = type(tail) == "table" and type(tail.d) == "string"
        and tail.d:match("^(%d%d%d%d%-%d%d%-%d%d) ")
    local tail_day = tail_ymd and tail_ymd:gsub("%-", "")
    if #points == 0 and not row.now.live and tail_day and tail_day ~= target then
        local prev_pts = collect(tail_day)
        if #prev_pts > 0 and math.abs(prev_pts[#prev_pts][2] - row.q.last) <= row.q.prev * 0.25 then
            points = prev_pts
        end
    end
    if #points > 0 then return points, true end
    if tail_day and tail_day < target then return nil, true end
end

local function sina_array_series(reply, row)
    -- 全球指数与国内期货均以时间、价格开头；首行日期分别在第 5、7 列，只有期货有均价。
    local market, q = row.market, row.q
    local data = decode(reply)
    if market.global then data = sina_minute_list(data) end
    if type(data) ~= "table" then return end
    if #data == 0 then return nil, true end
    local date = type(data[1]) == "table" and data[1][market.global and 5 or 7]
    if type(date) ~= "string" then return end
    local Y, M, D = date:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
    local y, m, d = valid_ymd_hms(Y, M, D, 0, 0, 0)
    if not y then return end
    local min_day = ("%04d%02d%02d"):format(y, m, d)
    if market.global then
        -- 欧洲和美洲指数分时首行标记开盘日，过北京零点后仍属同一交易节。
        if min_day ~= q.session then return nil, min_day < q.session end
    elseif market.night then
        local q_hm = math.floor((q.ts % 86400) / 60)
        if q_hm >= 530 and q_hm < 1080 then
            if min_day ~= q.day then return nil, min_day < q.day end
        else
            local diff = civil_ts(y, m, d, 0, 0, 0) - (q.ts - q.ts % 86400)
            if diff < -86400 or diff > 15 * 86400 then return nil, diff < -86400 end
        end
    elseif min_day ~= q.day then return nil, min_day < q.day end

    local points = {}
    for _, item in ipairs(data) do
        if type(item) ~= "table" or type(item[1]) ~= "string" or #points >= 1500 then break end
        local h, mi = item[1]:match("^(%d%d):(%d%d)$")
        local n, avg = price(item[2]), not market.global and price(item[3])
        if h and h <= "23" and mi <= "59" and n then
            local x = sessions.x(market, h * 60 + mi)
            if x and (#points == 0 or x >= points[#points][1]) then
                points[#points + 1] = { x, n, avg or false, h .. ":" .. mi }
            end
        end
    end
    if #points > 0 then return points, true end
end

local function hf_series(reply, row)
    local body = decode(reply)
    local list = type(body) == "table" and body.minLine_1d
    if type(list) ~= "table" then return end
    if #list == 0 then return nil, true end
    if type(list[1]) ~= "table" then return end
    local market, points = row.market, {}
    local last_ts
    for i, item in ipairs(list) do
        if type(item) ~= "table" or i > 1600 then break end
        local hm_str = i == 1 and item[5] or item[1]
        local p_str = i == 1 and item[6] or item[2]
        local a_str = i == 1 and item[9] or item[5]
        local ts_str = i == 1 and item[10] or item[6]
        if type(hm_str) ~= "string" or type(ts_str) ~= "string" then return end
        local Y, M, D, hh, mm, ss = ts_str:match("^(%d%d%d%d)%-(%d%d)%-(%d%d) (%d%d):(%d%d):(%d%d)$")
        local y, m, d, h, mi, s = valid_ymd_hms(Y, M, D, hh, mm, ss)
        local n, avg = price(p_str), price(a_str)
        if y and n then
            local bj_ts = civil_ts(y, m, d, h, mi, s)
            local x
            if market.zone then
                local utc = bj_ts - 8 * 3600
                local shifted = market.zone == "cme" and (eastern(utc) + 6 * 3600) or (london(utc) - 3600)
                local elapsed = (shifted % 86400) / 60
                if elapsed <= market.span then x = elapsed / market.span end
            else
                x = sessions.x(market, h * 60 + mi)
            end
            if x and (#points == 0 or x >= points[#points][1]) then
                points[#points + 1] = { x, n, avg or false, ("%02d:%02d"):format(h, mi) }
                last_ts = bj_ts
            end
        end
    end
    if #points > 0 and last_ts then
        local sess = quote_session(market, last_ts)
        if math.abs(row.q.ts - last_ts) <= 36 * 3600 and sess == row.q.session then
            return points, true
        end
        return nil, sess < row.q.session
    end
end

local function axis_labels(row)
    local market = row.market
    if market.axis then return market.axis[1], market.axis[2], market.axis[3] end
    local utc = row.now and (row.now.ts - 8 * 3600) or os.time()
    if market.zone == "cme" then
        local dst = is_us_dst(utc)
        return dst and "06:00" or "07:00", "北京时间", dst and "05:00" or "06:00"
    end
    local dst = is_uk_dst(utc)
    local close = market == hf_ice and (dst and "06:00" or "07:00") or (dst and "02:00" or "03:00")
    return dst and "08:00" or "09:00", "北京时间", close
end

local function live_vwap(row)
    local q, pts = row.q, row.points
    return q and (q.avg or (pts and pts[#pts] and pts[#pts][3]) or nil)
end

local function clamp01(t)
    return t < 0 and 0 or t > 1 and 1 or t
end

local function nearest_point(points, tx)
    local lo, hi = 1, #points
    while lo < hi do
        local mid = math.floor((lo + hi) / 2)
        if points[mid][1] < tx then lo = mid + 1 else hi = mid end
    end
    if lo > 1 and tx - points[lo - 1][1] <= points[lo][1] - tx then lo = lo - 1 end
    return lo
end

local function chart(row, color, h_idx)
    local q, points = row.q, row.points
    if not q or not points then
        return ui.hstack { frame = { w = "fill", h = 136 }, spacing = 8,
            -- 加载结束后用 nil 省略控件，布局不能接收 false。
            row.loading and ui.spinner { size = 16 } or nil,
            text(row.loading and "正在获取分时…" or q and "暂无分时" or row.failed and "暂无报价，请检查代码或网络" or "正在获取行情…", "subtitle", gray) }
    end
    local show_change = has_change(row)
    local show_vwap = row.market.kind ~= "stock"
    local active_idx = h_idx and math.min(h_idx, #points) or nil
    local h_pt = active_idx and points[active_idx] or nil
    local plot = ui.canvas(320, 118, function(g)
        local high, low = math.max(q.high, q.prev), math.min(q.low, q.prev)
        for _, pt in ipairs(points) do
            high, low = math.max(high, pt[2]), math.min(low, pt[2])
            if show_vwap and pt[3] then high, low = math.max(high, pt[3]), math.min(low, pt[3]) end
        end
        local function y(n) return high == low and 59 or 8 + (high - n) / (high - low) * 102 end
        local base, line, avg = y(q.prev), {}, {}
        for x = 4, 316, 78 do g:line(x, 4, x, 114, { color = "#FFFFFF14" }) end
        g:line(4, 59, 316, 59, { color = "#FFFFFF0C" })
        for x = 4, 312, 8 do g:line(x, base, x + 4, base, { color = "#FFFFFF65" }) end
        for i, pt in ipairs(points) do
            local px = 4 + pt[1] * 312
            line[i] = { px, y(pt[2]) }
            if show_vwap and pt[3] then avg[#avg + 1] = { px, y(pt[3]) } end
        end
        local last = line[#line]
        if #line > 1 then
            local fill = {}
            for i, pt in ipairs(line) do fill[i] = pt end
            fill[#fill + 1] = { last[1], 118 }
            fill[#fill + 1] = { line[1][1], 118 }
            g:fill(fill, { color = g:linear_gradient(0, 0, 0, 118, {{0, color .. "60"}, {1, color .. "00"}}) })
            if show_vwap and #avg > 1 then
                g:path(avg, { color = amber, width = 1.25 })
            end
            g:path(line, { color = color, width = 1.75 })
        end
        if active_idx then
            local hp = line[active_idx]
            local h_col = show_change and tint(h_pt[2] - q.prev) or color
            g:rect(last[1] - 2, last[2] - 2, 4, 4, { color = color .. "90", corner = 2 })
            g:line(hp[1], 3, hp[1], 115, { color = "#FFFFFF68", width = 1 })
            g:line(4, hp[2], 316, hp[2], { color = h_col .. "48", width = 1 })
            if show_vwap and h_pt[3] then
                local ay = y(h_pt[3])
                g:rect(hp[1] - 3, ay - 3, 6, 6, { color = amber_text, corner = 3 })
            end
            g:rect(hp[1] - 7, hp[2] - 7, 14, 14, { color = h_col .. "45", corner = 7 })
            g:rect(hp[1] - 4, hp[2] - 4, 8, 8, { color = "#FFFFFF", corner = 4 })
            g:rect(hp[1] - 2.5, hp[2] - 2.5, 5, 5, { color = h_col, corner = 2.5 })
        else
            g:rect(last[1] - 6, last[2] - 6, 12, 12, { color = color .. "45", corner = 6 })
            g:rect(last[1] - 3, last[2] - 3, 6, 6, { color = color, corner = 3 })
        end
    end, {
        key = "chart:" .. row.code, transition = "none", frame = { w = "fill" },
        on_hover = function(hx)
            if not detail or rows[focus] ~= row then return end
            local pts = row.points
            local next_idx = hx and pts and #pts > 0 and nearest_point(pts, clamp01((hx * 320 - 4) / 312)) or false
            if hover_idx ~= next_idx then
                hover_idx = next_idx
                act:set { hover = hover_idx }
            end
        end,
    })
    local l1, l2, l3 = axis_labels(row)
    local mid_node
    if h_pt then
        local scrub = (h_pt[4] or "") .. "  " .. amount(q, h_pt[2])
        if show_change then scrub = scrub .. " (" .. percent((h_pt[2] - q.prev) / q.prev * 100) .. ")" end
        mid_node = ui.text(scrub, { key = "scrub:" .. row.code, style = "caption", color = blue,
            transition = "none", layout_priority = 1 })
    else
        mid_node = text(l2, "caption", gray)
    end
    return ui.vstack { align = "start", spacing = 4, frame = { w = "fill" }, plot,
        ui.hstack { text(l1, "caption", gray), ui.spacer(4), mid_node,
            ui.spacer(4), text(l3, "caption", gray) } }
end

local function position_bar(key, w, h, lo, hi, base, cur, bar_color)
    local track_y, track_h = math.floor((h - 4) / 2), 4
    local pad, dot_r = math.max(3, h / 2), h / 2
    local inner = w - pad * 2
    return ui.canvas(w, h, function(g)
        g:rect(0, track_y, w, track_h, { color = "#FFFFFF16", corner = 2 })
        local span = hi - lo
        local cur_t = span > 0 and clamp01((cur - lo) / span) or 0.5
        local cur_x = pad + cur_t * inner
        if base then
            local base_t = span > 0 and clamp01((base - lo) / span) or 0.5
            local base_x = pad + base_t * inner
            local sx, sw = math.min(base_x, cur_x), math.abs(cur_x - base_x)
            if sw >= 1 then g:rect(sx, track_y, sw, track_h, { color = bar_color .. "B8", corner = 2 }) end
            local inside = base >= lo and base <= hi
            g:rect(base_x - 1, 1, 2, h - 2, { color = inside and "#FFFFFFA8" or "#FFFFFF45", corner = 1 })
        elseif cur_x > pad then
            g:rect(pad, track_y, cur_x - pad, track_h, { color = bar_color .. "A8", corner = 2 })
        end
        g:rect(cur_x - dot_r, 0, h, h, { color = bar_color .. "45", corner = dot_r })
        g:rect(cur_x - dot_r * 0.5, dot_r * 0.5, dot_r, dot_r, { color = bar_color, corner = dot_r * 0.5 })
    end, { key = key, transition = "none" })
end

local function gauge_head(left_lbl, left_col, mid_lbl, mid_col, right_lbl, right_col)
    return ui.hstack {
        text(left_lbl, "caption", left_col), ui.spacer(4),
        ui.text(mid_lbl, { style = "caption", color = mid_col, layout_priority = 1, transition = "numeric" }),
        ui.spacer(4), text(right_lbl, "caption", right_col),
    }
end

local function depth_page(row, color, vwap)
    local q, code, is_stock = row.q, row.code, row.market.kind == "stock"
    local show_change = has_change(row)
    local range_gauge = ui.vstack { spacing = 5, frame = { w = "fill" },
        gauge_head("低 " .. amount(q, q.low), gray,
            string.format("振幅 %.2f%%", q.amp or 0), "#CAD2DF",
            "高 " .. amount(q, q.high), gray),
        position_bar("range-bar:" .. code, 210, 10, q.low, q.high, q.prev, q.last, color) }

    local book_gauge
    local total = (q.book_b or 0) + (q.book_a or 0)
    if (q.bid and q.ask) or ((q.bid or q.ask) and total > 0) then
        local mid_lbl, mid_col
        if total > 0 then
            local wb = ((q.book_b or 0) - (q.book_a or 0)) / total * 100
            mid_lbl = string.format(wb == 0 and "委比 0%%" or "委比 %+.0f%%", wb)
            mid_col = wb > 0 and red or wb < 0 and green or gray
        else
            mid_lbl, mid_col = "价差 " .. amount(q, math.max(0, q.ask - q.bid)), "#CAD2DF"
        end
        local ratio = total > 0 and math.max(0.08, math.min(0.92, (q.book_b or 0) / total)) or 0.5
        local bar = ui.canvas(210, 10, function(g)
            local sx = math.floor(4 + ratio * 202 + 0.5)
            g:rect(0, 3, math.max(4, sx - 1), 4, { color = red .. "C8", corner = 2 })
            g:rect(math.min(206, sx + 1), 3, math.max(4, 209 - sx), 4, { color = green .. "C8", corner = 2 })
            g:rect(sx - 1, 1, 2, 8, { color = "#FFFFFFB8", corner = 1 })
        end, { key = "book-bar:" .. code, transition = "none" })
        local bid_lbl = q.bid and ("买 " .. amount(q, q.bid)) or "买 —"
        local ask_lbl = q.ask and ("卖 " .. amount(q, q.ask)) or "卖 —"
        book_gauge = ui.vstack { spacing = 5, frame = { w = "fill" },
            gauge_head(bid_lbl, q.bid and red or gray, mid_lbl, mid_col, ask_lbl, q.ask and green or gray),
            bar }
    elseif q.wk52_l and q.wk52_h then
        local pos = clamp01((q.last - q.wk52_l) / (q.wk52_h - q.wk52_l)) * 100
        book_gauge = ui.vstack { spacing = 5, frame = { w = "fill" },
            gauge_head("52周 " .. amount(q, q.wk52_l), gray,
                string.format("位置 %.0f%%", pos), blue, amount(q, q.wk52_h), gray),
            position_bar("book-bar:" .. code, 210, 10, q.wk52_l, q.wk52_h, nil, q.last, blue) }
    else
        local base_lbl = is_stock and "昨 " or "结 "
        local lo, hi = math.min(q.prev, q.open, q.last), math.max(q.prev, q.open, q.last)
        book_gauge = ui.vstack { spacing = 5, frame = { w = "fill" },
            gauge_head(base_lbl .. amount(q, q.prev), gray,
                show_change and ("涨跌 " .. change_amount(q, q.last)) or row.now.label, color,
                "开 " .. amount(q, q.open), gray),
            position_bar("book-bar:" .. code, 210, 10, lo, hi, q.prev, q.last, color) }
    end

    local cells = {}
    local function add(idx, label, value, val_color, tag, tag_color)
        local head = tag and ui.hstack {
            text(label, "caption", gray), ui.spacer(4),
            ui.text(tag, { style = "caption", color = tag_color or gray,
                key = "dt" .. idx .. ":" .. code, transition = "numeric", layout_priority = 1 }),
        } or text(label, "caption", gray)
        cells[idx] = ui.vstack { align = "start", spacing = 2, padding = { x = 8, y = 5 },
            frame = { w = 140, h = 42 }, head,
            text(value, "metric", val_color, "d" .. idx .. ":" .. code) }
    end

    if not is_stock then
        local is_nf = row.market.kind == "nf"
        local unit = is_nf and "手" or ""
        add(1, is_nf and "结算均价" or "分时均价", vwap and amount(q, vwap) or "—", vwap and amber_text or gray)
        if not show_change then
            add(2, "最近报价", amount(q, q.last), color)
        elseif vwap and vwap > 0 then
            local diff = q.last - vwap
            local col = diff > 0 and red or diff < 0 and green or gray
            add(2, "均价偏离", (diff > 0 and "+" or "") .. amount(q, diff), col, percent(diff / vwap * 100), col)
        else add(2, "均价偏离", "—", gray) end
        add(3, "成交量", q.vol and compact_num(q.vol, unit) or "—", q.vol and nil or gray)
        add(4, "持仓量", q.oi and compact_num(q.oi, unit) or "—", q.oi and nil or gray)
        if q.oi_diff then
            add(5, "日增仓", signed_compact(q.oi_diff, "手"),
                q.oi_diff > 0 and red or q.oi_diff < 0 and green or gray)
        elseif q.bid_vol or q.ask_vol then
            local bv, av = q.bid_vol or 0, q.ask_vol or 0
            add(5, "买一 / 卖一", compact_num(q.bid_vol, "") .. " / " .. compact_num(q.ask_vol, ""),
                bv > av and red or bv < av and green or nil)
        else
            add(5, "买卖价差", (q.bid and q.ask) and amount(q, math.max(0, q.ask - q.bid)) or "—", gray)
        end
        if q.limit_up and q.limit_down then
            add(6, "涨跌停", amount(q, q.limit_up), red, amount(q, q.limit_down), green)
        elseif q.book_b and q.book_a and (q.book_b + q.book_a > (q.bid_vol or 0) + (q.ask_vol or 0)) then
            add(6, "五档买 / 卖", compact_num(q.book_b, "") .. " / " .. compact_num(q.book_a, ""),
                q.book_b > q.book_a and red or q.book_b < q.book_a and green or nil)
        else
            add(6, "昨结算", amount(q, q.prev), nil, "开 " .. amount(q, q.open), gray)
        end
    else
        add(1, "成交额", q.turnover and compact_num(q.turnover, "") or "—", q.turnover and nil or gray)
        add(2, "成交量", q.vol and compact_num(q.vol, row.market == cn and "手" or "股") or "—", q.vol and nil or gray)
        if q.turnover_rate then add(3, "换手率", string.format("%.2f%%", q.turnover_rate))
        else add(3, "日内振幅", string.format("%.2f%%", q.amp or 0)) end
        if vwap and vwap > 0 then
            local dpct = (q.last - vwap) / vwap * 100
            local col = q.last > vwap and red or q.last < vwap and green or gray
            add(4, "分时均价", amount(q, vwap), amber_text, show_change and percent(dpct) or nil, col)
        elseif q.wk52_l and q.wk52_h then
            add(4, "52周高 / 低", amount(q, q.wk52_h), nil, amount(q, q.wk52_l), gray)
        elseif not show_change then
            add(4, "最近报价", amount(q, q.last), color)
        else
            add(4, "涨跌点数", change_amount(q, q.last), color)
        end
        if q.pe then add(5, "市盈(TTM)", string.format("%.2f", q.pe))
        elseif q.limit_up then add(5, "涨停价", amount(q, q.limit_up), red)
        else add(5, "今开盘", amount(q, q.open)) end
        if q.mcap then add(6, "总市值", compact_num(q.mcap, ""))
        elseif q.limit_down then add(6, "跌停价", amount(q, q.limit_down), green)
        else add(6, "昨收盘", amount(q, q.prev)) end
    end

    local bento_bg = ui.canvas(432, 92, function(g)
        for r = 0, 1 do
            for c = 0, 2 do
                g:rect(c * 146, r * 50, 140, 42, { color = "#FFFFFF0B", corner = 8 })
            end
        end
    end, { key = "bento-bg:" .. code, transition = "none" })
    local grid = ui.zstack { frame = { w = "fill", h = 92 }, bento_bg,
        ui.vstack { spacing = 8, frame = { w = "fill" },
            ui.hstack { spacing = 6, cells[1], cells[2], cells[3] },
            ui.hstack { spacing = 6, cells[4], cells[5], cells[6] } } }

    return ui.vstack { key = "depth", spacing = 11,
        ui.hstack { spacing = 12, frame = { w = "fill" }, range_gauge, book_gauge }, grid }
end

local function row_status(entry)
    local q, now = entry.q, entry.now
    local stale = entry.failed or now.live and not current(q, now)
    local status = entry.failed and (q and "上次报价" or "暂无报价") or not q and "更新中"
        or now.live and q.ts < now.seg_start and "休市或未更新" or stale and "延迟" or now.label
    local stamp = q and ((q.day ~= now.day and q.day:sub(5,6) .. "/" .. q.day:sub(7) .. " " or "") .. q.time) or ""
    return stale, status, stamp
end

local function chart_page(row, color, h_idx)
    local q, stats = row.q, nil
    if q then
        local show_change = has_change(row)
        local function stat(label, value)
            return ui.hstack { text(label, "caption", gray), ui.spacer(6),
                text(amount(q, value), "metric", show_change and tint(value - q.prev) or gray) }
        end
        local base_label = row.market.kind == "stock" and "昨收" or "昨结"
        stats = ui.vstack { spacing = 9, frame = { w = "fit", min_w = 90 },
            stat("最高", q.high), stat("今开", q.open), stat(base_label, q.prev), stat("最低", q.low),
            ui.hstack { text("振幅", "caption", gray), ui.spacer(6),
                text(string.format("%.2f%%", q.amp or 0), "metric", "#CAD2DF") } }
    end
    return ui.hstack { key = "chart-page", spacing = 16, frame = { w = "fill" }, chart(row, color, h_idx), stats }
end

local function overview_item(entry, columns)
    local q, code = entry.q, entry.code
    local stale, status, stamp = row_status(entry)
    local ticker = display(code, entry.ticker)
    local name = q and q.name or entry.name or ticker
    local badge = enabled(entry) and ui.symbol("Bell", { size = 10, color = blue, shrink = false })
        or entry.muted and ui.symbol("QuietHours", { size = 10, color = gray, shrink = false }) or nil
    local title = ui.text(name, { style = "label", frame = { w = "fill" } })
    local price_node = q and ui.text(amount(q, q.last), { key = "lp:" .. code, style = "metric",
        color = stale and "#CDD4E0" or nil, transition = "numeric", shrink = false })
    local color = has_change(entry) and tint(q.pct)
    local pct = color and ui.text(percent(q.pct), { key = "lpct:" .. code,
        style = columns == 1 and "metric" or "caption", color = color, transition = "numeric", shrink = false }) or nil
    local avg = q and entry.market.kind ~= "stock" and q.avg and ("均" .. amount(q, q.avg))
    local status_color = stale and p.color.warning or gray
    if columns == 1 then
        -- 固定右侧读数列，长名称只占左侧余宽；缺报时仍保留代码和状态。
        local base = q and (entry.market.kind == "stock" and "昨收 " or "昨结 ") .. amount(q, q.prev)
        return ui.hstack { spacing = 10, padding = { left = 14, right = 12 }, frame = { w = "fill" },
            ui.vstack { align = "start", spacing = 1, frame = { w = "fill" },
                ui.hstack { spacing = 4, frame = { w = "fill" }, title, badge },
                name ~= ticker and text(ticker .. (q and q.unit and "  " .. q.unit or ""), "caption", gray) or nil },
            ui.vstack { align = "start", spacing = 1, frame = { w = 90 },
                text(status, "label", status_color), q and text(stamp, "caption", gray) or nil },
            ui.vstack { align = "end", spacing = 1, frame = { w = 98 },
                price_node or text("—", "metric", gray),
                q and text(avg or base, "caption", avg and amber_text or gray) or nil },
            ui.vstack { align = "end", spacing = 1, frame = { w = 78 },
                pct or text("—", "metric", gray),
                color and text(change_amount(q, q.last), "caption", color, "ldiff:" .. code) or nil },
        }, name
    end

    local tag = status
    if status == "夜盘" then tag = "夜盘 " .. stamp
    elseif status == "盘中" then
        if avg and q.avg < 10000 then tag, status_color = avg, amber_text
        else tag = q.unit or status end
    end
    return ui.vstack { align = "start", spacing = 2, padding = { left = 10, right = 7 }, frame = { w = "fill" },
        ui.hstack { spacing = 3, frame = { w = "fill" }, title, badge, pct },
        ui.hstack { spacing = 3, frame = { w = "fill" }, price_node, q and ui.spacer(2) or nil,
            text(tag, "caption", status_color) },
    }, name
end

local function overview_screen(s, trailing)
    local count = #s.rows
    local up_cnt, down_cnt, flat_cnt, watch_cnt, live_cnt, open = 0, 0, 0, 0, 0, false
    for _, entry in ipairs(s.rows) do
        if entry.now.live then open = true end
        if trading(entry) then live_cnt = live_cnt + 1 end
        if enabled(entry) then watch_cnt = watch_cnt + 1 end
        if has_change(entry) then
            if entry.q.pct > 0 then up_cnt = up_cnt + 1
            elseif entry.q.pct < 0 then down_cnt = down_cnt + 1
            else flat_cnt = flat_cnt + 1 end
        end
    end

    local header = island.settings.header_height
    local diameter = math.min(header, 56)
    local ring = ui.zstack { frame = { w = diameter, h = diameter },
        ui.canvas(56, 56, function(g)
            g:arc(28, 28, 23, -90, 360, { width = 4.5, color = "#FFFFFF16" })
            local angle = -90
            local function seg(n, col)
                if n <= 0 then return end
                local sweep = n / count * 360
                g:arc(28, 28, 23, angle, sweep, { width = 4.5, color = col })
                angle = angle + sweep
            end
            seg(up_cnt, red)
            seg(down_cnt, green)
            seg(flat_cnt, "#8A94A6")
        end, { key = "breadth-ring", transition = "none", frame = { w = diameter, h = diameter } }),
        ui.vstack { spacing = 0, text(tostring(count), "metric"),
            header >= 52 and text("自选", "caption", gray) or nil },
    }

    local has_breadth = up_cnt + down_cnt + flat_cnt > 0
    local breadth = has_breadth and ui.hstack { spacing = 8,
        text("涨 " .. up_cnt, "metric", up_cnt > 0 and red or gray, "ov:up"),
        text("平 " .. flat_cnt, "metric", gray, "ov:flat"),
        text("跌 " .. down_cnt, "metric", down_cnt > 0 and green or gray, "ov:down"),
    } or text("最近报价", "caption", gray)
    local head = ui.vstack { align = "start", spacing = 4,
        ui.hstack { spacing = 8,
            ui.text("自选总览", { style = "title", frame = { w = "fill" } }),
            text(live_cnt > 0 and (live_cnt .. " 盘中") or open and "暂无实时行情" or has_breadth and "当日行情" or "休市",
                "caption", live_cnt > 0 and blue or gray) },
        ui.hstack { spacing = 6, breadth, ui.spacer(),
            watch_cnt > 0 and text("提醒 " .. watch_cnt, "caption", blue) or nil },
    }

    -- XL 内高 220，顶栏与正文间隔 16。每行至少 36 DIP，确保 24 只单列也不超过宿主的 8 页。
    local columns, height = island.settings.columns, 204 - header
    local lines = height >= 156 and count > 3 * columns and 4 or 3
    local capacity = lines * columns
    local w, h = (432 + 6) / columns - 6, (height + 4) / lines - 4
    local pages = {}
    for page_start = 1, count, capacity do
        local page_end = math.min(page_start + capacity - 1, count)
        local tiles_bg = ui.canvas(432, height, function(g)
            for idx = page_start, page_end do
                local rel = idx - page_start
                local x, y = (rel % columns) * (w + 6), math.floor(rel / columns) * (h + 4)
                local entry = s.rows[idx]
                local pct = has_change(entry) and entry.q.pct or 0
                local focused = idx == s.focus
                local color = tint(pct)
                local fill = pct == 0 and "#FFFFFF0B" or string.format("%s%02X", color,
                    math.floor(22 + math.min(1, math.abs(pct) / 3) * 52 + 0.5))
                local inset = focused and 1.2 or 0
                if focused then
                    g:rect(x, y, w, h, { corner = 8.5, color = color .. "98" })
                    g:rect(x + inset, y + inset, w - 2 * inset, h - 2 * inset, { corner = 7.3, color = "#0E121B" })
                end
                g:rect(x + inset, y + inset, w - 2 * inset, h - 2 * inset, { corner = 8.5 - inset, color = fill })
                g:rect(x + 4, y + 8, 2.5, h - 16, { corner = 1.25, color = color .. (pct == 0 and "36" or "E0") })
            end
        end, { key = "ov-bg:" .. page_start, transition = "none" })

        local grid_rows = { align = "start", spacing = 4, frame = { w = "fill" } }
        for r_start = page_start, page_end, columns do
            local row_cells = { spacing = 6, frame = { w = "fill" } }
            for i = r_start, math.min(r_start + columns - 1, page_end) do
                local tile_body, rname = overview_item(s.rows[i], columns)
                row_cells[#row_cells + 1] = ui.button(tile_body, function() open_detail(i) end, {
                    key = "item:" .. s.rows[i].code,
                    accent = "#00000000",
                    accessible_name = "查看" .. rname,
                    frame = { w = w, h = h },
                    shrink = false,
                })
            end
            if #row_cells < columns then row_cells[#row_cells + 1] = ui.spacer(0) end
            grid_rows[#grid_rows + 1] = ui.hstack(row_cells)
        end
        pages[#pages + 1] = ui.zstack { key = "ov-page:" .. page_start, align = "start",
            frame = { w = 432, h = height }, tiles_bg, ui.vstack(grid_rows) }
    end

    local bottom
    if #pages > 1 then
        -- 轮播或手动选中后定位该标的；用户翻页后刷新行情则保留浏览位置。
        pages.key = "watchlist:" .. capacity
        pages.initial_page = s.overview_page or math.ceil(s.focus / capacity)
        pages.on_change = function(pg)
            act:set { overview_page = pg }
        end
        bottom = ui.pager(pages)
    else
        bottom = pages[1]
    end

    local dom_color = up_cnt > down_cnt and red or down_cnt > up_cnt and green or blue
    return {
        size = "xl", header_height = header, leading = ring, center = head, trailing = trailing, bottom = bottom,
        background = ui.canvas(480, 260, function(g)
            g:rect(0, 0, 480, 260, { color = g:radial_gradient(150, 0, 340, {{0, dom_color .. "24"}, {1, "#080B11"}}) })
        end),
    }
end

local function close_detail()
    if not detail then return end
    cancel_minutes()
    detail, detail_page, hover_idx = false, 1, false
    act:set { detail = false, detail_page = 1, hover = false }
end

local function view(s)
    local row = s.rows[s.focus]
    local count, header = #s.rows, island.settings.header_height
    -- 详情有上下两排按钮时跟随顶栏收紧，避免命中区重叠。
    local gap = header >= 60 and 6 or 4
    local button_h = math.min(28, (header - gap) / 2)
    local small = s.detail and count > 1 and { w = 34, h = button_h } or nil
    local settings = ui.button(ui.symbol("Settings", { size = small and 14 or 17 }), island.open_settings,
        { key = "settings", accessible_name = "管理自选与提醒", frame = small })
    if not row then
        return { compact = { leading = p.chip { key = "empty", text = "暂无自选", icon = "Settings" } },
            minimal = ui.symbol("Settings"), expanded = { size = "s",
                center = p.titles("还没有自选", "在设置中按名称或代码搜索"), trailing = settings } }
    end
    -- 关注的市场可能已经收盘，其他市场仍有实时行情时保留整个自选入口。
    local active = false
    for _, entry in ipairs(s.rows) do
        if trading(entry) then active = true; break end
    end
    local q, code, show_change = row.q, row.code, has_change(row)
    local stale, status, stamp = row_status(row)
    local color = show_change and tint(q.pct) or "#ACB5C6"
    local name = q and q.name or row.name or display(code, row.ticker)
    local price_text = q and amount(q, q.last) or "—"
    local pct = show_change and text(percent(q.pct), "metric", color, code .. ":pct") or nil
    local reading = pct or text(row.now.live and status or row.now.label, "caption", gray)
    local mark = show_change and direction(q, color, code)
        or ui.symbol(stale and "History" or "Clock", { key = code .. ":old", size = 16, color = gray })
    local compact = { leading = ui.hstack { spacing = 5, mark,
        ui.text(name, { key = code .. ":name", frame = { max_w = 78 } }),
        show_change and not row.now.live and text(row.now.label, "caption", gray) or nil },
        trailing = ui.hstack { spacing = 7, text(price_text, "metric", color, code .. ":price"), reading } }
    if s.discreet then compact = { leading = ui.hstack { frame = { w = "fit" }, spacing = 4, mark, reading } } end
    compact.vertical = show_change and vertical(row, mark, color) or mark

    local actions = ui.hstack { spacing = small and 4 or 6,
        ui.button(ui.symbol("Refresh", { size = small and 14 or 16 }), function() refresh("manual") end,
            { key = "refresh", accessible_name = "刷新行情", loading = s.busy, frame = small }),
        settings }
    if not s.detail then
        return {
            active = active, compact = compact, minimal = mark,
            expanded = overview_screen(s, actions),
        }
    end

    local detail_trailing = count > 1 and ui.vstack { spacing = gap,
        ui.hstack { spacing = 4,
            ui.button(ui.symbol("ChevronLeft", { size = 13 }), function() step_detail(-1) end,
                { key = "prev-item", accessible_name = "上一只自选", frame = small }),
            ui.button(ui.symbol("ChevronRight", { size = 13 }), function() step_detail(1) end,
                { key = "next-item", accessible_name = "下一只自选", frame = small }) },
        actions,
    } or actions

    local configured = row.upper or row.lower or row.swing
    local on = enabled(row)
    local qval = row.market.quick
    local label = on and "今日静音" or row.muted and "恢复提醒" or ("今日盯住涨跌幅 " .. qval .. "%")
    local leading = ui.vstack { spacing = gap,
        ui.button(ui.hstack { spacing = 3, ui.symbol("ChevronLeft", { size = 12 }), text("总览", "caption") },
            close_detail, { key = "back", accessible_name = "返回自选总览", frame = { w = 62, h = button_h } }),
        ui.button(ui.hstack { spacing = 3,
            ui.symbol(row.muted and "QuietHours" or "Bell", { size = 12, color = on and blue or gray }),
            text(row.muted and "静音" or on and "提醒" or "盯盘", "caption", on and blue or gray) },
            function()
                if on then row.muted = true
                else
                    row.muted = false
                    if not configured then row.quick = true end
                end
                act:set {}
            end, { key = code .. ":" .. label, accessible_name = label, selected = not not on, frame = { w = 62, h = button_h } }),
    }

    local vwap = live_vwap(row)
    local show_avg = q and row.market.kind ~= "stock" and not stale
    local pts = row.points
    local h_pt = (q and s.hover and pts and #pts > 0) and pts[math.min(s.hover, #pts)] or nil
    local price_style = header >= 52 and "kpi" or "title"
    local title
    if h_pt then
        local h_diff = h_pt[2] - q.prev
        local h_col = show_change and tint(h_diff) or color
        local h_avg = show_avg and h_pt[3] or nil
        local sub = { spacing = 8,
            text(display(code, row.ticker) .. (q.unit and "  " .. q.unit or ""), "caption", gray),
            ui.text("分时 " .. (h_pt[4] or ""), { key = code .. ":htime", style = "caption", color = blue, transition = "none" }) }
        if h_avg then
            sub[#sub + 1] = ui.text("均 " .. amount(q, h_avg), { key = code .. ":avg", style = "caption", color = amber_text, transition = "none" })
        end
        sub[#sub + 1] = ui.spacer()
        if show_change then
            sub[#sub + 1] = ui.text(change_amount(q, h_pt[2]), { key = code .. ":diff", style = "metric", color = h_col, transition = "none" })
        else
            sub[#sub + 1] = text(status, "caption", gray)
        end
        title = ui.vstack { align = "start", spacing = 4,
            ui.hstack { spacing = 7,
                ui.text(name, { key = code .. ":name", style = "title", frame = { w = "fill", min_w = 48 } }),
                ui.text(amount(q, h_pt[2]), { key = code .. ":price", style = price_style, color = h_col, transition = "none" }),
                mark,
                show_change and ui.text(percent(h_diff / q.prev * 100), { key = code .. ":pct", style = "metric", color = h_col, transition = "none" }) or nil },
            ui.hstack(sub),
        }
    else
        local sub = { spacing = 7, text(display(code, row.ticker) .. (q and q.unit and " " .. q.unit or ""), "caption", gray) }
        if count > 1 then sub[#sub + 1] = text(s.focus .. "/" .. count, "caption", gray) end
        sub[#sub + 1] = text(status, "subtitle", stale and p.color.warning or gray)
        if stamp ~= "" then sub[#sub + 1] = text(stamp, "caption", gray) end
        if show_avg and vwap then
            sub[#sub + 1] = text("均 " .. amount(q, vwap), "caption", amber_text, code .. ":avg")
        end
        sub[#sub + 1] = ui.spacer()
        if show_change then
            sub[#sub + 1] = text(change_amount(q, q.last), "metric", color, code .. ":diff")
        end
        title = ui.vstack { align = "start", spacing = 4,
            ui.hstack { spacing = 7,
                ui.text(name, { key = code .. ":name", style = "title", frame = { w = "fill", min_w = 48 } }),
                text(price_text, price_style, color, code .. ":price"), mark, pct },
            ui.hstack(sub),
        }
    end
    local c_page = chart_page(row, color, s.hover)
    local init_dp = math.max(1, math.min(2, s.detail_page or 1))
    local bottom = q and ui.pager {
        key = "detail:" .. code, initial_page = init_dp,
        on_change = function(pg)
            detail_page = pg
            act:set { detail_page = pg }
        end,
        c_page, depth_page(row, color, vwap),
    } or c_page
    return {
        active = active, compact = compact, minimal = mark,
        expanded = { size = "xl", header_height = header, leading = leading, center = title, trailing = detail_trailing,
            bottom = bottom,
            background = ui.canvas(480, 260, function(g)
                g:rect(0, 0, 480, 260, { color = g:radial_gradient(150, 0, 340, {{0, color .. "28"}, {1, "#080B11"}}) })
            end),
        },
    }
end

cancel_minutes = function()
    if minutes then minutes(); minutes = nil end
    if rows[focus] and rows[focus].loading then rows[focus].loading, rows[focus].fetched = false, nil end
end

local function stock_minute_spec(row, src)
    if src == "sina" then
        local hdr = { Referer = "https://finance.sina.com.cn" }
        if row.market == cn then
            return {
                url = "https://cn.finance.sina.com.cn/minline/getMinlineData?symbol=" .. row.code .. "&version=7.11.0",
                headers = hdr, accept_encoding = "", timeout_ms = 6000,
            }, sina_cn_hk_series
        elseif row.market == hk then
            return {
                url = "https://stock.finance.sina.com.cn/hkstock/api/openapi.php/HK_StockService.getHKMinline?symbol=" .. row.code:sub(3),
                headers = hdr, accept_encoding = "", timeout_ms = 6000,
            }, sina_cn_hk_series
        else
            -- 新浪美股 1 分钟线未更新 .INX 与 .DJI，这两只指数改传 type=5（5 分钟线，约 24KB 压缩包）。
            local scale = (row.code == "us.INX" or row.code == "us.DJI") and "5" or "1"
            return {
                url = "https://stock.finance.sina.com.cn/usstock/api/json_v2.php/US_MinKService.getMinK?symbol=" .. row.code:sub(3):lower() .. "&type=" .. scale,
                headers = hdr, accept_encoding = "", timeout_ms = 8000,
            }, sina_us_series
        end
    end
    -- 通用 minute 对美股可能仅返回一条无日期的收盘记录。
    local api = row.market == us and "UsMinute" or "minute"
    return {
        url = "https://web.ifzq.gtimg.cn/appstock/app/" .. api .. "/query?code=" .. row.code,
        accept_encoding = "", timeout_ms = 6000,
    }, stock_series
end

local function load_minutes(force)
    local row = rows[focus]
    if mode ~= "expanded" or not detail or minutes or not row or not row.q or row.failed then return end
    if not force and row.fetched and os.time() - row.fetched < 60 then return end
    row.fetched = os.time()
    local function request_min(opts, parser, alt_src)
        local cancel
        cancel = http.request_async(opts, function(reply)
            if minutes ~= cancel then return end
            local pts, final = parser(reply, row)
            if not pts and not final and alt_src then
                minutes = nil
                local fb_opts, fb_parser = stock_minute_spec(row, alt_src)
                request_min(fb_opts, fb_parser, nil)
                return
            end
            minutes, row.loading = nil, false
            if pts or final then row.points = pts end
            -- 请求异常而非源端明确空序列时清掉节流标记，允许下次轮询或重展开立即重试，同时保留当节已有曲线。
            if not pts and not final then row.fetched = nil end
            act:set {}
        end)
        minutes, row.loading = cancel, cancel ~= nil
        if not cancel then row.fetched = nil end
    end
    if row.qt_key then
        local opts, parser = stock_minute_spec(row, stock_src)
        local alt = stock_src == "sina" and "tencent" or "sina"
        request_min(opts, parser, alt)
    elseif row.market.global then
        request_min({
            url = "https://gi.finance.sina.com.cn/hq/min/?symbol=" .. row.code:sub(4),
            headers = { Referer = "https://finance.sina.com.cn" }, accept_encoding = "", timeout_ms = 6000,
        }, sina_array_series)
    elseif row.market.kind == "nf" then
        request_min({
            url = "https://stock2.finance.sina.com.cn/futures/api/json.php/InnerFuturesNewService.getMinLine?symbol=" .. row.code:sub(4),
            headers = { Referer = "https://finance.sina.com.cn" }, accept_encoding = "", timeout_ms = 6000,
        }, sina_array_series)
    else
        request_min({
            url = "https://stock2.finance.sina.com.cn/futures/api/json.php/GlobalFuturesService.getGlobalFuturesMinLine?symbol=" .. row.code:sub(4) .. "&type=1d",
            headers = { Referer = "https://finance.sina.com.cn" }, accept_encoding = "", timeout_ms = 6000,
        }, hf_series, nil)
    end
end

open_detail = function(index, page)
    if not rows[index] then return end
    if index ~= focus then cancel_minutes() end
    focus, detail, detail_page, hover_idx = index, true, page or 1, false
    load_minutes()
    act:set { focus = focus, detail = true, detail_page = detail_page, hover = false, overview_page = false }
end

step_detail = function(delta)
    local n = #rows
    if n <= 1 then return end
    open_detail((focus - 1 + delta) % n + 1, detail_page)
end

local function update_rotation()
    if rotation then rotation:cancel(); rotation = nil end
    if not island.settings.auto_rotate or #rows < 2 or (mode ~= "compact" and mode ~= "minimal") then return end
    -- 仅切换可见读数，不触发刷新或加载分时；点击提醒后先让展开直达对应标的。
    rotation = island.every(island.settings.rotate_interval * 1000, function()
        if alert_jump then return end
        focus, detail, detail_page, hover_idx = focus % #rows + 1, false, 1, false
        act:set { focus = focus, detail = false, detail_page = 1, hover = false, overview_page = false }
    end)
end

local function update_clocks()
    local utc, times, closed = os.time(), {}, false
    for _, row in ipairs(rows) do
        local now = times[row.market] or clock(row.market, utc)
        times[row.market] = now
        if row.now and row.now.live and not now.live then closed = true end
        -- 美股按美东零点、夜盘品种按交易节切日重置去重与静音，跨北京零点不中断。
        if row.now and row.now.session ~= now.session then row.sent, row.muted, row.quick = {}, false, false end
        row.now = now
    end
    return closed
end

local function wake_after(delay)
    if timer then timer:cancel() end
    timer = island.after(delay * 1000, function()
        timer = nil
        refresh("tick")
    end)
end

local function schedule()
    -- 共用一个定时器，最早切换时段的市场先唤醒；全部缺报时降频。
    local delay = math.huge
    for _, row in ipairs(rows) do
        delay = math.min(delay, row.now.wait)
        if row.market.roll then delay = math.min(delay, 86400 - row.now.ts % 86400) end
        if row.now.live or row.now.closing then
            delay = math.min(delay, (row.now.closing or trading(row)) and poll_sec or 60)
        end
    end
    wake_after(delay)
end

-- 搜索时保存的时段用于离线启动。北京时间换日后按需重新核对，处理夏令时和交易所调整；
-- 更新只影响运行中的时钟，失败时沿用上次有效数据，不改写用户的自选与提醒。
local function refresh_sessions()
    local today = math.floor((os.time() + 8 * 3600) / 86400)
    for _, row in ipairs(rows) do
        if row.market.dynamic and row.checked ~= today and not row.checking then
            row.checked = today
            local cancel = sessions.fetch(row.code, function(info)
                row.checking = nil
                if not info then return end
                info.key = row.code
                local market = meta_for(row.code, info)
                if not market or not market.dynamic then return end
                local changed = #market.segs ~= #row.market.segs
                for i, seg in ipairs(market.segs) do
                    local old = row.market.segs[i]
                    if not old or old[1] ~= seg[1] or old[2] ~= seg[2] then changed = true end
                end
                if not changed then return end
                row.market, row.points, row.fetched = market, nil, nil
                if row == rows[focus] then cancel_minutes(); hover_idx = false end
                if row.q then row.q.session = quote_session(market, row.q.ts) end
                refresh("tick")
            end)
            row.checking = cancel
        end
    end
end

local function apply_quotes(batch, parse, round)
    if update_clocks() and round.left > 1 then act:set {} end
    -- 仅处理发出请求时选中的标的，未开市的市场不应被判为缺报。
    for _, i in ipairs(batch) do
        local row = rows[i]
        local q = parse(row)
        local old, now = row.q, row.now
        -- 同源拒绝时间倒退；跨源切源或回退时，盘中容许 120 秒时钟差，休市按交易节对齐收盘快照。
        local stale_cross = old and q and q.src ~= old.src
            and (q.session < old.session or (now.live and q.ts < old.ts - 120))
        if q and (q.ts > now.ts + 60
            or (old and q.src == old.src and q.ts < old.ts)
            or stale_cross) then
            q = nil
        end
        if q then
            -- 价格小数位单调固定：曾出现三位小数后，后续两位小数快照自动补零对齐，避免数值过渡跳宽。
            row.digits = q.is_idx and 2 or math.max(row.digits or 2, q.digits)
            q.digits = row.digits
            if old and old.day == q.day then
                q.pe, q.mcap = q.pe or old.pe, q.mcap or old.mcap
                q.turnover_rate = q.turnover_rate or old.turnover_rate
                if q.src == old.src then q.avg = q.avg or old.avg end
                q.limit_up, q.limit_down = q.limit_up or old.limit_up, q.limit_down or old.limit_down
            end
            if not row.failed then round.previous[i] = old end
            if old and q.session ~= old.session then
                if i == focus then
                    cancel_minutes()
                    hover_idx = false
                end
                row.points, row.fetched = nil, nil
            end
            row.q = q
        end
        row.failed = not q
        if i == focus then load_minutes(round.manual) end
    end
end

local function finish_round(round)
    round.left = round.left - 1
    if round.left > 0 then return end
    -- 两路回执可能跨过休市点。整轮完成后按自选顺序判断，未发出的提醒不占去重名额。
    local hits = {}
    for i, row in ipairs(rows) do
        local reasons = crossed(row, round.previous[i])
        if reasons then hits[#hits + 1] = { row = row, index = i, reasons = reasons } end
    end
    schedule()
    act:set { busy = false, hover = hover_idx }
    if #hits > 0 then
        alert = island.alert { id = "threshold", channel = "threshold", duration = 5,
            accent = tint(hits[1].row.q.pct), view = notice(hits, island.settings.discreet),
            on_click = function()
                alert_jump = mode ~= "expanded"
                open_detail(hits[1].index)
            end,
            on_end = function() alert = nil end }
    end
end

local function send_qt_batch(batch, codes, round, can_fallback)
    local cancel
    cancel = http.request_async(quote_options(true, table.concat(codes, ",")), function(reply)
        if pending_qt ~= cancel then return end
        pending_qt = nil
        local data = decode(reply)
        local parsed, ok = {}, false
        if data then
            for _, i in ipairs(batch) do
                local row = rows[i]
                local q = quote(row, data[row.qt_key])
                if q then parsed[row], ok = q, true end
            end
        end
        if not ok and can_fallback then
            local fb_codes = {}
            for idx, i in ipairs(batch) do fb_codes[idx] = rows[i].sina_key end
            local fb_cancel
            fb_cancel = http.request_async(quote_options(false, table.concat(fb_codes, ",")), function(fb_reply)
                if pending_qt ~= fb_cancel then return end
                pending_qt = nil
                local fb_data = parse_sina_body(fb_reply)
                apply_quotes(batch, function(row) return fb_data and sina_stock_quote(row, fb_data[row.sina_key]) end, round)
                finish_round(round)
            end)
            if fb_cancel then pending_qt = fb_cancel; return end
        end
        apply_quotes(batch, function(row) return parsed[row] end, round)
        finish_round(round)
    end)
    pending_qt = cancel
    if not cancel then
        apply_quotes(batch, function() return nil end, round)
        finish_round(round)
    end
    return cancel ~= nil
end

local function send_sina_batch(batch, codes, round, can_fallback)
    local cancel
    cancel = http.request_async(quote_options(false, table.concat(codes, ",")), function(reply)
        if pending_sina ~= cancel then return end
        pending_sina = nil
        local data = parse_sina_body(reply)
        local parsed, main_batch, fb_batch, fb_codes = {}, {}, {}, {}
        for _, i in ipairs(batch) do
            local row = rows[i]
            parsed[row] = data and parse_sina(row, data[row.sina_key])
            -- 按标的补查，避免同批指数或期货有报价时掩盖股票空行。
            if row.qt_key and can_fallback and not parsed[row] then
                fb_batch[#fb_batch + 1], fb_codes[#fb_codes + 1] = i, row.qt_key
            else main_batch[#main_batch + 1] = i end
        end
        if #main_batch > 0 then
            apply_quotes(main_batch, function(row) return parsed[row] end, round)
        end
        if #fb_batch > 0 and not pending_qt then
            round.left = round.left + 1
            send_qt_batch(fb_batch, fb_codes, round, false)
        elseif #fb_batch > 0 then
            apply_quotes(fb_batch, function() return nil end, round)
        end
        finish_round(round)
    end)
    pending_sina = cancel
    if not cancel then
        apply_quotes(batch, function() return nil end, round)
        finish_round(round)
    end
    return cancel ~= nil
end

refresh = function(source)
    if #rows == 0 then return end
    -- 时段结束立即退出活跃，不等待补报或其他市场的网络请求。
    local closed = source and update_clocks()
    if closed then act:set {} end
    if pending_qt or pending_sina then return end
    local manual = source == "manual"
    local qt_batch, qt_codes, sina_batch, sina_codes = {}, {}, {}, {}
    local closing_in = math.huge
    refresh_sessions()
    for i, row in ipairs(rows) do
        if row.now.live then closing_in = math.min(closing_in, row.now.wait) end
        if source ~= "tick" or row.now.live or row.now.closing then
            if row.qt_key and stock_src == "tencent" then
                qt_batch[#qt_batch + 1], qt_codes[#qt_codes + 1] = i, row.qt_key
            else
                sina_batch[#sina_batch + 1], sina_codes[#sina_codes + 1] = i, row.sina_key
            end
        end
    end
    local left = (#qt_batch > 0 and 1 or 0) + (#sina_batch > 0 and 1 or 0)
    if left == 0 then
        schedule()
        if not closed then act:set {} end
        return
    end
    local round = { left = left, manual = manual, previous = {} }
    local started = false
    if #qt_batch > 0 and send_qt_batch(qt_batch, qt_codes, round, true) then started = true end
    if #sina_batch > 0 and send_sina_batch(sina_batch, sina_codes, round, true) then started = true end
    -- 临近收盘时请求可能跨界，等待网络期间也要按时撤下行情。
    if started and closing_in <= 60 then wake_after(closing_in) end
    if started and manual then act:set { busy = true } end
end

local function stop()
    if timer then timer:cancel(); timer = nil end
    if rotation then rotation:cancel(); rotation = nil end
    if pending_qt then pending_qt(); pending_qt = nil end
    if pending_sina then pending_sina(); pending_sina = nil end
    for _, row in ipairs(rows) do
        if row.checking then row.checking(); row.checking, row.checked = nil, nil end
    end
    if alert then alert:dismiss(); alert = nil end
    cancel_minutes()
end

local function configure(settings)
    local src_changed = settings.provider ~= stock_src
    local reload = not act or src_changed or poll_sec ~= settings.interval or act.state.discreet ~= settings.discreet
    local previous, selected = {}, rows[focus]
    for _, row in ipairs(rows) do previous[row.code] = row end
    local seen, next_rows, next_focus = {}, {}, 1
    for _, item in ipairs(type(settings.watchlist) == "table" and settings.watchlist or {}) do
        local code = type(item) == "table" and item.enabled ~= false and symbol(item.code)
        if code and not seen[code] and #next_rows < 24 then
            local upper, lower, swing = rules(item)
            local row = previous[code]
            local checked = type(item.info) == "table" and tonumber(item.info.checked) or nil
            if not row or row.snapshot ~= checked then
                row = instrument(code, item.info)
                if row and checked then
                    row.snapshot, row.checked = checked, math.floor((checked + 8 * 3600) / 86400)
                end
            end
            if row then
                seen[code] = true
                if not row.sent or row.upper ~= upper or row.lower ~= lower or row.swing ~= swing then
                    reload = true
                    row.upper, row.lower, row.swing = upper, lower, swing
                    row.sent, row.muted, row.quick, row.q = {}, false, false, nil
                    row.points, row.fetched = nil, nil
                end
                row.name, row.ticker = saved_name(item), item.ticker
                next_rows[#next_rows + 1] = row
                if row ~= rows[#next_rows] then reload = true end
                if selected and code == selected.code then next_focus = #next_rows end
            end
        end
    end
    -- 拖动顶栏高度或轮播间隔只更新显示，不打断分时、撤销提醒或重发全表查询。
    if not reload and #next_rows == #rows then
        update_rotation()
        act:set { overview_page = false }
        return
    end
    stop()
    rows, focus, poll_sec, stock_src = next_rows, next_focus, settings.interval, settings.provider
    for _, row in ipairs(rows) do
        if src_changed or not row.points then row.fetched = nil end
    end
    if not rows[focus] or not selected or rows[focus].code ~= selected.code then
        detail, detail_page, hover_idx, alert_jump = false, 1, false, false
    end
    update_clocks()
    local state = { rows = rows, focus = focus, detail = detail, detail_page = detail_page, hover = hover_idx,
        overview_page = false, discreet = settings.discreet, busy = false }
    if act then act:set(state)
    else act = island.activity { id = "quotes", channel = "quotes", priority = 35, accent = blue, view = view, state = state } end
    update_rotation()
    refresh()
end

island.preview(function(request)
    local ts = civil_ts(2026, 12, 18, 14, 27, 0)
    local q = { name = "沪金主连", last = 798.52, prev = 790.60, high = 800.40, open = 792.20,
        low = 789.80, pct = 1.00, amp = 1.34,
        vol = 267185, oi = 168580, avg = 795.40,
        bid = 798.50, ask = 798.54, bid_vol = 18, ask_vol = 11, book_b = 86, book_a = 54,
        day = "20261218", session = "20261218", ts = ts,
        time = "14:27", digits = 2, unit = "CNY" }
    local now = { live = true, day = q.day, session = q.session, ts = ts,
        seg_start = ts - 57 * 60, label = "盘中" }
    local closed_us = { live = false, day = q.day, session = q.session, ts = ts,
        seg_start = ts, label = "收盘" }
    local sample = { code = "nf_AU0", market = cn_0230, def = nf_defs.AU, now = now, q = q, swing = 1, points = {} }
    if request.kind == "alert" and request.channel == "threshold" then
        return { accent = red, view = notice({ { row = sample, reasons = { "涨幅达 1%" } } }, island.settings.discreet) }
    elseif request.kind == "activity" and request.channel == "quotes" then
        local function mk(code, mkt, def, st, name, last, prev, pct, digits, unit, avg, swing)
            return { code = code, market = mkt, def = def, now = st, swing = swing,
                q = { name = name, last = last, prev = prev, high = last, open = prev, low = prev,
                    pct = pct, avg = avg, day = q.day, session = q.session, ts = ts,
                    time = mkt == us and "16:00 ET" or q.time, digits = digits or 2, unit = unit } }
        end
        return { accent = blue, view = view { focus = 1, detail = false, detail_page = 1,
            hover = false, discreet = island.settings.discreet,
            rows = {
                sample,
                mk("sh000001", cn, nil, now, "上证指数", 3428.60, 3385.94, 1.26, 2),
                mk("hkHSI", hk, nil, now, "恒生指数", 22006.64, 21872.67, 0.61, 2),
                mk("hk00700", hk, nil, now, "腾讯控股", 341.000, 342.000, -0.29, 3, "HKD"),
                mk("nf_T0", cffex_bond, nf_defs.T, now, "10年国债", 110.615, 110.500, 0.10, 3, "CNY", 110.646),
                mk("hf_CL", hf_cme, hf_defs.CL, now, "WTI原油", 81.48, 80.00, 1.85, 2, "USD"),
                mk("us.IXIC", us, nil, closed_us, "纳斯达克", 20184.50, 19901.89, 1.42, 2),
                mk("nf_RB0", cn_23, nf_defs.RB, now, "螺纹钢主连", 3352.00, 3391.00, -1.15, 2, "CNY", 3366.00),
                mk("hf_GC", hf_cme, hf_defs.GC, now, "纽约黄金", 2652.40, 2666.30, -0.52, 2, "USD"),
            } } }
    end
end)

island.on("presentation", function(id, next_mode)
    if id ~= "quotes" then return end
    mode = next_mode
    update_rotation()
    if mode == "expanded" then
        if alert_jump then
            alert_jump = false
            load_minutes()
        else
            detail, detail_page, hover_idx = false, 1, false
        end
        act:set { detail = detail, detail_page = detail_page, hover = hover_idx }
    else
        alert_jump, hover_idx = false, false
        cancel_minutes()
    end
end)
island.on("settings", configure)
island.on("unload", function()
    stop()
    act:finish()
end)
configure(island.settings)
