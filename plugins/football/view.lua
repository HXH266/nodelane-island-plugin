local ui = island.ui
local blue, green, amber, gray = "#85CAFF", "#53E7B4", "#FFCA6A", "#B7BDC6"
local week = { "周日", "周一", "周二", "周三", "周四", "周五", "周六" }
local status = { over = "完场", half = "中场", postponed = "延期", cancelled = "取消",
    tbd = "待定", delayed = "推迟", suspended = "中断" }
local M = { accent = blue }

local function date(at)
    return os.date("%m/%d ", at) .. week[os.date("*t", at).wday]
end

local function dateLabel(m)
    -- 待定时间只是该轮的占位值，不跨时区推算为本地次日。
    if m.phase == "tbd" then return "暂定 " .. os.date("!%m/%d", m.at) end
    return date(m.at)
end

local function day(at, now)
    local today, target = os.date("*t", now), os.date("%Y%m%d", at)
    if target == os.date("%Y%m%d", now) then return "今天" end
    today.day, today.hour, today.isdst = today.day + 1, 12, nil
    if target == os.date("%Y%m%d", os.time(today)) then return "明天" end
    return os.date("%m/%d", at)
end

local function text(value, color, style, key)
    return ui.text(value, { style = style or "label", color = color, key = key })
end

local function button(content, label, key, width, fn, accent)
    return ui.button(content, fn, { key = key, accessible_name = label,
        accent = accent, selected = accent ~= nil, frame = { w = width, h = 30, min_h = 30 } })
end

local function icon(name, color, key)
    return ui.symbol(name, { color = color, size = 15, key = key })
end

local function pair(league, m)
    return league.teams[m.home][1] .. " vs " .. league.teams[m.away][1]
end

-- 所有布局和读屏名称共用遮罩后的读数，不把真实比分藏在透明图层里。
local function reading(m, now)
    if m.phase == "pre" then
        local notice
        -- 直接显示调度用的时刻，跨日时补上通知日期，已发或已过期的时间不再展示。
        if m.due and m.due > now then
            local format = date(m.due) == date(m.at) and "%H:%M" or "%m/%d %H:%M"
            notice = os.date(format, m.due) .. " 通知"
        end
        return os.date("%H:%M", m.at), m.waiting and "等待开球" or day(m.at, now), blue, notice
    end
    local progress = status[m.phase] or m.minute or "进行中"
    local color = m.live and green or gray
    if m.stale then
        progress, color = math.floor((now - m.synced) / 60) .. " 分钟前", amber
    end
    if m.bookable or m.phase == "cancelled" then return progress, progress, amber end
    return m.hidden and "已隐藏" or m.score or "—", progress, color
end

local function shirt(team)
    return ui.canvas(60, 56, function(g)
        g:fill({ {1,22}, {9,8}, {23,2}, {30,9}, {37,2}, {51,8}, {59,22}, {48,28},
            {45,22}, {45,52}, {15,52}, {15,22}, {12,28} }, { color = team[3] })
        if team[5] then
            for x = 19, 39, 10 do g:rect(x, 7, 5, 45, { color = team[4] }) end
        end
        local trim = { color = team[4], width = 2 }
        g:path({ {22,3}, {30,9}, {38,3} }, trim)
        g:line(2,21,12,26,trim)
        g:line(58,21,48,26,trim)
        g:fill({ {15,16}, {20,52}, {15,52} }, { color = "#09132630" })
        g:fill({ {45,16}, {40,52}, {45,52} }, { color = "#09132630" })
    end, { frame = { w = 42, h = 40 } })
end

local function compact(m, home, away, value, progress, color)
    -- 横排、竖排和精简态的可见图元都要在展开卡上有同 Key 的落点，宿主才会迁移并收起锚点。
    local key = m.id .. ":"
    local concealed = m.hidden and not m.bookable and m.phase ~= "cancelled"
    local symbol = concealed and "Lock" or m.stale and "Warning" or m.live and "⚽"
        or m.phase == "over" and "Check" or "Clock"
    -- Windows 系统图标字体没有足球字形，走文本的字体回退。
    local mark = symbol == "⚽" and text(symbol, color, "caption", key .. "mark") or icon(symbol, color, key .. "mark")
    local vs = concealed or m.bookable or m.phase == "cancelled"
    local center = vs and "vs" or value
    local centerKey = key .. (vs and "separator" or "value")
    local right
    if m.phase == "pre" and not m.waiting then
        right = ui.hstack { spacing = 4, text(progress, color, nil, key .. "detail"),
            text(value, color, nil, key .. "value") }
    elseif vs and not m.waiting then
        right = text(concealed and "比分已隐藏" or value, color, nil, key .. "value")
    else
        right = text(progress, color, nil, key .. "detail")
    end
    local function team(name, side, style)
        return ui.text(name, { key = key .. side, style = style or "label", scroll = { mode = "bounce", speed = 16 } })
    end
    return {
        leading = ui.hstack { spacing = 4, mark, team(home[1], "home"),
            ui.text(center, { key = centerKey, shrink = false }), team(away[1], "away") },
        trailing = right,
        vertical = ui.vstack { spacing = 3, mark, team(home[1], "home", "caption"),
            text(center:gsub(" ", ""), color, "caption", centerKey), team(away[1], "away", "caption") },
    }, mark
end

local function row(s, m, actions)
    local home, away = s.league.teams[m.home], s.league.teams[m.away]
    local value, progress, color, notice = reading(m, s.now)
    local when = dateLabel(m)
    local function column(label, tint, style)
        return ui.zstack { frame = { w = "fill" }, text(label, tint, style) }
    end
    local content = ui.hstack { spacing = 3, padding = { 6, 0 },
        column(when, gray, "caption"), column(home[1]), column(value, color, "metric"), column(away[1]) }
    local name = home[2] .. "对" .. away[2]
    local action
    if m.bookable then
        local label = m.booked and "取消预约" or "提醒"
        local tint = m.booked and blue or nil
        action = button(ui.hstack { spacing = 4, icon("Bell", tint), text(m.booked and "已约" or "提醒", tint) },
            label .. name, label .. m.id, 72, function() actions.book(m, not m.booked) end, tint)
    elseif m.hidden and m.phase ~= "cancelled" then
        action = button(text("揭晓"), "揭晓" .. name, "reveal:" .. m.id, 72, function() actions.hide(m, false) end)
    else
        action = ui.zstack { frame = { w = 72 }, text(progress, color, "caption") }
    end
    if notice then progress = progress .. " " .. notice end
    return ui.hstack { spacing = 6,
        button(content, when .. " " .. name .. " " .. value .. " " .. progress, "match:" .. m.id,
            "fill", function() actions.pick(m) end, m == s.current and color or nil), action }
end

local function schedule(s, actions)
    local m = s.current
    local tabs = ui.segmented(s.mine and "mine" or "league", actions.filter, {
        key = "filter", frame = { w = "fill", h = 30, min_h = 30 },
        { key = "league", label = s.league.name }, { key = "mine", label = "我的" },
    })
    if not m then
        return tabs, ui.zstack { frame = { w = "fill" },
            button(text("选择关注球队", blue), "选择关注球队", "choose", 154, island.open_settings) }
    end

    -- 宿主每个分页器最多八页，三场一页。切组或筛选时换 Key 才能重新定位。
    local count = math.ceil(#s.rows / 24)
    local group = math.min(count, s.group or math.ceil(s.index / 24))
    local start = (group - 1) * 24
    local key = (s.mine and "mine:" or "all:") .. group
    -- 两个箭头同时出现时，筛选与防剧透仍各有 98 DIP，留足分段文字内边距。
    local bar = { spacing = 8, tabs }
    if group > 1 then
        bar[#bar + 1] = button(icon("ChevronLeft"), "更早比赛", key .. ":prev", 30,
            function() actions.group(group - 1) end)
    end
    if group < count then
        bar[#bar + 1] = button(icon("ChevronRight"), "更晚比赛", key .. ":next", 30,
            function() actions.group(group + 1) end)
    end
    if m.phase ~= "cancelled" then
        local label = m.hidden and "揭晓本场" or "隐藏本场比分"
        bar[#bar + 1] = button(ui.hstack { spacing = 5, icon(m.hidden and "Unlock" or "Lock"),
            text(m.hidden and label or "隐藏比分") }, label, label .. m.id, "fill",
            function() actions.hide(m, not m.hidden) end)
    end
    -- XL 正文剩 220 - 94 - 16 = 110 DIP。短页也占满正文，让首场始终靠上。
    local pages = { key = key }
    for i = start + 1, math.min(start + 24, #s.rows), 3 do
        local rows = { key = key .. ":" .. i, frame = { h = 110 }, spacing = 10 }
        for j = i, math.min(i + 2, #s.rows) do rows[#rows + 1] = row(s, s.rows[j], actions) end
        pages[#pages + 1] = ui.vstack(rows)
    end
    pages.initial_page = math.max(1, math.min(#pages, math.ceil((s.index - start) / 3)))
    return ui.hstack(bar), ui.pager(pages)
end

function M.activity(s, actions)
    local m = s.current
    local bar, matches = schedule(s, actions)
    local stamp = s.failed and "重试" or s.last and os.date("%H:%M", s.last) or "同步中"
    local refresh = button(s.saveFailed and text("记录异常", amber) or ui.hstack {
        spacing = 4, icon("Refresh", gray), text(stamp, s.failed and amber or gray, "caption") },
        "刷新赛程", "refresh", 64, actions.refresh)
    local settings = button(ui.hstack { spacing = 4, icon("Settings"), text("设置") },
        "关注球队与提醒设置", "settings", 64, island.open_settings)
    -- 矮屏上栏间距会缩到 4 DIP，顶行再留 4 DIP，避开翻页时外扩的 8 DIP 渐隐区。
    local function fixed(info, controls)
        return ui.vstack { spacing = 10, padding = { bottom = 4 },
            info and ui.zstack { frame = { h = 50, min_h = 32 }, info } or ui.spacer(), controls }
    end
    local function expanded(info, home, away)
        return { size = "xl", header_height = 94,
            leading = fixed(home and shirt(home), refresh), center = fixed(info, bar),
            trailing = fixed(away and shirt(away), settings), bottom = matches,
            background = home and ui.canvas(480, 260, function(g)
                g:rect(0, 0, 480, 260, { color = "#06090E" })
                for i, team in ipairs({ home, away }) do
                    g:rect(0, 0, 480, 260, { color = g:radial_gradient(i == 1 and 50 or 430, 14, 190,
                        { {0, team[3] .. "2B"}, {1, team[3] .. "00"} }) })
                end
            end) }
    end
    if not m then
        local msg = s.failed and "赛程获取失败" or not s.last and "正在同步赛程"
            or s.mine and "暂无关注或预约比赛" or "等待赛程公布"
        local mark = icon(s.failed and "Warning" or "Calendar", blue, "empty:mark")
        return { compact = { leading = mark, trailing = text(s.league.name .. " · " .. msg, nil, nil, "empty:msg") },
            minimal = mark, expanded = expanded(ui.hstack { spacing = 8, mark, text(msg, nil, "title", "empty:msg") }) }
    end
    local home, away = s.league.teams[m.home], s.league.teams[m.away]
    local value, progress, color, notice = reading(m, s.now)
    local strip, mark = compact(m, home, away, value, progress, color)
    local key, tint = m.id .. ":", m.live and color or gray
    local detail = date(m.at) .. " · " .. progress
    if m.phase == "tbd" then detail = dateLabel(m) .. " · 开球时间待定"
    elseif m.phase == "pre" and not m.waiting then detail = date(m.at)
    elseif m.phase == "live" and not m.stale then
        detail = (m.period == 1 and "上半场 " or m.period == 2 and "下半场 " or "") .. progress
    end
    -- 开球时间、比分用等宽大号数字；“已隐藏”等状态沿用队名字号。
    local style = value:match("^%d") and "kpi" or "title"
    local info = ui.vstack { spacing = 6,
        ui.hstack { spacing = 6, frame = { h = 28, min_h = 18 },
            ui.zstack { frame = { w = "fill" }, text(home[2], nil, "title", key .. "home") },
            ui.text(value, { key = key .. "value", style = style, color = color, shrink = false }),
            ui.zstack { frame = { w = "fill" }, text(away[2], nil, "title", key .. "away") } },
        ui.hstack { spacing = 5, frame = { h = 16, min_h = 14 }, mark, text(s.league.name, tint, "caption"),
            text("·", tint, "caption", key .. "separator"), text(detail, tint, "caption", key .. "detail"),
            notice and ui.text(notice, { key = key .. "notice", style = "caption", color = blue, shrink = false }) } }
    return { active = s.active, compact = strip, minimal = mark, expanded = expanded(info, home, away) }
end

function M.alert(league, a, now, actions)
    local m, change = a.game, a.channel == "change"
    local color, name = change and amber or blue, pair(league, m)
    local title, line = "即将开球", date(m.at) .. os.date(" %H:%M", m.at)
    local action
    if change then
        local old = tonumber(a.old)
        if m.phase ~= "pre" then
            title, line = "赛程变更", m.phase == "cancelled" and "比赛已取消" or "开球" .. status[m.phase]
        elseif old then
            title = "开球改期"
            line = date(old) == date(m.at) and date(m.at) .. os.date(" %H:%M", old) .. " → " .. os.date("%H:%M", m.at)
                or os.date("%m/%d %H:%M", old) .. " → " .. os.date("%m/%d %H:%M", m.at)
        else title = "时间确认" end
        if m.phase ~= "cancelled" then
            action = button(text("取消预约"), "取消预约", "cancel", 78, function() actions.book(m, false) end)
        end
    else
        local mins = math.ceil((m.at - now) / 60)
        local last = a.games[#a.games].at
        if #a.games > 1 then
            name = name .. "等 " .. #a.games .. " 场"
            if last ~= m.at then
                line = line .. os.date(date(last) == date(m.at) and "–%H:%M" or "–%m/%d %H:%M", last)
            end
        end
        -- 提前超过一小时也可能仍是当天的比赛。
        if mins > 60 then
            title = day(m.at, now) == "明天" and os.date("*t", last).hour < 6 and "明晨比赛" or "赛前提醒"
        elseif mins > 0 then line = line .. " · 还剩 " .. mins .. " 分钟"
        else title = "开球时间到" end
        if not m.hidden or #a.games > 1 then
            local label = #a.games > 1 and "全部隐藏" or "隐藏比分"
            action = button(text(label), label, "hide", 78, function() actions.conceal(a.games) end)
        end
    end
    local symbol = change and "Calendar" or "Bell"
    return { compact = { leading = text(name), trailing = text(line, color, "caption") },
        expanded = { size = "s", leading = ui.symbol(symbol, { size = 26, color = color }),
            center = ui.vstack { align = "start", spacing = 5,
                ui.text(name .. " · " .. title, { style = "title", scroll = { speed = 38 } }),
                text(line, color, "caption") }, trailing = action } }
end

return M
