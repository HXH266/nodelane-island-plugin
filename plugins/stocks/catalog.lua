local http, json, cache = require "island.http", require "island.json", require "cache"
local M = {}
local builtin = {
    { market = "gi", code = "N225", symbol = "NKY", name = "日经225", aliases = { "日经指数", "Nikkei 225" } },
    { market = "gi", code = "TOPIX", symbol = "TOPIX", name = "东证指数", aliases = { "东京证券交易所指数", "Tokyo Stock Price Index" } },
    { market = "gi", code = "DAX", symbol = "DAX", name = "德国DAX指数", aliases = { "GDAXI" } },
    { market = "gi", code = "KOSPI", symbol = "KOSPI", name = "韩国综合指数", aliases = { "KS11" } },
    { market = "gi", code = "SENSEX", symbol = "SENSEX", name = "印度孟买指数", aliases = { "BSESN", "BSE SENSEX" } },
    { market = "hf", code = "NQ", symbol = "NQ", name = "纳指100期货",
        aliases = { "纳指期货", "纳斯达克100期货", "纳斯达克期货", "Nasdaq 100 Futures", "Nasdaq100", "E-mini Nasdaq-100" } },
    { market = "hf", code = "ES", symbol = "ES", name = "标普500期货", aliases = { "标普期货", "S&P 500 Futures" } },
    { market = "hf", code = "YM", symbol = "YM", name = "道指期货", aliases = { "道琼斯期货", "Dow Jones Futures" } },
}

local markets = { gi = true, hf = true, nf = true }
local fields = { code = true, symbol = true, market = true, name = true, aliases = true }

local function code(s)
    return type(s) == "string" and #s <= 16 and s:match("^[A-Z0-9]+$")
end

local function label(s)
    -- JSON 解码已校验 UTF-8；另排除 ASCII 与 C1 控制字符。
    return type(s) == "string" and #s <= 96 and s:find("%S") and not s:find("%c") and not s:find("\194[\128-\159]")
end

local function parse(body)
    if type(body) ~= "string" or #body > 256 * 1024 then return end
    local rows = json.decode(body)
    if type(rows) ~= "table" or #rows == 0 or #rows > 1024 then return end
    -- island.json 会丢掉 null，且空对象和空数组同为 {}。跳过字符串内容再排除这两种歧义。
    local shape = body:gsub("\\.", ""):gsub('".-"', "")
    if shape:find("null", 1, true) or shape:find("{%s*}") then return end

    -- 整份校验通过才可替换；同市场的展示代码和行情代码都必须唯一。
    local symbols, codes = {}, {}
    for _, row in ipairs(rows) do
        if type(row) ~= "table" or not markets[row.market] or not code(row.code)
            or not code(row.symbol) or not label(row.name) then return end
        for key in pairs(row) do if not fields[key] then return end end
        if row.aliases == nil then row.aliases = {} end
        if type(row.aliases) ~= "table" or #row.aliases > 16 then return end
        for i, alias in pairs(row.aliases) do
            if type(i) ~= "number" or not label(alias) then return end
        end
        local id, key = row.market .. row.symbol, row.market .. row.code
        if symbols[id] or codes[key] then return end
        symbols[id], codes[key] = row, true
    end
    -- 官网优先，补齐缺失标的和常用别名，避免更新后搜不到原来的代码。
    for _, item in ipairs(builtin) do
        local row = symbols[item.market .. item.symbol]
        if row then
            local known = {}
            for _, alias in ipairs(row.aliases) do known[alias] = true end
            for _, alias in ipairs(item.aliases) do
                if not known[alias] and #row.aliases < 16 then row.aliases[#row.aliases + 1] = alias end
            end
        elseif not codes[item.market .. item.code] then
            rows[#rows + 1] = item
        end
    end
    return rows
end

local current, attempted, pending
local saved = "-" -- 尚无有效正文时也记录失败时间，避免重启后反复请求。

function M.entries()
    if not current then
        current = builtin
        local raw = cache.read()
        if raw then
            local stamp, body = raw:match("^(%d+)\n(.*)$")
            local rows = parse(body)
            if rows or body == "-" then
                current, saved, attempted = rows or builtin, body, tonumber(stamp)
            end
        end
    end
    return current
end

function M.get(done)
    local entries, now = M.entries(), os.time()
    if attempted and now >= attempted and now - attempted < 86400 then
        done(entries)
        return function() end
    end

    -- 同时打开的搜索共用一次刷新；最后一个调用方退出才取消，迟到的回执不再写缓存。
    local request, key = pending or { listeners = {} }, {}
    request.listeners[key] = done
    if not pending then
        pending = request
        local function finish(reply, err)
            if pending ~= request then return end
            pending, attempted = nil, now
            local rows = not err and type(reply) == "table" and reply.status == 200 and parse(reply.body)
            if rows then current, saved = rows, reply.body end
            cache.write(attempted .. "\n" .. saved)
            for id, callback in pairs(request.listeners) do
                request.listeners[id] = nil
                callback(current)
            end
        end
        local ok, cancel = pcall(http.request_async, {
            url = "https://island.nodelane.net/stocks/symbols.json",
            method = "GET", follow_redirects = false, timeout_ms = 6000, connect_timeout_ms = 3000,
        }, finish)
        if ok and type(cancel) == "function" then request.cancel = cancel else finish() end
    end
    return function()
        request.listeners[key] = nil
        if pending == request and not next(request.listeners) then
            pending = nil
            pcall(request.cancel)
        end
    end
end

return M
