--[[
==IslandPlugin==
@id          bilibili
@name        哔哩哔哩
@description 扫码登录 B 站，查看等级、经验和未读消息详情，支持每日签到
@version     0.1.16
@author      NodeLane
@api         1
@min_host    0.4.4
@icon        bilibili.store/icon.png
@tags        消息 哔哩哔哩 B站 签到
==/IslandPlugin==

==Settings==
account = { type = "custom", label = "本机账号", default = {} }
at = { type = "toggle", label = "@我的", default = true }
whisper = { type = "toggle", label = "私信", default = true }
reply = { type = "toggle", label = "回复我的", default = true }
like = { type = "toggle", label = "收到的赞", default = true, description = "关闭后停止同步点赞，也不再显示点赞未读数。" }
quiet_likes = { type = "toggle", label = "点赞静默", default = false, description = "保留点赞未读数，不弹提醒、不亮红点，也不触发按需显示。需开启「收到的赞」。" }
sys_msg = { type = "toggle", label = "系统通知", default = true }
auto_sign = { type = "toggle", label = "每日自动签到", default = false, description = "按北京时间完成主站每日登录，向 B 站确认任务结果。" }
==/Settings==

==Channels==
inbox = { kind = "activity", label = "头像与未读消息", resident = "always" }
at = { kind = "alert", label = "@我的", level = "banner" }
whisper = { kind = "alert", label = "新私信", level = "banner", description = "显示发件人和私信内容，点提醒进入会话。" }
reply = { kind = "alert", label = "回复我的", level = "banner" }
like = { kind = "alert", label = "收到的赞", level = "peek" }
sys_msg = { kind = "alert", label = "系统通知", level = "banner" }
new = { kind = "alert", label = "多类消息汇总", level = "banner", description = "同一次同步有多类新增时，合并显示最近两条详情。" }
==/Channels==
]]
local http, bili = require "island.http", require "island.bilibili"
local ui, p, prefs = island.ui, require "island.presentation", island.prefs
local pink, red, muted = "#FF80A5", "#DC2434", p.color.secondary
local categories = {
    { "at", "@我的", "@", pink },
    { "whisper", "私信", "Mail", "#64B5FF" },
    { "reply", "回复", "\u{E8BD}", "#53DDB2" },
    { "like", "点赞", "HeartFill", "#FF7481" },
    { "sys_msg", "系统", "Bell", "#FFBE55" },
}
local cfg, jobs, s = island.settings, {}, { counts = {} }
local slot, token, act, alert, tick, page, notice, scan
local refresh, sign, publish, sync, load_portraits

local function avatar(bytes, size)
    return ui.image({ bytes = bytes }, { size = size, corner = size / 2, fit = "cover" })
end

local function portrait(bytes)
    -- 列表缩略图兼作解码校验，提醒和叠放头像按需复用图源。
    return { bytes = bytes, thumb = avatar(bytes, 30) }
end

local noface = bili.noface()
local empty = portrait(noface)
local small, large = avatar(noface, 22), avatar(noface, 56)
local vip_icon = "bilibili.store/big-vip.png"
local vip_thumb = ui.image(vip_icon, { size = 13, corner = 0 })
local vip_large = ui.image(vip_icon, { size = 22, corner = 0 })

local function corner_badge(photo, icon)
    return ui.zstack { align = "end", photo, ui.vstack { ui.spacer(), icon } }
end

local function image_url(face)
    -- 只加载 B 站图片域；协议相对地址和旧 HTTP 地址均强制使用 HTTPS。
    if not face then return end
    local url = face:gsub("^https?:", "")
    local path = url:match("^//(i%d+%.hdslb%.com/bfs/[%w/_.%-]+)$")
        or url:match("^//(message%.biliimg%.com/bfs/im/[%w_.%-]+)$")
    if path and not path:find("..", 1, true) and not path:find("/member/noface.jpg", 1, true) then
        return "https://" .. path .. "@128w_128h_1c.jpg"
    end
end

local function senders(row)
    return row.likers or { row }
end

local function sender(state, key, row, size)
    if key == "sys_msg" then return end
    local people, images = senders(row), {}
    for i, user in ipairs(people) do
        local photo = state.faces and state.faces[user.face] or empty
        if #people == 1 then
            local image = size == 30 and photo.thumb or avatar(photo.bytes, size)
            if row.vip ~= 1 or size == 20 then return image end
            return corner_badge(image, size == 30 and vip_thumb or vip_large)
        end
        images[i] = { src = { bytes = photo.bytes } }
    end
    return ui.avatar_group(images, { key = "likers:" .. row.id, size = size, limit = 3, shrink = false })
end

local function badge(n, quiet)
    local w = n < 10 and 19 or n < 100 and 25 or 33
    return ui.zstack { frame = { w = w, h = 19 },
        ui.progress(1, { color = quiet and "#48484A" or red, frame = { w = w, h = 19 } }),
        ui.text(n > 99 and "99+" or tostring(n), { style = "caption", color = "#FFFFFF", transition = "numeric" }),
    }
end

local function dismiss()
    if alert then alert:dismiss(); alert = nil end
    s.fresh = nil
end

-- 沿用 v1 的头像列。白名单路径不含逗号，空位保留点赞者顺序。
local function saved_face(row)
    if not row.likers then return row.face or "" end
    local faces = {}
    for i, user in ipairs(row.likers) do faces[i] = image_url(user.face) and user.face or "" end
    return table.concat(faces, ",")
end

-- 本机记录和启动前未取得详情的余量分开存。只序列化清洗过的字段，绝不执行存档内容。
local function save_history()
    if not s.uid or s.damaged then return end
    local lines = { "v1" }
    for _, item in ipairs(categories) do
        local box = s.boxes[item[1]]
        lines[#lines + 1] = table.concat({ item[1], box.extra, box.saved or 0 }, "\t")
        for _, r in ipairs(box) do
            lines[#lines + 1] = table.concat({ r.id, r.unread and 1 or 0, r.time, r.mid or "",
                r.author, r.text, r.quote, r.target or "", saved_face(r), r.vip or 0 }, "\t")
        end
    end
    s.unsaved = not bili.archive(s.uid, table.concat(lines, "\n"))
end

local function load_history(uid)
    s.uid, s.boxes, s.faces = uid, {}, {}
    for _, item in ipairs(categories) do s.boxes[item[1]] = { extra = 0, since = s.started } end
    local data = bili.archive(uid)
    if data == "" then return end
    -- 旧文件不可读时只在内存接收，防止下一轮覆盖原件。
    if not data or data:sub(1, 3) ~= "v1\n" then s.damaged = true; return end
    local box
    for line in data:sub(4):gmatch("[^\n]+") do
        local key, extra, saved = line:match("^([%a_]+)\t(%d+)\t(%d+)$")
        if key and s.boxes[key] then
            box = s.boxes[key]
            box.extra, box.saved = tonumber(extra), tonumber(saved)
        else
            local id, flag, time, mid, author, text, quote, target, face, vip = line:match(
                "^([%d:]+)\t([01])\t([^\t]*)\t(%d*)\t([^\t]+)\t([^\t]+)\t([^\t]*)\t([^\t]*)\t([^\t]*)\t([01])$")
            if not box or not id or #box >= 100 then s.damaged = true; return end
            local row = { id = id, unread = flag == "1", time = time,
                mid = mid ~= "" and mid or nil, author = author, text = text, quote = quote,
                target = target ~= "" and target or nil, vip = tonumber(vip) }
            if box == s.boxes.like and face ~= "" then
                row.likers = {}
                for url in (face .. ","):gmatch("([^,]*),") do
                    if #row.likers == 3 then s.damaged = true; return end
                    row.likers[#row.likers + 1] = { face = url ~= "" and url or nil }
                end
            elseif face ~= "" then row.face = face end
            box[#box + 1] = row
        end
    end
end

local function recount()
    for _, item in ipairs(categories) do
        local key = item[1]
        local box = s.boxes[key]
        local n = box.extra
        for _, r in ipairs(box) do if r.unread then n = n + 1 end end
        s.counts[key] = cfg[key] and math.max(n, not box.cleared and s.base and s.base[key] or 0) or nil
    end
end

local function read(key, row)
    if row then row.unread = false
    else
        -- 首页只清计入总数的分类，保留已关闭分类的历史未读。整批只存档一次。
        for id, n in pairs(s.counts) do
            if n > 0 and (not key or key == id) then
                local box = s.boxes[id]
                box.cleared, box.extra = true, 0
                for _, r in ipairs(box) do r.unread = false end
            end
        end
    end
    dismiss()
    recount()
    save_history()
end

local function open(key, row)
    s.open_failed = not bili.open(key, row and row.target)
    if not s.open_failed and row and row.unread then read(key, row) end
    publish()
end

local function show(focus, entry)
    if focus and not s.boxes then return end
    -- 只在进入分类时读掉第一条未读；翻页和从详情返回都不再顺读下一条。
    if entry and entry.row.unread then
        read(entry.item[1], entry.row)
    elseif focus and focus ~= s.focus then
        for _, row in ipairs(s.boxes[focus[1]]) do
            if row.unread then read(focus[1], row); break end
        end
    end
    s.focus, s.current, s.open_failed, s.offset = focus, entry, false, 0
    publish()
end

local function glyph(item, size)
    if item[1] == "at" then
        return ui.text("@", { style = "title", color = pink })
    end
    return ui.symbol(item[3], { size = size, color = item[4] })
end

-- 系统通知使用北京时间字符串，其余接口使用秒或毫秒。跨分类排序必须先统一时间。
local function timestamp(row)
    local n = tonumber(row.time)
    if n then return n > 1e12 and n / 1000 or n end
    local y, m, d, h, min, sec = row.time:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)[ T](%d%d):(%d%d):(%d%d)")
    if y and tonumber(y) >= 1971 and tonumber(y) < 2100 then
        local t = os.time { year = y, month = m, day = d, hour = h, min = min, sec = sec }
        if t then
            local utc = os.date("!*t", t)
            utc.isdst = nil
            return t + (t - os.time(utc)) - 8 * 3600
        end
    end
    return 0
end

local function greater(a, b)
    return #a > #b or (#a == #b and a > b)
end

local function newer(a, b)
    local x, y = timestamp(a), timestamp(b)
    if x ~= y then return x > y end
    return greater(a.id, b.id)
end

local function stamp(row)
    local t = timestamp(row)
    if t > 0 and t < 4102444800 then return os.date("%m-%d %H:%M", math.floor(t)) end
    return "哔哩哔哩"
end

local function back(focus)
    -- 宿主默认把按钮居中放在头像栏，空白留在右侧可与下方列表左对齐。
    return ui.hstack {
        ui.button(ui.symbol("ChevronLeft"), function() show(focus) end, { key = "back", accessible_name = "返回消息" }),
        ui.spacer(),
    }
end

-- 直接点内容跳转，透明底保留整行命中区和键盘操作。
local function link(content, id, item, row)
    return ui.button(ui.vstack { align = "start", frame = { w = "fill" }, content },
        function() open(item[1], row) end, { key = id, frame = { w = "fill" }, accent = "#FFFFFF00",
            accessible_name = "在哔哩哔哩查看" .. item[2] .. (row and "，" .. row.author or "") })
end

local function detail(state)
    local item, row = state.current.item, state.current.row
    local key, label = unpack(item)
    local id = key .. ":" .. row.id
    local body = row.text
    if row.quote ~= "" then body = body .. "\n原文：" .. row.quote end
    local photo = sender(state, key, row, 30)
    local header = ui.vstack { align = "start", spacing = 2,
        ui.text(row.author, { key = "title", style = "title" }),
        ui.text(state.open_failed and "无法打开浏览器" or label .. " · " .. stamp(row), { style = "subtitle", color = muted }),
    }
    if photo then header = ui.hstack { spacing = 8, photo, header } end
    -- 滚动正文必须独占底栏。两行内的短消息可点正文，有引用时为换行预留一行。
    local short = #body:gsub("[\128-\191]", "") <= (row.quote == "" and 40 or 20)
    local bottom = short and link(ui.text(body, { style = "subtitle", color = "#FFFFFF", lines = 2 }),
        "body:" .. id, item, row) or ui.scroll_text(body, { key = "body:" .. id, style = "subtitle", color = "#FFFFFF" })
    -- 按每行约 44 个半角字符估算两行、五行的档位，实际折行和滚动交给宿主。
    local width = #body:gsub("[\194-\244][\128-\191]+", "  ")
    return { size = width <= 88 and "m" or width <= 220 and "l" or "xl", leading = back(state.focus),
        center = link(header, "web:" .. id, item, row), bottom = bottom }
end

local function recent_first(a, b) return newer(a.row, b.row) end

local function message_list(state, entries, first, in_alert)
    local page = entries.offset and tostring(entries.offset + first) or "recent:" .. first
    local rows = { key = page, spacing = 8, frame = { w = "fill" } }
    for i = first, math.min(first + 1, #entries) do
        local entry = entries[i]
        local item, row = entry.item, entry.row
        local title = (not in_alert and row.unread and "•  " or "") .. row.author
        local content = ui.hstack { spacing = 8, padding = { x = 8 }, frame = { w = "fill" },
            sender(state, item[1], row, 30) or glyph(item, 18),
            ui.vstack { align = "start", spacing = 1, frame = { w = "fill" },
                ui.text(title, { style = "label" }), ui.text(row.text, { style = "caption", color = muted }) },
            ui.text(item[2], { style = "caption", color = item[4], shrink = false }),
        }
        rows[#rows + 1] = ui.button(content, function()
            if in_alert then open(item[1], row) else show(state.focus, entry) end
        end, { key = "row:" .. item[1] .. ":" .. row.id, frame = { w = "fill", h = 44 },
            accessible_name = item[2] .. "，" .. title })
    end
    return ui.vstack(rows)
end

local function messages(state)
    if state.focus then
        local box = state.boxes[state.focus[1]]
        local rows = { offset = state.offset }
        for i = state.offset + 1, math.min(state.offset + 16, #box) do
            rows[#rows + 1] = { item = state.focus, row = box[i] }
        end
        return rows
    end
    local recent = {}
    for _, item in ipairs(categories) do
        local box = state.boxes and state.counts[item[1]] and state.boxes[item[1]]
        if box then
            for i = 1, math.min(6, #box) do
                recent[#recent + 1] = { item = item, row = box[i] }
            end
        end
    end
    table.sort(recent, recent_first)
    for i = #recent, 7, -1 do recent[i] = nil end
    return recent
end

-- 宿主最多预排八页。接近边缘时换入四页，用绝对行号作页根 Key，保持当前页和滚动方向。
local function scroll_category(_, key)
    local first = tonumber(key)
    if first >= s.offset + 13 and s.offset + 16 < #s.boxes[s.focus[1]] then
        s.offset = s.offset + 8
    elseif first <= s.offset + 3 and s.offset > 0 then
        s.offset = s.offset - 8
    else return end
    publish()
end

local function message_pages(state, home)
    local pages = home and { key = "inbox", open_from = { counter = "recent:1" }, home }
        or { key = "list:" .. state.focus[1], on_change = scroll_category }
    for i = 1, #state.rows, 2 do pages[#pages + 1] = message_list(state, state.rows, i, false) end
    return #pages > 1 and ui.pager(pages) or pages[1]
end

-- 头像与账号信息各自铺满点击区，右侧操作独立响应。
local function home_link(key, content)
    return ui.button(content, function() open("home") end, { key = key, frame = { w = "fill", h = 56 },
        accent = "#FFFFFF00", accessible_name = "打开哔哩哔哩官网" })
end

local function overview(state, total)
    local item = state.focus
    local key = item and item[1]
    local unread = item and (state.counts[key] or 0) or total
    local summary = (state.open_failed and "无法打开浏览器") or state.error
        or ((state.damaged or state.unsaved) and "消息记录暂时无法保存")
        or (item and state.syncing and not state.boxes[key].seen and "正在获取消息…")
        or (state.syncing and "正在同步…") or state.sync_issue
        or (state.muted and "消息提醒已关闭")
        or (state.uncertain and ("启动读数不全 · " .. unread .. " 条未读"))
        or (unread > 0 and unread .. " 条未读消息" or "暂无未读消息")
    local reload = ui.button(ui.symbol("Refresh", { size = item and 16 or 14 }), refresh,
        { key = "refresh", accessible_name = "刷新消息", loading = state.syncing,
            frame = not item and { w = 30, h = 26 } or nil })
    if item then
        local bottom = message_pages(state)
        local title = p.titles(item[2], summary)
        -- 只有未读数、没有正文时，点标题直达站内分类。
        if not bottom and state.boxes[key].extra > 0 then title = link(title, "web:" .. key, item) end
        return { size = bottom and "l" or "s", leading = back(), center = title,
            trailing = ui.hstack { spacing = 8, reload,
                ui.button(ui.symbol("Check", { size = 16 }), function() read(key); publish() end,
                    { key = "read:" .. key, disabled = unread == 0, accessible_name = item[2] .. "全部已读" }) },
            bottom = bottom }
    end
    local row = { key = "categories", spacing = 4 }
    for i, item in ipairs(categories) do
        local key, title, _, color = unpack(item)
        local n = state.counts[key] or 0
        row[i] = ui.vstack { spacing = 5, frame = { w = "fill" },
            ui.zstack { align = "end", frame = { w = 52, h = 46 },
                ui.button(glyph(item, 20), function() show(item) end, { key = key, accent = color,
                    frame = { w = 48, h = 44 },
                    accessible_name = title .. (n > 0 and ("，" .. n .. " 条未读") or "") }),
                n > 0 and ui.vstack { badge(n, key == "like" and cfg.quiet_likes), ui.spacer() } or nil,
            },
            ui.text(title, { style = "subtitle", color = n > 0 and "#FFFFFF" or muted }),
        }
    end
    local sign_frame = { w = 48, h = 26 }
    local mark = state.signed and ui.zstack { frame = sign_frame, ui.text("已签到", { style = "subtitle", color = "#53DDB2" }) }
        or ui.button(ui.text("签到", { style = "subtitle", color = pink }), sign, { key = "sign", frame = sign_frame,
            accessible_name = "今日签到", loading = state.signing, accent = pink })
    local read_all = ui.button(ui.hstack { spacing = 4,
        ui.symbol("Check", { size = 13 }), ui.text("全部已读", { style = "subtitle", color = "#FFFFFF" }),
    }, function() read(); publish() end, { key = "read:all", frame = { w = 84, h = 26 },
        disabled = unread == 0, accessible_name = "将全部消息标为已读" })
    local exp = state.exp and ("经验 " .. state.exp .. (state.next_exp and " / " .. state.next_exp or ""))
    local progress = (state.level or exp) and ui.hstack { spacing = 8,
        state.level and ui.text("Lv." .. state.level, { style = "label", color = "#FFBE55", shrink = false }),
        exp and ui.text(exp, { style = "label", color = muted }),
    }
    local face = state.large or large
    return { size = "l",
        leading = home_link("avatar", state.vip == 1 and corner_badge(face, vip_large) or face),
        center = home_link("account", ui.vstack { align = "start", spacing = progress and 1 or 3, frame = { w = "fill" },
            ui.text(state.name or "哔哩哔哩", { key = "name", style = "title" }),
            progress,
            ui.text(summary, { key = "summary", style = "subtitle", color = muted }),
        }),
        trailing = ui.vstack { spacing = 4, ui.hstack { spacing = 6, reload, mark }, read_all },
        bottom = message_pages(state, ui.hstack(row)),
    }
end

local function inbox(state)
    local total = 0
    for _, n in pairs(state.counts) do total = total + n end
    -- 点赞仍计入展开页的未读总数，头像红点和按需活动共用同一判断。
    local active = total > (cfg.quiet_likes and state.counts.like or 0)
    -- 展开时头像与红点一起迁入卡片，点红点仍可直达最近消息。
    local icon = ui.zstack { key = "avatar", align = "end", frame = { w = "fit", h = 22 },
        state.small or small,
        active and ui.vstack {
            ui.progress(1, { key = "counter", color = red, frame = { w = 8, h = 8 } }), ui.spacer(),
        } or nil,
    }
    return {
        active = active,
        -- 竖排已显示全部内容，避免回退到 Minimal 后悬停再弹出同一头像。
        compact = { leading = icon, vertical = icon }, minimal = icon,
        expanded = state.current and detail(state) or overview(state, total),
    }
end

local verbs = { at = "提到了你", whisper = "发来私信", reply = "回复了你", like = "赞了你", sys_msg = "系统通知" }

-- 每批每类只保留一条提醒。静默只从提醒中移除点赞，保留本机记录和未读数。
local function remove_quiet_likes(fresh)
    if not cfg.quiet_likes then return end
    for i, entry in ipairs(fresh) do
        if entry.item[1] == "like" then return table.remove(fresh, i) end
    end
end

local function notification(state, fresh)
    local count = 0
    for _, entry in ipairs(fresh) do count = count + entry.n end
    if #fresh > 1 then
        -- 同批只提示一次，每类取最新一条；其余仍可在分类里逐条查看。
        table.sort(fresh, recent_first)
        return { channel = "new", accent = pink, view = {
            compact = { leading = ui.text("哔哩哔哩"), trailing = ui.text(count .. " 条新消息", { color = pink }) },
            expanded = { size = "l", leading = p.badge("List", pink),
                center = p.titles(count .. " 条新消息", "哔哩哔哩 · " .. #fresh .. " 类通知"),
                trailing = ui.button(ui.symbol("Dismiss"), dismiss, { key = "dismiss", accessible_name = "关闭提醒" }),
                bottom = message_list(state, fresh, 1, true) },
        } }
    end
    local item, row = fresh[1].item, fresh[1].row
    local key, _, icon, color = unpack(item)
    local leading, bottom, size
    local photo = sender(state, key, row, 56)
    -- 大会员角标占用右下角时，消息类型由副标题说明。
    if key == "like" or row.vip == 1 then
        leading = photo
    elseif photo then
        leading = corner_badge(photo, ui.zstack {
            ui.progress(1, { color = "#000000", frame = { w = 24, h = 24 } }),
            ui.progress(1, { color = color, frame = { w = 20, h = 20 } }),
            key == "at" and ui.text("@", { style = "metric", color = "#210911" })
                or ui.symbol(icon, { size = 13, color = "#071928" }),
        })
    else leading = p.badge(icon, color) end
    local sub = verbs[key] .. " · " .. (count > 1 and ("共 " .. count .. " 条") or stamp(row))
    if key == "like" then
        sub, size = "赞了「" .. row.text .. "」", "s"
    elseif key == "reply" and row.quote ~= "" then
        size = "l"
        bottom = ui.vstack { align = "start", spacing = 10,
            ui.text(row.text, { style = "title", lines = 2 }),
            ui.text("原文  " .. row.quote, { color = muted, style = "subtitle", lines = 2 }),
        }
    else
        size = "m"
        bottom = ui.text(row.text, { style = "subtitle", color = "#FFFFFF", lines = 2 })
    end
    return { channel = key, accent = color, on_click = function() open(key, row) end, view = {
        compact = { leading = ui.hstack { spacing = 6, sender(state, key, row, 20) or glyph(item, 16),
                ui.text(row.author, { style = "label" }),
                row.vip == 1 and ui.text("大会员", { color = pink, style = "caption", shrink = false }) or nil },
            trailing = ui.text(key == "like" and ("赞了「" .. row.text .. "」") or row.text, { color = color }) },
        expanded = { size = size, leading = leading, bottom = bottom,
            center = ui.vstack { align = "start", spacing = 2,
                ui.text(row.author, { key = "title", style = "title" }), ui.text(sub, { style = "subtitle", color = muted }) },
            trailing = ui.button(ui.symbol("Check", { size = 16 }), function() read(key, row); publish() end,
                { key = "read:" .. row.id, accessible_name = "标为已读" }) },
    } }
end

island.preview(function(r)
    local sample = { name = "晚风放映室", vip = 1, level = 5, exp = 16380, next_exp = 28800,
        counts = { at = 2, whisper = 3, like = 7 }, signed = true, boxes = {} }
    local examples = {
        at = { "栗子同学", "@晚风放映室 快看，最后一帧有彩蛋！" },
        whisper = { "海盐汽水", "周六去看展吗？我抢到下午两点的票了。" },
        reply = { "南风过境", "在 03:24，镜头转到海边那一段。", "求问片尾的背景音乐从哪里开始？" },
        like = { "小林等 5 人", "夏日随拍" },
        sys_msg = { "稿件审核通过", "你投稿的《城市散步日记》已经通过审核，可以在创作中心查看。" },
    }
    local fresh = {}
    for i, item in ipairs(categories) do
        if r.channel == item[1] or (r.channel == "new" and i <= 3) or r.channel == "inbox" then
            local v = examples[item[1]]
            local row = { id = tostring(i), author = v[1], unread = true, vip = i == 1 and 1 or 0,
                likers = item[1] == "like" and { {}, {}, {} } or nil,
                target = i == 2 and "https://message.bilibili.com/#/whisper" or nil,
                text = v[2], quote = v[3] or "", time = tostring(os.time() - i * 60) }
            fresh[#fresh + 1] = { item = item, n = 1, row = row }
            sample.boxes[item[1]] = { row, extra = 0 }
        end
    end
    if r.channel == "inbox" then sample.rows = messages(sample); return { view = inbox(sample), accent = pink } end
    if #fresh > 0 then return notification(sample, fresh) end
end)

local function update_page()
    if page and page:is_open() then page:set {} end
end

function publish()
    if not s.current then s.rows = messages(s) end
    if act then act:set { inbox = s }
    elseif token then
        act = island.activity { id = "inbox", channel = "inbox", accent = pink, priority = 35,
            state = { inbox = s }, view = function(v) return inbox(v.inbox) end }
    end
    update_page()
    if s.uid then load_portraits() end
end

local function cancel(id)
    local job = jobs[id]
    jobs[id] = nil
    if job and job.stop then job.stop() end
end

local function cancel_login()
    cancel("login")
    if scan and scan.wait then scan.wait:cancel() end
    scan = nil
end

local function stop()
    cancel_login()
    for id in pairs(jobs) do cancel(id) end
    if tick then tick:cancel(); tick = nil end
    dismiss()
    if act then act:finish(); act = nil end
    token, s = nil, { counts = {} }
end

local function request(id, url, done, source, device)
    local job, headers = {}, { Referer = source and "https://message.bilibili.com/" or "https://www.bilibili.com/" }
    -- 扫码、头像不带 Cookie。其余请求只发往下方固定的 B 站地址，HTTP 模块禁止自动跳转。
    local image = id == "avatar" or id:match("^portrait:")
    local auth = id ~= "login" and not image
    if auth then headers.Cookie = "SESSDATA=" .. token end
    if id == "nav" then headers.Origin = "https://www.bilibili.com" end
    if id == "reward" or id == "exp" then
        headers.Origin, headers.Referer = "https://account.bilibili.com", "https://account.bilibili.com/account/home"
    end
    if id == "home" or device then
        -- 同一轮签到的导航、任务和经验流水共用会话，设备信息不发给消息接口。
        headers.Cookie = headers.Cookie .. "; DedeUserID=" .. s.uid .. (device or "")
        headers["Accept-Language"] = "zh-CN,zh;q=0.9"
        headers.Accept = id == "home" and "text/html" or "application/json, text/plain, */*"
    end
    jobs[id] = job
    local function receive(reply, err)
        if jobs[id] ~= job then return end
        jobs[id] = nil
        if id == "home" then return done(reply and reply.set_cookies or {}, reply and reply.status, err == "timeout") end
        local body = reply and reply.status == 200 and reply.body
        if image then return done(body) end
        local result = body and bili.decode(body, source) or {}
        if auth and result.code == -101 then
            stop()
            notice = "登录已过期，请重新扫码"
            return update_page()
        end
        if id == "login" and result.status == 0 then
            -- 仅接受登录成功回执。优先使用原始 Cookie，跨域回跳链接可能为空或没有凭据。
            for _, line in ipairs(reply.set_cookies or {}) do
                result.session = line:match("^SESSDATA=([^;]*)") or result.session
            end
        end
        done(result, reply and reply.status, err == "timeout")
    end
    job.stop = http.request_async({ url = url, headers = headers, timeout_ms = source == "cards" and 3000 or 8000 }, receive)
    if not job.stop then receive() end
end

-- 仅缓存列表、当前详情和活动提醒用到的头像。正文先显示，图片到达后原位更新。
function load_portraits()
    local wanted = {}
    -- 值区分仅列表使用的头像和当前提醒也用到的头像；回包时以最新视图为准。
    local function want(row, in_alert)
        for _, user in ipairs(senders(row)) do
            if user.face then wanted[user.face] = in_alert or false end
        end
    end
    if s.current then want(s.current.row) end
    for _, entry in ipairs(s.rows) do want(entry.row) end
    if s.fresh then
        for i = 1, math.min(2, #s.fresh) do want(s.fresh[i].row, true) end
    end
    s.wanted = wanted
    for face in pairs(s.faces) do if wanted[face] == nil then s.faces[face] = nil end end
    for face in pairs(wanted) do
        local url, id = image_url(face), "portrait:" .. face
        if url and s.faces[face] == nil and not jobs[id] and (s.loading or 0) < 2 then
            s.loading = (s.loading or 0) + 1
            request(id, url, function(bytes)
                s.loading = s.loading - 1
                s.faces[face] = false
                if bytes and #bytes <= 512 * 1024 then
                    local ok, images = pcall(portrait, bytes)
                    if ok then s.faces[face] = images end
                end
                if s.faces[face] then
                    -- 无关的头像不刷新提醒，避免重置点赞胶囊的停留时间。
                    if alert and s.fresh and s.wanted[face] then
                        alert:update { view = notification(s, s.fresh).view }
                    end
                    publish()
                else load_portraits() end
            end)
        end
    end
end

local function load_face()
    local path = s.face_path
    if not path or path == s.face or jobs.avatar then return end
    request("avatar", path, function(bytes)
        if not bytes or #bytes > 512 * 1024 then return end
        local ok, image = pcall(avatar, bytes, 56)
        if ok then
            s.face, s.large, s.small = path, image, avatar(bytes, 22)
            publish()
        end
    end)
end

local api, im = "https://api.bilibili.com/x/", "https://api.vc.bilibili.com/"

local function today()
    return os.date("!%Y-%m-%d", os.time() + 8 * 3600)
end

local function problem(r, status, timeout)
    -- 只展示数值状态，不转发可能含账号或凭据的响应正文、网络错误。
    if not status then return timeout and "请求超时" or "网络异常" end
    if status ~= 200 then return "HTTP " .. status end
    if r.code and r.code ~= 0 then return "错误码 " .. r.code end
    return "响应异常"
end

local function profile(check)
    if s.signing then return end
    if check then s.signing, s.error = true, nil end
    if jobs.nav then return end
    local day = today()
    local device, on_nav
    local function finish(issue)
        s.signing, s.retry, s.error = false, nil, nil
        if day == today() then
            if issue then s.retry, s.error = os.time() + 900, issue
            else s.signed = day end
        end
        publish()
        -- 导航可能早于奖励结算，确认后再读取实际经验和等级。
        if s.signed == day then profile(false) end
    end
    local function failed(r, status, timeout)
        finish("签到 · " .. problem(r, status, timeout))
    end
    -- 参考 BiliBiliToolPro 的 SetCookies → LoginByCookie → GetDailyTaskStatus。
    local function login()
        request("home", "https://www.bilibili.com/", function(cookies, status)
            if day ~= today() then return finish() end
            -- 首页仅用于补齐设备信息，失败仍用原会话登录。禁止覆盖扫码凭据或转发任意 Cookie。
            device = ""
            if status == 200 then
                local values = {}
                for _, line in ipairs(cookies) do
                    local name, value = line:match("^([%w_]+)=([^;]*)")
                    if name then values[name] = value end
                end
                for _, name in ipairs({ "buvid3", "buvid4", "b_nut" }) do
                    local value = values[name]
                    if value and #value <= 256 and value:match("^[%w_%%%.%-]+$") then
                        device = device .. "; " .. name .. "=" .. value
                    end
                end
            end
            request("nav", api .. "web-interface/nav", on_nav, nil, device)
        end)
    end
    local function reward(recheck)
        if day ~= today() then return finish() end
        request("reward", api .. "member/web/exp/reward", function(r, status, timeout)
            if day ~= today() or r.signed == 1 then return finish() end
            -- 登录结算有延迟，未完成或临时断线时只复查一次，退出账号时取消。
            if not recheck and (r.signed == 0 or not status or status == 502 or status == 503 or status == 504) then
                local job = {}
                jobs.reward = job
                local timer = island.after(5000, function()
                    if jobs.reward ~= job then return end
                    jobs.reward = nil
                    reward(true)
                end)
                job.stop = function() timer:cancel() end
                return
            end
            if r.signed ~= 0 then return failed(r, status, timeout) end
            request("exp", api .. "member/web/exp/log", function(log, http_status, timed_out)
                if log.code ~= 0 then return failed(log, http_status, timed_out) end
                if log.login_date == day then return finish() end
                finish("签到未确认，请稍后重试")
            end, nil, device)
        end, nil, device)
    end
    function on_nav(nav, status, timeout)
        if nav.name and nav.uid then
            if s.uid and nav.uid ~= s.uid then
                stop()
                notice = "账号已变更，请重新扫码"
                return update_page()
            end
            if not s.uid then
                load_history(nav.uid)
                recount()
                sync(false)
            end
            s.name, s.vip, s.face_path = nav.name, nav.vip, image_url(nav.face)
            s.level, s.exp, s.next_exp = nav.level, nav.exp, nav.next_exp
            if s.face ~= s.face_path then
                cancel("avatar")
                s.face, s.large, s.small = nil, nil, nil
            end
            load_face()
        elseif not s.uid then s.sync_issue, s.syncing = "账号 · " .. problem(nav, status, timeout), false end
        if not s.signing then return publish() end
        if not nav.name or not nav.uid then return failed(nav, status, timeout) end
        if device then return reward() end
        -- 启动时先确认账号，消息同步不必等待签到；普通刷新期间点签到也从这里接续。
        publish()
        login()
    end
    if check and s.uid then return login() end
    request("nav", api .. "web-interface/nav", on_nav)
end

function sign()
    if not token or s.signing or s.signed == today() then return end
    profile(true)
    publish()
end

local sessions = im .. "session_svr/v1/session_svr/"
local web = "&build=0&mobi_app=web"

-- 插件将每批消息同步限制为四路并发，避免集中请求 B 站接口。
local function batch(tasks, done)
    local index, remaining = 0, #tasks
    if remaining == 0 then return done() end
    local function run()
        index = index + 1
        local task = tasks[index]
        if not task or not token then return end
        local id, retried = "sync:" .. index, false
        local function receive(result, status, timeout)
            -- 只补一次暂时断线或网关故障的消息读取，不重放整批，也不重试限流和业务拒绝。
            if task[2] and not retried and (not status or status == 502 or status == 503 or status == 504) then
                retried = true
                return request(id, task[1], receive, task[2])
            end
            task[3](result, status, timeout)
            remaining = remaining - 1
            if remaining == 0 then done() else run() end
        end
        request(id, task[1], receive, task[2])
    end
    for _ = 1, math.min(4, remaining) do run() end
end

-- 首屏只接收启动时未读的部分；之后按稳定 ID 对比前后两页，已读、删除、重排都不靠总数差判断。
local function merge(item, rows, fresh)
    local key = item[1]
    local box, base = s.boxes[key], s.base[key] or 0
    local seen, incoming, known = {}, {}, {}
    local now, unlisted, changed = os.time(), 0, false
    for _, row in ipairs(box) do
        known[row.id] = row
        if row.unread then unlisted = unlisted + 1 end
    end
    table.sort(rows, newer)
    local initial, pos, added, latest = not box.seen, 0, 0, nil
    for _, row in ipairs(rows) do
        if not seen[row.id] then
            seen[row.id] = true
            local t, old = timestamp(row), known[row.id]
            -- 满箱时更早的记录已经计入余量，不再入库或核销占位。
            local evicted = not old and #box == 100 and not newer(row, box[100])
            local recent, backfill = false, row.backfill
            if initial then
                -- 时间戳只有秒精度。同秒且还有足够的旧消息覆盖启动读数时，按新增处理。
                recent = not old and t <= now and (t > box.since or (t == box.since and #rows - added > base))
                if not recent then
                    pos = pos + 1
                    if old and old.unread and pos <= base then unlisted = unlisted - 1 end
                end
            else
                -- 启动列表可能先返回空页，迟到的旧正文只补足当时的缺口。
                if box.pending > 0 and not box.seen[row.id] and (backfill or (key ~= "whisper" and t < box.since)) then
                    backfill, box.seen[row.id], box.pending = true, true, box.pending - 1
                    -- 只有已存未读在首轮抵扣过。补到的是本机已读时也要核销占位，不能复活角标。
                    if not evicted and (not old or not old.unread) and box.extra > 0 then
                        box.extra, changed = box.extra - 1, true
                    end
                end
                -- 不用上一轮最大时间作硬门槛：服务端可能把迟到的通知插在已见消息之后。
                recent = not backfill and (key == "whisper" or
                    (not box.seen[row.id] and t >= (box.floor or 0)))
            end
            local history = initial and (pos <= base or box.unknown) or backfill
            if old then
                -- 补齐后到的名片，不改变原来的已读状态。
                if row.likers then
                    old.likers = old.likers or {}
                    for i, user in ipairs(row.likers) do
                        local prior = old.likers[i]
                        if not prior or (image_url(user.face) and user.face ~= prior.face) then
                            old.likers[i], changed = user, true
                        end
                    end
                end
                local face, vip = image_url(row.face) and row.face or old.face, row.vip or old.vip
                if face ~= old.face or vip ~= old.vip or (row.mid and not old.mid) then
                    old.mid, old.face, old.vip = row.mid or old.mid, face, vip
                    changed = true
                end
            elseif not evicted and (recent or history) then
                row.unread = recent or not box.cleared and (not box.unknown or box.extra > 0)
                if recent then added, latest = added + 1, latest or row end
                -- 先前只有未读数、这次终于取得正文：把余量转成记录，不再加一遍。
                if initial and not recent and box.saved and t <= box.saved then
                    row.unread = row.unread and box.extra > 0
                    if row.unread then box.extra = box.extra - 1 end
                end
                if key == "sys_msg" then
                    local plain = row.text:gsub("#{(.-)}%b{}", "%1")
                    row.text = plain:find("%S") and plain or "[系统通知]"
                end
                incoming[#incoming + 1] = row
            end
        end
    end
    box.head = seen
    if initial then
        -- 启动首屏里也有已读记录；后续列表短暂为空时仍须记住它们。
        box.seen = seen
        box.floor = rows[1] and math.min(timestamp(rows[1]), box.since) or box.since
        -- 空页或部分会话失败时，只用本机未读抵扣缺口。旧的已读记录可能与待补消息无关。
        local missing = math.max(0, base - pos)
        box.pending = math.min(missing, 100)
        if not box.cleared then box.extra = math.max(box.extra, missing - unlisted) end
        s.base[key] = nil
    end
    if latest then fresh[#fresh + 1] = { item = item, row = latest, n = added } end
    if #incoming > 0 then
        for _, row in ipairs(incoming) do box[#box + 1] = row end
        table.sort(box, newer)
        -- 进入空分类时可能还在取首屏。只补读迟到的首条历史，不吞掉同步期间的新提醒。
        if initial and s.focus == item and #box == #incoming and not latest then box[1].unread = false end
    end
    -- 每类保留最近 100 条正文。挤出的未读仍算进角标，可从分类统一处理。
    while #box > 100 do
        local old = table.remove(box)
        box.floor = math.max(box.floor, timestamp(old))
        if old.unread then box.extra = box.extra + 1 end
        if s.current and s.current.row == old then s.current = nil end
    end
    -- 系统私信按会话补齐新旧记录。序号未变也能修复历史，不重发提醒或改动已读状态。
    if box.accounts then
        for _, row in ipairs(box) do
            local account = box.accounts[row.mid]
            if account and (row.author ~= account.author or row.face ~= account.face or row.vip == 1) then
                row.author, row.face, row.vip = account.author, account.face, 0
                changed = true
            end
        end
    end
    if #incoming > 0 or (initial and base > 0) then box.saved = now; return true end
    return changed
end

-- 会话首屏只给最后一条。用每个对端的序列号取回两次同步之间的私信，不发已读回执。
local function private_messages(list, done)
    local box, tasks, rows = s.boxes.whisper, {}, {}
    local prev, seq, accounts = box.seq, {}, {}
    local issue
    for _, chat in ipairs(list) do
        local mid = chat.mid
        seq[mid] = chat.seq
        if chat.account then
            -- 缺字段时只复用已确认的系统资料，不能混用同号用户的名片。
            local account, prior = chat.account, box.accounts and box.accounts[mid]
            account.author = account.author or (prior and prior.author) or "UID " .. mid
            if not image_url(account.face) then account.face = prior and prior.face end
            accounts[mid] = account
        end
        -- 已成功的游标是十进制串，启动回填失败则暂存待补条数，不能把重试当成新私信。
        local last = prev and prev[mid]
        local pending = type(last) == "number" and last or 0
        if pending > 0 then last = nil end
        if prev and not last and pending == 0 then pending = math.min(box.pending, chat.unread) end
        local initial = not prev and chat.unread > 0 and (box.unknown or (s.base.whisper or 0) > 0)
        if initial or (prev and (not last or greater(chat.seq, last))) or (not prev and chat.time >= box.since) then
            local url = im .. "svr_sync/v1/svr_sync/fetch_session_msgs?session_type=1&talker_id=" .. mid
                .. "&size=" .. (initial and chat.unread or 100) .. (last and "&begin_seqno=" .. last or "") .. web
            tasks[#tasks + 1] = { url, "messages", function(r, status, timeout)
                -- 单个会话失败只回退它的游标；下一轮从原序号重试。
                if not r.items or not r.last then
                    issue = not r.items and problem(r, status, timeout) or issue or "正文待同步"
                    seq[mid] = initial and chat.unread or (prev and prev[mid])
                    return
                end
                if greater(chat.seq, r.last) then
                    issue = issue or "正文待同步"
                    seq[mid] = last and greater(last, r.last) and last or r.last
                end
                for _, msg in ipairs(r.items) do
                    local recent = last and greater(msg.seq, last) or not last and timestamp(msg) >= box.since
                    if msg.mid == mid and (initial or recent or pending > 0) then
                        if pending > 0 and not recent then
                            msg.backfill, pending = true, pending - 1
                        end
                        msg.target = chat.target
                        rows[#rows + 1] = msg
                    end
                end
            end }
        elseif last then seq[mid] = last end
    end
    batch(tasks, function() done(rows, issue, seq, accounts) end)
end

-- 普通用户共用名片查询。系统会话的对端 ID 不代表同号用户，不能混用昵称、头像和会员状态。
local function profiles(results, accounts, done)
    local ids, waiting = {}, {}
    for _, key in ipairs({ "whisper", "at", "reply", "like" }) do
        local box = s.boxes[key]
        for _, row in ipairs(results[key] or {}) do
            if not (box.head and box.head[row.id])
                and (box.seen or box.unknown or (s.base[key] or 0) > 0 or timestamp(row) >= box.since) then
                for _, user in ipairs(senders(row)) do
                    local mid = user.mid
                    if mid and not (key == "whisper" and accounts[mid])
                        and (not image_url(user.face) or (key ~= "like" and user.vip == nil)) then
                        if not waiting[mid] and #ids < 100 then ids[#ids + 1], waiting[mid] = mid, {} end
                        if waiting[mid] then table.insert(waiting[mid], user) end
                    end
                end
            end
        end
    end
    if #ids == 0 then return done() end
    request("sync:cards", api .. "polymer/pc-electron/v1/user/cards?uids=" .. table.concat(ids, ",") .. web, function(r)
        for _, card in ipairs(r.items or {}) do
            for _, row in ipairs(waiting[card.mid] or {}) do
                row.author, row.vip = card.author or row.author, card.vip or row.vip
                if not image_url(row.face) then row.face = card.face end
            end
        end
        done()
    end, "cards")
end

function sync(manual)
    if not s.uid then return end
    if manual then s.syncing = true; publish() end
    if s.fetching then return end
    s.fetching = true
    if not s.base then
        -- 详情接口可能更新站内已读时间。账号启动只读一次未读数，再按最新开关拉取详情。
        local initial, base = {}, {}
        local function baseline(r, dm)
            for _, item in ipairs(categories) do
                local key = item[1]
                if cfg[key] and (key == "whisper") == dm then
                    if r[key] then base[key], s.boxes[key].since = r[key], os.time()
                    else
                        -- 未知与零区分。仍保存首屏供回看，运行中不反复请求站内未读数。
                        s.uncertain, s.boxes[key].unknown = true, true
                    end
                end
            end
        end
        if cfg.at or cfg.reply or cfg.like or cfg.sys_msg then
            initial[#initial + 1] = { im .. "x/im/web/msgfeed/unread", nil, function(r) baseline(r, false) end }
        end
        if cfg.whisper then
            initial[#initial + 1] = { sessions .. "single_unread", nil, function(r) baseline(r, true) end }
        end
        return batch(initial, function()
            s.base, s.fetching = base, false
            recount()
            publish()
            sync(false)
        end)
    end
    local tasks, results, failed = {}, {}, {}
    local function add(key, url)
        if not cfg[key] then return end
        tasks[#tasks + 1] = { url, key, function(r, status, timeout)
            if not r.items then failed[key] = problem(r, status, timeout); return end
            results[key] = results[key] or {}
            for _, row in ipairs(r.items) do table.insert(results[key], row) end
        end }
    end
    for _, key in ipairs({ "at", "reply", "like" }) do add(key, api .. "msgfeed/" .. key .. "?platform=web" .. web) end
    add("whisper", sessions .. "get_sessions?session_type=1&unfollow_fold=0&sort_rule=2&size=50" .. web)
    for _, kind in ipairs({ "user", "unified" }) do
        add("sys_msg", "https://message.bilibili.com/x/sys-msg/query_" .. kind .. "_notify?page_size=20" .. web)
    end
    s.muted = #tasks == 0
    local function finish(dm_issue)
        local fresh, changed, issue = {}, false, nil
        for _, item in ipairs(categories) do
            local key, label = item[1], item[2]
            if results[key] and not failed[key] then changed = merge(item, results[key], fresh) or changed end
            local reason = failed[key] or (key == "whisper" and dm_issue)
            if reason then
                issue = issue and "部分消息待同步" or (label .. " · " .. reason)
            end
        end
        if not next(results) and issue then issue = "同步失败 · 已保留记录" end
        s.fetching = false
        if changed or s.syncing or s.unsaved or s.sync_issue ~= issue then
            s.sync_issue, s.syncing = issue, false
            recount()
            if changed or s.unsaved then save_history() end
            publish()
        end
        remove_quiet_likes(fresh)
        if #fresh > 0 then
            dismiss()
            local spec = notification(s, fresh)
            s.fresh = fresh
            spec.id, spec.on_end = spec.channel, function() alert, s.fresh = nil, nil end
            alert = island.alert(spec)
            load_portraits()
        end
    end
    batch(tasks, function()
        local function complete(rows, partial, seq, accounts)
            results.whisper = rows
            profiles(results, accounts, function()
                -- 名片请求可能被设置变更取消，直到正文交给 merge 才推进会话游标。
                if seq then s.boxes.whisper.seq, s.boxes.whisper.accounts = seq, accounts end
                finish(partial)
            end)
        end
        if results.whisper then private_messages(results.whisper, complete) else complete() end
    end)
end

local function poll()
    if s.signed and s.signed ~= today() then s.signed, s.error = nil, nil; publish() end
    local due = cfg.auto_sign and not s.signed and os.time() >= (s.retry or 0)
    if due or not s.uid then profile(due)
    else
        load_face()
        for face, image in pairs(s.faces) do if not image then s.faces[face] = nil end end
        load_portraits()
    end
    sync(false)
end

local function restart_timer()
    -- 手动刷新后重新计时，避免旧周期紧接着再请求一次全部分类。
    if tick then tick:cancel() end
    tick = island.every(60000, poll)
end

function refresh()
    if not token then return end
    restart_timer()
    s.error, s.open_failed = nil, false
    sync(true)
    profile(false)
end

local function start(value)
    token, notice = value, nil
    s.syncing, s.started = true, os.time()
    restart_timer()
    poll()
end

local function valid(value)
    -- SESSDATA 可含星号和百分号转义；只允许单个可见 ASCII Cookie 值。
    return type(value) == "string" and #value <= 2048 and value:match("^[!-~]+$") and not value:find('[;"\\]')
end

local function account_slot(settings)
    local ref = settings.account
    if type(ref) == "table" and type(ref.slot) == "string" and ref.slot ~= "" then return ref.slot end
end

local function restore()
    stop()
    slot, notice = account_slot(cfg), nil
    if not slot then return end
    local ok, saved = pcall(island.secrets.get, slot)
    if ok and valid(saved) then start(saved)
    else notice = "无法读取本机凭据，请重新扫码" end
end

island.on("settings", function(settings)
    local previous = cfg
    cfg = settings
    if slot ~= account_slot(cfg) then return restore() end
    if not token then return end
    local resync = cfg.auto_sign ~= previous.auto_sign
    for _, item in ipairs(categories) do
        if cfg[item[1]] ~= previous[item[1]] then resync = true; break end
    end
    if not resync then
        -- 切换静默时撤回正在显示的点赞，混合提醒原位保留其他消息。
        if s.fresh and remove_quiet_likes(s.fresh) then
            if #s.fresh == 0 then dismiss() else alert:update(notification(s, s.fresh)) end
        end
        return publish()
    end
    -- 启动未读请求没有第二轮，切开关时让它收完，不重复请求也不抢跑详情。
    if s.base then
        for id in pairs(jobs) do if id:match("^sync:") then cancel(id) end end
        s.fetching, s.syncing = false, false
    end
    dismiss()
    for key, box in pairs(s.boxes or {}) do
        if not cfg[key] then
            box.seen, box.head, box.seq, box.floor, box.cleared, box.unknown = nil, nil, nil, nil, nil, nil
            if s.base then s.base[key] = nil end
        elseif not previous[key] then
            box.since = os.time()
        end
    end
    if s.boxes then recount() end
    s.focus, s.current, s.sync_issue = nil, nil, nil
    poll()
    publish()
end)
island.on("unload", stop)
island.on("presentation", function(id, mode)
    if id == "inbox" and mode ~= "expanded" and (s.focus or s.current) then show() end
end)

local passport = "https://passport.bilibili.com/x/passport-login/web/qrcode/"
local function login_problem(r, status)
    -- 登录回执可能含凭据，只展示数值状态，不透传正文和网络错误原文。
    if not status then return "网络连接失败，请重试" end
    if status ~= 200 then return "登录请求失败（HTTP " .. status .. "）" end
    if not r.code then return "无法解析登录响应，请重试" end
    local code = r.code ~= 0 and r.code or r.status
    if code and code ~= 0 then return "哔哩哔哩登录失败（错误码 " .. code .. "）" end
end

local function mount(ctx)
    page = ctx.session
    -- 账号引用与凭据一起提交。空配置不会读取其他安装留下的凭据。
    local function save(value)
        local id = slot or ctx.new_id()
        local ok = pcall(ctx.config.commit, {
            settings = { account = value and { slot = id } or {} },
            secrets = { [id] = value or false },
        })
        if ok then slot = account_slot(ctx.settings) end
        return ok
    end
    local function login()
        -- 同一偏好会话也可能切换账号。旧计时器和迟到的确认不得写入新账号的凭据槽。
        local task = { message = "正在获取二维码…" }
        local function current() return scan == task and ctx.session:is_open() end
        local expires = os.time() + 180
        local function finish(reason)
            cancel_login()
            notice = reason
            update_page()
        end
        notice, scan = nil, task
        update_page()
        request("login", passport .. "generate", function(challenge, status)
            if not current() then return end
            if not challenge.qr then return finish(login_problem(challenge, status) or "二维码获取失败，请重试") end
            task.qr, task.message = challenge.qr, "用哔哩哔哩 App 扫码登录"
            update_page()
            local retries = 0
            local function check()
                if not current() then return end
                if os.time() >= expires then return finish("二维码已过期，请重新获取") end
                request("login", passport .. "poll?qrcode_key=" .. challenge.key, function(r, http_status)
                    if not current() then return end
                    -- 短暂断网或服务端故障沿用原二维码，明确拒绝或过期时不重试。
                    if retries < 2 and (not http_status or http_status >= 500) then
                        retries = retries + 1
                    elseif r.status == 86101 or r.status == 86090 then
                        retries = 0
                        if r.status == 86090 and task.qr then
                            task.qr, task.message = nil, "已扫码，请在手机上确认"
                            update_page()
                        end
                    elseif r.status == 86038 then return finish("二维码已过期，请重新获取")
                    elseif r.status ~= 0 or not valid(r.session) then
                        return finish(login_problem(r, http_status) or "未收到有效登录凭据，请重新扫码")
                    elseif not save(r.session) then return finish("无法保存登录凭据")
                    else
                        cancel_login()
                        start(r.session)
                        return update_page()
                    end
                    task.wait = island.after(2000, check)
                end)
            end
            task.wait = island.after(2000, check)
        end)
    end
    local function logout()
        if save(nil) then
            stop()
            notice = nil
        else notice = "无法清除本机凭据，请重试" end
        update_page()
    end
    local function account()
        local label = token and "退出登录" or scan and "取消登录" or "扫码登录"
        local action = token and logout or scan and function() cancel_login(); update_page() end or login
        local info = notice or (scan and scan.message) or (token and (s.signed and "今日已签到" or "已登录"))
            or "登录后，在灵动岛查看消息详情。登录凭据保存在 Windows 凭据库。"
        return prefs.section { title = s.name or "哔哩哔哩账号", description = info,
            actions = { prefs.action { label = label, on_click = action,
                style = (token or scan) and "secondary" or "primary" },
                slot and not token and not scan and prefs.action { label = "清除凭据", on_click = logout } or nil },
            children = { scan and scan.qr and prefs.qrcode { value = scan.qr, alt = "哔哩哔哩扫码登录" } or nil },
        }
    end
    return {
        view = function()
            return prefs.page { tabs = {{ id = "messages", title = "消息与签到", children = {
                account(), prefs.setting { key = "auto_sign" }, prefs.setting { key = "quiet_likes" },
                prefs.section { title = "计入未读并提醒", description = "通知会显示正文，每类最近 100 条加密保存在本机，退出登录后保留。同步可能改变站内已读状态。",
                    children = { prefs.settings_section { keys = { "at", "whisper", "reply", "like", "sys_msg" } } } },
            } }} }
        end,
        close = function() cancel_login(); page = nil end,
    }
end
island.preferences { mount = mount }
restore()
