local http, json = require "island.http", require "island.json"
local M = {}

local labels = { sh = "沪市", sz = "深市", bj = "北交所", hk = "港股", us = "美股",
    nf_ = "国内期货", hf_ = "外盘期货", gi_ = "全球指数" }
local hk_index = { HSI = true, HSTECH = true, HSCEI = true }
local us_index = { DJI = true, INX = true, IXIC = true, NDX = true }

local function add(hits, market, code, name, fund)
    if not labels[market] or not code or #code > 16 or type(name) ~= "string" or #name > 80
        or not name:find("%S") or name:find("%c") or name:find("\194[\128-\159]") then return end
    code = code:upper()
    if market == "hk" then
        -- 港股保留普通及人民币柜台，排除窝轮、牛熊证和债券号段。
        if not hk_index[code] and (not code:match("^[08][01236789]%d%d%d$") or code == "00000") then return end
    elseif market == "us" then
        code = code:gsub("[_$%-]", ".")
        local index = code:gsub("^%.", "")
        if us_index[index] then code = "." .. index
        elseif not (#code <= 5 and code:match("^[A-Z]+$") or #code <= 6 and code:match("^[A-Z]+%.[A-Z]$")) then return end
    elseif market == "nf_" then
        local month = code:match("^[A-Z][A-Z]?%d%d(%d%d)$")
        if not code:match("^[A-Z][A-Z]?0$") and not (month and month >= "01" and month <= "12") then return end
    elseif market == "hf_" or market == "gi_" then
        -- 新浪 86 也含伦敦现货；旧版期货别名会将其误指向纽约 GC、SI。
        if market == "hf_" and (code == "XAU" or code == "XAG") then return end
        if not code:match("^[A-Z][A-Z0-9]*$") then return end
    elseif not code:match("^%d%d%d%d%d%d$") or market == "sz" and not code:match("^[013]")
        or market == "sh" and not code:match("^[056]") then return end
    local label = labels[market]
    if #market == 2 then
        local index = market == "us" and code:sub(1, 1) == "." or market == "hk" and hk_index[code]
            or market == "sh" and code:match("^000") or market == "sz" and code:match("^399")
            or market == "bj" and code:match("^899")
        fund = fund or name:upper():find("ETF", 1, true) or market == "sh" and code:match("^5")
            or market == "sz" and code:match("^1")
        label = label .. " · " .. (index and "指数" or fund and "基金" or "股票")
    end
    hits[#hits + 1] = { code = market .. code, name = name, market = label }
end

-- 新浪 11 含沪深京指数，203 为场内基金；85/87/88 分别含商品合约、主连和中金所合约。
local sina_market = { ["31"] = "hk", ["33"] = "hk", ["41"] = "us", ["86"] = "hf_",
    ["85"] = "nf_", ["87"] = "nf_", ["88"] = "nf_" }

local function sina(body, convert)
    local data = body:match('^%s*var%s+suggestvalue%s*=%s*"([^"]*)";?%s*$')
    if not data then return end
    local hits, valid = {}, data == ""
    for row in data:gmatch("[^;]+") do
        local kind, code, name = row:match("^[^,]*,(%d+),[^,]+,([^,]+),([^,]+)")
        if kind then
            valid = true
            local market = sina_market[kind]
            if kind == "11" or kind == "203" then market, code = code:match("^(%l%l)(%d+)$") end
            if market and #name <= 80 then add(hits, market, code, convert(name), kind == "203") end
        end
    end
    return valid and hits
end

local exchanges = { n = "", oq = "", am = "", ps = "", pk = "" }

local function tencent(body)
    -- 只把赋值右侧作为 JSON 字符串解码，处理 \u 转义，不执行脚本。
    local quoted = body:match('^%s*v_hint%s*=%s*(".*");?%s*$')
    local data = quoted and json.decode(quoted)
    if type(data) ~= "string" then return end
    local hits, valid = {}, data == "N" or data == ""
    for row in data:gmatch("[^^]+") do
        local market, code, name, kind = row:match("^(%l+)~([^~]+)~([^~]+)~[^~]*~([^~]+)$")
        if market then
            valid = true
            if market == "us" and kind == "GP" then
                -- 仅去掉最后的交易所后缀，brk.b.n 的类别点要保留。
                code = code:lower():gsub("%.(%l+)$", exchanges)
            elseif market == "us" and kind == "ZS" then
                code = "." .. code:gsub("^%.", "")
            end
            local fund = kind:match("ETF$") or kind:match("LOF$")
            if kind == "GP" or kind == "GP-A" or kind == "ZS" or fund then
                add(hits, market, code, name, fund)
            end
        end
    end
    return valid and hits
end

local east_market = { ["105"] = "us", ["106"] = "us", ["107"] = "us", ["116"] = "hk",
    ["113"] = "nf_", ["114"] = "nf_", ["115"] = "nf_", ["142"] = "nf_", ["220"] = "nf_", ["225"] = "nf_" }
-- 东财 NDX 指纳综，NDX100 才是纳指 100。
local east_us = { NDX = "IXIC", NDX100 = "NDX", SPX = "INX", DJIA = "DJI" }

local function eastmoney(body)
    local data = json.decode(body)
    local q = type(data) == "table" and data.QuotationCodeTable
    if type(q) ~= "table" or q.Status and q.Status ~= 0 then return end
    if q.Data == nil and q.TotalCount == 0 then return {} end
    if type(q.Data) ~= "table" then return end
    local hits, valid = {}, next(q.Data) == nil
    for i = 1, 10 do
        local item = q.Data[i]
        if type(item) == "table" and type(item.QuoteID) == "string" then
            local id, code = item.QuoteID:match("^(%d+)%.(.+)$")
            local market = east_market[id]
            if id and type(item.Name) == "string" then valid = true end
            if id == "0" or id == "1" then
                -- 东财的 0 同时覆盖深市、北交所和新三板，不能直接当成深市。
                if id == "0" and (code:match("^92") or code:match("^899") or item.SecurityTypeName == "京A") then
                    market = "bj"
                elseif not item.Classify or item.Classify == "AStock" or item.Classify == "Index" or item.Classify == "Fund" then
                    market = id == "1" and "sh" or "sz"
                end
            elseif (id == "100" or id == "124") and hk_index[code] then market = "hk"
            elseif id == "100" and east_us[code] then market, code = "us", east_us[code]
            elseif id == "100" then market = "gi_" end
            add(hits, market, code, item.Name, item.Classify == "Fund")
        end
    end
    return valid and hits
end

function M.search(query, gbk_to_utf8, done)
    if type(query) ~= "string" or #query > 80 or not query:find("%S") or query:find("%c") then
        done({}, false)
        return function() end
    end
    -- 搜索接口只识别裸代码；不剥掉 USB、USO 等美股本身的 US。
    local s = query:upper()
    query = query:match("^us(%u[%u.%-]*)$") or s:match("^US%.(.+)$") or s:match("^(.+)%.US$")
        or s:match("^HK%.?(%d+)$") or s:match("^HK%.?(HS%u+)$") or s:match("^(.+)%.HK$")
        or s:match("^[NH]F_(%w+)$") or s:match("^(%w+)%.F$") or s:match("^GI_(%w+)$") or query
    local key = query:gsub("^%.(%a+)$", "%1"):gsub("^(%a+)%-(%a)$", "%1.%2")
    key = key:gsub("[^%w._~%-]", function(c) return ("%%%02X"):format(c:byte()) end)
    local sources = {
        { sina, "https://suggest3.sinajs.cn/suggest/type=&key=" .. key .. "&name=suggestvalue",
            { Referer = "https://finance.sina.com.cn" } },
        { tencent, "https://smartbox.gtimg.cn/s3/?v=2&t=all&q=" .. key },
        { eastmoney, "https://searchapi.eastmoney.com/api/suggest/get?input=" .. key .. "&type=14&count=10" },
    }
    -- 启动失败也结算一个槽位；按来源顺序合并，避免网络先后改变首选名称。
    local results, stops, left, success = {}, {}, #sources, false
    for i, src in ipairs(sources) do
        local function receive(reply, err)
            if not done or results[i] then return end
            local body = not err and type(reply) == "table" and reply.status == 200 and reply.body
            local hits
            if type(body) == "string" and #body > 0 and #body <= 32768 then
                local ok, parsed = pcall(src[1], body, gbk_to_utf8)
                if ok and parsed then hits, success = parsed, true end
            end
            stops[i], results[i], left = nil, hits or {}, left - 1
            if left == 0 then
                local all = results[1]
                for j = 2, #results do
                    for _, hit in ipairs(results[j]) do all[#all + 1] = hit end
                end
                local finish = done
                done = nil
                finish(all, success)
            end
        end
        local ok, stop = pcall(http.request_async, { url = src[2], headers = src[3], timeout_ms = 4000 }, receive)
        if not ok or type(stop) ~= "function" then receive()
        elseif not results[i] then stops[i] = stop end
    end
    return function()
        if not done then return end
        done = nil
        for _, stop in pairs(stops) do pcall(stop) end
    end
end

return M
