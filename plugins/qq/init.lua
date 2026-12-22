--[[
==IslandPlugin==
@id          qq
@name        QQ 消息
@description 分别设置好友、群、频道、新邮件和运营提醒，调节提醒时长，点企鹅查看积压通知。支持诊断和修复 Windows 通知通道
@version     0.2.8
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        qq.store/icon.png
@tags        消息 QQ
==/IslandPlugin==

==Settings==
message = { type = "toggle", label = "好友消息", default = true }
group = { type = "toggle", label = "群消息", default = true, description = "包括群聊中的 @我 消息。" }
guild = { type = "toggle", label = "频道消息", default = true, description = "包括频道私信、@我 消息和发言邀请。" }
mail = { type = "toggle", label = "新邮件提醒", default = true }
campaign = { type = "toggle", label = "运营活动提醒", default = true }
hide_content = { type = "toggle", label = "隐私模式", default = false, description = "新提醒保留头像和标题，正文显示为「有新消息」。展开积压通知仍可查看原文。" }
alert_duration = { type = "slider", label = "提醒时长", default = 3, min = 1, max = 30, step = 1, unit = "秒", description = "调整后续横幅和强提醒的停留时间。轻提示固定显示 1.5 秒。" }
==/Settings==

==Channels==
inbox = { label = "积压通知", kind = "activity", resident = "on_demand" }
message = { label = "好友消息", kind = "alert", level = "banner" }
group = { label = "群消息", kind = "alert", level = "banner" }
guild = { label = "频道消息", kind = "alert", level = "banner" }
mail = { label = "新邮件提醒", kind = "alert", level = "banner" }
campaign = { label = "运营活动提醒", kind = "alert", level = "banner" }
==/Channels==
]]
local ffi = require "ffi"
local bit = require "bit"
local ui = island.ui
local p = require "island.presentation"
local probe = require "qq_probe"

ffi.cdef [[
  typedef void *HWND;
  typedef void *HANDLE;
  typedef struct { int32_t left, top, right, bottom; } RECT;
  typedef struct {
    uint32_t length, flags, showCmd;
    int32_t minX, minY, maxX, maxY;
    RECT normal;
  } WINDOWPLACEMENT;
  HWND __stdcall FindWindowExW(HWND parent, HWND after, const uint16_t *cls, const uint16_t *title);
  HWND __stdcall GetWindow(HWND hwnd, uint32_t cmd);
  HWND __stdcall GetForegroundWindow(void);
  int32_t __stdcall GetWindowLongW(HWND hwnd, int index);
  int __stdcall GetWindowPlacement(HWND hwnd, WINDOWPLACEMENT *placement);
  int __stdcall IsWindow(HWND hwnd);
  int __stdcall IsWindowVisible(HWND hwnd);
  int __stdcall IsIconic(HWND hwnd);
  int __stdcall IsHungAppWindow(HWND hwnd);
  int __stdcall ShowWindow(HWND hwnd, int cmd);
  int __stdcall BringWindowToTop(HWND hwnd);
  int __stdcall SetForegroundWindow(HWND hwnd);
  int __stdcall AllowSetForegroundWindow(uint32_t pid);
  uint32_t __stdcall GetWindowThreadProcessId(HWND hwnd, uint32_t *pid);
  uint32_t __stdcall GetCurrentThreadId(void);
  int __stdcall AttachThreadInput(uint32_t attach, uint32_t to, int enable);
  HANDLE __stdcall OpenProcess(uint32_t access, int inherit, uint32_t pid);
  int __stdcall QueryFullProcessImageNameW(HANDLE process, uint32_t flags, uint16_t *path, uint32_t *size);
  int __stdcall CloseHandle(HANDLE handle);
  int32_t __stdcall DwmGetWindowAttribute(HWND hwnd, uint32_t attr, void *value, uint32_t size);
]]
local kernel = ffi.load("kernel32")
local user32 = ffi.load("user32")
local dwmapi = ffi.load("dwmapi")

local function wide_literal(text)
  local wide = ffi.new("uint16_t[?]", #text + 1)
  for i = 1, #text do wide[i - 1] = text:byte(i) end
  return wide
end

local window_classes = { wide_literal("Chrome_WidgetWin_1"), wide_literal("TXGuiFoundation") }
local pid_box, cloaked = ffi.new("uint32_t[1]"), ffi.new("uint32_t[1]")
local path_buf, path_len = ffi.new("uint16_t[1024]"), ffi.new("uint32_t[1]")
local placement = ffi.new("WINDOWPLACEMENT")
placement.length = ffi.sizeof(placement)

local function is_qq_exe(pid)
  if pid == 0 then return false end
  local proc = kernel.OpenProcess(0x1000, 0, pid)
  if proc == nil then return false end
  path_len[0] = 1024
  local ok = kernel.QueryFullProcessImageNameW(proc, 0, path_buf, path_len) ~= 0
  kernel.CloseHandle(proc)
  local n = ok and path_len[0] or 0
  return n >= 7 and (path_buf[n - 7] == 92 or path_buf[n - 7] == 47)
    and bit.bor(path_buf[n - 6], 0x20) == 113 and bit.bor(path_buf[n - 5], 0x20) == 113
    and path_buf[n - 4] == 46 and bit.bor(path_buf[n - 3], 0x20) == 101
    and bit.bor(path_buf[n - 2], 0x20) == 120 and bit.bor(path_buf[n - 1], 0x20) == 101
end

-- 按桌面 Z 序自顶向下筛选已可见的 QQ 窗口，绝不触碰未显示的预加载池窗口或悬浮工具窗。
local function find_qq_window(allow_iconic)
  local pids, fallback, fallback_pid = {}
  for _, cls in ipairs(window_classes) do
    local hwnd = nil
    while true do
      hwnd = user32.FindWindowExW(nil, hwnd, cls, nil)
      if hwnd == nil then break end
      if user32.IsWindowVisible(hwnd) ~= 0 and user32.GetWindow(hwnd, 4) == nil
          and bit.band(user32.GetWindowLongW(hwnd, -16), 0x08000000) == 0
          and bit.band(user32.GetWindowLongW(hwnd, -20), 0x08000080) == 0
          and user32.IsHungAppWindow(hwnd) == 0 then
        cloaked[0] = 0
        dwmapi.DwmGetWindowAttribute(hwnd, 14, cloaked, 4)
        if cloaked[0] == 0 and user32.GetWindowPlacement(hwnd, placement) ~= 0
            and placement.normal.right - placement.normal.left >= 260
            and placement.normal.bottom - placement.normal.top >= 300 then
          pid_box[0] = 0
          user32.GetWindowThreadProcessId(hwnd, pid_box)
          local pid = pid_box[0]
          local match = pids[pid]
          if match == nil then match = is_qq_exe(pid); pids[pid] = match end
          if match then
            if user32.IsIconic(hwnd) == 0 then return hwnd, pid end
            if allow_iconic and not fallback then fallback, fallback_pid = hwnd, pid end
          end
        end
      end
    end
  end
  return fallback, fallback_pid
end

local function raise_window(hwnd)
  if hwnd == nil or user32.IsWindow(hwnd) == 0 or user32.IsHungAppWindow(hwnd) ~= 0 then return false end
  if user32.IsIconic(hwnd) ~= 0 then user32.ShowWindow(hwnd, 9) end
  if user32.GetForegroundWindow() == hwnd then return true end
  user32.BringWindowToTop(hwnd)
  user32.SetForegroundWindow(hwnd)
  if user32.GetForegroundWindow() == hwnd then return true end
  local fg = user32.GetForegroundWindow()
  local cur = kernel.GetCurrentThreadId()
  local fg_tid = (fg ~= nil and user32.IsHungAppWindow(fg) == 0) and user32.GetWindowThreadProcessId(fg, nil) or 0
  local attached = fg_tid ~= 0 and fg_tid ~= cur and user32.AttachThreadInput(cur, fg_tid, 1) ~= 0
  user32.BringWindowToTop(hwnd)
  user32.SetForegroundWindow(hwnd)
  if attached then user32.AttachThreadInput(cur, fg_tid, 0) end
  return user32.GetForegroundWindow() == hwnd
end

local focus_timer
local focus_delays = { 240, 140, 220, 400, 500 }

local function schedule_focus(step)
  focus_timer = island.after(focus_delays[step], function()
    focus_timer = nil
    user32.AllowSetForegroundWindow(0xFFFFFFFF)
    local hwnd, pid = find_qq_window(step >= 2)
    if hwnd ~= nil then
      user32.AllowSetForegroundWindow(pid)
      if raise_window(hwnd) and step >= 2 then return end
    end
    if step < #focus_delays then schedule_focus(step + 1) end
  end)
end

local function bind_activate(activate, channel)
  if not activate then return nil end
  return function()
    user32.AllowSetForegroundWindow(0xFFFFFFFF)
    if not activate() then return end
    -- 新邮件提醒会打开网页邮箱，不将 QQ 聊天窗口覆盖到浏览器上方。
    if channel ~= "mail" then
      local hwnd, pid = find_qq_window(false)
      if hwnd ~= nil then
        user32.AllowSetForegroundWindow(pid)
        raise_window(hwnd)
      end
      if focus_timer then focus_timer:cancel(); focus_timer = nil end
      schedule_focus(1)
    end
    return true
  end
end
local icon, mail = "qq.store/icon.png", "qq.store/mail.png"
local function images(source)
  -- 邮箱保留应用图标的圆角方形，避免圆形头像裁掉信封四角。
  local function image(size)
    return ui.image(source, { size = size, corner = source == mail and size / 4 or size / 2,
      fit = "cover", fallback = icon })
  end
  return { small = image(22), list = image(30), large = image(48) }
end
local qq, envelope = images(icon), images(mail)

local chats = { ["1"] = "message", ["2"] = "group", ["4"] = "guild" }
local function classify(item)
  -- QQNT 的协议路由优先于文本布局；@我 跟随原会话。
  local route = item.activation
  if route then
    if route.subcmd == "openEmail" then return "mail" end
    if route.subcmd == "openGuildMsg" or route.subcmd == "openGuildVoiceMic" then return "guild" end
    if chats[route.chattype] then return chats[route.chattype] end
  end
  local texts = item.texts
  -- QQNT 的海报只有正文图和一段文字，聊天头像不算正文图。
  if item.has_inline_image and #texts <= 1 then return "campaign" end
  if texts[1] and texts[1]:match("^新邮件来自 .") then return "mail" end
  -- 频道发言邀请的协议在「去发言」子按钮上，整条通知只有固定的三段式文案。
  if texts[1] == "频道私信" or (#texts == 3 and texts[2] == "轮到你发言啦，"
      and texts[3] == "快回到房间开麦发言吧~") then return "guild" end
  if #texts == 3 and texts[3] ~= "" then return "group" end
  -- shortcut: 无路由的双段群消息、纯文字活动可能与私聊相同，确认稳定标记后再细分。
  return "message"
end

-- 只识别 QQ 附在标题或正文开头的标记，普通聊天里提到「@我」不计入。
local prefix, blue = "^%[有人@我%]%s*", "#73CBFF"
local function notification(item, channel)
  local texts = item.texts
  local title = texts[1] or ""
  local body
  if channel == "campaign" then
    title, body = "运营活动提醒", title ~= "" and title or "QQ 有新活动"
  elseif channel == "group" and #texts == 3 and texts[3] ~= "" then
    -- 三段式群消息依次是发送者、正文、群名；其他布局保留全部正文。
    title, body = title ~= "" and title .. " · " .. texts[3] or texts[3], texts[2]
  else
    body = table.concat(texts, " ", 2)
  end
  if title == "" then title = "QQ" end
  if body == "" then body = "收到一条新消息" end
  local photo = channel == "mail" and envelope or item.avatar and images { bytes = item.avatar } or qq
  return { id = item.id, channel = channel, title = title, body = body,
    activate = bind_activate(item.activate, channel), photo = photo,
    mention = channel ~= "mail" and (title:find(prefix) or body:find(prefix)) }
end

local function message(row)
  local body = island.settings.hide_content and "有新消息" or row.body
  return {
    compact = { leading = row.photo.small, trailing = ui.text(row.title) },
    expanded = { size = "s", leading = row.photo.large, center = p.titles(row.title, body) },
  }
end

local pending, sequence = {}, 0
local inbox, publish

local function remove(id)
  for i, row in ipairs(pending) do
    if row.id == id then return table.remove(pending, i) end
  end
end

local function entry(row)
  local function ignore()
    if remove(row.id) then publish() end
  end
  local title = row.mention and row.title:gsub(prefix, "") or row.title
  local body = row.mention and row.body:gsub(prefix, "") or row.body
  local name = row.mention and title .. "，提到我" or title
  local content = ui.hstack { frame = { w = "fill" }, padding = { x = 10 }, spacing = 8,
    row.photo.list, ui.vstack { frame = { w = "fill" }, align = "start", spacing = 1,
      ui.hstack { spacing = 4, ui.text(title), row.mention and ui.text("@我", { color = blue, shrink = false }) or nil },
      ui.text(body, { style = "caption", color = p.color.secondary }) },
    ui.text(row.time, { style = "caption", color = p.color.secondary, shrink = false }) }
  if row.activate then
    content = ui.button(content, function()
      -- Windows 接受原通知动作后才移出积压，失败时保留供重试。
      if row.activate() then ignore() end
    end, { key = "open:" .. row.id, accessible_name = "打开 " .. name, frame = { w = "fill", h = 44 } })
  end
  return ui.hstack { frame = { w = "fill", h = 44 }, spacing = 8, content,
    ui.button(ui.symbol("Dismiss", { size = 14, color = p.color.secondary }), ignore,
      { key = "ignore:" .. row.id, accessible_name = "忽略 " .. name }) }
end

-- 各种停靠方向共用企鹅和红点；展开时按同一 Key 迁入卡片。
local badge = ui.zstack { key = "source", align = "end", frame = { w = "fit" }, qq.small,
  ui.progress(1, { color = p.color.destructive, frame = { w = 8, h = 8 } }) }
local function inbox_view(s)
  -- 分页器最多八页，汇总仍包括尚未补位的消息。
  local count, mentions, pages = #s.rows, 0, { key = "pages" }
  for _, row in ipairs(s.rows) do
    if row.mention then mentions = mentions + 1 end
  end
  local summary = { count .. " 条待处理" }
  if mentions > 0 then
    summary[2], summary[3] = " · ", { text = mentions .. " 条提到我", color = blue }
  end
  for first = 1, math.min(count, 16), 2 do
    pages[#pages + 1] = ui.vstack { key = "page:" .. first, spacing = 8, frame = { w = "fill" },
      entry(s.rows[first]), s.rows[first + 1] and entry(s.rows[first + 1]) }
  end
  return {
    active = true, compact = { leading = badge, vertical = badge }, minimal = badge,
    expanded = {
      size = count == 1 and "m" or "l", leading = ui.zstack { key = "source", qq.large },
      center = ui.vstack { align = "start", spacing = 2, ui.text("QQ 通知", { style = "title" }),
        ui.text(summary, { style = "subtitle", color = p.color.secondary }) },
      trailing = count > 1 and ui.button(ui.text("全部忽略"), function() pending = {}; publish() end,
        { key = "clear", frame = { w = 78, h = 36 }, accessible_name = "忽略岛上的全部积压通知" }) or nil,
      bottom = #pages > 1 and ui.pager(pages) or pages[1],
    },
  }
end

publish = function()
  if #pending == 0 then
    if inbox then inbox:finish(); inbox = nil end
  elseif inbox then
    inbox:set { rows = pending }
  else
    inbox = island.activity { id = "inbox", channel = "inbox", state = { rows = pending }, view = inbox_view }
  end
end

island.preview(function(request)
  local samples = {
    message = { "小林", "明天一起去骑车吗？" },
    group = { "小林", "明早八点在公园门口集合吧", "周末骑行群" },
    guild = { "城市骑行频道", "阿远：周末路线已更新" },
    mail = { "新邮件来自 小林", "周末骑行路线图" },
    campaign = { "春日骑行打卡活动开始了" },
  }
  if request.channel == "inbox" then
    local rows, times = {}, { "10:42", "10:41", "10:38", "10:36" }
    samples.group[1] = "[有人@我] 小林"
    for i, channel in ipairs { "group", "mail", "message", "guild" } do
      rows[i] = notification({ id = channel, texts = samples[channel], activate = function() end }, channel)
      rows[i].time = times[i]
    end
    return { view = inbox_view { rows = rows } }
  end
  local texts = samples[request.channel]
  return texts and { view = message(notification({ texts = texts }, request.channel)) }
end)

local alerts = {}
-- 同一 ID 只会在提醒或积压列表中出现，返回值表示列表是否需要刷新。
local function withdraw(id)
  local active = alerts[id]
  if not active then return remove(id) ~= nil end
  alerts[id] = nil
  active.handle:dismiss()
  return false
end

local function show(item)
  -- 静默测试也可能先于清理进入宿主快照。只认专用组和标签，不按聊天正文过滤。
  if item.group == probe.group and item.tag:match("^probe%-") then return false end
  local id, channel = item.id, classify(item)
  -- 同 ID 的更新可能改成已关闭的类型，旧提醒也要撤回。
  if not island.settings[channel] then return withdraw(id) end
  local row = notification(item, channel)
  sequence = sequence + 1
  -- 系统通知不提供发送时间，在接收时记录，不能用横幅结束或翻页的时间。
  row.sequence, row.time = sequence, os.date("%H:%M")
  -- 同一通知已在列表里时同步替换内容和动作；改类则重新走新渠道的开关。
  local previous = remove(id)
  if previous and previous.channel == channel then
    table.insert(pending, 1, row)
    return true
  end
  local duration = island.settings.alert_duration
  local handle = island.alert {
    id = id, channel = channel, view = message(row),
    -- 长横幅显示期间，给后续消息留出排队时间。
    duration = duration, ttl = math.max(10, duration * 2),
    on_click = row.activate,
    on_end = function(reason)
      alerts[id] = nil
      -- 只保留未处理的消息；用户关闭、渠道禁用或宿主隐藏时不补发。
      if channel ~= "campaign" and (reason == "timeout" or reason == "expired" or reason == "preempted") then
        -- 首条横幅可能晚于后续排队消息结束，按收到顺序倒排。
        local i = 1
        while pending[i] and pending[i].sequence > row.sequence do i = i + 1 end
        table.insert(pending, i, row)
        publish()
      end
    end,
  }
  alerts[id] = { channel = channel, handle = handle }
  return previous ~= nil
end

island.on("settings", function(settings)
  for id, active in pairs(alerts) do
    if not settings[active.channel] then withdraw(id) end
  end
  local count = #pending
  for i = count, 1, -1 do
    if not settings[pending[i].channel] then table.remove(pending, i) end
  end
  if #pending ~= count then publish() end
end)

-- 监听授权属于宿主进程，不能用诊断进程的权限或 Windows 发送开关代替。
local listener, refresh_page = "starting"
local listening = {
  starting = "正在连接 Windows 通知中心…",
  ready = "已连接通知中心，只接收新通知。",
  off = "请开启上方的「接收 QQ 的系统通知」。",
  standby = "另一插件正在接收 QQ 通知，请先关闭它的 QQ 来源。",
  denied = "Windows 未授权 Island 读取通知，请在系统隐私设置中允许访问通知。",
  unavailable = "暂时无法读取 QQ 通知。请诊断通道，随后重新开关上方的接收选项。",
}
local results = {
  [10] = { "Windows 允许 QQ 发送通知", "请在 QQ 中为所需消息选择系统通知，最小化 QQ 后用一条新消息验证。" },
  [11] = { "QQ 通知已关闭", "请在 Windows「设置 → 系统 → 通知」中开启 QQ。" },
  [12] = { "Windows 通知已关闭", "请在 Windows「设置 → 系统 → 通知」中打开总开关。" },
  [13] = { "系统策略禁止通知", "请联系设备管理员检查通知策略。" },
  [14] = { "此版本的 QQ 未声明通知支持", "请使用腾讯官方安装程序更新 QQ。" },
  [15] = { "未找到有效的 QQ 应用标识", "请用腾讯官方安装程序恢复开始菜单中的 QQ 快捷方式。" },
  [16] = { "无法验证 QQ 的腾讯签名", "请检查 QQ 安装来源和系统证书，确认后重新诊断。" },
  [17] = { "Windows 找不到 QQ 发送者（0x80070490）", "修复会发送并移除一条静默测试通知，不改动通知开关。" },
  [18] = { "已恢复 QQ 通知通道", "测试通知已送达并移除。请最小化 QQ，用一条新的好友消息验证。" },
  [19] = { "未能确认修复成功", "请检查 Windows 通知服务和 QQ 安装，稍后重新诊断。" },
  [20] = { "未能移除测试通知", "测试通知会在 30 秒后过期，请重新诊断通道。" },
  [21] = { "通知中心未显示 QQ 通知", "请在 Windows 的 QQ 通知设置中勾选「在通知中心显示通知」。" },
  [22] = { "Windows 已允许通知，但未确认测试送达", "请检查通知中心显示设置，再用一条新的好友消息验证。" },
  timeout = { "操作超时", "请检查 Windows 通知服务后重新诊断。" },
}
island.preferences { mount = function(ctx)
  local cancel, result
  -- QQ 来源被停用或让给别的插件时，测试通知也会路由给别的接收方。
  local function can_repair()
    return result == 17 and (listener == "ready" or listener == "unavailable")
  end
  local function stop()
    if cancel then cancel(); cancel = nil end
  end
  refresh_page = function()
    if result == 17 and not can_repair() then stop() end
    if ctx.session:is_open() then ctx.session:set {} end
  end
  local function run(repair)
    if cancel or not ctx.session:is_open() then return end
    if repair and not can_repair() then return end
    if not repair then result = nil end
    cancel = probe.start(repair, function(code)
      cancel, result = nil, code
      if ctx.session:is_open() then ctx.session:set {} end
    end)
    if not cancel then result = 1 end
    if ctx.session:is_open() then ctx.session:set {} end
  end
  return {
    actions = { check = function() run(false) end, repair = function() run(true) end },
    view = function()
      local prefs = island.prefs
      local busy = cancel ~= nil
      local actions = { prefs.action { label = "诊断通道", on_click = "check", style = "secondary",
        disabled = busy, loading = busy and result == nil } }
      local rows = { prefs.row { title = "Island 接收", description = listening[listener] } }
      if result then
        local info = results[result] or { "无法诊断 Windows 通知", "请检查 Windows PowerShell 和通知服务是否可用。" }
        rows[2] = prefs.callout { title = info[1], message = info[2],
          tone = (result == 10 or result == 18) and "positive" or "warning" }
        if can_repair() then
          actions[2] = prefs.action { label = "修复通道", on_click = "repair", style = "primary",
            disabled = busy, loading = busy }
        end
      end
      return prefs.page { tabs = {{ id = "settings", title = "设置", children = {
        prefs.section { title = "通知通道", actions = actions, children = rows },
        prefs.settings_section { title = "消息与提醒" },
      } }} }
    end,
    close = function()
      refresh_page = nil
      stop()
    end,
  }
end }

island.notifications.watch({
  source = "QQ", default_enabled = true, activation_keys = { "subcmd", "chatType" },
  activation_origins = { "ntqq-notification://ExternalCommand", "guild-notification://ExternalCommand" },
}, function(batch)
  local changed = false
  for _, id in ipairs(batch.removed) do changed = withdraw(id) or changed end
  for _, item in ipairs(batch.added) do changed = show(item) or changed end
  for _, item in ipairs(batch.updated) do changed = show(item) or changed end
  if changed then publish() end
  local status = batch.sources.QQ or "off"
  if listener ~= status then
    listener = status
    if refresh_page then refresh_page() end
  end
end)
