--[[
==IslandPlugin==
@id          football
@name        足球比分
@description 西甲赛程和比分，关注球队或预约单场，提醒开球和改期，可隐藏比分防剧透
@version     0.1.7
@author      NodeLane
@api         1
@min_host    0.4.12
@icon        football.store/icon.png
@tags        资讯 生活 足球 西甲 赛程 比分 开球提醒 防剧透
==/IslandPlugin==

==Settings==
teams = { type = "tags", item_type = "string", unique = true, label = "关注球队", default = [] }

[auto]
type = "select"
label = "自动预约"
description = "可以在赛程中单独取消某一场。"
default = "off"
options = [{ value = "off", label = "关闭" }, { value = "teams", label = "关注球队" }, { value = "all", label = "整个联赛" }]

[lead]
type = "number"
label = "开球前提醒"
description = "输入 0–1440 分钟，0 表示开球时提醒。"
default = 15
min = 0
max = 1440
step = 1
unit = "分钟"

[evening]
type = "toggle"
label = "凌晨场改在前一天提醒"
description = "合并次日 00:00–05:59 开球的预约，凌晨不再提醒。"
default = false

[evening_time]
type = "text"
label = "前一天提醒时间"
default = "21:00"
pattern = "^([01][0-9]|2[0-3]):[0-5][0-9]$"

[alert_duration]
type = "slider"
label = "通知停留时间"
description = "适用于开球和赛程变更的横幅、强提醒。轻提示固定显示 1.5 秒。"
default = 8
min = 1
max = 30
step = 1
unit = "秒"

[hide]
type = "toggle"
label = "默认隐藏比分"
description = "每场比赛可单独隐藏或揭晓，完场后仍生效。"
default = false
==/Settings==

==Channels==
scores = { kind = "activity", label = "赛况", resident = "on_demand" }
kickoff = { kind = "alert", label = "开球提醒", level = "banner" }
change = { kind = "alert", label = "赛程变更", level = "banner" }
==/Channels==
]]
local http, source = require "island.http", require "espn"
local league, model, view, store = require "league", require "model", require "view", require "store"
local records = store.load()
local s = {
    league = league, games = {}, rows = {}, settings = island.settings,
    records = records or {}, unreadable = not records, saveFailed = not records,
}
local actions, requests = {}, {}
local act, timer, nextFull, retry, failures = nil, nil, 0, 0, 0
local lastTick = os.time()
s.now = lastTick

local function publish(notify)
    local alerts = model.update(s, os.time(), notify)
    if s.dirty and not s.unreadable then
        s.saveFailed = not store.save(s.records, s.now)
        s.dirty = s.saveFailed
    end
    act:set {}
    for _, a in ipairs(alerts) do
        island.alert {
            channel = a.channel, accent = view.accent, duration = s.settings.alert_duration,
            view = view.alert(league, a, s.now, actions),
            on_click = function() actions.pick(a.game) end,
        }
    end
end

local function cancel()
    for _, stop in pairs(requests) do stop() end
    requests = {}
end

local function sync(periods, full)
    if next(requests) then return end
    local batches, remaining, failed = {}, #periods, false
    local function done(period, reply)
        requests[period] = nil
        batches[period] = source.decode(league, reply, os.time())
        if not batches[period] then failed = true end
        remaining = remaining - 1
        if remaining > 0 then return end
        local now = os.time()
        if next(batches) then
            s.last = now
            model.merge(s, batches)
        end
        s.failed = failed
        if failed then
            failures = math.min(failures + 1, 5)
            local later = now + math.min(300, 15 * 2 ^ failures)
            -- 邻月失败不能阻塞本月实况与提醒；整批失败才暂停所有自动请求。
            if full then nextFull = later end
            retry = next(batches) and 0 or later
        else
            failures, retry = 0, 0
            if full then nextFull = now + 1800 end
        end
        publish(true)
    end
    for _, period in ipairs(periods) do
        local stop = http.request_async({
            url = source.url(league, period), accept_encoding = "", timeout_ms = 10000,
        }, function(reply) done(period, reply) end)
        requests[period] = stop
        if not stop then done(period, nil) end
    end
end

function actions.refresh()
    local now = os.time()
    -- 月初保留上月赛果。下月用本月之后的第一个月初定位，不能直接加 30 天。
    local d = tonumber(os.date("!%d", now))
    local months = { os.date("!%Y%m", now), os.date("!%Y%m", now + (33 - d) * 86400) }
    if d <= 7 then months[3] = os.date("!%Y%m", now - 7 * 86400) end
    sync(months, true)
end

local function tick()
    local now = os.time()
    -- 睡眠或系统校时后先重新核对赛程，避免拿休眠前的预约直接补报。
    local resumed = now < lastTick or now - lastTick > 75
    if resumed then
        cancel()
        retry, nextFull = 0, 0
    end
    lastTick = now
    local dates, days = {}, {}
    local redraw = os.date("%Y%m%d", s.now) ~= os.date("%Y%m%d", now)
    for _, m in ipairs(s.games) do
        local delta, age = m.at - now, now - m.synced
        local imminent = m.due and m.due <= now + 60 and (delta > 0 or (m.due == m.at and delta > -60))
        local playing = m.live or (m.phase == "pre" and delta <= 120 and delta > -10800)
        if (playing and age >= 25) or (imminent and age >= 60) then
            local date = os.date("!%Y%m%d", m.at)
            if not dates[date] then dates[date], days[#days + 1] = true, date end
        end
        if (imminent and m.due <= now) or (m.live and age >= 120 and math.floor(age / 60) ~= math.floor((s.now - m.synced) / 60))
            or (m.phase == "pre" and ((delta <= 900 and m.at - s.now > 900) or (delta <= 0 and not m.waiting))) then
            redraw = true
        end
        if m.ended and now >= m.ended + 600 then
            if s.pick == m.id then s.pick = nil end
            m.ended, redraw = nil, true
        end
    end
    if redraw then publish(not resumed) end
    if now >= retry then
        if now >= nextFull then actions.refresh()
        elseif #days > 0 then sync(days, false) end
    end
    -- 对齐半分钟边界，整分提醒不会继承网络请求耗时。
    timer = island.after((30 - now % 30) * 1000, tick)
end

function actions.pick(m)
    s.pick, s.group = m.id, nil
    if not m.mine then s.mine = false end
    publish()
end

function actions.filter(key)
    s.mine, s.group, s.pick = key == "mine", nil, nil
    publish()
end

function actions.group(group)
    s.group = group
    publish()
end

function actions.book(m, value)
    model.edit(s, m, "book", value)
    publish(true)
    if value and s.now - m.synced > 90 then actions.refresh() end
end

function actions.hide(m, value)
    model.edit(s, m, "hide", value)
    publish()
end

function actions.conceal(games)
    for _, m in ipairs(games) do model.edit(s, m, "hide", true) end
    publish()
end

act = island.activity {
    id = "main", channel = "scores", accent = view.accent, priority = 45,
    view = function() return view.activity(s, actions) end,
}

island.on("settings", function(settings)
    s.settings, s.group = settings, nil
    publish(true)
end)
island.on("presentation", function(id, mode)
    if id ~= "main" then return end
    if mode ~= "expanded" and (s.group or (s.pick and s.current and not s.current.live and not s.current.bookable)) then
        -- 查阅历史赛果后，下次打开仍定位到正在踢或即将开球的场次。
        s.group, s.pick = nil, nil
        publish()
    elseif mode == "expanded" and os.time() >= retry and os.time() - (s.last or 0) > 300 then
        actions.refresh()
    end
end)
island.on("unload", function()
    if timer then timer:cancel() end
    cancel()
end)

island.preferences {
    mount = function(ctx)
        local p = island.prefs
        return { view = function()
            local options, selected = {}, {}
            for id, team in pairs(league.teams) do
                local name = team[2] == team[1] and team[1] or team[2] .. "（" .. team[1] .. "）"
                options[#options + 1] = { value = id, label = name }
            end
            table.sort(options, function(a, b) return a.label < b.label end)
            for _, id in ipairs(ctx.settings.teams) do
                if league.teams[id] then selected[#selected + 1] = id end
            end
            return p.page { tabs = { { id = "football", title = "赛程与提醒", children = {
                p.multiselect { id = "teams", label = league.name .. " · 关注球队", options = options,
                    value = selected, on_change = function(value) ctx.config.set("teams", value) end },
                p.section { title = "提醒与比分", children = {
                    p.setting { key = "auto" },
                    p.setting { key = "lead" },
                    p.setting { key = "evening" },
                    p.time_picker { id = "evening_time", label = "前一天提醒时间",
                        value = ctx.settings.evening_time, disabled = not ctx.settings.evening,
                        on_change = function(value)
                            if value == "" then ctx.config.reset("evening_time")
                            else ctx.config.set("evening_time", value) end
                        end },
                    p.setting { key = "alert_duration" },
                    p.setting { key = "hide" },
                } },
                p.callout { title = "赛程和比分来自 ESPN", message = "时间按电脑时区显示，数据可能延迟。提醒需要电脑唤醒并运行 Island。" },
            } } } }
        end }
    end,
    preview = function(request)
        local now = os.time()
        local function sample(i, at)
            local pair = league.demo[i]
            return { id = "demo:" .. i, home = pair[1], away = pair[2], at = at, phase = "pre", synced = now }
        end
        local m = sample(1, now + s.settings.lead * 60)
        if request.kind == "activity" then
            -- 预览用一整页示例，固定展示直播场，不读取用户的预约记录。
            m.at, m.phase, m.score, m.minute, m.period = now - 4800, "live", "2 – 1", "67′", 2
            local booked = sample(2, now + 3600)
            local demo = { games = { m, booked, sample(3, now + 7200) }, pick = m.id, last = now,
                settings = s.settings, records = { [booked.id] = { book = true } }, league = league }
            model.update(demo, now)
            return { view = view.activity(demo, actions), accent = view.accent }
        end
        local a = { channel = request.channel, game = m, old = tostring(m.at - 3600), games = { m } }
        return { view = view.alert(league, a, now, actions), accent = view.accent }
    end,
}

tick()
