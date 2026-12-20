-- 新信元数据与正文可以分批写入。等摘要时仍按正常节奏更新未读数。
local M = {}
local delays = { 220, 400, 700, 1100, 1600, 2400 }
function M.new(render, open, refresh)
  local current
  local function cancel()
    local t = current
    current = nil
    if not t then return end
    if t.retry then t.retry:cancel() end
    if t.handle then t.handle:dismiss() end
  end
  local function emit(t, settings)
    local view = render(t.count, settings.preview and t.row or nil)
    if t.handle then t.handle:update { view = view }; return end
    t.handle = island.alert {
      id = "arrival", channel = "arrival", accent = "#FF7682",
      duration = settings.duration, view = view, on_click = open,
      on_end = function()
        if t.retry then t.retry:cancel() end
        if current == t then current = nil end
      end,
    }
  end
  local function sync(state, n, newest, settings, find_mail)
    if state.status == "empty" or (state.status == "ready" and state.unread == 0) then
      cancel()
      return
    end
    local t = current
    if n > 0 then
      -- 上一条横幅可能在新邮件等摘要时到期，不能让旧 on_end 取消新邮件的重试。
      if t and t.handle and settings.preview and newest and newest.summary == "" then
        n = n + t.count
        cancel()
        t = nil
      end
      if not t then t = { count = 0 }; current = t end
      if t.retry then t.retry:cancel(); t.retry = nil end
      t.count, t.row, t.try = t.count + n, newest, 0
      t.dirty = true
    end
    if not t then return end
    if state.status=="ready" and t.count>state.unread then
      t.count,t.dirty=state.unread,true
    end
    if settings.preview and t.row then
      local found
      for _, r in ipairs(state.rows) do if r.key == t.row.key then found = r; break end end
      if not found and find_mail and state.status == "ready" then found = find_mail(t.row) end
      if found then
        local old = t.row
        if old.time ~= found.time or old.summary ~= found.summary or old.quoted_only ~= found.quoted_only or old.subject ~= found.subject or old.sender ~= found.sender
            or old.address ~= found.address or old.to ~= found.to or old.message_id ~= found.message_id then t.dirty = true end
        t.row = found
      elseif state.status == "ready" then cancel(); return end
    end
    local missing = settings.preview and t.row and t.row.summary == ""
    if missing and t.try < #delays + math.ceil(settings.duration / 1.5) then
      if not t.retry then
        t.retry = island.after(delays[t.try+1] or 1500, function()
          if current ~= t then return end
          t.try, t.retry = t.try + 1, nil
          refresh()
        end)
      end
      if t.try < #delays then return end
    elseif t.retry then
      t.retry:cancel()
      t.retry = nil
    end
    if t.dirty then t.dirty = false; emit(t, settings) end
  end
  local function redraw(settings)
    if current and current.handle and settings.preview then emit(current,settings) end
  end
  return { sync = sync, cancel = cancel, redraw = redraw }
end
return M
