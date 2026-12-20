--[[
==IslandPlugin==
@id          nodeseek
@name        NodeSeek
@description 每日签到，查看鸡腿和等级，接收提及、回复、私信、系统通知，按板块和关键词监控新帖
@version     0.2.2
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        nodeseek.store/icon.png
==/IslandPlugin==

==Settings==
account = { type = "custom", label = "本机账号", default = {} }
auto_sign = { type = "toggle", label = "启动自动签到", default = true, description = "启动或登录后先检查今天的签到记录。持续运行时按北京时间跨日签到。" }
sign_mode = { type = "select", label = "签到方式", default = "random", options = [{ value = "random", label = "试试手气" }, { value = "fixed", label = "固定 5 个鸡腿" }] }
at = { type = "toggle", label = "@我的", default = true }
reply = { type = "toggle", label = "回复我的", default = true }
message = { type = "toggle", label = "私信", default = true, description = "显示发件人和简短正文。已超时的提醒可在待阅中单独清除。" }
system = { type = "toggle", label = "系统通知", default = true }
post_rules = { type = "custom", label = "新帖监控规则", default = [] }
==/Settings==

==Channels==
inbox = { kind = "activity", label = "社区头像与未读", resident = "always" }
at = { kind = "alert", label = "@我的", level = "banner" }
reply = { kind = "alert", label = "回复我的", level = "banner" }
message = { kind = "alert", label = "私信", level = "banner" }
system = { kind = "alert", label = "系统通知", level = "banner" }
posts = { kind = "alert", label = "关键词新帖", level = "banner" }
==/Channels==
]]
local ns, http, json = require "island.nodeseek", require "island.http", require "island.json"
local ui, p, prefs = island.ui, require "island.presentation", island.prefs
local f = require "island.forms"
local color = p.color
local kinds = { "at", "reply", "message", "system", "posts" }
local labels = { at = "@我的", reply = "回复", message = "私信", system = "系统", posts = "新帖" }
local icons = { reply = "\u{E8BD}", message = "Mail", system = "Bell", posts = "Search" }
local tints = { at = "#BF99FF", reply = color.positive, message = color.accent, system = color.warning, posts = "#64D2FF" }
local cfg, slots, alerts = island.settings, {}, {}
local portraits_after = 0
local profile, slot, page, act, state, timer, task, notice, clearing
local gate, authorizing
local refresh, publish, open
local limited = "请求受限，将按网站要求稍后重试"
local open_failed = "无法打开默认浏览器"
local max_wait_s = 366 * 24 * 3600

-- 固定使用公开 RSS 的九个板块，不随本轮返回的帖子变化。
local boards = {
    { value = "daily", label = "日常" }, { value = "tech", label = "技术" },
    { value = "info", label = "情报" }, { value = "review", label = "测评" },
    { value = "trade", label = "交易" }, { value = "carpool", label = "拼车" },
    { value = "dev", label = "Dev" }, { value = "photo-share", label = "贴图" },
    { value = "expose", label = "曝光" },
}
local board_names = {}
for _, board in ipairs(boards) do board_names[board.value] = board.label end

local function post_filters(rules)
    local filters, signature = {}, {}
    local function add(id, words)
        for _, word in ipairs(words) do
            local term = type(word) == "string" and word:match("^%s*(.-)%s*$"):lower()
            if term and term ~= "" then
                filters[id] = filters[id] or {}
                filters[id][term] = true
                -- 加长度区分关键词里的分隔符，其他偏好变化时保留新帖起点。
                signature[#signature + 1] = id .. ":" .. #term .. ":" .. term
            end
        end
    end
    -- 无效或空的指定范围不能退化为全部板块。
    for _, rule in ipairs(type(rules) == "table" and rules or {}) do
        if type(rule) == "table" and type(rule.keywords) == "table" then
            if rule.scope == "all" then add("all", rule.keywords)
            elseif rule.scope == "selected" and type(rule.categories) == "table" then
                for _, id in ipairs(rule.categories) do
                    if board_names[id] then add(id, rule.keywords) end
                end
            end
        end
    end
    return filters, table.concat(signature)
end

local filters, filter_key = post_filters(cfg.post_rules)

local function show_page()
    if page and page:is_open() then page:set {} end
end

local function enabled(kind)
    if kind ~= "posts" then return cfg[kind] end
    return next(filters) ~= nil
end

local function contains(terms, text)
    if not terms then return false end
    for term in pairs(terms) do if text:find(term, 1, true) then return true end end
    return false
end

local function matches(row)
    -- 「全部」也只覆盖固定的九个板块，忽略缺失或未知的板块标识。
    if not board_names[row.category] then return false end
    local text = row.title:lower()
    return contains(filters.all, text) or contains(filters[row.category], text)
end

-- 系统会话编号只用于跳转。公开原帖可以确认楼主是本人。
local function sender(s, row)
    if row.kind == "posts" or (row.kind ~= "system" and row.uid ~= s.uid) then return row.uid end
end

local function category_icon(kind, size)
    if kind == "at" then return ui.text("@", { color = tints.at, style = "title" }) end
    return ui.symbol(icons[kind], { size = math.min(size, 26), color = tints[kind] })
end

local function avatar(s, uid, kind, size)
    if kind == "system" then return category_icon(kind, size) end
    local photo = uid and s.faces[uid]
    return photo and photo[size] or ui.image(nil, { size = size, corner = size / 2, placeholder = "#808080" })
end

local function counter(count)
    return ui.zstack {
        ui.progress(1, { color = color.destructive,
            frame = { w = count > 99 and 34 or count > 9 and 26 or 19, h = 19 } }),
        ui.text(count > 99 and "99+" or tostring(count), { style = "caption", color = color.primary, transition = "numeric" }),
    }
end

local function today()
    return math.floor((os.time() + 8 * 3600) / 86400)
end

local function sign_status(s)
    if s.checking then return "查询签到中…" end
    if s.day ~= today() then return "今日待查询" end
    if s.gain then return "今日签到 +" .. s.gain end
    if s.signed then return "今日已签到" end
    if s.sign_retry then return "签到未确认" end
    return "今日未签到"
end

local function personal(s, summary)
    return ui.vstack { align = "start", spacing = 2,
        ui.hstack { spacing = 7,
            ui.text(s.name, { key = "member", style = "title" }),
            ui.text("Lv." .. (s.level or "—"), { style = "caption", color = color.accent, shrink = false }),
        },
        ui.hstack { spacing = 9,
            ui.text("鸡腿 " .. (s.coin or "—"), { style = "label", color = color.warning }),
            ui.text(sign_status(s), { style = "label", color = s.signed and color.positive or color.secondary }),
        },
        ui.text(summary, { style = "subtitle", color = color.secondary }),
    }
end

local function view(s)
    local totals, total, pages = {}, 0, { key = s.focus or "overview", open_from = { counter = "recent" } }
    local categories = { key = "categories", spacing = 4 }
    local rows = {}
    for _, row in ipairs(s.rows) do
        if row.unread then
            totals[row.kind] = (totals[row.kind] or 0) + 1
            total = total + 1
        end
        if not s.focus or s.focus == row.kind then rows[#rows + 1] = row end
    end
    if not s.focus then
        for _, kind in ipairs(kinds) do
            local count = totals[kind] or 0
            local tint = tints[kind]
            local label = labels[kind]
            categories[#categories + 1] = ui.vstack { spacing = 5, frame = { w = "fill" },
                ui.zstack { align = "end", frame = { w = 52, h = 46 },
                    ui.button(category_icon(kind, 20), function()
                        s.focus = kind
                        publish()
                    end, { key = kind, frame = { w = 48, h = 44 }, accent = tint,
                        accessible_name = label .. "，" .. count .. " 条未读" }),
                    count > 0 and ui.vstack { counter(count), ui.spacer() } or nil,
                },
                ui.text(label, { style = "subtitle", color = count > 0 and color.primary or color.secondary }),
            }
        end
        pages[1] = ui.hstack(categories)
    end
    for first = 1, math.min(s.focus and 16 or 6, #rows), 2 do
        local group = { key = first == 1 and "recent" or "recent" .. first, spacing = 8, frame = { w = "fill" } }
        for i = first, math.min(first + 1, #rows) do
            local row = rows[i]
            local title = (row.unread and "•  " or "") .. row.actor
            group[#group + 1] = ui.button(ui.hstack { frame = { w = "fill" }, padding = { x = 8 }, spacing = 8,
                avatar(s, sender(s, row), row.kind, 30),
                ui.vstack { align = "start", frame = { w = "fill" },
                    ui.text(title), ui.text(row.title, { style = "caption", color = color.secondary }) },
                ui.text(labels[row.kind], { style = "caption", color = tints[row.kind], shrink = false }),
            }, function() open(s, row) end, { key = row.key, frame = { w = "fill", h = 44 },
                accessible_name = "用浏览器打开" .. labels[row.kind] .. "，" .. row.actor })
        end
        pages[#pages + 1] = ui.vstack(group)
    end
    local unread = s.focus and (totals[s.focus] or 0) or total
    local summary = s.status or (unread > 0 and unread .. " 条未读消息" or "暂无未读消息")
    -- 展开时整组迁入卡片，避免头像移走后只剩红点。
    local badge = ui.zstack { key = "avatar", align = "end", frame = { w = "fit", h = 22 },
        avatar(s, s.uid, nil, 22),
        total > 0 and ui.vstack {
            ui.progress(1, { key = "counter", color = color.destructive, frame = { w = 8, h = 8 } }), ui.spacer(),
        } or nil,
    }
    local back = s.focus and ui.button(ui.symbol("ChevronLeft"), function()
        s.focus = nil
        publish()
    end, { key = "back", accessible_name = "返回消息" })
    local bottom = #pages > 1 and ui.pager(pages) or pages[1]
    return {
        active = total > 0,
        compact = { leading = badge }, minimal = badge,
        expanded = { size = bottom and "l" or "s", leading = back or ui.zstack { key = "avatar", avatar(s, s.uid, nil, 56) },
            center = s.focus and p.titles(labels[s.focus], summary) or personal(s, summary),
            trailing = ui.hstack { spacing = 8,
                ui.button(ui.symbol("Refresh", { size = 16 }), function() refresh(true) end,
                    { key = "refresh", accessible_name = "刷新消息", loading = s.loading, disabled = gate == "limited" }),
                ui.button(ui.symbol("Check", { size = 16 }), function()
                    for _, row in ipairs(rows) do row.unread = false end
                    publish()
                end, { key = "read", disabled = unread == 0, accessible_name = s.focus and "本机此类已读" or "本机全部已读" }),
            },
            bottom = bottom,
        },
    }
end

local function age(created)
    -- 站点有时直接返回相对时间；缺失时不把本轮同步当成发送时间。
    if type(created) ~= "number" then return created end
    local seconds = os.time() - created
    if seconds < 60 then return "刚刚" end
    if seconds < 3600 then return math.floor(seconds / 60) .. " 分钟前" end
    if seconds < 86400 then return math.floor(seconds / 3600) .. " 小时前" end
    return math.floor(seconds / 86400) .. " 天前"
end

local function dismiss(kind)
    if alerts[kind] then alerts[kind].handle:dismiss(); alerts[kind] = nil end
end

local function alert_view(s, row, n)
    local kind, uid = row.kind, sender(s, row)
    local label = labels[kind] .. (row.floor and (" · " .. row.floor .. " 楼") or "")
    if n > 1 then label = label .. " · 共 " .. n .. " 条" end
    local elapsed = age(row.created_at)
    local timestamp = elapsed and ui.text(elapsed, { style = "caption", color = color.tertiary, shrink = false })
    local function ignore()
        -- 只处理合并提醒中展示的这一条，迟到的点击不能撤回同类新提醒。
        if not alerts[kind] or alerts[kind].row ~= row then return end
        dismiss(kind)
        if row.unread then row.unread = false; publish() end
    end
    return {
        compact = { leading = ui.hstack { spacing = 6, avatar(s, uid, kind, 20), ui.text(row.actor) },
            trailing = ui.hstack { spacing = 6, ui.text(label, { color = tints[kind] }), timestamp } },
        expanded = { size = "m", leading = avatar(s, uid, kind, 56),
            center = p.titles(row.actor, elapsed and label .. " · " .. elapsed or label),
            trailing = ui.button(ui.symbol("Dismiss", { size = 14, color = color.secondary }), ignore,
                { key = "dismiss", accessible_name = "忽略这条消息" }),
            bottom = ui.text(row.title, { style = "subtitle", color = color.primary, lines = 2 }) },
    }
end

island.preview(function(r)
    local s = { name = "山间来信", level = 3, coin = 1286, day = today(), signed = true, gain = 7, faces = {}, rows = {} }
    local examples = { at = "自建相册都有哪些好用的方案？", reply = "小主机的家庭网络配置", message = "周末一起整理一下那份清单吧。",
        system = "你关注的主题有新动态", posts = "家庭影音服务器搭建笔记" }
    if r.channel == "inbox" then
        for _, kind in ipairs(kinds) do
            s.rows[#s.rows + 1] = { actor = "夏日微风", title = examples[kind], kind = kind, key = kind .. ":1", unread = true }
        end
        return { view = view(s), accent = color.accent }
    end
    local kind = r.channel
    if examples[kind] then
        local row = { actor = kind == "system" and "社区通知" or "夏日微风", title = examples[kind], kind = kind, created_at = os.time() - 120 }
        return { view = alert_view(s, row, 1), accent = tints[kind] }
    end
end)

local function cancel_portraits()
    for _, job in pairs(slots) do if job.cancel then job.cancel() end end
    slots = {}
end

local function reset()
    cancel_portraits()
    for _, alert in pairs(alerts) do alert.handle:dismiss() end
    if act then act:finish() end
    alerts, act, state = {}, nil, nil
end

local function pause()
    if timer then timer:cancel(); timer = nil end
    if task and task.cancel then task.cancel() end
    task = nil
    if state then state.checking = false end
end

local function disconnect()
    pause()
    reset()
    ns.close()
end

local function later(ms)
    local pending
    pending = island.after(ms, function()
        if timer ~= pending then return end
        timer = nil
        if gate == "limited" then
            gate = nil
            pcall(island.secrets.set, slot, profile)
        end
        refresh()
    end)
    timer = pending
end

local function retry_after(reply)
    local value = reply and reply.headers and reply.headers["retry-after"]
    if value then return ns.retry_after(value) end
end

local function update_alert(s, entry)
    entry.handle:update { view = alert_view(s, entry.row, entry.count) }
end

local function set_sender(s, row, uid)
    row.uid = uid
    local entry, photo = alerts[row.kind], s.faces[uid]
    if entry and entry.row == row and photo and photo[20] then update_alert(s, entry) end
end

-- 头像、原帖和 RSS 均为公开资源，不携带站内会话。
local public_headers = { ["User-Agent"] = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36" }

local function portraits(s)
    if gate or os.time() < portraits_after then return end
    -- RSS 没有 UID。未解析的新帖用消息自身占用同一队列的一个槽，拿到编号后按 UID 去重。
    local function key(row)
        if row.kind == "posts" and not row.uid then return row end
        return sender(s, row)
    end
    local wanted, queue = { [s.uid] = true }, { s.uid }
    local function want(row)
        local id = key(row)
        if id and not wanted[id] then wanted[id], queue[#queue + 1] = true, id end
    end
    for _, kind in ipairs(kinds) do if alerts[kind] then want(alerts[kind].row) end end
    local shown = 0
    for _, row in ipairs(s.rows) do
        if not s.focus or s.focus == row.kind then
            want(row)
            shown = shown + 1
            if shown >= (s.focus and 16 or 6) then break end
        end
    end
    local pending = 0
    for id, job in pairs(slots) do
        if wanted[id] then pending = pending + 1
        else slots[id] = nil; job.cancel() end
    end
    -- 下载队列已确定；保留其他分类仍在列表中的头像和失败记录，切回时不重复请求。
    for _, row in ipairs(s.rows) do
        local id = key(row)
        if id then wanted[id] = true end
    end
    for id in pairs(s.faces) do if not wanted[id] then s.faces[id] = nil end end
    for _, id in ipairs(queue) do
        if pending >= 2 then break end
        local post = type(id) == "table" and id.post
        if not s.faces[id] and not slots[id] and (post or id):match("^[1-9]%d*$") then
            local path = post and ("post-" .. post .. "-1") or ("avatar/" .. id .. ".png")
            local job = {}
            job.cancel = http.request_async({
                url = "https://www.nodeseek.com/" .. path, timeout_ms = 10000,
                headers = public_headers, accept_encoding = "",
            }, function(reply)
                if slots[id] ~= job then return end
                slots[id] = nil
                -- 图片限流只延后后续取图，复用正常同步，不打断消息。
                local status = reply and reply.status
                local wait = (status == 429 or status == 503) and retry_after(reply)
                if status == 429 or (wait and wait > 0) then
                    local seconds = math.ceil((wait or 60000) / 1000)
                    portraits_after = math.max(portraits_after, os.time() + math.max(1, seconds))
                    return
                end
                if post then
                    local uid = status == 200 and ns.post_uid(reply.body, post, id.actor)
                    if uid then
                        set_sender(s, id, uid)
                        if s.faces[uid] then return publish() end
                    else
                        s.faces[id] = { retry = not status or status >= 500 }
                    end
                    return portraits(s)
                end
                -- .png 地址也会返回 SVG；按响应类型只转一次，所有显示尺寸共用。
                local mime = status == 200 and reply.headers and reply.headers["content-type"]
                mime = mime and mime:match("^[^;]*"):lower():match("^%s*(image/[^%s/]+)%s*$")
                local bytes = mime and reply.body
                if bytes and #bytes <= 512 * 1024 then
                    local ok, photos = pcall(function()
                        if mime == "image/svg+xml" then bytes = assert(ns.avatar_png(bytes)) end
                        local result, own = {}, id == s.uid
                        for _, size in ipairs(own and {20, 22, 30, 56} or {20, 30, 56}) do
                            result[size] = ui.image({ bytes = bytes }, { size = size, corner = size / 2, fit = "cover" })
                        end
                        return result
                    end)
                    if ok then
                        s.faces[id] = photos
                        for _, alert in pairs(alerts) do
                            if sender(s, alert.row) == id then update_alert(s, alert) end
                        end
                        if act then publish() end
                        return
                    end
                end
                -- 网络故障随下轮同步重试，拒绝或坏图等手动刷新。
                s.faces[id] = { retry = not status or status >= 500 }
                portraits(s)
            end)
            if job.cancel then slots[id], pending = job, pending + 1 else s.faces[id] = { retry = true } end
        end
    end
end

function publish()
    if not state then return end
    if act then act:set { account = state }
    else
        act = island.activity { id = "inbox", channel = "inbox", accent = color.accent, priority = 35,
            state = { account = state }, view = function(v) return view(v.account) end }
    end
    portraits(state)
end

function open(s, row)
    if s ~= state or not profile or clearing then return end
    local target = row.post and "post" or "message"
    if not ns.open(profile, target, row.post or row.uid, row.floor) then
        s.status = open_failed
    elseif row.unread or s.status == open_failed then
        -- 系统受理跳转后，只读掉合并提醒实际打开的那一条。
        row.unread, s.status = false, notice
    else
        return
    end
    publish()
end

local function alert(s, entry)
    local row = entry.row
    local kind = row.kind
    dismiss(kind)
    alerts[kind] = entry
    entry.handle = island.alert { id = row.key, channel = kind, accent = tints[kind],
        view = alert_view(s, row, entry.count), on_click = function() open(s, row) end,
        on_end = function()
            if alerts[kind] == entry then alerts[kind] = nil end
        end }
end

local function identity(row)
    if row.comment_id then return "comment:" .. row.comment_id end
    if row.post and row.floor then return "floor:" .. row.post .. ":" .. row.floor end
    return row.kind .. ":" .. row.id
end

local function newer(a, b)
    return not b or #a > #b or (#a == #b and a > b)
end

local function merge(s, source, rows, fresh)
    local added, high, known = {}, {}, {}
    local updated = false
    for _, row in ipairs(s.rows) do known[row.key] = row end
    for _, row in ipairs(rows) do
        local kind, key = row.kind, identity(row)
        local last = s.latest[kind]
        local other = source ~= "message" or (row.receiver == s.uid and row.uid ~= s.uid)
        if enabled(kind) and other and newer(row.id, high[kind] or last) then high[kind] = row.id end
        local prior = known[key]
        -- 同一评论可同时出现在提及和回复中，只按确切评论编号和作者补齐缺失的头像编号。
        if prior and row.comment_id and prior.actor == row.actor and not sender(s, prior) and sender(s, row) then
            set_sender(s, prior, row.uid)
            updated = true
        elseif enabled(kind) and other and row.unread and newer(row.id, last) and not prior
            and (source ~= "posts" or (last and matches(row))) then
            if kind == "system" and not cfg.message then row.title = "打开网页查看系统消息" end
            row.key = key
            known[key] = row
            added[#added + 1] = row
            if last then
                local entry = fresh[kind] or { row = row, count = 0 }
                entry.count = entry.count + 1
                fresh[kind] = entry
            end
        end
    end
    -- 私信和系统来自同一页，单独启用任一类都只建立自己的起点。
    for _, kind in ipairs(source == "message" and { "message", "system" } or { source }) do
        if enabled(kind) then s.latest[kind] = high[kind] or s.latest[kind] or "0" end
    end
    if #added == 0 then return updated end
    for _, row in ipairs(s.rows) do added[#added + 1] = row end
    s.rows = {}
    local counts = {}
    for _, row in ipairs(added) do
        counts[row.kind] = (counts[row.kind] or 0) + 1
        if counts[row.kind] <= 16 then s.rows[#s.rows + 1] = row end
    end
    return true
end

local function request(kind, cb)
    local job, err = {}
    task = job
    local function done(body, err, retry_ms)
        if task ~= job then return end
        task = nil
        cb(body and json.decode(body) or nil, err, retry_ms)
    end
    if kind == "posts" then
        job.cancel = http.request_async({ url = "https://rss.nodeseek.com/", headers = public_headers, timeout_ms = 8000 }, function(reply)
            if task ~= job then return end
            local body = reply and reply.status == 200 and ns.posts(reply.body)
            done(body, not body and "network", retry_after(reply))
        end)
    else
        job.cancel, err = ns.request(profile, kind, done)
    end
    if not job.cancel then done(nil, err or "network") end
end

local failures, rss_failures, rss_next = 0, 0, 0
local function backoff(n, retry_ms)
    return math.max(math.min(60000 * 2 ^ n, 900000), retry_ms or 0)
end

local function suspend(reason, message)
    disconnect()
    gate, authorizing, notice = reason, false, message
    local status = reason == "verify" and "需验证" or reason == "login" and "需重新登录" or "需登录"
    local detail = reason == "verify" and "请完成网站验证" or reason == "login" and "请重新登录"
        or "请登录并同步"
    act = island.activity { id = "inbox", channel = "inbox", accent = color.warning, priority = 35,
        view = function()
            local warning = ui.symbol("Warning", { size = 18, color = color.warning })
            return {
                compact = { leading = ui.hstack { frame = { w = "fit" }, spacing = 6, warning, ui.text(status) } },
                minimal = warning,
                expanded = { size = "m", leading = warning, center = p.titles("同步已暂停", detail),
                    bottom = ui.text("右键打开插件设置，进入「社区消息」", { lines = 2, color = color.secondary }) },
            }
        end }
    show_page()
end

local function unavailable(err, retry_ms)
    if err == "blocked" then
        return suspend("verify", "网站要求验证，已暂停后台同步。若验证后仍出现此提示，网站暂不接受独立 HTTP 请求。")
    elseif err == "expired" then
        return suspend("login", "登录已过期，同步已暂停。请重新登录。")
    elseif err == "unauthorized" then
        return suspend(err, "尚未登录，请登录并同步。")
    elseif err == "limited" then
        gate, notice = "limited", limited
        pause()
        cancel_portraits()
        if retry_ms and retry_ms > 0 and retry_ms < max_wait_s * 1000 then
            local now = os.time()
            local until_s = now + math.ceil(retry_ms / 1000) + 1
            pcall(island.secrets.set, slot, "wait:" .. now .. ":" .. until_s .. ":" .. profile)
        end
    else
        notice = "同步失败，将稍后重试"
    end
    if state then state.status, state.loading = notice, false; publish() end
    failures = math.min(failures + 1, 4)
    later(backoff(failures, retry_ms))
    show_page()
end

local function stops_batch(reason)
    return reason == "blocked" or reason == "expired" or reason == "unauthorized" or reason == "limited"
end

local function reserve_sign(uid, day, explicit)
    -- 同一专属会话可能先后登录多个账号。发送前持久化当天尝试，重载后也只能手动重试。
    local key, prefix = slot .. ":sign", day .. ":"
    local attempts = island.secrets.get(key) or ""
    if attempts:sub(1, #prefix) ~= prefix then attempts = prefix end
    if attempts:find(":" .. uid .. ":", 1, true) then return explicit end
    island.secrets.set(key, attempts .. uid .. ":")
    return true
end

local function check_in(s, auto, explicit, done)
    local day = today()
    if s.day ~= day then s.signed, s.gain = nil, nil end
    s.sign_retry = nil
    if s.gain then return done() end
    local posted = false
    s.checking, s.day = true, nil
    show_page()
    local function finish(record, err, retry)
        if stops_batch(err) then return unavailable(err, retry) end
        s.day, s.checking = day, false
        if record and record.signed then
            s.signed, s.gain = true, record.gain
        end
        -- 失败只延后签到查询，不阻塞收信。写入不确定时本日只回查，手动签到可再次尝试。
        if not s.gain and (not record or s.signed or posted) then
            s.sign_retry = os.time() + 900
        end
        done(posted and s.signed and day == today())
    end
    local function submitted(receipt, err, retry)
        if stops_batch(err) then return unavailable(err, retry) end
        if receipt then s.signed = true end
        -- 写入后旧余额不再可靠，等回执或本人资料确认。
        s.coin = receipt and receipt.coin
        -- 重复签到可能返回 HTTP 500，断线也可能已到账；以本人当天流水补齐结果。
        if not receipt or not receipt.gain then return request("attendance", finish) end
        finish(receipt)
    end
    request("attendance", function(record, err, retry)
        if record and record.signed == false and not s.signed and (auto or explicit) and day == today() then
            local ok, reserved = pcall(reserve_sign, s.uid, day, explicit)
            if not ok or not reserved then return finish(nil) end
            posted = true
            return request(cfg.sign_mode == "fixed" and "sign_fixed" or "sign_random", submitted)
        end
        finish(record, err, retry)
    end)
end

function refresh(manual, sign_for)
    if not profile or task or clearing then return end
    if authorizing then
        local status = ns.authorization()
        if status == "pending" then
            if not timer then later(60000) end
            return
        end
        if status ~= "accepted" then
            return suspend(gate, status == "cancelled" and "已取消登录，同步已暂停" or "无法完成授权，请检查 WebView2 运行时后重试")
        end
        authorizing, gate, notice = false, nil, "登录成功，正在同步…"
        show_page()
    end
    if gate then return end
    pause()
    if manual and state then state.loading = true; publish() end
    local function batch(account, err, retry_ms, counts)
        if not account or not account.uid then return unavailable(err, retry_ms) end
        local changed = false
        -- 刷新或签到后复查发现账号已变，本轮只查询新账号，不能把前一账号的写入意图带过去。
        local switched = state and state.uid ~= account.uid
        if not state or switched then
            reset()
            state = { uid = account.uid, rows = {}, latest = {}, faces = {} }
            -- 与消息列表并行预取；首批结果仍一次发布。
            portraits(state)
            changed = true
        else
            for uid, photo in pairs(state.faces) do
                if photo.retry ~= nil and (manual or photo.retry) then state.faces[uid] = nil end
            end
        end
        local s, fresh, failed, results = state, {}, false, {}
        if s.name ~= account.name then s.name, changed = account.name, true end
        if account ~= s then
            s.level, s.coin, changed = account.level, account.coin, true
        end
        local sources = {}
        for _, key in ipairs({ "at", "reply", "message", "posts" }) do
            if enabled(key) or (key == "message" and cfg.system) then sources[#sources + 1] = key end
        end
        local function next_source(i)
            local kind = sources[i]
            if not kind then
                -- 整批回执到齐再推进游标，途中切换账号或设置不会吞掉下次提醒。
                for _, source in ipairs(sources) do
                    if results[source] then changed = merge(s, source, results[source], fresh) or changed end
                end
                notice = failed and "部分消息同步失败，将稍后重试"
                    or (enabled("posts") and rss_failures > 0 and "新帖订阅暂不可用，稍后重试" or nil)
                for _, name in ipairs(kinds) do if fresh[name] then alert(s, fresh[name]) end end
                if changed or s.loading or s.status ~= notice then
                    s.loading, s.status = false, notice
                    publish()
                    show_page()
                else portraits(s) end
                failures = failed and math.min(failures + 1, 4) or 0
                local rss_only = #sources == 1 and sources[1] == "posts"
                -- 即使所有消息渠道关闭，也只用原有定时器在换日或待确认时唤醒。
                local now = os.time()
                local next_check = ((s.day + 1) * 86400 - 8 * 3600)
                if s.sign_retry then next_check = math.min(next_check, s.sign_retry) end
                local delay = math.max(1, next_check - now) * 1000
                if #sources > 0 then delay = math.min(delay, backoff(failures, rss_only and (rss_next - now) * 1000)) end
                later(delay)
                return
            end
            if kind == "posts" and os.time() < rss_next then return next_source(i + 1) end
            -- 计数为零时无需取列表。非零时仍按消息编号核对，避免一读一增导致总数不变而漏报。
            if counts and counts[kind] == 0 then
                results[kind] = {}
                return next_source(i + 1)
            end
            request(kind, function(result, reason, retry)
                if result and result.items then
                    results[kind] = result.items
                    if kind == "posts" then rss_failures, rss_next = 0, 0 end
                elseif kind == "posts" then
                    rss_failures = math.min(rss_failures + 1, 4)
                    rss_next = os.time() + math.ceil(backoff(rss_failures, retry) / 1000)
                elseif stops_batch(reason) then
                    return unavailable(reason, retry)
                else failed = true end
                next_source(i + 1)
            end)
        end
        if account == s then return next_source(1) end
        check_in(s, cfg.auto_sign and not switched, sign_for == s, function(signed_now)
            -- 签到后可能升级；重新读取余额和等级，不把奖励直接累加到旧快照。
            if signed_now then
                -- 复查失败、限流或被设置变更打断时，保留收益并安排只读补查。
                if s.gain then s.sign_retry = os.time() + 60 end
                return request("profile", function(current, reason, retry)
                    if stops_batch(reason) then return unavailable(reason, retry) end
                    if current then
                        if current.uid ~= s.uid then return batch(current) end
                        s.level, s.coin = current.level or s.level, current.coin or s.coin
                        if s.gain then s.sign_retry = nil end
                    end
                    next_source(1)
                end)
            end
            next_source(1)
        end)
    end
    -- 首次同步及手动刷新核对本人资料。定时检查使用当前独占会话，先读未读数。
    if not state or manual or state.day ~= today() or (state.sign_retry and os.time() >= state.sign_retry) then
        return request("profile", batch)
    end
    if not (cfg.at or cfg.reply or cfg.message or cfg.system) then return batch(state) end
    request("counts", function(counts, err, retry_ms)
        if not counts then return unavailable(err, retry_ms) end
        batch(state, nil, nil, counts)
    end)
end

local function stop()
    disconnect()
    failures, profile, notice, clearing, gate, authorizing = 0, nil, nil, false, nil, false
end

local function account_slot(settings)
    local account = settings.account
    return type(account) == "table" and type(account.slot) == "string" and account.slot ~= "" and account.slot or nil
end

local function load_profile()
    if not slot then return true end
    local ok, saved = pcall(island.secrets.get, slot)
    if not ok then
        notice = "无法读取专属网页资料，请重试"
        return false
    end
    if not saved then return true end
    local issued, deadline, id = saved:match("^wait:(%d+):(%d+):(v2:.+)$")
    saved = id or saved
    profile = saved:match("^clear:(.+)$")
    if profile or cfg.account.clear == true or not saved:match("^v2:") then
        profile = profile or saved
        clearing, notice = "retry", "登录资料需清除，请先点「退出并清除」，再重新登录。"
        return false
    end
    profile = saved
    if id then
        local now, start, finish = os.time(), tonumber(issued), tonumber(deadline)
        -- 系统时间回拨或损坏的截止时间不能让账号永久停刷。
        if start <= now and now < finish and finish - start <= max_wait_s then
            gate, notice = "limited", limited
            later((finish - now) * 1000)
            return false
        end
        pcall(island.secrets.set, slot, profile)
    end
    return true
end

local function restore()
    stop()
    slot = account_slot(cfg)
    if load_profile() then refresh() end
    show_page()
end

-- 配置中只保存凭据槽引用。
local function login(ctx)
    if clearing or authorizing or gate == "limited" then return end
    if not profile and not load_profile() then return show_page() end
    if not profile then
        local id, folder = ctx.new_id(), "v2:" .. ctx.new_id()
        if not pcall(ctx.config.commit, { settings = { account = { slot = id } }, secrets = { [id] = folder } }) then
            notice = "无法保存专属网页设置"
            return show_page()
        end
        slot, profile = id, folder
    end
    disconnect()
    gate = gate == "verify" and "verify" or "login"
    if ns.open(profile, gate) then
        authorizing = true
        notice = "请在专属网页完成登录或验证。登录后自动关闭窗口并同步，提前关窗可取消。"
        later(60000)
    else return suspend(gate, "无法打开专属网页，请检查 WebView2 运行时") end
    show_page()
end

local function logout(ctx)
    if not profile or clearing == true then return end
    pause()
    reset()
    authorizing = false
    -- 清理期间重载也只能重试退出，不能自动恢复会话。
    local marked = pcall(island.secrets.set, slot, "clear:" .. profile)
    if not marked then
        marked = pcall(ctx.config.commit, { settings = { account = { slot = slot, clear = true } } })
    end
    clearing, notice = true, "正在清除专用会话和网页资料…"
    show_page()
    request("logout", function(ok, err)
        ns.close()
        -- 无效标识没有可访问的会话目录，只移除用户明确要求清除的凭据槽。
        if (not ok and err ~= "invalid") or not pcall(island.secrets.delete, slot .. ":sign") then
            clearing = "retry"
            notice = marked and "清除未完成，请重试退出并清除" or "清除失败，关闭或重载可能恢复原会话，请先重试"
            return show_page()
        end
        profile, clearing, gate, failures = nil, false, nil, 0
        local saved = ctx.session:is_open() and pcall(ctx.config.commit,
            { settings = { account = {} }, secrets = { [slot] = false } })
        if not saved then saved = pcall(island.secrets.delete, slot) end
        if saved then slot, notice = nil, nil else notice = "专用会话已清除，本机配置无法更新" end
        show_page()
    end)
end

local function account_section(ctx)
    page = ctx.session
    local label = gate == "verify" and "验证并同步" or (profile and "重新登录并同步" or "登录并同步")
    local login_action = not clearing and prefs.action { label = label, style = "primary", disabled = authorizing or gate == "limited",
        on_click = function() login(ctx) end }
    local clear = profile and prefs.action { label = "退出并清除", style = "destructive", loading = clearing == true,
        on_click = function() logout(ctx) end } or nil
    local s = state
    local info = notice or (s and ("已登录 · 等级 Lv." .. (s.level or "—") .. " · 鸡腿 " .. (s.coin or "—") .. " 个")
        or "在独立的 Edge WebView2 窗口登录 NodeSeek，成功后自动同步消息和新帖。")
    return prefs.section { title = s and s.name or "NodeSeek", description = info,
        actions = clearing and { clear } or { login_action, clear }, children = {
            prefs.row { title = "专用会话由当前 Windows 用户加密保存",
                description = "帖子和私信在默认浏览器打开，可能需要单独登录。" },
        } }
end

local function sign_section()
    local s = state
    local sign = s and not (s.day == today() and s.signed) and prefs.action {
        label = "立即签到", loading = s.checking, disabled = gate ~= nil or s.loading,
        on_click = function()
            if s ~= state or gate or s.checking or s.loading or (s.day == today() and s.signed) then return end
            pause()
            refresh(true, s)
        end,
    }
    return prefs.section { title = "每日签到", description = s and sign_status(s) or "登录后可签到",
        actions = sign and { sign } or nil,
        children = { prefs.settings_section { keys = { "auto_sign", "sign_mode" } } } }
end

local post_rules = f.entities {
    key = "post_rules", title = "监控规则", add_label = "添加规则",
    editor = f.form { title = "新帖监控规则", fields = {
        f.tags("keywords", "标题关键词", { required = true, validate = function(words)
            if #words > 32 then return "每条规则最多添加 32 个关键词" end
            for _, word in ipairs(words) do
                if type(word) ~= "string" or not word:find("%S") then return "关键词不能为空" end
            end
        end }),
        f.select("scope", "监控范围", { options = {
            { value = "all", label = "全部板块" }, { value = "selected", label = "指定板块" },
        } }),
        f.multiselect("categories", "板块（可多选）", { options = boards, required = true, visible_when = { scope = "selected" } }),
    } },
    item = function(rule)
        local names = {}
        for i, id in ipairs(rule.categories or {}) do names[i] = board_names[id] or id end
        return { title = table.concat(rule.keywords, "、"),
            subtitle = rule.scope == "all" and "全部板块" or table.concat(names, "、") }
    end,
}

island.preferences { mount = f.page { close = function() page = nil end, tabs = {
    { id = "account", title = "社区消息", children = {
        account_section, sign_section,
        prefs.section { title = "计入未读并提醒",
            description = "退出会清除专用会话、网页资料和本机未读。待阅仍可能包含私信片段，可逐条清除，停用或重载插件也会清除。",
            children = { prefs.settings_section { keys = { "at", "reply", "message", "system" } } } },
    } },
    { id = "posts", title = "监控新帖", children = {
        prefs.row { title = "所选板块的新帖标题含任一关键词时提醒，英文不区分大小写。",
            description = "仅监控公开 RSS 的 9 个板块。首次同步和修改规则后的首轮同步不提醒。删除全部规则可停止监控。" },
        post_rules,
    } },
} } }

island.on("settings", function(settings)
    local previous, previous_key = cfg, filter_key
    cfg = settings
    filters, filter_key = post_filters(cfg.post_rules)
    if slot ~= account_slot(cfg) then return restore() end
    if clearing or authorizing or not profile or (gate and gate ~= "limited") then return end
    if not gate then pause() end
    if state then
        local s = state
        s.focus, s.loading = nil, false
        for _, kind in ipairs(kinds) do
            if not enabled(kind) or (kind == "system" and previous.message and not cfg.message)
                or (kind == "posts" and previous_key ~= filter_key) then
                dismiss(kind)
                for i = #s.rows, 1, -1 do if s.rows[i].kind == kind then table.remove(s.rows, i) end end
                s.latest[kind] = nil
            end
        end
        publish()
    end
    refresh(cfg.auto_sign and not previous.auto_sign)
end)
island.on("island.nodeseek.closed", function()
    if authorizing then refresh() end
end)
island.on("presentation", function(id, mode)
    if id == "inbox" and mode ~= "expanded" and state and state.focus then state.focus = nil; publish() end
end)
island.on("unload", stop)
restore()
