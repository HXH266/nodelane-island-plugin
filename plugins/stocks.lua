--[[
==IslandPlugin==
@id          stocks
@name        股票与期货
@description A 股、港股、美股与国内外期货自选行情，查看分时与均价走势，设置到价和涨跌幅提醒
@version     0.3.0
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        stocks.store/icon.png
@tags        A股 港股 美股 期货 盯盘 自选 行情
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

[discreet]
type = "toggle"
label = "低调模式"
description = "收起时只显示涨跌幅，提醒隐藏名称、代码和价格。展开自选可查看详情。"
default = false
==/Settings==

==Channels==
quotes = { kind = "activity", label = "自选行情", resident = "always", description = "设为按需时，盘中收到当节行情后自动显示。" }
threshold = { kind = "alert", label = "到价与涨跌幅", level = "banner", description = "只提醒已设置的条件。点提醒切换关注的标的。" }
==/Channels==
]]
local ffi = require "ffi"
local ui, p, f = island.ui, require "island.presentation", require "island.forms"
local http, json = require "island.http", require "island.json"
local red, green, blue, amber, gray = "#FF626D", "#36D69B", "#6AB6FF", "#F6C85FA8", p.color.secondary
local rows, focus, mode, act, alert = {}, 1
local pending_qt, pending_sina, minutes, timer, refresh, select_stock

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
        .. "AP:苹果 CJ:红枣 PK:花生 UR:尿素 SF:硅铁 SM:锰硅 RS:菜籽 WH:强麦 PM:普麦 RI:早籼稻 LR:晚籼稻 JR:粳稻 ZC:动力煤" },
    { cn_day, nil, "EC:欧线" },
} do
    for var, short in group[3]:gmatch("([A-Z]+):(%S+)") do
        nf_defs[var] = { market = group[1], unit = group[2], short = short }
    end
end

local hf_defs = {}
for _, group in ipairs {
    { hf_cme, "USD", "GC:纽约黄金 SI:纽约白银 HG:美铜 XPT:纽约铂金 XPD:纽约钯金 CL:WTI原油 NG:美天然气 "
        .. "S:美豆 C:美玉米 W:美麦 BO:美豆油 SM:美豆粕 CT:美棉 KC:美咖啡 SB:美糖" },
    { hf_cme, nil, "NQ:纳指期货 ES:标普期货 YM:道指期货 NK:日经期货 DX:美元指数" },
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

    -- 外盘期货用 .F 或 hf_ 标记，与 AU、CL、SI、ES 等真实美股代码严格区分。
    local hf_raw = s:match("^HF_([A-Z0-9]+)$") or s:match("^([A-Z0-9]+)%.F$")
        or (s == "CHA50CFD" and s or nil)
    if hf_raw then
        local target = hf_alias[hf_raw] or hf_raw
        if hf_defs[target] then return "hf_" .. target end
        return
    end

    -- 国内期货：品种字母 + 0（主连）或 4 位年月（如 AU2702、FG2705、IF2701），兼容 nf_ 前缀。
    local nf_body = s:match("^NF_([A-Z]+%d+)$") or s
    local nf_var, nf_tail = nf_body:match("^([A-Z][A-Z]?)(%d+)$")
    if nf_var and nf_defs[nf_var] then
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

local function display(code)
    if code:sub(1, 3) == "nf_" then return code:sub(4) end
    if code:sub(1, 3) == "hf_" then
        local def = hf_defs[code:sub(4)]
        return def and def.disp or (code:sub(4) .. ".F")
    end
    local prefix = code:sub(1, 2)
    if prefix == "hk" or prefix == "us" then return code:sub(3):gsub("^%.", "") .. "." .. prefix:upper() end
    return code:upper()
end

local function meta_for(code)
    if code:sub(1, 3) == "nf_" then
        local var = code:sub(4):match("^([A-Z]+)")
        local def = nf_defs[var]
        return def.market, code, def
    elseif code:sub(1, 3) == "hf_" then
        local def = hf_defs[code:sub(4)]
        return def.market, code, def
    end
    local prefix = code:sub(1, 2)
    local market = prefix == "hk" and hk or prefix == "us" and us or cn
    -- 港美股批量报价用 r_ 前缀，分时仍用普通代码。普通 hk 报价实测延迟约 15 分钟。
    return market, market == cn and code or "r_" .. code
end

local function limit(value, max)
    if type(value) ~= "string" or #value > 10 or not value:match("^%d+%.?%d*$") then return end
    local n = tonumber(value)
    if n and n > 0 and n <= max and not value:find("%.%d%d%d%d") then return n end
end

local function rules(v)
    return limit(v.upper, 999999), limit(v.lower, 999999), limit(v.swing, 100)
end

local function validate(v)
    local code = symbol(v.code)
    if not code then return { code = "请输入股票或期货代码，如 600519、00700、AAPL、AU0、GC.F" } end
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
    key = "watchlist", title = "自选与提醒", add_label = "添加自选", reorderable = true, toggleable = true,
    item = function(v)
        local code, labels = symbol(v.code), {}
        if not code then return { title = "请检查代码" } end
        local name, upper, lower, swing = display(code), rules(v)
        for _, row in ipairs(rows) do
            if row.code == code and row.q then name = row.q.name .. "   " .. name end
        end
        if upper then labels[#labels + 1] = "涨至 " .. upper end
        if lower then labels[#labels + 1] = "跌至 " .. lower end
        if swing then labels[#labels + 1] = "±" .. swing .. "%" end
        return { title = name, subtitle = #labels > 0 and table.concat(labels, "   ") or "仅看行情" }
    end,
    editor = f.form { title = "自选与提醒", validate = validate, fields = {
        f.text("code", "证券代码", { required = true, placeholder = "如 600519、00700、AAPL、AU0、IF2701、GC.F" }),
        f.text("upper", "价格涨至", { placeholder = "按报价币种，留空不提醒" }),
        f.text("lower", "价格跌至", { placeholder = "按报价币种，留空不提醒" }),
        f.text("swing", "日涨跌幅达到（%）", { placeholder = "如 3 表示上涨或下跌 3%，留空关闭" }),
    } },
}
island.preferences { mount = f.page { tabs = {
    { id = "watch", title = "自选列表", children = {
        watchlist, island.prefs.settings_section { keys = { "discreet" } },
        island.prefs.row { title = "股票与国内外期货可混排，最多 24 只",
            description = "A 股如 600519（上证指数 sh000001），港股如 00700，美股如 AAPL。国内期货主连填 0、合约填 4 位年月（如 AU0、FG2705、IF2701）；外盘期货加 .F（如 GC.F、CL.F、A50.F）。" },
        island.prefs.row { title = "盘中约每 15 秒检查一次，期货按昨结计涨跌幅",
            description = "股票查腾讯行情，期货查新浪行情。首次报价不提醒，每个条件每个方向每交易节最多一次。无条件时点铃铛可按品种档位临时盯盘（国债 ±0.5%、股指与贵金属及外盘 ±2%、其余 ±3%）。" },
    } },
    { id = "codes", title = "代码速查", children = {
        island.prefs.row { title = "沪深京、港股与美股",
            description = "沪深京：600519、510300、920001；指数：sh000001（上证）、sz399001（深成）、sz399006（创业板）。港股：00700、HSI、HSTECH。美股：AAPL、BRK.B、IXIC、NDX、INX、DJI。" },
        island.prefs.row { title = "国内期货 · 金属、能源与黑色（0 为主连，或填 4 位年月如 AU2702）",
            description = "贵金属与有色：AU0 沪金、AG0 沪银、CU0 沪铜、AL0 沪铝、AD0 铝合金、AO0 氧化铝、ZN0 沪锌、NI0 沪镍、SN0 沪锡。能源与黑色：SC0 原油、FU0 燃油、LU0 低硫燃油、RB0 螺纹钢、HC0 热卷、I0 铁矿石、J0 焦炭、JM0 焦煤、EC0 集运欧线。" },
        island.prefs.row { title = "国内期货 · 化工、新能源、农产品与中金所",
            description = "化工与广期：TA0 PTA、MA0 甲醇、FG0 玻璃、SA0 纯碱、SH0 烧碱、RU0 橡胶、V0 PVC、PP0 聚丙烯、LC0 碳酸锂、SI0 工业硅、PS0 多晶硅。农产品：M0 豆粕、Y0 豆油、P0 棕榈油、OI0 菜油、RM0 菜粕、C0 玉米、CF0 棉花、SR0 白糖、LH0 生猪、AP0 苹果。中金所：IF0 沪深300、IH0 上证50、IC0 中证500、IM0 中证1000、TS0/TF0/T0/TL0 国债。" },
        island.prefs.row { title = "常用外盘期货（统一加 .F 后缀，兼容 hf_ 前缀）",
            description = "贵金属与有色：GC.F 纽约黄金、SI.F 纽约白银、HG.F 美铜、XPT.F 铂金、XPD.F 钯金、CAD.F 伦铜、AHD.F 伦铝、NID.F 伦镍。能源与农产品：CL.F（或 WTI.F）WTI 原油、OIL.F（或 BRENT.F）布伦特原油、NG.F 美天然气、S.F 美豆、C.F 美玉米、W.F 美麦。股指：A50.F 富时中国 A50、HSI.F 恒指期货、NQ.F 纳指期货、ES.F 标普期货、YM.F 道指期货、NK.F 日经期货。" },
    } },
} } }

local function night_trade_day(t, h, sec, pivot_sec)
    local add
    if sec >= pivot_sec then add = h.wday == 6 and 3 or h.wday == 7 and 2 or 1
    else add = h.wday == 7 and 2 or h.wday == 1 and 1 or 0 end
    return os.date("!%Y%m%d", t + add * 86400)
end

local function clock(market, utc)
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

    local t = market == us and eastern(utc) or utc + 8 * 3600
    local h = os.date("!*t", t)
    local sec = t % 86400
    local day = os.date("!%Y%m%d", t)
    local workday = h.wday > 1 and h.wday < 7

    if market.night then
        local n_open, n_end = market.night[1], market.night[2]
        local session = night_trade_day(t, h, sec, market.pivot * 60)
        if n_end > 1440 then
            local tail_end = (n_end - 1440) * 60 + 60
            if sec < tail_end and h.wday >= 3 and h.wday <= 7 then
                local elapsed = 86400 - n_open * 60 + sec
                return { day = day, session = session, ts = t, seg_start = t - elapsed,
                    live = true, label = "夜盘", wait = tail_end - sec }
            end
        end
        if not workday then
            return { day = day, session = session, ts = t, seg_start = t,
                live = false, label = "休市", wait = 86400 - sec }
        end
        local d_first = market.segs[2][1] * 60
        if sec < d_first then
            return { day = day, session = session, ts = t, seg_start = t,
                live = false, label = "盘前", wait = d_first - sec }
        end
        for idx = 2, #market.segs do
            local s, e = market.segs[idx][1] * 60, market.segs[idx][2] * 60 + 60
            if sec < s then
                return { day = day, session = session, ts = t, seg_start = t,
                    live = false, label = s < 720 * 60 and "早休" or "午休", wait = s - sec }
            elseif sec < e then
                return { day = day, session = session, ts = t, seg_start = t - (sec - s),
                    live = true, label = "盘中", wait = e - sec }
            end
        end
        local open_sec = n_open * 60
        if sec < open_sec then
            return { day = day, session = session, ts = t, seg_start = t,
                live = false, label = sec >= market.pivot * 60 and "待夜盘" or "收盘", wait = open_sec - sec }
        end
        if n_end <= 1440 then
            local end_sec = n_end * 60 + 60
            if sec < end_sec then
                return { day = day, session = session, ts = t, seg_start = t - (sec - open_sec),
                    live = true, label = "夜盘", wait = end_sec - sec }
            end
            return { day = day, session = session, ts = t, seg_start = t,
                live = false, label = "收盘", wait = 86400 - sec }
        end
        return { day = day, session = session, ts = t, seg_start = t - (sec - open_sec),
            live = true, label = "夜盘", wait = 86400 - sec }
    end

    if not workday then
        return { day = day, session = day, ts = t, seg_start = t,
            live = false, label = "休市", wait = 86400 - sec }
    end
    for idx, seg in ipairs(market.segs) do
        local s = seg[1] * 60
        local extra = idx == #market.segs and (market.extra or 0) * 60 or 0
        local e = seg[2] * 60 + extra + 60
        if sec < s then
            local label = idx == 1 and "盘前" or (s < 720 * 60 and "早休" or "午休")
            return { day = day, session = day, ts = t, seg_start = t,
                live = false, label = label, wait = s - sec }
        elseif sec < e then
            local label = extra > 0 and sec >= seg[2] * 60 and "竞价" or "盘中"
            return { day = day, session = day, ts = t, seg_start = t - (sec - s),
                live = true, label = label, wait = e - sec }
        end
    end
    return { day = day, session = day, ts = t, seg_start = t,
        live = false, label = "收盘", wait = 86400 - sec }
end

local function quote_session(market, ts)
    if market.zone then
        local utc = ts - 8 * 3600
        local shifted = market.zone == "cme" and (eastern(utc) + 6 * 3600) or (london(utc) - 3600)
        return os.date("!%Y%m%d", shifted)
    elseif market.night then
        return night_trade_day(ts, os.date("!*t", ts), ts % 86400, market.pivot * 60)
    end
    return os.date("!%Y%m%d", ts)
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
    if y and m and m >= 1 and m <= 12 and d and d >= 1 and d <= 31
        and h and h <= 23 and mi and mi <= 59 and s and s <= 59 then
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
    local digits = decimals(v[4])
    if market == us then
        tolerance = tolerance + (10^(-digits) + ratio * 10^(-decimals(v[5]))) / 2
    end
    if math.abs(last - prev * ratio) > tolerance then return end
    -- 港股另有人民币及美元柜台，指数不标货币。
    local unit = market == hk and code:match("^%d") and v[76] or market == us and code:sub(1, 1) ~= "." and v[36]
    if unit ~= "HKD" and unit ~= "USD" and unit ~= "CNY" then unit = nil end
    local ts = civil_ts(y, m, d, hh, mm, ss)
    local day = ("%04d%02d%02d"):format(y, m, d)
    return { name = v[2], last = last, prev = prev, open = open, high = high, low = low, pct = pct,
        day = day, session = day, ts = ts, time = ("%02d:%02d"):format(hh, mm) .. (market == us and " ET" or ""),
        digits = digits, unit = unit }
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
    if not reply or reply.status ~= 200 or type(reply.body) ~= "string" then return end
    local map = {}
    for key, val in reply.body:gmatch('hq_str_([%w_]+)="([^"\r\n]*)"') do
        if val ~= "" then map[key] = split_csv(val) end
    end
    return map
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
    if market.kind == "hf" then
        if #f < 14 then return end
        raw_name = f[14]
        Y, M, D = f[13]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
        hh, mm, ss = f[7]:match("^(%d%d):(%d%d):(%d%d)$")
        last, prev, open, high, low = price(f[1]), price(f[8]), price(f[9]), price(f[5]), price(f[6])
        digits = fut_decimals(f[1], f[8], f[9], f[5], f[6])
    elseif market.cffex then
        if #f < 50 then return end
        raw_name = f[50] ~= "" and f[50] or f[#f]
        Y, M, D = f[37]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
        hh, mm, ss = f[38]:match("^(%d%d):(%d%d):(%d%d)$")
        open, high, low, last, prev = price(f[1]), price(f[2]), price(f[3]), price(f[4]), price(f[14])
        digits = market == cffex_bond and row.code:sub(4, 5) ~= "TL" and 3
            or fut_decimals(f[4], f[14], f[1], f[2], f[3])
    else
        if #f < 18 then return end
        raw_name = f[1]
        Y, M, D = f[18]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
        hh, mm, ss = f[2]:match("^(%d?%d)(%d%d)(%d%d)$")
        open, high, low, last, prev = price(f[3]), price(f[4]), price(f[5]), price(f[9]), price(f[11])
        local vol = tonumber(f[15])
        if not (vol and vol >= 0) then return end
        digits = fut_decimals(f[9], f[11], f[3], f[4], f[5])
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
        day = day, session = quote_session(market, ts), ts = ts, time = ("%02d:%02d"):format(h, mi),
        digits = digits, unit = row.def and row.def.unit }
end

local function current(q, now)
    return q and now.live and q.ts >= now.seg_start and now.ts - q.ts <= 120
end

local function enabled(row)
    return not row.muted and (row.upper or row.lower or row.swing or row.quick)
end

local function crossed(row, q, now)
    local old = row.q
    -- 仅比较同一交易时段的连续有效快照。每个方向独立去重，来回穿线不会反复弹出。
    if not enabled(row) or row.failed or not current(q, now) or not current(old, now)
        or q.ts <= old.ts then return end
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

local function tint(q)
    return q and q.pct > 0 and red or q and q.pct < 0 and green or "#CAD2DF"
end

local function percent(q)
    return q and string.format(q.pct == 0 and "%.2f%%" or "%+.2f%%", q.pct) or "—"
end

local function amount(q, value)
    return string.format(q.digits == 3 and "%.3f" or "%.2f", value)
end

local function text(value, style, color, key)
    return ui.text(value, { style = style, color = color, key = key,
        transition = key and "numeric" or "fade" })
end

local function direction(q, color, code)
    return ui.canvas(22, 20, function(g)
        local stroke = { color = color, width = 2 }
        if not q or q.pct == 0 then g:line(3, 10, 19, 10, stroke); return end
        local d = q.pct > 0 and 1 or -1
        g:path({{2,10+6*d},{8,10-d},{12,10+2*d},{20,10-6*d}}, stroke)
        g:path({{13,10-6*d},{20,10-6*d},{20,10}}, stroke)
    end, { key = code .. ":direction" })
end

local function vertical(row, mark, color, stale)
    if not row.q then return mark end
    local column = { spacing = 0, mark }
    -- 历史图标替代了涨跌箭头，灰色旧报价仍需标明方向。
    if stale then column[2] = direction(row.q, color, row.code) end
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
    local color = more and blue or tint(q)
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
        detail = (reasons[2] or price_str) .. "    " .. percent(q) .. "    " .. q.time
    end
    return {
        compact = { leading = ui.hstack { spacing = 5, ui.symbol("Bell", { color = color }),
            text(more and #hits .. " 只自选" or name, "label") },
            trailing = text(more and "触发提醒" or percent(q), "metric", color) },
        expanded = { size = "s", leading = p.badge("Bell", color),
            center = ui.vstack { align = "start", spacing = 4, title, text(detail, "metric", color) },
            trailing = ui.button(text("今日静音", "label"), function()
                for _, hit in ipairs(hits) do hit.row.muted = true end
                act:set {}
            end, { key = "mute:" .. hits[1].row.code, frame = { w = 84, h = 36 } }),
        },
    }
end

local function map_segment_x(segs, night, hm, strict)
    if night and hm < 360 then hm = hm + 1440 end
    local span, acc = 0, 0
    for _, seg in ipairs(segs) do span = span + (seg[2] - seg[1]) end
    for _, seg in ipairs(segs) do
        local s, e = seg[1], seg[2]
        if not strict and hm == s - 1 then hm = s end
        if hm >= s and hm <= e then
            return (acc + (hm - s)) / span
        end
        acc = acc + (e - s)
    end
end

-- 横轴按各市场全天有效交易分钟归一化，压掉早休、午休与日夜盘间隔。
local function stock_series(reply, row)
    local body = decode(reply)
    local stock = body and body.code == 0 and type(body.data) == "table" and body.data[row.code]
    local data = type(stock) == "table" and stock.data
    if type(data) ~= "table" or data.date ~= row.q.day or type(data.data) ~= "table" then return end
    local points, segs = {}, row.market.segs
    local span = 0
    for _, seg in ipairs(segs) do span = span + (seg[2] - seg[1]) end
    for i, line in ipairs(data.data) do
        if i > span + #segs or type(line) ~= "string" then return end
        local h, m, value = line:match("^(%d%d)(%d%d) ([%d.]+) ")
        local n = price(value)
        if not h or m > "59" or not n then return end
        local x = map_segment_x(segs, false, h * 60 + m, true)
        if not x or (i > 1 and x < points[i - 1][1]) then return end
        points[i] = { x, n }
    end
    if #points > 0 then return points end
end

local function nf_series(reply, row)
    local data = decode(reply)
    if type(data) ~= "table" or type(data[1]) ~= "table" or type(data[1][7]) ~= "string" then return end
    local Y, M, D = data[1][7]:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
    local y, m, d = valid_ymd_hms(Y, M, D, 0, 0, 0)
    if not y then return end
    local min_day = ("%04d%02d%02d"):format(y, m, d)
    local market, q = row.market, row.q
    if market.night then
        local q_hm = math.floor((q.ts % 86400) / 60)
        if q_hm >= 530 and q_hm < 1080 then
            if min_day ~= q.day then return end
        else
            local diff = civil_ts(y, m, d, 0, 0, 0) - (q.ts - q.ts % 86400)
            if diff < -86400 or diff > 15 * 86400 then return end
        end
    elseif min_day ~= q.day then return end

    local points = {}
    for _, item in ipairs(data) do
        if type(item) ~= "table" or type(item[1]) ~= "string" or #points >= 1500 then break end
        local h, mi = item[1]:match("^(%d%d):(%d%d)$")
        local n, avg = price(item[2]), price(item[3])
        if h and mi <= "59" and n then
            local x = map_segment_x(market.segs, market.night, h * 60 + mi, false)
            if x and (#points == 0 or x >= points[#points][1]) then
                points[#points + 1] = { x, n, avg }
            end
        end
    end
    if #points > 0 then return points end
end

local function hf_series(reply, row)
    local body = decode(reply)
    local list = type(body) == "table" and body.minLine_1d
    if type(list) ~= "table" or type(list[1]) ~= "table" then return end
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
                x = map_segment_x(market.segs, market.night, h * 60 + mi, false)
            end
            if x and (#points == 0 or x >= points[#points][1]) then
                points[#points + 1] = { x, n, avg }
                last_ts = bj_ts
            end
        end
    end
    if #points > 0 and last_ts and math.abs(row.q.ts - last_ts) <= 36 * 3600
        and quote_session(market, last_ts) == row.q.session then
        return points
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

local function chart(row, color)
    local q, points = row.q, row.points
    if not q or not points then
        return ui.hstack { frame = { w = "fill", h = 92 }, spacing = 8,
            -- 加载结束后用 nil 省略控件，布局不能接收 false。
            row.loading and ui.spinner { size = 16 } or nil,
            text(row.loading and "正在获取分时…" or q and "暂无分时" or row.failed and "暂无报价，请检查代码或网络" or "正在获取行情…", "subtitle", gray) }
    end
    local plot = ui.canvas(320, 74, function(g)
        local high, low = math.max(q.high, q.prev), math.min(q.low, q.prev)
        for _, pt in ipairs(points) do
            high, low = math.max(high, pt[2]), math.min(low, pt[2])
            if pt[3] then high, low = math.max(high, pt[3]), math.min(low, pt[3]) end
        end
        local function y(n) return high == low and 37 or 6 + (high - n) / (high - low) * 62 end
        local base, line, avg = y(q.prev), {}, {}
        for x = 4, 316, 78 do g:line(x, 3, x, 71, { color = "#FFFFFF14" }) end
        for x = 4, 312, 8 do g:line(x, base, x + 4, base, { color = "#FFFFFF65" }) end
        for i, pt in ipairs(points) do
            local px = 4 + pt[1] * 312
            line[i] = { px, y(pt[2]) }
            if pt[3] then avg[#avg + 1] = { px, y(pt[3]) } end
        end
        local last = line[#line]
        if #line > 1 then
            local fill = {}
            for i, pt in ipairs(line) do fill[i] = pt end
            fill[#fill + 1] = { last[1], 74 }
            fill[#fill + 1] = { line[1][1], 74 }
            g:fill(fill, { color = g:linear_gradient(0, 0, 0, 74, {{0, color .. "60"}, {1, color .. "00"}}) })
            if row.market.kind ~= "stock" and #avg > 1 then
                g:path(avg, { color = amber, width = 1.25 })
            end
            g:path(line, { color = color, width = 1.75 })
        end
        g:rect(last[1] - 6, last[2] - 6, 12, 12, { color = color .. "45", corner = 6 })
        g:rect(last[1] - 3, last[2] - 3, 6, 6, { color = color, corner = 3 })
    end, { key = "chart:" .. row.code, transition = "none", frame = { w = "fill" } })
    local l1, l2, l3 = axis_labels(row)
    return ui.vstack { align = "start", spacing = 3, frame = { w = "fill" }, plot,
        ui.hstack { text(l1, "caption", gray), ui.spacer(), text(l2, "caption", gray),
            ui.spacer(), text(l3, "caption", gray) } }
end

local function dashboard(s, row, color)
    local q, stats = row.q, nil
    if q then
        local function stat(label, value)
            return ui.hstack { text(label, "subtitle", gray), ui.spacer(6),
                text(amount(q, value), "metric", value > q.prev and red or value < q.prev and green or gray) }
        end
        local base_label = row.market.kind == "stock" and "昨收" or "昨结"
        -- 六位数报价按实测宽度向左扩展，避免高价品种的价格和标签同时被截断。
        stats = ui.vstack { spacing = 6, frame = { w = "fit", min_w = 88 },
            stat("最高", q.high), stat("今开", q.open), stat(base_label, q.prev), stat("最低", q.low) }
    end
    local start = math.floor((s.focus - 1) / 3) * 3 + 1
    local function arrow(icon, label, target)
        return ui.button(ui.symbol(icon, { size = 14 }), function() select_stock(target) end,
            { key = icon .. ":" .. s.rows[target].code, accessible_name = label, frame = { w = 32, h = 32 } })
    end
    local strip = { spacing = 6, frame = { w = "fill" } }
    local count = #s.rows
    if count > 3 then
        strip[1] = arrow("ChevronLeft", "上一组自选", start == 1 and math.floor((count - 1) / 3) * 3 + 1 or start - 3)
    end
    for i = start, math.min(start + 2, count) do
        local entry = s.rows[i]
        local v = entry.q
        local name = v and v.name or display(entry.code)
        local stale = entry.failed or entry.now.live and not current(v, entry.now)
        strip[#strip + 1] = ui.button(ui.hstack { spacing = 4, padding = { x = 6 },
            text(name, "label"), ui.text(stale and "—" or percent(v), { style = count > 3 and "caption" or "metric", color = stale and gray or tint(v),
                key = "pct:" .. entry.code, transition = "numeric", shrink = false }) },
            function() select_stock(i) end, { key = "focus:" .. entry.code, selected = i == s.focus,
                accessible_name = "关注" .. name, frame = { w = "fill", h = 36 } })
    end
    if count > 3 then
        strip[#strip + 1] = arrow("ChevronRight", "下一组自选", start + 3 > count and 1 or start + 3)
    end
    return ui.vstack { spacing = 10, ui.hstack { spacing = 20, chart(row, color), stats }, ui.hstack(strip) }
end

local function view(s)
    local row = s.rows[s.focus]
    local settings = ui.button(ui.symbol("Settings", { size = 17 }), island.open_settings,
        { key = "settings", accessible_name = "管理自选与提醒" })
    if not row then
        return { compact = { leading = p.chip { key = "empty", text = "添加自选", icon = "Add" } },
            minimal = ui.symbol("Add"), expanded = { size = "s",
                center = p.titles("还没有自选", "点右侧设置添加股票或期货"), trailing = settings } }
    end
    local q, code, now = row.q, row.code, row.now
    local stale = row.failed or now.live and not current(q, now)
    local color = stale and "#ACB5C6" or tint(q)
    local name = q and q.name or display(code)
    local status = row.failed and (q and "上次报价" or "暂无报价") or not q and "更新中"
        or now.live and q.ts < now.seg_start and "休市或未更新" or stale and "延迟" or now.label
    local stamp = q and ((q.day ~= now.day and q.day:sub(5,6) .. "/" .. q.day:sub(7) .. " " or "") .. q.time) or ""
    local price_text = q and amount(q, q.last) or "—"
    local function pct() return text(percent(q), "metric", color, code .. ":pct") end
    local mark = stale and ui.symbol("History", { key = code .. ":old", size = 16, color = gray }) or direction(q, color, code)
    local compact = { leading = ui.hstack { spacing = 5, mark,
        ui.text(name, { key = code .. ":name", frame = { max_w = 78 } }) },
        trailing = ui.hstack { spacing = 7, text(price_text, "metric", color, code .. ":price"), pct() } }
    if s.discreet then compact = { leading = ui.hstack { frame = { w = "fit" }, spacing = 4, mark, pct() } } end
    compact.vertical = vertical(row, mark, color, stale)

    local configured = row.upper or row.lower or row.swing
    local on = enabled(row)
    local qval = row.market.quick
    local label = on and "今日静音" or row.muted and "恢复提醒" or ("今日盯住涨跌幅 " .. qval .. "%")
    local bell = ui.button(ui.vstack { spacing = 3,
        ui.symbol(row.muted and "QuietHours" or "Bell", { size = 20, color = on and blue or gray }),
        text(row.muted and "已静音" or on and "提醒中" or ("±" .. qval .. "%"), "caption", on and blue or gray) },
        function()
            if on then row.muted = true
            else
                row.muted = false
                if not configured then row.quick = true end
            end
            act:set {}
        end, { key = code .. ":" .. label, accessible_name = label, selected = not not on, frame = { w = 58, h = 58 } })
    local title = ui.vstack { align = "start", spacing = 4,
        ui.hstack { spacing = 7,
            ui.text(name, { key = code .. ":name", style = "title", frame = { w = "fill" } }),
            text(price_text, "kpi", color, code .. ":price"), mark, pct() },
        ui.hstack { spacing = 8, text(display(code) .. (q and q.unit and "  " .. q.unit or ""), "caption", gray),
            text(status, "subtitle", stale and p.color.warning or gray),
            text(stamp, "caption", gray), ui.spacer(),
            q and text((q.last > q.prev and "+" or "") .. amount(q, q.last - q.prev), "metric", color, code .. ":diff") },
    }
    return {
        active = not not s.active, compact = compact, minimal = mark,
        expanded = { size = "xl", leading = bell, center = title,
            trailing = ui.hstack { spacing = 6,
                ui.button(ui.symbol("Refresh", { size = 16 }), function() refresh("manual") end,
                    { key = "refresh", accessible_name = "刷新行情", loading = s.busy }),
                settings },
            bottom = dashboard(s, row, color),
            background = ui.canvas(480, 260, function(g)
                g:rect(0, 0, 480, 260, { color = g:radial_gradient(150, 0, 340, {{0, color .. "28"}, {1, "#080B11"}}) })
            end),
        },
    }
end

local function cancel_minutes()
    if minutes then minutes(); minutes = nil end
    if rows[focus] and rows[focus].loading then rows[focus].loading, rows[focus].fetched = false, nil end
end

local function load_minutes(force)
    local row = rows[focus]
    if mode ~= "expanded" or minutes or not row or not row.q or row.failed then return end
    if not force and row.fetched and os.time() - row.fetched < 60 then return end
    row.fetched = os.time()
    local kind = row.market.kind
    local opts, parser
    if kind == "stock" then
        -- 通用 minute 对美股可能仅返回一条无日期的收盘记录。
        local api = row.market == us and "UsMinute" or "minute"
        opts = { url = "https://web.ifzq.gtimg.cn/appstock/app/" .. api .. "/query?code=" .. row.code, timeout_ms = 6000 }
        parser = stock_series
    elseif kind == "nf" then
        opts = {
            url = "https://stock2.finance.sina.com.cn/futures/api/json.php/InnerFuturesNewService.getMinLine?symbol=" .. row.code:sub(4),
            headers = { Referer = "https://finance.sina.com.cn" }, timeout_ms = 6000,
        }
        parser = nf_series
    else
        opts = {
            url = "https://stock2.finance.sina.com.cn/futures/api/json.php/GlobalFuturesService.getGlobalFuturesMinLine?symbol=" .. row.code:sub(4) .. "&type=1d",
            headers = { Referer = "https://finance.sina.com.cn" }, timeout_ms = 6000,
        }
        parser = hf_series
    end
    local cancel
    cancel = http.request_async(opts, function(reply)
        if minutes ~= cancel then return end
        minutes, row.loading = nil, false
        row.points = parser(reply, row)
        act:set {}
    end)
    minutes, row.loading = cancel, cancel ~= nil
end

select_stock = function(index)
    if index == focus or not rows[index] then return end
    cancel_minutes()
    focus = index
    load_minutes()
    act:set { focus = focus }
end

local function update_clocks()
    local utc, times = os.time(), {}
    for _, row in ipairs(rows) do
        local now = times[row.market] or clock(row.market, utc)
        times[row.market] = now
        -- 美股按美东零点、夜盘品种按交易节切日重置去重与静音，跨北京零点不中断。
        if row.now and row.now.session ~= now.session then row.sent, row.muted, row.quick = {}, false, false end
        row.now = now
    end
end

local function schedule(active)
    if timer then timer:cancel() end
    -- 共用一个定时器，最早切换时段的市场先唤醒；全部缺报时降频。
    local delay = math.huge
    for _, row in ipairs(rows) do
        delay = math.min(delay, row.now.wait)
        if row.now.live then delay = math.min(delay, active and 15 or 60) end
    end
    timer = island.after(delay * 1000, function()
        timer = nil
        refresh("tick")
    end)
end

local function apply_quotes(batch, parse, round)
    update_clocks()
    -- 仅处理发出请求时选中的标的，未开市的市场不应被判为缺报。
    for _, i in ipairs(batch) do
        local row = rows[i]
        local q = parse(row)
        local old, now = row.q, row.now
        -- 行情源各市场时钟可相差数十秒；拒绝明显超前或倒退的时间，防止错报卡住后续快照。
        if q and (q.ts > now.ts + 60 or old and q.ts < old.ts) then q = nil end
        if q then
            if current(q, now) then round.active = true end
            local reasons = crossed(row, q, now)
            if reasons then round.hits[#round.hits + 1] = { row = row, index = i, reasons = reasons } end
            if old and q.session ~= old.session then
                if i == focus then cancel_minutes() end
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
    table.sort(round.hits, function(a, b) return a.index < b.index end)
    schedule(round.active)
    act:set { active = round.active, busy = false }
    if #round.hits > 0 then
        alert = island.alert { id = "threshold", channel = "threshold", duration = 5,
            accent = tint(round.hits[1].row.q), view = notice(round.hits, island.settings.discreet),
            on_click = function() select_stock(round.hits[1].index) end,
            on_end = function() alert = nil end }
    end
end

refresh = function(source)
    if pending_qt or pending_sina or #rows == 0 then return end
    local manual = source == "manual"
    local qt_batch, qt_codes, sina_batch, sina_codes = {}, {}, {}, {}
    if source == "tick" then update_clocks() end
    for i, row in ipairs(rows) do
        if source ~= "tick" or row.now.live then
            if row.market.kind == "stock" then
                qt_batch[#qt_batch + 1], qt_codes[#qt_codes + 1] = i, row.key
            else
                sina_batch[#sina_batch + 1], sina_codes[#sina_codes + 1] = i, row.key
            end
        end
    end
    local left = (#qt_batch > 0 and 1 or 0) + (#sina_batch > 0 and 1 or 0)
    if left == 0 then
        schedule(false)
        act:set { active = false }
        return
    end
    local round = { left = left, manual = manual, active = false, hits = {} }
    local started = false

    if #qt_batch > 0 then
        local cancel
        cancel = http.request_async({
            url = "https://qt.gtimg.cn/utf8/q=" .. table.concat(qt_codes, ",") .. "&fmt=json", timeout_ms = 6000,
        }, function(reply)
            if pending_qt ~= cancel then return end
            pending_qt = nil
            local data = decode(reply)
            apply_quotes(qt_batch, function(row) return data and quote(row, data[row.key]) end, round)
            finish_round(round)
        end)
        pending_qt = cancel
        if cancel then started = true
        else
            apply_quotes(qt_batch, function() return nil end, round)
            finish_round(round)
        end
    end

    if #sina_batch > 0 then
        local cancel
        cancel = http.request_async({
            url = "https://hq.sinajs.cn/list=" .. table.concat(sina_codes, ","),
            headers = { Referer = "https://finance.sina.com.cn" }, timeout_ms = 6000,
        }, function(reply)
            if pending_sina ~= cancel then return end
            pending_sina = nil
            local data = parse_sina_body(reply)
            apply_quotes(sina_batch, function(row) return data and sina_quote(row, data[row.key]) end, round)
            finish_round(round)
        end)
        pending_sina = cancel
        if cancel then started = true
        else
            apply_quotes(sina_batch, function() return nil end, round)
            finish_round(round)
        end
    end

    if started and manual then act:set { busy = true } end
end

local function stop()
    if timer then timer:cancel(); timer = nil end
    if pending_qt then pending_qt(); pending_qt = nil end
    if pending_sina then pending_sina(); pending_sina = nil end
    if alert then alert:dismiss(); alert = nil end
    cancel_minutes()
end

local function configure(settings)
    stop()
    local previous, selected = {}, rows[focus]
    for _, row in ipairs(rows) do previous[row.code] = row end
    rows, focus = {}, 1
    local seen = {}
    for _, item in ipairs(type(settings.watchlist) == "table" and settings.watchlist or {}) do
        local code = type(item) == "table" and item.enabled ~= false and symbol(item.code)
        if code and not seen[code] and #rows < 24 then
            seen[code] = true
            local upper, lower, swing = rules(item)
            local row = previous[code]
            if not row or row.upper ~= upper or row.lower ~= lower or row.swing ~= swing then
                local market, key, def = meta_for(code)
                row = { code = code, market = market, key = key, def = def,
                    upper = upper, lower = lower, swing = swing, sent = {} }
            end
            rows[#rows + 1] = row
            if selected and code == selected.code then focus = #rows end
        end
    end
    update_clocks()
    local state = { rows = rows, focus = focus, discreet = settings.discreet, active = false, busy = false }
    if act then act:set(state)
    else act = island.activity { id = "quotes", channel = "quotes", priority = 35, accent = blue, view = view, state = state } end
    refresh()
end

island.preview(function(request)
    local ts = civil_ts(2026, 12, 18, 14, 27, 0)
    local q = { name = "沪金主连", last = 798.52, prev = 790.60, high = 800.40, open = 792.20,
        low = 789.80, pct = 1.00, day = "20261218", session = "20261218", ts = ts,
        time = "14:27", digits = 2, unit = "CNY" }
    local now = { live = true, day = q.day, session = q.session, ts = ts,
        seg_start = ts - 57 * 60, label = "盘中" }
    local sample = { code = "nf_AU0", market = cn_0230, def = nf_defs.AU, now = now, q = q, swing = 1, points = {} }
    if request.kind == "alert" and request.channel == "threshold" then
        return { accent = red, view = notice({ { row = sample, reasons = { "涨幅达 1%" } } }, island.settings.discreet) }
    elseif request.kind == "activity" and request.channel == "quotes" then
        local sum = 0
        for i, n in ipairs { 2.20,1.60,2.10,0.90,-0.80,0.30,1.40,1.90,1.10,2.80,2.30,3.20,2.70,3.60,4.10,3.40,
            4.30,3.80,4.50,3.90,3.50,4.20,3.10,3.60,2.90,3.80,4.90,5.40,4.70,5.80,5.30,6.40,6.00,6.90,6.20,
            7.40,7.10,6.50,7.20,7.80,7.10,6.80,7.50,6.90,7.40,8.20,7.90,8.80,8.40,9.10,9.80,9.20,8.60,8.10,
            8.70,8.30,7.92 } do
            local val = 790.60 + n
            sum = sum + val
            sample.points[i] = { (i - 1) * 522 / (56 * 555), val, sum / i }
        end
        return { accent = blue, view = view { active = true, focus = 1, discreet = island.settings.discreet,
            rows = { sample,
                { code = "sh000001", market = cn, now = now,
                    q = { name = "上证指数", pct = 1.26, day = q.day, ts = ts, seg_start = now.seg_start } },
                { code = "hf_GC", market = hf_cme, def = hf_defs.GC, now = now,
                    q = { name = "纽约黄金", pct = -0.52, day = q.day, ts = ts, seg_start = now.seg_start } } } } }
    end
end)

island.on("presentation", function(id, next_mode)
    if id ~= "quotes" then return end
    mode = next_mode
    if mode == "expanded" then
        load_minutes()
        act:set {}
    else cancel_minutes() end
end)
island.on("settings", configure)
island.on("unload", function()
    stop()
    act:finish()
end)
configure(island.settings)
