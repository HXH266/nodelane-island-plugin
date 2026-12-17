--[[
==IslandPlugin==
@id          stocks
@name        股票
@description A 股、港股、美股自选行情，查看分时走势，设置到价和涨跌幅提醒
@version     0.2.1
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        stocks.store/icon.png
@tags        A股 港股 美股 盯盘 自选 行情
==/IslandPlugin==

==Settings==
[watchlist]
type = "custom"
label = "自选股"
default = [
    { id = "shanghai", code = "sh000001" },
    { id = "shenzhen", code = "sz399001" },
    { id = "chinext", code = "sz399006" },
]

[discreet]
type = "toggle"
label = "低调模式"
description = "收起时只显示涨跌幅，提醒隐藏名称、代码和价格。展开自选股可查看详情。"
default = false
==/Settings==

==Channels==
quotes = { kind = "activity", label = "自选行情", resident = "always", description = "设为按需时，盘中收到当日行情后自动显示。" }
threshold = { kind = "alert", label = "到价与涨跌幅", level = "banner", description = "只提醒已设置的条件。点提醒切换关注的股票。" }
==/Channels==
]]
local ui, p, f = island.ui, require "island.presentation", require "island.forms"
local http, json = require "island.http", require "island.json"
local red, green, blue, gray = "#FF626D", "#36D69B", "#6AB6FF", p.color.secondary
local rows, focus, mode, act, alert = {}, 1
local pending, minutes, timer, refresh, select_stock

-- 同一证券的不同写法共用分时、提醒和去重键。六位数字仍按沪深京原规则识别。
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
    local hk = s:match("^HK%.?(%d+)$") or s:match("^(%d+)%.HK$") or s:match("^(%d%d%d%d%d?)$")
    if hk and #hk <= 5 and tonumber(hk) > 0 then return ("hk%05d"):format(tonumber(hk)) end
    local index = s:match("^HK%.?([A-Z]+)$") or s:match("^([A-Z]+)%.HK$") or s
    if index == "HSI" or index == "HSTECH" or index == "HSCEI" then return "hk" .. index end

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
    local prefix = code:sub(1, 2)
    if prefix == "hk" or prefix == "us" then return code:sub(3):gsub("^%.", "") .. "." .. prefix:upper() end
    return code:upper()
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
    if not code then return { code = "请输入 A 股、港股或美股代码，如 600519、00700、AAPL" } end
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
        if not code then return { title = "请检查证券代码" } end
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
        f.text("code", "证券代码", { required = true, placeholder = "如 600519、00700、AAPL、BRK.B" }),
        f.text("upper", "价格涨至", { placeholder = "按报价币种，留空不提醒" }),
        f.text("lower", "价格跌至", { placeholder = "按报价币种，留空不提醒" }),
        f.text("swing", "日涨跌幅达到（%）", { placeholder = "如 3 表示上涨或下跌 3%，留空关闭" }),
    } },
}
island.preferences { mount = f.page { tabs = {
    { id = "watch", title = "自选股", children = {
        watchlist, island.prefs.settings_section { keys = { "discreet" } },
        island.prefs.row { title = "A 股、港股、美股可混排，最多 24 只",
            description = "000001 为平安银行，上证指数填 sh000001。港股如 00700、0700.HK，美股如 AAPL、BRK.B。价格按原币种，时间按交易所当地时间（美股为美东时间）。" },
        island.prefs.row { title = "盘中约每 15 秒检查一次",
            description = "仅将证券代码发往腾讯行情。首次报价不提醒，每个条件每个方向当日最多一次。无条件时点铃铛临时盯住 ±3%。临时提醒和静音按各市场当地日期或重启清空。" },
    } },
} } }

-- 交易所当地分钟。三地均 09:30 开市，沪深京与香港 13:00 复市，美股连续交易。
local AM, PM = 570, 780
local cn = { noon = 690, close = 900, middle = "11:30 / 13:00", stamp = "^(%d%d%d%d%d%d%d%d)(%d%d)(%d%d)(%d%d)$" }
local hk = { noon = 720, close = 960, middle = "12:00 / 13:00", stamp = "^(%d%d%d%d/%d%d/%d%d) (%d%d):(%d%d):(%d%d)$" }
local us = { close = 960, middle = "美东时间", stamp = "^(%d%d%d%d%-%d%d%-%d%d) (%d%d):(%d%d):(%d%d)$" }

local function eastern(utc)
    -- 美东夏令时从三月第二个周日 07:00 UTC 到十一月首个周日 06:00 UTC，不依赖电脑时区。
    local d = os.date("!*t", utc)
    local sunday = d.day - d.wday + 1
    if d.wday == 1 and d.hour < (d.month == 3 and 7 or 6) then sunday = sunday - 7 end
    local dst = d.month > 3 and d.month < 11 or d.month == 3 and sunday >= 8 or d.month == 11 and sunday < 1
    return utc - (dst and 4 or 5) * 3600
end

local function clock(market, utc)
    local t = market == us and eastern(utc) or utc + 8 * 3600
    local h = os.date("!*t", t)
    local sec = t % 86400
    local workday = h.wday > 1 and h.wday < 7
    local morning = market.noon and sec < PM * 60
    local start = (market.noon and sec >= PM * 60 and PM or AM) * 60
    -- 港股收市竞价最晚 16:10 结束；每段多取一分钟等末笔报价。
    local finish = (morning and market.noon or market == hk and 970 or market.close) * 60 + 60
    local live = workday and sec >= start and sec < finish
    local label = not workday and "休市" or sec < start and "盘前"
        or live and (market == hk and sec >= market.close * 60 and "竞价" or "盘中") or morning and "午休" or "收盘"
    local boundary = not workday and 86400 or sec < start and start or live and finish or morning and PM * 60 or 86400
    return { day = os.date("!%Y%m%d", t), sec = sec, start = start, live = live, label = label, wait = boundary - sec }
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

local function quote(row, v)
    -- 腾讯 JSON 沿用行情串的字段次序，Lua 下标从 1 开始。停牌空价、错码和残缺行单独丢弃。
    if type(v) ~= "table" or type(v[3]) ~= "string" or #v[3] > 16 or type(v[2]) ~= "string" or #v[2] > 80
        or not v[2]:find("%S") or v[2]:find("%c") or type(v[31]) ~= "string" then return end
    local market, code = row.market, row.code:sub(3)
    -- 仅去掉交易所后缀，保留 BRK.B 的类别和 .IXIC 的前导点。
    if v[3] ~= code and not (market == us and v[3]:match("^(.+)%.[A-Z]+$") == code) then return end
    local day, hh, mm, ss = v[31]:match(market.stamp)
    local last, prev, open, high, low = price(v[4]), price(v[5]), price(v[6]), price(v[34]), price(v[35])
    -- 港股按盘价可能高于当日最高成交价或低于最低成交价，改用最近成交价核对高低区间。
    local trade = market == hk and price(v[36]) or last
    local pct, volume = tonumber(v[33]), tonumber(v[7])
    if not day or hh > "23" or mm > "59" or ss > "59" or not last or not prev or not open or not high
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
    return { name = v[2], last = last, prev = prev, open = open, high = high, low = low, pct = pct,
        day = day:gsub("[/-]", ""), sec = hh * 3600 + mm * 60 + ss, time = hh .. ":" .. mm .. (market == us and " ET" or ""),
        digits = digits, unit = unit }
end

local function current(q, now)
    return q and now.live and q.day == now.day and q.sec >= now.start
        and now.sec - q.sec <= 120
end

local function enabled(row)
    return not row.muted and (row.upper or row.lower or row.swing or row.quick)
end

local function crossed(row, q, now)
    local old = row.q
    -- 仅比较同一交易时段的连续有效快照。每个方向独立去重，来回穿线不会反复弹出。
    if not enabled(row) or row.failed or not current(q, now) or not current(old, now)
        or q.sec <= old.sec then return end
    local reasons = {}
    local function hit(key, before, after, threshold, label)
        if threshold and not row.sent[key] and before < threshold and after >= threshold then
            row.sent[key] = true
            reasons[#reasons + 1] = label .. math.abs(threshold) .. (key:find("pct") and "%" or "")
        end
    end
    local swing = row.swing or row.quick and 3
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
    local name = discreet and "自选股" or q.name
    local title, detail
    if more or discreet then
        title = text(more and #hits .. " 只自选触发提醒" or "自选股触发提醒", "title")
        detail = discreet and "点按切换关注" or name .. "  ·  " .. hits[2].row.q.name
    else
        -- 长名称优先截断，留出完整的触发条件；同时到价和达幅时各占一行。
        local reasons = hits[1].reasons
        title = ui.hstack { spacing = 6, text(name, "title"),
            ui.text(reasons[1], { style = "label", shrink = false }) }
        local price = amount(q, q.last) .. (q.unit and " " .. q.unit or "")
        detail = (reasons[2] or price) .. "    " .. percent(q) .. "    " .. q.time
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

-- 横轴按各市场全天交易分钟归一化，压掉午休，不把盘中已有的半天数据拉满全天。
local function series(reply, row)
    local body = decode(reply)
    local stock = body and body.code == 0 and type(body.data) == "table" and body.data[row.code]
    local data = type(stock) == "table" and stock.data
    if type(data) ~= "table" or data.date ~= row.q.day or type(data.data) ~= "table" then return end
    local points, market = {}, row.market
    local gap = market.noon and PM - market.noon or 0
    local span = market.close - AM - gap
    for i, line in ipairs(data.data) do
        if i > span + (market.noon and 2 or 1) or type(line) ~= "string" then return end
        local h, m, value = line:match("^(%d%d)(%d%d) ([%d.]+) ")
        local t, n = h and h * 60 + m, price(value)
        if not t or m > "59" or not n or t < AM or t > market.close
            or market.noon and t > market.noon and t < PM then return end
        local x = (t - AM - (t >= PM and gap or 0)) / span
        if i > 1 and x < points[i - 1][1] then return end
        points[i] = { x, n }
    end
    if #points > 0 then return points end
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
        for _, pt in ipairs(points) do high, low = math.max(high, pt[2]), math.min(low, pt[2]) end
        local function y(n) return high == low and 37 or 6 + (high - n) / (high - low) * 62 end
        local base, line = y(q.prev), {}
        for x = 4, 316, 78 do g:line(x, 3, x, 71, { color = "#FFFFFF14" }) end
        for x = 4, 312, 8 do g:line(x, base, x + 4, base, { color = "#FFFFFF65" }) end
        for i, pt in ipairs(points) do line[i] = { 4 + pt[1] * 312, y(pt[2]) } end
        local last = line[#line]
        if #line > 1 then
            g:path(line, { color = color, width = 1.75 })
            line[#line + 1] = { last[1], 74 }
            line[#line + 1] = { line[1][1], 74 }
            g:fill(line, { color = g:linear_gradient(0, 0, 0, 74, {{0, color .. "60"}, {1, color .. "00"}}) })
        end
        g:rect(last[1] - 6, last[2] - 6, 12, 12, { color = color .. "45", corner = 6 })
        g:rect(last[1] - 3, last[2] - 3, 6, 6, { color = color, corner = 3 })
    end, { key = "chart:" .. row.code, transition = "none", frame = { w = "fill" } })
    return ui.vstack { align = "start", spacing = 3, frame = { w = "fill" }, plot,
        ui.hstack { text("09:30", "caption", gray), ui.spacer(), text(row.market.middle, "caption", gray),
            ui.spacer(), text(row.market == cn and "15:00" or "16:00", "caption", gray) } }
end

local function dashboard(s, row, color)
    local q, stats = row.q, nil
    if q then
        local function stat(label, value)
            return ui.hstack { text(label, "subtitle", gray), ui.spacer(6),
                text(amount(q, value), "metric", value > q.prev and red or value < q.prev and green or gray) }
        end
        -- 六位数美股报价按实测宽度向左扩展，避免 BRK.A 的价格和标签同时被截断。
        stats = ui.vstack { spacing = 6, frame = { w = "fit", min_w = 88 },
            stat("最高", q.high), stat("今开", q.open), stat("昨收", q.prev), stat("最低", q.low) }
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
                center = p.titles("还没有自选股", "点右侧设置添加或启用证券"), trailing = settings } }
    end
    local q, code, now = row.q, row.code, row.now
    local stale = row.failed or now.live and not current(q, now)
    local color = stale and "#ACB5C6" or tint(q)
    local name = q and q.name or display(code)
    local status = row.failed and (q and "上次报价" or "暂无报价") or not q and "更新中"
        or now.live and q.day ~= now.day and "休市或未更新" or stale and "延迟" or now.label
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
    local label = on and "今日静音" or row.muted and "恢复提醒" or "今日盯住涨跌幅 3%"
    local bell = ui.button(ui.vstack { spacing = 3,
        ui.symbol(row.muted and "QuietHours" or "Bell", { size = 20, color = on and blue or gray }),
        text(row.muted and "已静音" or on and "提醒中" or "±3%", "caption", on and blue or gray) },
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
    -- 通用 minute 对美股可能仅返回一条无日期的收盘记录。
    local api = row.market == us and "UsMinute" or "minute"
    local cancel
    cancel = http.request_async({
        url = "https://web.ifzq.gtimg.cn/appstock/app/" .. api .. "/query?code=" .. row.code, timeout_ms = 6000,
    }, function(reply)
        if minutes ~= cancel then return end
        minutes, row.loading = nil, false
        row.points = series(reply, row)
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
        -- 北京过零点时美股仍在交易，去重、临时盯盘和静音只能按各自市场的日期重置。
        if row.now and row.now.day ~= now.day then row.sent, row.muted, row.quick = {}, false, false end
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

local function receive(reply, batch, manual)
    local data, hits, active = decode(reply), {}, false
    update_clocks()
    -- 仅处理发出请求时选中的证券，未开市的市场不应被判为缺报。
    for _, i in ipairs(batch) do
        local row = rows[i]
        local q = data and quote(row, data[row.key])
        local old, now = row.q, row.now
        -- 行情源各市场时钟可相差数十秒；拒绝明显超前或倒退的时间，防止错报卡住后续快照。
        if q and (q.day > now.day or q.day == now.day and q.sec > now.sec + 60
            or old and (q.day < old.day or q.day == old.day and q.sec < old.sec)) then q = nil end
        if q then
            if current(q, now) then active = true end
            local reasons = crossed(row, q, now)
            if reasons then hits[#hits + 1] = { row = row, index = i, reasons = reasons } end
            if old and q.day ~= old.day then
                if i == focus then cancel_minutes() end
                row.points, row.fetched = nil, nil
            end
            row.q = q
        end
        row.failed = not q
        if i == focus then load_minutes(manual) end
    end
    schedule(active)
    act:set { active = active, busy = false }
    if #hits > 0 then
        alert = island.alert { id = "threshold", channel = "threshold", duration = 5,
            accent = tint(hits[1].row.q), view = notice(hits, island.settings.discreet),
            on_click = function() select_stock(hits[1].index) end,
            on_end = function() alert = nil end }
    end
end

refresh = function(source)
    if pending or #rows == 0 then return end
    local manual, batch, codes = source == "manual", {}, {}
    if source == "tick" then update_clocks() end
    for i, row in ipairs(rows) do
        if source ~= "tick" or row.now.live then
            batch[#batch + 1], codes[#codes + 1] = i, row.key
        end
    end
    if #batch == 0 then
        schedule(false)
        act:set { active = false }
        return
    end
    local cancel
    cancel = http.request_async({
        url = "https://qt.gtimg.cn/utf8/q=" .. table.concat(codes, ",") .. "&fmt=json", timeout_ms = 6000,
    }, function(reply)
        if pending ~= cancel then return end
        pending = nil
        receive(reply, batch, manual)
    end)
    pending = cancel
    if not cancel then receive(nil, batch, manual)
    elseif manual then act:set { busy = true } end
end

local function stop()
    if timer then timer:cancel(); timer = nil end
    if pending then pending(); pending = nil end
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
                local market = code:sub(1, 2) == "hk" and hk or code:sub(1, 2) == "us" and us or cn
                -- 港美股批量报价用 r_ 前缀，分时仍用普通代码。普通 hk 报价实测延迟约 15 分钟。
                row = { code = code, market = market, key = market == cn and code or "r_" .. code,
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
    local q = { name = "上证指数", last = 3628.56, prev = 3583.41, high = 3635.20, open = 3590.18,
        low = 3575.64, pct = 1.26, day = "20261217", sec = 52020, time = "14:27", digits = 2 }
    local now = { live = true, day = q.day, sec = q.sec, start = PM * 60, label = "盘中" }
    local sample = { code = "sh000001", market = cn, now = now, q = q, swing = 1, points = {} }
    if request.kind == "alert" and request.channel == "threshold" then
        return { accent = red, view = notice({ { row = sample, reasons = { "涨幅达 1%" } } }, island.settings.discreet) }
    elseif request.kind == "activity" and request.channel == "quotes" then
        for i, n in ipairs { 90.18,86,89,81,79,75.64,84,87,83,95,92,96,94,101,105,102,111,108,110,105,
            103,106,99,101,96,101,98,108,112,107,116,114,121,119,122,118,124,120,122,126,119,116,121,
            112,117,115,124,122,130,126,129,135.20,131,126,122,127,124,128.56 } do
            sample.points[i] = { (i - 1) * 207 / (57 * 240), 3500 + n }
        end
        return { accent = blue, view = view { focus = 1, discreet = island.settings.discreet,
            rows = { sample,
                { code = "hk00700", now = now, q = { name = "腾讯控股", pct = -0.38, day = q.day, sec = q.sec } },
                { code = "usAAPL", now = { live = false }, q = { name = "苹果", pct = 0.72 } } } } }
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
