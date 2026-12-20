--[[
==IslandPlugin==
@id          netease-mailmaster
@name        网易邮箱大师
@description 汇总网易邮箱大师的未读邮件，提醒新信并预览正文。可在客户端回复，或通过 IMAP 将单封邮件标为已读。
@version     1.4.2
@author      HelloByeAll
@api         1
@min_host    0.4.9
@icon        netease-mailmaster.store/icon.png
@tags        网易 邮箱大师 未读 邮件 MailMaster IMAP
==/IslandPlugin==

==Settings==
preview = { type = "toggle", label = "提醒中显示邮件预览", default = true, description = "新邮件提醒显示发件人、标题和摘要。关闭后提醒只显示数量，仍可展开收件箱查看并回复。" }
show_zero = { type = "toggle", label = "常驻时显示 0", default = true, description = "仅在收件箱设为始终显示时生效。按需显示时，全部已读后自动收起。" }
duration = { type = "slider", label = "新邮件提醒时长", default = 6, min = 2, max = 20, step = 1, unit = "秒", description = "适用于横幅和强提醒。点击提醒本体可打开网易邮箱大师。" }
==/Settings==

==Channels==
inbox = { kind = "activity", label = "收件箱", resident = "on_demand", description = "点信封或数字展开。可逐封查看、标为已读或回复。" }
arrival = { kind = "alert", label = "新邮件", level = "banner", description = "点「标为已读」仅同步这一封，首次使用需授权。点「回复」在邮箱大师中撰写。" }
error = { kind = "alert", label = "操作失败", level = "banner" }
seen = { kind = "alert", label = "已读同步", level = "banner", description = "服务器确认已读后给出提示。" }
==/Channels==
]]
local win, store = require "mm_win", require "mm_store"
local view, reply = require "mm_views", require "mm_reply"
local auth, sync, confirmed = require "mm_auth", require "mm_sync", require "mm_seen"
local p = require "island.presentation"
island.preferences { mount = auth.mount }
local settings = island.settings
local activity, refresh, pending, periodic
local cb, page, selected = {}, 1, ""
local last, watchers, numbers, serial = {}, {}, {}, 0

function cb.open()
  if not win.open() then
    island.alert { id = "launch", channel = "error", view = view.failed() }
  end
end

local function reply_error(reason)
  island.alert { id = "reply-error", channel = "error",
    view = p.feedback {
      kind = "error", title = "未能打开对应的回复窗口", subtitle = reason }, on_click = cb.open }
end
function cb.start(row)
  for dir, number in pairs(numbers) do
    if row.key == number .. ":" .. row.id then
      local info = store.reply_source(dir, row)
      if info then return reply.start(info, reply_error) end
      break
    end
  end
  reply_error("原信信息不完整，点此打开邮箱大师")
end
function cb.select(key)
  selected = key
  activity:set { selected = key }
end
function cb.page(n)
  if n < 1 or n > math.ceil(activity.state.unread / 3) then return end
  page, selected = n, ""
  refresh()
end

island.preview(function(r)
  local example = { sender = "林晓", address = "lin@example.invalid", subject = "周五的设计评审", key = "sample",
    summary = "评审改到周五下午三点，会议室还是 302。这个时间你方便吗？", to = "lin@example.invalid" }
  if r.channel == "inbox" then
    return { view = view.inbox({ status = "ready", unread = 1, accounts = 1,
      rows = { example }, show_zero = true }, {open=function() end,start=function() end,mark=function() end}), accent = view.color }
  elseif r.channel == "arrival" then
    return { view = view.arrival(1, settings.preview and example or nil, function() end, function() end), accent = view.color }
  elseif r.channel == "seen" then
    return { view = p.feedback { kind = "success", title = "已标为已读", subtitle = "服务器已确认" },
      accent = p.color.positive }
  elseif r.channel == "error" then return { view = view.failed(), accent = p.color.destructive } end
end)

activity = island.activity {
  id = "inbox", channel = "inbox", accent = view.color,
  view = function(s) return view.inbox(s, cb) end,
  state = { status = "starting", page = 1, selected = "", marking = "", unread = 0, accounts = 0, rows = {}, show_zero = settings.show_zero },
}

local alerts = (require "mm_alerts").new(function(n, row)
  return view.arrival(n, row, cb.start, cb.mark, activity.state.marking)
end, cb.open, function() refresh() end)

local function find_mail(target)
  for dir, number in pairs(numbers) do
    if target.key == number .. ":" .. target.id then
      local item = store.message(dir, target.id)
      if item and not confirmed.hidden(dir,item) then
        item.key = target.key
        return item,dir
      end
    end
  end
end
local function failed_mark(message,configure)
  island.alert {id="seen-error",channel="error",duration=5,
    view=p.feedback{kind="error",title=configure and "点此设置已读同步" or "未能确认已读",subtitle=message},
    on_click=configure and island.open_settings or cb.open}
end
local function marking(key)
  activity:set {marking=key}
  alerts.redraw(settings)
end
function cb.mark(target)
  if activity.state.marking~="" then return end
  local row,dir=find_mail(target)
  if not row or row.time~=target.time or row.message_id~=target.message_id
     or row.address~=target.address or row.subject~=target.subject then
    refresh()
    return failed_mark("邮件已变化，请重新选择")
  end
  if row.imported or not row.address or row.message_id=="" or #row.message_id>=520 then
    return failed_mark("无法核对服务器原信，请在邮箱大师中标记")
  end
  local account,why=auth.account(dir)
  if not account then return failed_mark(why) end
  local remote=store.remote(dir,row,account)
  if not remote then return failed_mark("无法核对原信编号，请在邮箱大师中标记") end
  local good,code=pcall(auth.get,account)
  if not good then return failed_mark("无法读取本机授权，请重新设置",true) end
  if not code or code=="" then
    island.open_settings()
    return
  end
  marking(row.key)
  sync.start(account,remote,row,code,function(ok,reason,configure)
    if ok then confirmed.record(dir,row) end
    marking("")
    refresh()
    if not ok then return failed_mark(reason,configure) end
    island.alert {id="seen-success",channel="seen",duration=2,
      view=p.feedback{kind="success",title="已标为已读",subtitle="服务器已确认，邮箱大师将同步更新"}}
  end)
end
local function schedule(ms)
  if pending then return end
  pending = island.after(ms, function() pending = nil; refresh() end)
end
local function ensure_watch(dir)
  local watch = watchers[dir]
  if not watch or not watch.alive() then
    watchers[dir] = win.watch(dir, function() schedule(600) end)
  end
end

local function sample()
  local dirs = store.accounts()
  local limit = math.max(9, page * 3)
  local state = { status = "unavailable", unread = 0, accounts = 0, rows = {} }
  if not dirs then return state, 0 end
  local seen, fresh, good, newest = {}, 0, 0, nil
  for _, dir in ipairs(dirs) do
    seen[dir] = true
    ensure_watch(dir)
    if not numbers[dir] then serial = serial + 1; numbers[dir] = serial end
    local snap = store.snapshot(dir, last[dir], limit)
    if snap then
      last[dir] = snap.last
      state.unread = state.unread + snap.unread
      fresh, good = fresh + snap.fresh, good + 1
      for _, row in ipairs(snap.rows) do
        row.key = numbers[dir] .. ":" .. row.id
        state.rows[#state.rows + 1] = row
      end
      if snap.newest and (not newest or snap.newest.time > newest.time) then
        newest = snap.newest
        newest.key = numbers[dir] .. ":" .. newest.id
      end
    end
  end
  for dir, watch in pairs(watchers) do
    if not seen[dir] then watch.cancel(); watchers[dir] = nil end
  end
  for dir in pairs(numbers) do if not seen[dir] then numbers[dir], last[dir] = nil, nil end end
  table.sort(state.rows, function(a,b)
    if a.time ~= b.time then return a.time > b.time end
    if a.id ~= b.id then return a.id > b.id end
    return a.key < b.key
  end)
  while #state.rows > limit do table.remove(state.rows) end
  state.accounts = #dirs
  if #dirs == 0 then state.status = "empty"
  elseif good == #dirs then state.status = "ready"
  elseif good > 0 then state.status = "partial" end
  return state, fresh, newest
end

local function changed(a, b)
  if a.page ~= b.page or a.selected ~= b.selected or a.status ~= b.status or a.unread ~= b.unread or a.accounts ~= b.accounts or #a.rows ~= #b.rows then return true end
  for i, x in ipairs(a.rows) do
    local y = b.rows[i]
    if x.key ~= y.key or x.time ~= y.time or x.summary ~= y.summary or x.quoted_only ~= y.quoted_only or x.subject ~= y.subject or x.sender ~= y.sender
        or x.address ~= y.address or x.to ~= y.to or x.message_id ~= y.message_id then return true end
  end
  return false
end

local failures = 0
refresh = function()
  local state, fresh, newest = sample()
  if state.status == "unavailable" or state.status == "partial" then
    -- 不等待 SQLite 写锁，短暂争用时保留上一帧。
    failures = failures + 1
    if failures <= 2 then schedule(1200) end
  else
    failures = 0
  end
  if state.status == "ready" or state.status == "empty" then
    page = math.max(1, math.min(page, math.ceil(#state.rows / 3)))
    if selected ~= "" then
      local keep = false
      for _, r in ipairs(state.rows) do if r.key == selected then keep = true end end
      if not keep then selected = "" end
    end
  end
  state.page, state.selected = page, selected
  local previous = activity.state
  if (failures == 0 or failures > 2 or previous.status ~= "ready") and changed(previous, state) then
    activity:set(state)
  end
  alerts.sync(state, fresh, newest, settings, find_mail)
end

island.on("settings", function(new)
  settings = new
  if not settings.preview then alerts.cancel() end
  if activity.state.show_zero ~= settings.show_zero then activity:set { show_zero = settings.show_zero } end
end)
island.on("presentation", function(id, mode)
  if id ~= "inbox" then return end
  if mode == "expanded" then schedule(80)
  elseif page ~= 1 or selected ~= "" then
    page, selected = 1, ""
    activity:set { page = 1, selected = "" }
  end
end)
island.on("unload", function()
  if pending then pending:cancel() end
  if periodic then periodic:cancel() end
  for _, watch in pairs(watchers) do watch.cancel() end
  alerts.cancel()
  sync.cancel()
  reply.dispose()
  activity:finish()
end)
refresh()
periodic = island.every(15000, refresh)
