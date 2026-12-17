--[[
==IslandPlugin==
@id          mail
@name        邮箱
@description 合并多个 IMAP 邮箱，阅读时同步已读，可只显示未读与验证码，点按即可复制
@version     0.1.7
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        mail.store/icon.png
==/IslandPlugin==

==Settings==
accounts = { type = "custom", label = "邮箱账号", default = [] }
unread_only = { type = "toggle", label = "只显示未读", default = true, description = "收件箱只显示未读邮件；打开、复制验证码或删除通知后从本机隐藏。关闭后显示最近 12 封邮件（含已读）。" }
code_only = { type = "toggle", label = "只显示验证码", default = false, description = "普通邮件不显示也不弹窗，在本机视为已读；只保留带验证码的邮件。开启期间，打开邮件和复制验证码不会改动邮箱里的已读状态。" }
interval = { type = "number", label = "收信间隔", default = 30, min = 10, max = 600, step = 5, unit = "秒" }
==/Settings==

==Channels==
inbox = { kind = "activity", label = "收件箱", resident = "always" }
newmail = { kind = "alert", label = "普通新邮件", level = "banner" }
code = { kind = "alert", label = "验证码与一键复制", level = "banner" }
feedback = { kind = "alert", label = "复制结果", level = "peek" }
==/Channels==
]]
-- 内置服务图标采用服务商官方图标；授权码与应用专用密码仅保存在 Windows 凭据库。
local mail, clipboard = require "island.mail", require "island.clipboard"
local ui, p, f = island.ui, require "island.presentation", require "island.forms"
local color, blue, mint = p.color, "#64B5FF", "#58E1C2"
local choices, hosts = {}, {}
for i, provider in ipairs {
    { "qq", "QQ 邮箱", "imap.qq.com" },
    { "163", "网易 163", "imap.163.com" },
    { "126", "网易 126", "imap.126.com" },
    { "exmail", "腾讯企业邮箱", "imap.exmail.qq.com" },
    { "gmail", "Google · Gmail", "imap.gmail.com" },
    { "icloud", "Apple · iCloud", "imap.mail.me.com" },
    { "custom", "自定义 IMAP" },
} do
    choices[i] = { value = provider[1], label = provider[2] }
    hosts[provider[1]] = provider[3]
end

-- 白底图标只用于插件列表。岛内按天气插件的 64×64 画布绘制透明信封。
local function envelope(size)
    return ui.canvas(64, 64, function(g)
        local paper = g:linear_gradient(0, 6, 0, 42, {{0, color.primary}, {1, "#C0E3FF"}})
        local fold = g:linear_gradient(0, 36, 0, 58, {{0, "#90E4FF"}, {1, "#429BFF"}})
        g:fill({{3, 24}, {32, 8}, {61, 24}, {61, 40}, {3, 40}}, { color = "#236DD3" })
        g:rect(11, 6, 42, 38, { corner = 5, color = paper })
        g:rect(18, 15, 28, 4, { corner = 2, color = blue })
        g:rect(18, 23, 18, 4, { corner = 2, color = blue })
        g:rect(3, 44, 58, 14, { corner = 7, color = fold })
        g:fill({{3, 24}, {32, 43}, {61, 24}, {61, 51}, {3, 51}}, { color = "#318AFA" })
        -- 前折面伸入同色圆角底边，避免缩放时露出抗锯齿接缝。
        g:fill({{3, 51}, {28, 37}, {32, 36}, {36, 37}, {61, 51}, {32, 57}}, { color = fold })
    end, { frame = { w = size, h = size } })
end

local images = {}
local function logo(provider, size, unread, key)
    -- 只有内置服务能选取包内图片，网易两种域名共用官方图标。
    local name = hosts[provider] and provider or "envelope"
    if name == "163" or name == "126" then name = "netease" end
    local id = name .. ":" .. size
    if not images[id] then
        images[id] = name == "envelope" and envelope(size) or ui.image("mail.store/" .. name .. ".png", {
            size = size, corner = 0, fit = "contain" })
    end
    return ui.zstack { key = key, align = "end", frame = { w = "fit" }, shrink = false, images[id],
        unread and ui.progress(1, { color = color.destructive, frame = { w = 8, h = 8 } }) or nil }
end

local function options(a, password)
    local custom = a.provider == "custom"
    local host = custom and a.host or hosts[a.provider]
    local user = a.username
    if not user or user == "" then
        -- iCloud 默认用 @ 前的账号；别名和自定义域可另填真实登录名。
        user = a.provider == "icloud" and a.email:match("^[^@]+") or a.email
    end
    if a.provider == "gmail" then password = password:gsub(" ", "") end
    return { host = host, port = custom and a.port or 993, user = user, password = password, timeout_ms = 15000 }
end

-- 每个会话至多一轮待取结果，收信和连接测试共用这张表判断忙碌并取消兜底定时器。
local waiting = {}
local function cancel(session)
    local watch = waiting[session]
    if watch then watch.timer:cancel(); waiting[session] = nil end
end
local function close(session)
    if session then cancel(session); session:close() end
end
local function check(session, watch, expired)
    if waiting[session] ~= watch then return end
    local result, err = session:poll()
    if not result and not err and not expired then return end
    cancel(session)
    if not result then err = err or "timeout" end
    watch.done(result, err)
end
local function await(session, done)
    local watch = { done = done }
    waiting[session] = watch
    -- 原生事件只负责唤醒，队列满丢事件时仍取最后一次结果。
    watch.timer = island.after(16000, function() check(session, watch, true) end)
end
island.on("island.mail.ready", function()
    for session, watch in pairs(waiting) do check(session, watch) end
end)

local errors = {
    auth = "登录被拒，请检查授权码和 IMAP 开关", invalid = "请检查收信设置",
    secret = "无法读取授权码，请重新填写", timeout = "连接超时", network = "网络连接失败",
    tls = "TLS 握手失败，请检查证书和端口", mailbox = "已登录，无法打开收件箱",
    mark_read = "无法同步已读，请检查邮箱权限",
    protocol = "IMAP 响应异常", unavailable = "无法启动收信服务，请重载插件",
}
local function problem(err) return errors[err] or "连接中断，请重试" end

-- 表单只接收布尔结果，失败文案仅用本地错误码映射，不回显服务端原文或凭据。
local test_labels = { "测试连接", "连接成功" }
local function test(a, secret, done)
    local password = secret("password")
    if not password then test_labels[3] = errors.secret; return false end
    local session, err = mail.test(options(a, password))
    if not session then test_labels[3] = problem(err); return false end
    await(session, function(result, reason)
        session:close()
        if not result then test_labels[3] = problem(reason) end
        done(result ~= nil)
    end)
    return function() close(session) end
end

local function fixed(a) return not not a.password end
local custom = { provider = "custom" }
local accounts = f.entities {
    key = "accounts", title = "邮箱账号", add_label = "添加邮箱", toggleable = true,
    item = function(a)
        return { title = a.email or "请检查邮箱地址", icon = "Mail",
            subtitle = hosts[a.provider] or a.host or "请检查服务器" }
    end,
    editor = f.form { title = "收信设置", test = test, test_labels = test_labels, fields = {
        -- 已保存的凭据不能随表单改动发送到另一台服务器。
        f.select("provider", "邮箱服务", { options = choices, disabled_when = fixed }),
        f.text("email", "邮箱地址", { required = true, placeholder = "name@example.com", validate = function(v)
            if not v:match("^[^@%s%c]+@[^@%s%c]+$") or #v > 320 then return "请填写完整邮箱地址" end
        end }),
        f.text("host", "IMAP 服务器", { visible_when = custom, disabled_when = fixed, required = true,
            placeholder = "imap.example.com", validate = function(v)
                if not v:match("^[%w.%-]+$") or v:find("%.%.") or v:match("^%.") or v:match("%.$") then
                    return "只填写服务器域名或 IPv4 地址，端口在下方设置"
                end
            end }),
        f.number("port", "TLS 端口", { visible_when = custom, disabled_when = fixed, default = 993, min = 1, max = 65535, step = 1 }),
        f.text("username", "登录名（可选）", { placeholder = "按邮箱服务自动填写" }),
        f.secret("password", "授权码或应用专用密码", { required = true }),
    } },
}
island.preferences { mount = f.page { tabs = {
    { id = "mail", title = "收信", children = {
        accounts, island.prefs.settings_section { keys = { "unread_only", "code_only", "interval" } },
        island.prefs.section { title = "各邮箱操作步骤", collapsible = true, children = {
            island.prefs.row { title = "QQ 邮箱（imap.qq.com）", description = "① 网页登录 mail.qq.com → 设置 → 账户；② 在「POP3/IMAP/SMTP/Exchange/CardDAV/CalDAV 服务」中开启 IMAP/SMTP；③ 按提示用手机发送短信验证，记下 16 位授权码；④ 回到插件点「添加邮箱」，服务选「QQ 邮箱」，邮箱填完整地址，密码填授权码（不是 QQ 密码）；⑤ 点「测试连接」，成功后保存。" },
            island.prefs.row { title = "网易 163 邮箱（imap.163.com）", description = "① 网页登录 mail.163.com → 设置 → POP3/SMTP/IMAP；② 开启「IMAP/SMTP 服务」，按页面提示完成手机验证；③ 复制页面显示的授权密码；④ 插件服务选「网易 163」，密码填授权密码（不是邮箱登录密码），测试连接后保存。" },
            island.prefs.row { title = "网易 126 邮箱（imap.126.com）", description = "① 网页登录 mail.126.com → 设置 → POP3/SMTP/IMAP；② 开启「IMAP/SMTP 服务」并完成手机验证；③ 复制授权密码；④ 插件服务选「网易 126」，密码填授权密码，测试连接后保存。" },
            island.prefs.row { title = "腾讯企业邮箱（imap.exmail.qq.com）", description = "① 网页登录 exmail.qq.com → 设置 → 客户端设置，确认开启 IMAP/SMTP；② 如管理员限制第三方客户端，请先在管理后台允许，或在「安全设置」生成客户端专用密码；③ 插件服务选「腾讯企业邮箱」，邮箱填完整地址，密码填客户端专用密码或授权码；④ 测试连接后保存。" },
            island.prefs.row { title = "Google · Gmail（imap.gmail.com）", description = "① 在 Google 账户「安全性」中开启两步验证；② 搜索「应用专用密码」并新建一个（如选「邮件」「其他」），复制 16 位密码；③ Gmail 网页版 → 设置 → 转发和 POP/IMAP，确认「IMAP 访问」为已启用；④ 插件服务选「Google · Gmail」，密码填应用专用密码（可保留分组空格），测试连接后保存。仅允许 OAuth 登录的组织账号不适用。" },
            island.prefs.row { title = "Apple · iCloud（imap.mail.me.com）", description = "① 在 Apple 账户「登录与安全 → App 专用密码」生成专用密码（需开启双重认证）；② 确认 iCloud 设置中已开启「邮件」；③ 插件服务选「Apple · iCloud」，密码填 App 专用密码；④ 登录名默认取 @ 前部分，若使用别名或自定义域请填写完整登录名；⑤ 测试连接后保存。" },
            island.prefs.row { title = "自定义 IMAP", description = "① 确认服务器支持标准 IMAP 登录和直接 TLS（常见端口 993）；② 在服务商后台取得域名或 IPv4、登录名和密码或授权码；③ 插件服务选「自定义 IMAP」，填写 IMAP 服务器、TLS 端口、登录名（可选）、邮箱和密码；④ 测试连接成功后保存，更换服务器请新增账号。" },
        } },
        island.prefs.row { title = "阅读与提醒",
            description = "每个账号预览最近 12 封。首次收信时已有的邮件不亮红点，不改动邮箱。默认只显示未读邮件：打开邮件或成功复制验证码后从本机列表隐藏，并将该封邮件同步为已读；关闭「只显示未读」后显示最近邮件（含已读）。开启「只显示验证码」后普通邮件不显示也不弹窗，仅保留带验证码的邮件。" },
        island.prefs.row { title = "删除通知与账号",
            description = "在收件箱列表或邮件详情点垃圾桶图标，会直接删除这条邮件通知并从本机列表隐藏，不会删除邮箱服务器里的邮件，也不会改动邮箱里的已读状态。在「邮箱账号」列表点账号右侧的删除按钮可删除邮箱账号，并一并清除已保存的授权码。" },
    } },
} } }

local boxes, scope, alerts = {}, 0, {}
local act, timer, current, unread_only
local publish, refresh, start

local function box_of(row)
    for _, box in ipairs(boxes) do
        if row.account and box.a == row.account then return box end
    end
end

-- 宿主主动结束和插件撤回共用清理逻辑，旧回调不能清掉同渠道的新提醒。
local function dismiss(kind, ended)
    local entry = alerts[kind]
    if not entry or (ended and entry ~= ended) then return end
    alerts[kind] = nil
    if entry.timer then entry.timer:cancel() end
    if not ended then entry.handle:dismiss() end
end

local function retract(row)
    local kind = row.code and "code" or "newmail"
    if alerts[kind] and alerts[kind].key == row.key then dismiss(kind) end
end

-- 首次接入和 UID 有效期变化时以最新 UID 为起点。重启后仍能看到离线期间的新信。
local function load_reads(box, rows)
    local fields, seen = {}, {}
    box.saved = mail.read_state(box.key)
    for n in (box.saved or ""):gmatch("%d+") do fields[#fields + 1] = tonumber(n) end
    if fields[1] == rows.validity then
        box.baseline, box.muted = fields[2], fields[3]
        for i = 4, #fields do seen[fields[i]] = true end
        for _, row in ipairs(rows) do row.seen = seen[row.uid] end
    else
        box.baseline = rows[1] and rows[1].uid or 0
        box.muted = box.baseline
    end
end

-- 普通信按 UID 整段静默，验证码只记实际读过的那封。保留 IMAP 未读标志，避免静默变成写入。
local function apply_reads(box)
    if not box.high then return end
    local quiet = island.settings.code_only
    if quiet then box.muted = math.max(box.muted, box.high) end
    local fields = { box.rows.validity, box.baseline, box.muted }
    for _, row in ipairs(box.rows) do
        -- 开启静默时把尚在排队的已读改为本地处理，旧快照回来也不再提交。
        if quiet and row.pending then row.pending, row.seen = nil, true end
        if row.uid <= (row.code and box.baseline or box.muted) then row.seen = true
        elseif row.seen then fields[#fields + 1] = row.uid end
    end
    local data = table.concat(fields, ":")
    -- 不覆盖无法读取的原记录；存盘失败仍可使用本轮的本机已读。
    if box.saved and data ~= box.saved then
        box.saved = mail.read_state(box.key, data)
    end
end

local function flagged(row) return row.unread and not row.seen end

local function read(row)
    retract(row)
    if not row.unread then return end
    local box = box_of(row)
    if not box then return end
    if island.settings.code_only then
        row.seen = true
        apply_reads(box)
    else
        -- 先消除红点；收信占用连接时，由该账号的下一份快照继续提交。
        row.unread, row.pending = false, true
        start(box, false, row)
    end
end

local function dismiss_mail(row)
    retract(row)
    -- 只撤回本机通知，不发送 IMAP 请求，也不取消此前阅读排队的已读同步。
    row.dismissed, row.seen = true, true
    if current == row then current = nil end
    local box = box_of(row)
    if box then apply_reads(box) end
    publish()
end

local function feedback(ok)
    return p.feedback { kind = ok and "success" or "error", title = ok and "验证码已复制" or "复制失败，请重试" }
end

local function copy(row)
    local ok, written = pcall(clipboard.write, row.code)
    local copied = ok and written
    if copied then read(row) end
    row.mark = copied and "Check" or "Warning"
    publish()
    island.alert { id = "copied", channel = "feedback", view = feedback(copied) }
end

local function code_button(row)
    if not row.code then return nil end
    -- 混合码可能含多个宽字母，给 8 位验证码、图标和内边距预留完整宽度。
    local wide = #row.code > 6 or row.code:find("%a")
    return ui.button(ui.hstack { spacing = 4, padding = { x = 6 },
        ui.text(row.code, { style = wide and "caption" or "label", color = mint, shrink = false }),
        ui.symbol(row.mark or "Copy", { size = 15, color = row.mark == "Warning" and color.warning or mint }),
    }, function() copy(row) end, { key = "copy:" .. row.key, accent = mint, frame = { w = wide and 120 or nil, h = 36 }, shrink = false,
        accessible_name = "复制验证码 " .. row.code })
end

local function delete_button(row)
    return ui.button(ui.symbol("Delete", { size = 16, color = color.secondary }), function()
        dismiss_mail(row)
    end, { key = "delete:" .. row.key, accessible_name = "删除邮件通知",
        frame = { w = 36, h = 36 }, shrink = false })
end

local function banner(row)
    local label = row.code and "验证码" or "新邮件"
    local tint = row.code and mint or blue
    return {
        compact = { leading = logo(row.account.provider, 22), trailing = ui.text(label, { color = tint }) },
        expanded = { size = "m", leading = logo(row.account.provider, 44),
            center = ui.hstack { spacing = 6, frame = { w = "fill" },
                p.titles(row.sender, row.address ~= "" and row.address or row.account.email),
                ui.spacer(), code_button(row),
            },
            bottom = ui.text(row.code and "点击复制验证码" or row.subject, { lines = 2, color = color.secondary }) },
    }
end

local function notify(row)
    local kind = row.code and "code" or "newmail"
    dismiss(kind)
    local entry = { key = row.key }
    alerts[kind] = entry
    entry.handle = island.alert { id = row.key, channel = kind, view = banner(row), accent = row.code and mint or blue,
        duration = row.code and 10 or 4, on_click = row.code and function() copy(row) end,
        on_end = function() dismiss(kind, entry) end }
    -- 验证码主动撤回，避免自然超时后留在宿主的待阅列表。
    if row.code then
        entry.timer = island.after(8000, function() if alerts[kind] == entry then dismiss(kind) end end)
    end
end

local function stamp(row)
    if row.time > 0 and row.time < 4102444800 then return os.date("%m-%d %H:%M", row.time) end
    return ""
end

local function list(s)
    local pages = { key = "mail:" .. s.scope }
    for i = 1, math.min(#s.rows, 16), 2 do
        local page = { key = "page:" .. i, spacing = 8, frame = { w = "fill" } }
        for j = i, math.min(i + 1, #s.rows) do
            local row = s.rows[j]
            local item = ui.hstack { spacing = 8, padding = { x = 10 }, frame = { w = "fill" },
                logo(row.account.provider, 22, flagged(row)),
                ui.vstack { align = "start", spacing = 2, frame = { w = "fill" },
                    ui.hstack { spacing = 4, frame = { w = "fill" },
                        ui.text(row.sender), ui.spacer(),
                        ui.text(stamp(row), { color = color.secondary, style = "caption", shrink = false }),
                    },
                    ui.text(row.subject, { style = "subtitle", color = color.secondary }),
                },
            }
            page[#page + 1] = ui.hstack { spacing = 6, frame = { w = "fill" },
                ui.button(item, function()
                    read(row)
                    current = row
                    publish()
                end, { key = "open:" .. row.key, frame = { w = "fill", h = 46 },
                    accessible_name = (flagged(row) and "未读，" or "") .. "阅读 " .. row.sender .. "，" .. row.subject }),
                code_button(row),
                delete_button(row),
            }
        end
        pages[#pages + 1] = ui.vstack(page)
    end
    return #pages > 1 and ui.pager(pages) or pages[1]
end

local function circle(key, symbol, label, click, loading)
    return ui.button(ui.symbol(symbol, { size = 16 }), click, { key = key, accessible_name = label,
        frame = { w = 36, h = 36 }, shrink = false, loading = loading })
end

local function address(label, value, name)
    return ui.hstack { spacing = 6,
        ui.text(label, { style = "caption", color = color.secondary, shrink = false }),
        ui.text(value, { truncate = "middle", layout_priority = 1 }),
        name and name ~= value and ui.text(name, { style = "caption", color = color.secondary }) or nil,
    }
end

local function view(s)
    local icon = logo(s.provider, 22, s.unread, "mail")
    local expanded
    local row = s.current
    if row then
        -- 宿主会分别垂直居中三栏；统一栏高后，返回按钮、图标和标题才能贴齐同一上沿。
        local header = { h = 58 }
        expanded = { size = "xl",
            -- 左栏 64 DIP 容纳返回按钮和图标，按钮与正文齐左，标题与收发地址齐左。
            leading = ui.hstack { frame = header, align = "start", spacing = 6,
                circle("back", "ChevronLeft", "返回收件箱", function() current = nil; publish() end),
                logo(row.account.provider, 22, nil, "mail"),
            },
            -- 右栏最多 88 DIP，放时间和删除按钮；验证码在中栏优先保留宽度。
            center = ui.hstack { frame = { w = "fill", h = 58 }, spacing = 6,
                ui.vstack { frame = { w = "fill", h = 58 }, align = "start", spacing = 2,
                    ui.text(row.subject, { style = "title" }),
                    address("发件人", row.address ~= "" and row.address or row.sender, row.sender),
                    address("收件人", row.recipient ~= "" and row.recipient or row.account.email),
                },
                code_button(row),
            },
            trailing = ui.vstack { frame = header, align = "end", spacing = 4,
                ui.text(stamp(row), { style = "caption", color = color.secondary, padding = { top = 4 } }),
                delete_button(row),
            },
            bottom = ui.scroll_text(row.body, { key = "body:" .. row.key }),
        }
    else
        local bottom = list(s)
        local center = p.titles(s.title, s.status)
        if s.multiple then
            -- 右栏最多 88 DIP，只容纳两个圆钮。切换放在中栏末尾，长邮箱名优先截断。
            center = ui.hstack { frame = { w = "fill" }, spacing = 4, center, ui.spacer(),
                circle("next", "ChevronRight", "切换邮箱", function()
                    scope = (scope + 1) % (#boxes + 1)
                    publish()
                end) }
        end
        local actions = s.empty and ui.button(ui.text("添加邮箱"), island.open_settings,
            { key = "settings", frame = { w = 88, h = 36 } }) or ui.hstack { spacing = 12,
            circle("refresh", "Refresh", "立即收信", function() refresh(true) end, s.loading),
            circle("settings", "Settings", "邮箱设置", island.open_settings),
        }
        expanded = { size = bottom and "l" or "s", leading = logo(s.provider, 44, s.unread, "mail"),
            center = center, trailing = actions, bottom = bottom }
    end
    return { active = s.unread, minimal = icon, compact = { leading = icon, vertical = icon }, expanded = expanded }
end

function publish()
    local selected = boxes[scope] or (#boxes == 1 and boxes[1])
    local s = { scope = scope, rows = {}, unread = false, current = current, empty = #boxes == 0, multiple = #boxes > 1,
        title = selected and selected.a.email or "收件箱", provider = selected and selected.a.provider }
    local codes_only = island.settings.code_only
    for _, box in ipairs(boxes) do
        if box.loading then s.loading = true end
        if not selected or box == selected then
            s.problem = box.problem or s.problem
            if box.high and not box.saved then s.problem = s.problem or "本机已读未保存" end
            for _, row in ipairs(box.rows) do
                if not row.dismissed and (not codes_only or row.code)
                    and (not unread_only or flagged(row)) then
                    s.rows[#s.rows + 1] = row
                    if flagged(row) then s.unread = true end
                end
            end
        end
    end
    if not selected then
        table.sort(s.rows, function(a, b)
            if a.time ~= b.time then return a.time > b.time end
            if a.uid ~= b.uid then return a.uid > b.uid end
            return a.key < b.key
        end)
    end
    local empty_text
    if unread_only then
        empty_text = codes_only and "暂无未读验证码" or "暂无未读邮件"
    else
        empty_text = codes_only and "暂无验证码" or "暂无邮件"
    end
    s.status = s.empty and "请添加或启用邮箱" or s.problem or (s.loading and "正在收信…")
        or (#s.rows == 0 and empty_text or (s.unread and "有未读邮件" or "暂无新邮件"))
    if act then act:set { inbox = s }
    else
        act = island.activity { id = "inbox", channel = "inbox", accent = blue,
            state = { inbox = s }, view = function(state) return view(state.inbox) end }
    end
end

local function merge(box, rows)
    local known, fresh, pending = {}, nil, nil
    local changed = #rows ~= #box.rows
    for _, row in ipairs(box.rows) do known[row.uid] = row end
    -- 红点沿用首次接入的起点；弹窗只看本次运行中新到的邮件，重连、删信都不回退。
    local same = box.rows.validity == rows.validity
    if not same then load_reads(box, rows) end
    local high = same and box.high
    local top = high or box.muted
    for i, row in ipairs(rows) do
        local old = same and known[row.uid]
        if old then
            -- 收信中的旧快照不能点亮刚清除的红点。服务器确认后，其他客户端的改动再次生效。
            if not row.unread then old.pending = nil; retract(old) end
            if old.pending then pending = old end
            local unread = row.unread and not old.pending
            if old.unread ~= unread then old.unread, changed = unread, true end
            rows[i], known[row.uid] = old, nil
        else
            row.account = box.a
            row.key = box.a.id .. ":" .. rows.validity .. ":" .. row.uid
            changed = true
            if high and row.uid > high and row.unread and (not fresh or (row.code and not fresh.code)) then fresh = row end
        end
        top = math.max(top, row.uid)
    end
    for _, old in pairs(known) do
        if current == old then current = nil end
        retract(old)
    end
    box.high, box.rows = top, rows
    if changed or not same then apply_reads(box) end
    if fresh and flagged(fresh) then notify(fresh) end
    return changed, pending
end

local function receive(box, result, err)
    local visible = box.loading or box.problem
    box.loading, box.blocked, box.problem = nil, nil, nil
    if result then
        local changed, pending = merge(box, result)
        -- 同一连接串行提交，合并后仍在当前 UID 有效期内的邮件才可重试。
        if pending then start(box, false, pending) end
        if not changed and not visible then return end
    else
        close(box.session)
        box.session = nil
        box.blocked = err == "auth" or err == "secret" or err == "invalid"
        box.problem = problem(err)
        -- 刷新失败保留可读邮件，标明是上次结果；相同故障不反复刷新界面。
        if err == "mark_read" then
            -- 服务器明确拒绝写入时恢复红点，避免反复尝试只读邮箱。
            for _, row in ipairs(box.rows) do
                if row.pending then row.pending, row.unread = nil, true end
            end
        elseif #box.rows > 0 then
            box.problem = box.problem .. " · 显示上次结果"
        end
        if visible == box.problem then return end
    end
    publish()
end

function start(box, manual, mark)
    if waiting[box.session] or (box.blocked and not manual) then return end
    local a = box.a
    if box.session then
        local ok
        if mark then ok = box.session:mark_read(box.rows.validity, mark.uid)
        else ok = box.session:refresh() end
        if not ok then close(box.session); box.session = nil end
    end
    if not box.session then
        local ok, password = pcall(island.secrets.get, a.password)
        if not ok or not password then return receive(box, nil, "secret") end
        local opts = options(a, password)
        local session, err = mail.open(opts)
        if not session then return receive(box, nil, err) end
        -- 同一条配置更换登录名也要重新建立起点，换授权码则沿用。
        box.key = table.concat({ a.id, opts.host, opts.port, opts.user }, "\0")
        box.session = session
    end
    box.loading = manual or not box.rows.validity
    await(box.session, function(result, err) receive(box, result, err) end)
end

function refresh(manual)
    for _, box in ipairs(boxes) do start(box, manual) end
    if manual then publish() end
end

local function stop()
    if timer then timer:cancel(); timer = nil end
    for _, box in ipairs(boxes) do close(box.session) end
    for kind in pairs(alerts) do dismiss(kind) end
    boxes, scope, current = {}, 0, nil
end

local function configure(cfg)
    local active, changed = {}, not act
    local filter_changed = unread_only ~= cfg.unread_only
    unread_only = cfg.unread_only
    for _, a in ipairs(cfg.accounts) do
        if type(a) == "table" and a.enabled ~= false and type(a.id) == "string" and type(a.email) == "string" then
            active[#active + 1] = { a = a, rows = {} }
            local old = boxes[#active]
            for _, key in ipairs { "id", "provider", "host", "port", "email", "username", "password" } do
                if not old or old.a[key] ~= a[key] then changed = true; break end
            end
        end
    end
    if changed or #active ~= #boxes then
        stop()
        boxes = active
        refresh(true)
    else
        -- 只改提醒或间隔时保留连接、收信水位与当前详情，立即撤回普通邮件提醒。
        if timer then timer:cancel() end
        if cfg.code_only then
            dismiss("newmail")
            for _, box in ipairs(boxes) do apply_reads(box) end
        end
        -- 切换列表范围时恢复临时隐藏的行；本机已读仍由 seen 保留。
        if filter_changed then
            for _, box in ipairs(boxes) do
                for _, row in ipairs(box.rows) do row.dismissed = nil end
            end
        end
        if current and ((cfg.code_only and not current.code)
            or (filter_changed and unread_only and not flagged(current))) then
            current = nil
        end
        publish()
    end
    if #boxes > 0 then timer = island.every(cfg.interval * 1000, refresh) end
end

island.preview(function(r)
    local row = { key = "demo", sender = "云端相册", subject = "登录验证码", account = { email = "demo@example.com" },
        address = "login@example.com", time = os.time(), unread = true, code = "028641" }
    local note = { key = "note", sender = "小林", subject = "周末的骑行路线", address = "lin@example.com",
        account = row.account, time = row.time - 3600 }
    if r.channel == "inbox" then
        return { accent = blue, view = view { rows = { row, note }, title = "收件箱", status = "有未读邮件",
            scope = 0, unread = true } }
    elseif r.channel == "newmail" then return { accent = blue, view = banner(note) }
    elseif r.channel == "code" then return { accent = mint, view = banner(row) }
    elseif r.channel == "feedback" then return { accent = mint, view = feedback(true) } end
end)
island.on("presentation", function(id, mode)
    if id == "inbox" and mode ~= "expanded" and current then current = nil; publish() end
end)
island.on("settings", configure)
island.on("unload", function()
    stop()
    for session in pairs(waiting) do close(session) end
    if act then act:finish() end
end)
configure(island.settings)
