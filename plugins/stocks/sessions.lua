local http, json = require "island.http", require "island.json"
local M = {}

local function parts(code)
    if type(code) ~= "string" or #code > 19 then return end
    local kind, sym = code:match("^([a-z][a-z])_([A-Z0-9]+)$")
    if kind == "gi" or kind == "hf" then return kind, sym end
    if kind ~= "nf" then return end
    local tail = sym:match("^[A-Z][A-Z]?(%d+)$")
    local month = tail and tail:match("^%d%d(%d%d)$")
    if tail == "0" or (month and month >= "01" and month <= "12") then return kind, sym end
end

-- 缓存和网络都按不可信数据处理。JSON 的 null 可留下空洞，不能只遍历 ipairs 前缀。
local function size(t)
    if type(t) ~= "table" or #t == 0 or #t > 8 then return end
    local n = #t
    for k in pairs(t) do
        if type(k) ~= "number" or k % 1 ~= 0 or k < 1 or k > n then return end
    end
    return n
end

local function minute(s)
    if type(s) ~= "string" then return end
    local h, m = s:match("^(%d%d):(%d%d)$")
    if h and h <= "23" and m <= "59" then return h * 60 + m end
end

local function segments(time)
    local n = size(time)
    if not n then return end
    local segs = {}
    for i = 1, n do
        local pair = time[i]
        if size(pair) ~= 2 then return end
        local a, b = minute(pair[1]), minute(pair[2])
        if not a or not b or a >= b then return end
        local prev = segs[#segs]
        -- 新浪按交易节顺序拆段，跨零点拆成 23:59 和 00:00；只允许绕回一次。
        if prev and a < segs[1][1] then a, b = a + 1440, b + 1440 end
        if prev and a < prev[2] then return end
        -- NQ 的 14:00 同时出现在两段。连续段合并，零点和分段点都不重置提醒基准。
        if prev and a <= prev[2] + 1 then prev[2] = b
        else segs[#segs + 1] = {a, b} end
    end
    -- 无效外盘也会成功返回 00:00–23:59，全天覆盖或首尾重叠不能确定休市边界。
    if segs[#segs][2] - segs[1][1] >= 1439 then return end
    return segs
end

local function domestic(m)
    local segs, night = m.segs, m.night
    local i = night and 2 or 1
    local am, pm = segs[i], segs[#segs]
    -- 中金所按时间模板识别，报价还须通过独立的中金所字段校验。
    if not night and #segs == 2 and am[1] == 570 and am[2] == 690 and pm[1] == 780 then
        if pm[2] ~= 915 and pm[2] ~= 900 then return end
        m.cffex, m.quick = true, pm[2] == 915 and 0.5 or 2
        return true
    end
    -- 空标的和无效内盘均返回 21:00–23:30 加普通日盘，不能据此开夜盘。
    if night and night[2] ~= 1380 and night[2] ~= 1500 and night[2] ~= 1590 then return end
    if am[1] ~= 540 or pm[1] ~= 810 or pm[2] ~= 900 then return end
    if #segs == i + 1 and am[2] == 690 then
        -- getMarket 把商品早休并进上午，实际分时 10:15–10:30 休市。
        am[2] = 615
        table.insert(segs, i + 1, {630, 690})
    elseif #segs ~= i + 2 or am[2] ~= 615 or segs[i + 1][1] ~= 630 or segs[i + 1][2] ~= 690 then
        return
    end
    if night and night[2] > 1440 then m.quick = 2 end
    return true
end

local function hm(n)
    return ("%02d:%02d"):format(math.floor(n / 60) % 24, n % 60)
end

function M.market(code, info)
    local kind, sym = parts(code)
    if not kind or type(info) ~= "table" or info.key ~= nil and info.key ~= code then return end
    for _, key in ipairs {"symbol", "exchange", "timezone"} do
        local v = info[key]
        if v ~= nil and (type(v) ~= "string" or #v > 32 or v:find("[^A-Za-z0-9()._+-]")) then return end
    end
    local name = info.name
    if name ~= nil and (type(name) ~= "string" or #name > 80 or name:find("%c")
        or name:find("\194[\128-\159]") or name:find("://")) then return end
    -- 两个接口都已给出北京时间；冬季 DAX 仍标 CEST，不能按 timezone 再偏移一次。
    local segs = segments(info.time)
    if not segs then return end
    local first, last = segs[1], segs[#segs]
    local m = { dynamic = true, kind = kind == "gi" and "stock" or kind,
        quick = kind == "hf" and 2 or 3, segs = segs }
    -- 日经上午末个采样点是 10:29，交易所休市边界与东证同为 10:30。
    if kind == "gi" and sym == "NKY" and first[2] == 629 and segs[2] and segs[2][1] == 690 then
        first[2] = 630
    end
    -- 同一交易所也可能同时有连续跨日盘和先夜后日盘（如 SGX 铁矿石与 A50）。
    local asian = kind == "hf" and segs[2] and segs[2][1] >= 1440 + 360
        and (info.exchange == "(HKEX)" or info.exchange == "(SGX)" or info.exchange == "(BMD)")
    if asian or kind == "nf" and first[1] == 1260 then
        -- 先夜后日：还原日盘的自然日分钟，周五夜盘归周一。切节不能早于日盘结束。
        local pivot = asian and math.min(first[1], math.max(1005, last[2] - 1440 + 1)) or 1080
        if not segs[2] or segs[2][1] < 1440 + 360 or last[2] >= 1440 + pivot then return end
        m.night, m.pivot = first, pivot
        for i = 2, #segs do
            local seg = segs[i]
            seg[1], seg[2] = seg[1] - 1440, seg[2] - 1440
        end
    elseif last[2] >= 1440 then
        -- 欧美按开盘日计。须有实际经过零点的段；跨夜后另开白盘但归属不明时回退。
        for _, seg in ipairs(segs) do
            if seg[1] >= 1440 + 360 then return end
            if seg[1] < 1440 and seg[2] >= 1440 then m.roll = first[1] end
        end
        if not m.roll then return end
    end
    if kind == "nf" and not domestic(m) then return end
    local gap = m.night and 1 or #segs - 1
    local middle = gap > 0 and hm(segs[gap][2]) .. " / " .. hm(segs[gap + 1][1]) or "北京时间"
    m.axis = {hm(first[1]), middle, hm(last[2])}
    return m
end

local function decode(code, kind, reply)
    if type(reply) ~= "table" or reply.status ~= 200 or type(reply.body) ~= "string" or #reply.body > 8192 then return end
    -- 数组末尾的 null 在解码后无法与正常短数组区分。
    if reply.body:find(",%s*null%s*%]") then return end
    local data = json.decode(reply.body)
    if type(data) ~= "table" or data.__ERROR or data.code ~= nil and data.code ~= 0 then return end
    if kind == "gi" then
        local result = data.result
        if data.code ~= 0 or type(result) ~= "table" or type(result.status) ~= "table"
            or result.status.code ~= 0 or type(result.data) ~= "table" then return end
        data = result.data
    end
    -- 只保留可入配置的字段。GI 的 symbol 是别名（NKY 返回 N225），不能拿来拼后续请求。
    local info = {time = data.time, name = data.name_cn, symbol = data.symbol,
        exchange = data.exchange, timezone = data.timezone}
    if M.market(code, info) then return info end
end

function M.fetch(code, done)
    local kind, sym = parts(code)
    if not kind then done(nil); return end
    local url = kind == "gi" and "https://gi.finance.sina.com.cn/hq/time?symbol=" .. sym
        or "https://stock.finance.sina.com.cn/futures/api/json.php/InterfaceInfoService.getMarket?category=" .. kind .. "&symbol=" .. sym
    local function finish(reply)
        if not done then return end
        local cb = done
        done = nil
        local info = decode(code, kind, reply)
        cb(info)
    end
    local cancel = http.request_async({url = url, headers = {Referer = "https://finance.sina.com.cn"},
        timeout_ms = 6000, accept_encoding = "", follow_redirects = false}, finish)
    if not cancel then finish(nil); return end
    return function()
        if done then done = nil; cancel() end
    end
end

-- 欧美跨日以开盘日为锚；亚洲夜盘的归属日还需跳过周末，开市判断仍看实际开盘日。
local function anchor(m, ts)
    if m.roll and ts % 86400 < m.roll * 60 then return ts - 86400 end
    return ts
end

function M.session(m, ts)
    ts = anchor(m, ts)
    if m.night then
        if ts % 86400 >= m.pivot * 60 then ts = ts + 86400 end
        local wday = os.date("!*t", ts).wday
        if wday == 7 then ts = ts + 172800 elseif wday == 1 then ts = ts + 86400 end
    end
    return os.date("!%Y%m%d", ts)
end

local function weekday(ts)
    local wday = os.date("!*t", ts).wday
    return wday > 1 and wday < 7
end

-- t 与快照同钟：美股为美东时间，其他分段市场为北京时间。
function M.clock(m, t)
    local day = anchor(m, t)
    local sec = t - (day - day % 86400)
    local function state(label, wait, elapsed)
        return {session = M.session(m, t), day = os.date("!%Y%m%d", t), ts = t, seg_start = t - (elapsed or 0),
            live = elapsed ~= nil, label = label, wait = wait}
    end
    -- 每段含收盘分钟。周六凌晨可以接周五，周一凌晨不能接周日。
    local night = m.night
    if night then
        local elapsed = (sec - night[1] * 60) % 86400
        local left = (night[2] - night[1] + 1) * 60 - elapsed
        if left > 0 and weekday(t - elapsed) then return state("夜盘", left, elapsed) end
    end
    local wait = 86400 + (m.roll or 0) * 60 - sec
    if not weekday(day) then return state("休市", wait) end
    local first = night and 2 or 1
    for i = first, #m.segs do
        local seg = m.segs[i]
        local a, b = seg[1] * 60, (seg[2] + 1) * 60
        if sec < a then
            local label = i == first and "盘前" or m.roll and "盘间" or i < #m.segs and "早休" or "午休"
            return state(label, a - sec)
        end
        -- 港股收市竞价继续取价，分时横轴仍在 16:00 截止。
        local extra = i == #m.segs and (m.extra or 0) * 60 or 0
        if sec < b + extra then
            return state(extra > 0 and sec >= b - 60 and "竞价" or "盘中", b + extra - sec, sec - a)
        end
    end
    if night and sec < night[1] * 60 then
        if sec < m.pivot * 60 then return state("收盘", m.pivot * 60 - sec) end
        return state("待夜盘", night[1] * 60 - sec)
    end
    return state(m.roll and "盘间" or "收盘", wait)
end

function M.span(m)
    if not m.span then
        local span = 0
        for _, seg in ipairs(m.segs) do span = span + seg[2] - seg[1] end
        m.span = span
    end
    return m.span
end

function M.x(m, hm, strict)
    if type(hm) ~= "number" or hm < 0 or hm >= 1440 or hm % 1 ~= 0 then return end
    -- 广期所等首条 08:59 为集合竞价；其余休市分钟不吸附到下一段。
    local acc = 0
    for _, seg in ipairs(m.segs) do
        if not strict and hm == seg[1] - 1 and (not m.dynamic or m.kind == "nf" and hm == 539) then hm = seg[1] end
        local elapsed, span = (hm - seg[1]) % 1440, seg[2] - seg[1]
        if elapsed <= span then return (acc + elapsed) / M.span(m) end
        acc = acc + span
    end
end

return M
