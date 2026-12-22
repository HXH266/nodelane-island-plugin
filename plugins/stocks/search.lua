-- 搜索只在偏好页发起。短时缓存检索结果，报价在用户点选时重新验证。
local f, prefs = require "island.forms", island.prefs
local lookup, catalog = require "lookup", require "catalog"
local recent = {}
local labels = { gi = "全球指数", hf = "外盘期货", nf = "国内期货" }

local function candidates(term, entries, hits, symbol, display)
    local list, seen, indices = {}, {}, {}
    local function add(code, name, market, exact, ticker)
        code = symbol(code)
        if not code or seen[code] then return end
        seen[code] = true
        local text = ticker or display(code)
        local short = text:gsub("%.[A-Z]+$", "")
        local rank = (exact or term == text or term == short or term == code:sub(3) or term == name:upper()) and 1 or 2
        list[#list + 1] = { code = code, name = name, market = market, text = text, rank = rank,
            index = #list + 1, ticker = ticker }
    end
    -- 东方财富和新浪的指数代码并不通用，仅在同一品类内替换目录别名。
    for _, entry in ipairs(entries) do
        local code = entry.market .. "_" .. entry.symbol
        local exact, found = false, false
        local function match(value)
            local upper = value:upper()
            if entry.market == "gi" and upper:match("^[A-Z0-9]+$") then indices[upper] = entry end
            if upper == term then exact = true end
            if upper:find(term, 1, true) then found = true end
        end
        match(entry.code)
        match(entry.symbol)
        match(entry.name)
        if term == code:upper() or term == display(code) then exact, found = true, true end
        for _, alias in ipairs(entry.aliases or {}) do match(alias) end
        if found then add(code, entry.name, labels[entry.market], exact, entry.market == "gi" and entry.code or nil) end
    end
    for _, hit in ipairs(hits) do
        local gi = indices[hit.code:match("^gi_(.+)$")]
        if gi then add("gi_" .. gi.symbol, gi.name, labels.gi, false, gi.code)
        else add(hit.code, hit.name, hit.market) end
    end
    table.sort(list, function(a, b)
        if a.rank ~= b.rank then return a.rank < b.rank end
        return a.index < b.index
    end)
    return list
end

return function(ctx, watchlist, symbol, display, gbk, verify)
    local query, results, task, notice, last_added = "", {}
    local function cancel()
        local old = task
        task = nil
        if old then for _, stop in ipairs(old) do stop() end end
    end
    local function current(job)
        return task == job and ctx.session:is_open()
    end
    local function search(text, retry)
        cancel()
        query, results, notice, last_added = text:match("^%s*(.-)%s*$"), {}, nil, nil
        if query == "" then return end
        if #query > 80 or query:find("%c") then notice = "请输入较短的名称或证券代码"; return end
        local term, job = query:upper(), {}
        task = job
        local entries, hits, online, async
        local function finish()
            if not entries or not hits or not current(job) then return end
            results = candidates(term, entries, hits, symbol, display)
            task = nil
            if not online then notice = "在线搜索暂不可用，已查询补充目录"
            elseif #results == 0 then notice = "没有匹配的标的，请尝试完整代码或名称" end
            -- 同步命中缓存时由提交动作刷新一次，避免第二份快照让刚显示的添加按钮失效。
            if async then ctx.session:set {} end
        end
        job[1] = catalog.get(function(rows) entries = rows; finish() end)
        for i, item in ipairs(recent) do
            if item.term == term then
                if retry or os.time() - item.time >= 300 or os.time() < item.time then
                    table.remove(recent, i)
                    break
                end
                hits, online = item.hits, true
                finish()
                async = true
                return
            end
        end
        job[2] = lookup.search(query, gbk, function(rows, ok)
            if not current(job) then return end
            hits, online = rows, ok
            if ok and #rows > 0 then
                table.insert(recent, 1, { term = term, hits = rows, time = os.time() })
                recent[17] = nil
            end
            finish()
        end)
        async = true
    end
    local function saved()
        local keys = {}
        for _, item in ipairs(ctx.settings.watchlist) do
            local code = symbol(item.code)
            if code then keys[code] = true end
        end
        return keys
    end
    local function add(hit)
        if task or saved()[hit.code] or #ctx.settings.watchlist >= 24 then return end
        local job = { adding = hit.code }
        task, notice, last_added = job, nil, nil
        job[1] = verify(hit.code, function(q, info)
            if not current(job) then return end
            task = nil
            -- 任意设置变动都会重建表；验证后只向最新列表追加，保留期间的修改。
            local latest = ctx.settings.watchlist
            if not q then notice = "未能验证报价或交易时段，请检查标的或重试"
            elseif #latest < 24 and not saved()[hit.code] then
                local items = { unpack(latest) }
                items[#items + 1] = { id = ctx.new_id(), code = hit.code, name = q.name, enabled = true,
                    ticker = hit.ticker, info = info }
                if pcall(ctx.config.commit, { settings = { watchlist = items } }) then
                    last_added = hit
                else
                    notice = "保存失败，请重试"
                end
            end
            ctx.session:set {}
        end)
        if task == job then ctx.session:set {} end
    end
    local revision = 0
    local function submit(text)
        if text then revision = revision + 1 end
        search(text or query, not text)
        if not text and query == "" then notice = "请输入名称或代码，或点击下方示例。输入框收起时，点右侧箭头展开。" end
        ctx.session:set {}
    end
    local function render(actions)
        -- 点击搜索会先失焦提交文字。按钮只对该版输入有效，避免同步命中缓存后又发起一次查询。
        local button = "search:" .. revision
        actions.term, actions[button] = submit, submit
        actions.clear = function() submit("") end
        local busy = task and not task.adding
        local nodes = { prefs.filter_bar { id = "lookup", gap = "sm", children = {
            prefs.text { id = "term", label = "名称或代码", value = query,
                placeholder = "输入中文名、英文名或代码", on_change = "term" },
            prefs.action { id = "submit", label = "搜索", style = "primary", icon = "Search", on_click = button,
                loading = busy, disabled = task and task.adding ~= nil },
            prefs.action { label = "清空", visible = query ~= "", on_click = "clear" },
        } } }
        local added = saved()
        if notice then
            nodes[#nodes + 1] = prefs.callout { title = notice, tone = "warning" }
        elseif last_added and added[last_added.code] then
            nodes[#nodes + 1] = prefs.callout { title = "已添加 " .. last_added.name, tone = "positive",
                action = prefs.action { label = "查看自选", on_click = "clear" } }
        end
        -- 失焦先提交旧词，快捷搜索必须在随后重建的页面上仍可点击。
        local examples = {}
        for i, term in ipairs({ "中国平安", "AAPL", "日经225", "NQ" }) do
            local id = "example:" .. i
            actions[id] = function() submit(term) end
            examples[i] = prefs.action { label = term, on_click = id }
        end
        nodes[#nodes + 1] = prefs.action_group { actions = examples }
        local full = #ctx.settings.watchlist >= 24
        if full then nodes[#nodes + 1] = prefs.callout { title = "最多添加 24 只自选" } end
        for i = 1, math.min(12, #results) do
            local hit = results[i]
            nodes[#nodes + 1] = prefs.row { title = hit.name,
                description = hit.text .. "  ·  " .. hit.market,
                trailing = prefs.action { label = added[hit.code] and "已添加" or "添加",
                    icon = not added[hit.code] and "Add" or nil,
                    disabled = full or added[hit.code] or task ~= nil, loading = task and task.adding == hit.code,
                    on_click = function() add(hit) end } }
        end
        return prefs.card { id = "search", title = "搜索添加自选", gap = "sm", children = nodes }
    end
    -- 验证期间不能打开以旧列表为基线的编辑草稿；改搜索词或关页可随时取消。
    local list = f.compose(function(group)
        if task and task.adding then return prefs.stack { disabled = true, children = group.children } end
        return group.children[1]
    end, { children = { watchlist } })
    return render, list, cancel
end
