--[[
==IslandPlugin==
@id          notes-reminder
@name        随手记 · 提醒原型
@description 只用内存示例，不实际计时。点时间改提醒，长按时间预览到点提示。
@version     0.1.0
@author      NodeLane
@api         1
@min_host    0.4.6
@icon        Edit
==/IslandPlugin==
==Channels==
[notes]
label = "随手记"
kind = "activity"
resident = "always"
[due]
label = "到点提醒示例"
kind = "alert"
level = "banner"
==/Channels==
]]
local ui, p, bit = island.ui, require("island.presentation"), require("bit")
local color, yellow = p.color, "#FFD60A"
local pin_outline, pin_filled, circle = "\u{E840}", "\u{E842}", "\u{EA3A}"
local cfg = { default_kind = "note", show_pin = true, show_pending = true, show_count = true }
-- 独立的交互原型，只操作示例条目，不打开随手记的数据库。
local items = {
  { id = 4, key = "4", text = "下楼跑步\n沿河 5 公里 · 带耳机", todo = true, pin = true, done = 0, alarm = { at = 1110, days = 21 } },
  { id = 3, key = "3", text = "下班取快递", todo = true, done = 0, alarm = { at = 1200, days = 0 } },
  { id = 2, key = "2", text = "咖啡豆 · 水洗耶加雪菲", done = 0 },
  { id = 1, key = "1", text = "给小林发设计稿", todo = true, done = 0 },
}
local act, edit, undo, undo_timer, refresh, picker
local history, offset, page, serial, expanded = false, 0, 1, #items, false
local days = { "一", "二", "三", "四", "五", "六", "日" }
local function forget_undo()
  if undo_timer then undo_timer:cancel() end
  undo, undo_timer = nil, nil
end

local function home()
  picker = nil
  history, offset, page, edit = false, 0, 1, nil
  for _, item in ipairs(items) do item.recent, item.held = nil, nil end
  if undo then undo.recent, undo.held = nil, nil end
end

local function save(item)
  if not item.id then
    item.id = serial
    table.insert(items, 1, item)
  end
  if item.pin then
    for _, other in ipairs(items) do other.pin, other.held = other == item, nil end
  end
  refresh()
end

local function remove(item)
  forget_undo()
  for i, other in ipairs(items) do if other == item then table.remove(items, i); break end end
  undo, edit = item, nil
  undo_timer = island.after(5000, function() undo, undo_timer = nil, nil; refresh() end)
  refresh()
end

local function toggle_done(item)
  if item.alarm and item.alarm.days ~= 0 then
    -- 重复待办只勾本次，保留置顶和下一次的规则。
    item.checked = not item.checked
    item.later = nil
  elseif item.done == 0 then
    item.recent, item.held, item.done, item.pin = true, item.pin, os.time(), false
  else
    item.done, item.recent, item.pin, item.held = 0, nil, item.held or false, nil
    if history then home() end
  end
  save(item)
end

local function restore_delete()
  local item = undo
  forget_undo()
  if edit and not edit.id then edit = nil end
  -- 删除后新钉的内容优先，撤销只恢复原条目。
  for _, other in ipairs(items) do
    if other.pin or other.held then item.pin, item.held = false, nil; break end
  end
  local i = 1
  while items[i] and items[i].id > item.id do i = i + 1 end
  table.insert(items, i, item)
  save(item)
end

local function draft(todo)
  -- 空白便签也有独立身份，切换文档时不复用编辑框。
  serial = serial + 1
  return { key = "new:" .. serial, text = "", todo = todo, done = 0, pin = false }
end

local function pin(item)
  item.pin = not item.pin
  if item.id then
    offset, page = 0, 1
    save(item)
  else
    -- 空白草稿只记住意图，不能抢走已有图钉。
    refresh()
  end
end

local function title(item)
  return item.text:match("%S[^\r\n]*") or "新记录"
end

-- 胶囊随当前内容一同展开，避免在编辑框上方重复首行；编辑其他条目时仍能看到置顶。
local function group_key(item)
  return item and item.pin and item.id and "doc:" .. item.key or "notes"
end

local function icon(name, label, key, click, tint, accent)
  return ui.button(ui.symbol(name, { color = tint or color.secondary }), click, {
    key = key, accessible_name = label, accent = accent, frame = { w = 32, h = 32 }, shrink = false,
  })
end

local function pin_button(item)
  local mark = ui.symbol(item.pin and pin_filled or pin_outline, {
    key = item.pin and item.id and "mark" or nil, color = item.pin and yellow or color.tertiary })
  return ui.button(mark, function() pin(item) end, {
    key = (item.pin and "unpin:" or "pin:") .. item.key,
    accessible_name = (item.pin and "取消置顶 " or "置顶 ") .. title(item),
    frame = { w = 32, h = 32 }, shrink = false, accent = item.pin and yellow or "#FFFFFF24" })
end

local function undo_button(item)
  return ui.button(ui.text("撤销", { color = yellow }), restore_delete,
    { key = "undo:" .. item.key, accessible_name = "撤销删除", accent = yellow, frame = { w = 48, h = 32 } })
end

local function show_history()
  home()
  history = true
  refresh()
end

local function hhmm(min)
  return ("%02d:%02d"):format(math.floor(min / 60), min % 60)
end

local function minute()
  local now = os.date("*t")
  return now.hour * 60 + now.min, (now.wday + 5) % 7
end

local function repeat_label(mask)
  if mask == 0 then return "仅下次" end
  if mask == 31 then return "周一至五" end
  if mask == 96 then return "每周末" end
  if mask == 127 then return "每天" end
  local parts = {}
  for i, label in ipairs(days) do
    if bit.band(mask, 2^(i-1)) ~= 0 then parts[#parts + 1] = label end
  end
  return "每周" .. table.concat(parts, "、")
end

-- 只选时间取最近一次；勾选星期按当地日历预览，星期一是最低位。
local function next_day(r, skip)
  local now, today = minute()
  for delta = r.at > now and 0 or 1, 14 do
    local weekday = (today + delta) % 7
    if r.days == 0 or bit.band(r.days, 2^weekday) ~= 0 then
      -- 模拟完成本次后，列表应显示下一次的日期而非旧日期。
      if skip then skip = false
      elseif delta == 0 then return "今天"
      elseif delta == 1 then return "明天"
      else
        return (today + delta >= 14 and "下下周" or today + delta >= 7 and "下周" or "周") .. days[weekday + 1]
      end
    end
  end
end

local function start_alarm(item)
  local existing = item.alarm
  picker = { item = item, at = existing and existing.at or (minute() + 30) % 1440,
    days = existing and existing.days or 0 }
  page = 1
  refresh()
end

local function due(item)
  local alarm = item.alarm
  local function later()
    item.checked = nil
    item.later = (minute() + 10) % 1440
    refresh()
  end
  local function acknowledge()
    if item.todo then toggle_done(item); return end
    item.later = nil
    if alarm.days == 0 then item.alarm = nil end
    refresh()
  end
  return p.alert {
    size = "m", icon = "Bell", color = yellow, title = title(item),
    subtitle = hhmm(item.later or alarm.at) .. "  ·  " .. repeat_label(alarm.days),
    status = ui.text("随手记"), trailing = icon("Dismiss", "关闭本次提示", "dismiss", function() end),
    bottom = p.actions {
      { key = "later", label = "10 分钟后再提醒", on_click = later },
      { key = "ack", label = item.todo and (alarm.days == 0 and "完成" or "完成本次") or "知道了",
        accent = yellow, on_click = acknowledge },
    },
  }
end

local function bell(item, in_row)
  local r = item.alarm
  local recurring = r and r.days ~= 0 and not item.later
  local child = ui.symbol(recurring and "RepeatAll" or "Bell", { size = 15, color = r and yellow or color.secondary })
  if r then
    local day = next_day(item.later and { at = item.later, days = 0 } or r, item.checked)
    local prefix = in_row and day ~= "今天" and day .. " " or ""
    child = ui.hstack { spacing = 5, padding = { x = 10 }, child,
      ui.text(prefix .. hhmm(item.later or r.at), { style = "metric", color = yellow }) }
  end
  return ui.button(child, function() start_alarm(item) end, {
    key = "alarm:" .. item.key, frame = { min_w = r and 78 or 32, h = 32 }, shrink = false,
    accessible_name = "编辑提醒 " .. title(item) .. (r and " " .. repeat_label(r.days) .. " " .. hhmm(r.at) or ""),
    accent = r and "#FFD60A66" or nil,
    -- 原型用长按模拟到点，避免试用时真正安排闹钟。
    on_long_press = r and function()
      island.alert { id = "due:" .. item.key, channel = "due", accent = yellow, duration = 12000, view = due(item) }
    end or nil,
  })
end

local function time_part(r, hour)
  local name, tag = hour and "小时" or "分钟", hour and "hour" or "minute"
  local function step(direction)
    local function adjust(amount)
      local h, m = math.floor(r.at / 60), r.at % 60
      if hour then h = (h + direction) % 24 else m = (m + direction * amount) % 60 end
      r.at = h * 60 + m
      refresh()
    end
    return ui.button(ui.symbol(direction == 1 and "Add" or "Remove", { size = 14 }), function() adjust(1) end, {
      key = tag .. direction, frame = { w = 34, h = 34 }, accessible_name = name .. (direction == 1 and "增加" or "减少"),
      on_long_press = function() adjust(5) end, repeat_ms = 130,
    })
  end
  local n = hour and math.floor(r.at / 60) or r.at % 60
  return ui.hstack { spacing = 14, step(-1),
    ui.hstack { spacing = 5, align = "end",
      ui.text(("%02d"):format(n), { key = tag, style = "kpi", transition = "numeric" }),
      ui.text(hour and "时" or "分", { color = color.secondary, padding = { bottom = 2 } }) },
    step(1) }
end

local function schedule(s)
  local r, item = picker, picker.item
  local once = r.days == 0
  local function exit() picker = nil; refresh() end
  local function apply(value)
    item.alarm, item.later, item.checked = value, nil, nil
    exit()
  end
  local function day(label, value, selected)
    return ui.button(ui.text(label, { color = selected and yellow or color.secondary }), function()
      -- 取消最后一个星期直接回到「仅下次」，不和关闭提醒混用。
      r.days = value == 0 and 0 or bit.bxor(r.days, value)
      refresh()
    end, { key = "day:" .. value, selected = selected, accent = selected and yellow or nil,
      accessible_name = value == 0 and label or "每周" .. label, frame = { w = value == 0 and 78 or 38, h = 38 } })
  end
  local week = { spacing = 10, day("仅下次", 0, once) }
  for i, label in ipairs(days) do
    local value = 2^(i-1)
    week[#week + 1] = day(label, value, bit.band(value, r.days) ~= 0)
  end
  local presets = { spacing = 12, frame = { w = 414 } }
  for _, opt in ipairs(once and { { "10 分钟后", 10 }, { "30 分钟后", 30 }, { "1 小时后", 60 } }
      or { { "周一至五", 31 }, { "周末", 96 }, { "每天", 127 } }) do
    presets[#presets + 1] = ui.button(ui.text(opt[1], { color = color.secondary }), function()
      if once then r.at = (minute() + opt[2]) % 1440 else r.days = opt[2] end
      refresh()
    end, { key = "preset:" .. opt[1], accent = "#FFFFFF45", frame = { w = "fill", h = 32 } })
  end
  local summary = next_day(r) .. " " .. hhmm(r.at) .. "  ·  " .. repeat_label(r.days)
  return {
    size = "xl", leading = icon("ChevronLeft", "取消设置", "cancel", exit),
    center = ui.hstack { key = group_key(s.pinned), p.titles(title(item), summary), ui.spacer(6),
      item.alarm and ui.button(ui.text("关闭提醒", { style = "subtitle", color = color.secondary }),
        function() apply(nil) end, { key = "disable", frame = { w = 76, h = 34 }, shrink = false }) or nil },
    trailing = ui.button(ui.text("保存", { color = yellow }), function()
      apply { at = r.at, days = r.days }
    end, { key = "save", frame = { w = 66, h = 34 }, accent = yellow }),
    bottom = ui.vstack { frame = { w = "fill" }, spacing = 16,
      ui.hstack { spacing = 48, time_part(r, true), time_part(r, false) },
      ui.hstack(week), ui.hstack(presets) },
  }
end

local function back()
  if edit then edit = nil else home() end
  refresh()
end

local function add_button()
  -- 点击编辑框外的按钮时，宿主先交回旧正文。保留同一个「＋」连续记下一条。
  local function new(todo)
    offset, page, edit = 0, 1, draft(todo)
    refresh()
  end
  return ui.button(ui.symbol("Add", { color = yellow }), function() new(cfg.default_kind == "todo") end,
    { key = "new", accessible_name = "新建", accent = yellow, frame = { w = 34, h = 34 },
      on_long_press = function() new(cfg.default_kind ~= "todo") end })
end

local function editor(s)
  local item, empty = s.edit, #s.rows == 0 and not s.edit.id
  local wide = item.alarm or item.large
  local leading
  if empty and s.undo then
    leading = undo_button(s.undo)
  elseif empty and s.completed then
    leading = icon("History", "已完成", "history", show_history)
  elseif empty then
    leading = ui.symbol("Edit", { key = "pencil", color = yellow, size = 20 })
  else
    leading = icon("ChevronLeft", "返回列表", "back:" .. item.key, back)
  end
  local mode = item.done > 0 and ui.button(ui.text("恢复待办"), function() toggle_done(item) end,
    { key = "restore:" .. item.key, frame = { w = 106, h = 32 } })
    or ui.segmented(item.todo and "todo" or "note", function(kind)
      item.todo = kind == "todo"
      if item.id then save(item) else refresh() end
    end, { key = "kind:" .. item.key, color = yellow, frame = { w = wide and 124 or 100, h = 32 },
      { key = "note", label = "便签" }, { key = "todo", label = "待办" } })
  return {
    size = wide and "xl" or "l", leading = leading,
    center = ui.hstack { key = group_key(item), spacing = 6, mode, ui.spacer(4),
      item.id and icon("Delete", "删除", "delete:" .. item.key, function() remove(item) end) or nil,
      item.done == 0 and bell(item) or nil },
    trailing = item.done == 0 and ui.hstack { spacing = 6, pin_button(item), add_button() } or nil,
    bottom = ui.text_editor(item.text, {
      key = "body:" .. item.key, placeholder = item.todo and "点这里写待办…" or "点这里记一笔…",
      on_commit = function(text)
        -- 仅显式删除能移除原条目；清空后失焦不能误删。
        if not text:gsub("　", " "):find("%S") then refresh(); return end
        item.text = text
        save(item)
      end,
    }),
  }
end

local function row(item, first, archived, compact)
  local label, done = title(item), item.done > 0 or item.checked
  local function select_item()
    item.large = #item.text > 260 or select(2, item.text:gsub("\n", "")) >= 5
    edit, page = item, 1
    refresh()
  end
  local mark
  if item.todo then
    mark = icon(done and "Check" or circle, (done and "恢复 " or "完成 ") .. label,
      (done and "restore:" or "done:") .. item.key, function() toggle_done(item) end,
      done and color.positive or color.secondary, done and color.positive or "#FFFFFF24")
  else
    mark = icon("Edit", "编辑 " .. label, "edit:" .. item.key, select_item, yellow, "#FFFFFF24")
  end
  local summary = first and item.text:match("^%s*%S[^\n]*\n%s*(%S[^\r\n]*)")
  local words = ui.vstack { align = "start", spacing = 2, frame = { w = "fill" }, padding = { left = first and 2 or 16, right = 6 },
    ui.text(label, { key = "title:" .. item.key, style = first and "title" or "label",
      color = done and color.tertiary or color.primary }),
    summary and ui.text(summary, { style = "subtitle", color = color.secondary }) or nil }
  local text = ui.button(words, select_item, { key = "open:" .. item.key, accessible_name = "打开 " .. label,
    on_long_press = item.done == 0 and function() start_alarm(item) end or nil,
    frame = { w = "fill", h = first and 48 or 38 }, accent = "#FFFFFF14" })
  local action = archived and icon("Delete", "删除 " .. label, "delete:" .. item.key, function() remove(item) end)
    or item.done == 0 and pin_button(item) or nil
  local time = item.alarm and item.done == 0 and bell(item, not compact) or nil
  if first then return mark, ui.hstack { key = group_key(item), spacing = 8, text, time, action } end
  return ui.hstack { frame = { w = "fill", h = 40 }, padding = { left = 16 }, spacing = 12, mark, text, time, action }
end

local function pages(s)
  local rows, group = s.rows, s.group
  -- 宿主固定预留顶行。未置顶时每页首条占用它；有图钉时只翻下面三条。
  local fixed = s.fixed
  local follow = not s.history and not fixed
  local from = group + (fixed and 2 or 1)
  local head = rows[fixed and 1 or from]
  local list = { key = (s.history and "history:" or fixed and "pinned:" or "notes:") .. group }
  if follow then
    list.on_change = function(index)
      if expanded then
        page = index
        act:set { page = page }
      end
    end
  end
  -- 分页器最多八页，留一页给组间导航，不能截断更早的便签。
  local i, last = from, math.min(#rows, from + 20)
  while i <= last do
    local stack = { key = "page:" .. i, frame = { w = "fill" }, spacing = 8 }
    if follow then
      if #list + 1 == s.page then head = rows[i] end
      i = i + 1
    end
    local stop = math.min(last, i + 2)
    -- 剩五条时排成 3 + 2，避免尾页只有顶行、没有可翻动的正文。
    if follow and stop == last - 1 then stop = stop - 1 end
    for j = i, stop do stack[#stack + 1] = row(rows[j], false, s.history) end
    if #stack > 0 then list[#list + 1] = ui.vstack(stack) end
    i = stop + 1
  end
  if group > 0 or #rows >= from + 21 then
    local function jump(label, delta)
      return ui.button(ui.text(label), function() offset, page = group + delta, 1; refresh() end,
        { key = "group:" .. (group + delta), frame = { w = "fill", h = 36 } })
    end
    list[#list + 1] = ui.hstack { key = "more", spacing = 8,
      group > 0 and jump("较新记录", -21) or nil, #rows >= from + 21 and jump("更早记录", 21) or nil }
  end
  return #list > 1 and ui.pager(list) or list[1], head
end

local function board(s)
  local rows = s.rows
  if picker then return schedule(s) end
  if s.edit then return editor(s) end
  local bottom, head = pages(s)
  if s.history then
    return {
      size = #rows > 1 and "xl" or "m",
      leading = icon("ChevronLeft", "返回列表", "home", back),
      center = ui.text("已完成 · " .. #rows, { style = "title" }),
      trailing = s.undo and undo_button(s.undo) or nil,
      bottom = bottom or ui.text("还没有已完成的待办", { color = color.secondary }),
    }
  end
  local mark, text = row(head, true, false, #rows <= 2)
  return {
    size = #rows == 1 and "s" or #rows == 2 and "m" or "xl",
    leading = mark, center = text,
    trailing = ui.hstack { spacing = 6,
      s.undo and undo_button(s.undo) or s.completed and icon("History", "已完成", "history", show_history) or nil,
      add_button() },
    bottom = bottom,
  }
end

local function view(s)
  local pinned = s.pinned
  local mark = ui.symbol(pinned and pin_filled or s.pending > 0 and "List" or "Edit",
    { key = pinned and "mark" or "pencil", color = yellow, shrink = false })
  local count = s.pending > 0 and s.pending or s.count
  local number = cfg.show_count and count > 0 and ui.text(count > 99 and "99+" or tostring(count),
    { key = "count", style = count > 99 and "caption" or "metric", transition = "numeric" }) or nil
  local label = pinned and cfg.show_pin and ui.text(title(pinned), { key = "title:" .. pinned.key }) or number
  return {
    active = pinned and true or (cfg.show_pending and s.pending > 0),
    compact = { leading = ui.hstack { key = group_key(pinned), frame = { w = "fit" }, spacing = 6, mark, label },
      vertical = ui.vstack { key = group_key(pinned), spacing = 3, mark, number } },
    minimal = mark, expanded = board(s),
  }
end

local function state()
  local rows, count, pending, pinned = {}, 0, 0
  for _, item in ipairs(items or {}) do
    if item.done == 0 then
      count = count + 1
      if item.todo and not item.checked then pending = pending + 1 end
      if item.pin then pinned = item end
    end
    if history and item.done > 0 or not history and (item.done == 0 or item.recent) then
      table.insert(rows, (item.pin or item.held) and 1 or #rows + 1, item)
    end
  end
  if history then
    table.sort(rows, function(a, b) return a.done > b.done or a.done == b.done and a.id > b.id end)
  elseif not edit and #rows == 0 then
    edit = draft(cfg.default_kind == "todo")
  end
  local fixed = not history and rows[1] and (rows[1].pin or rows[1].held) or false
  if offset >= #rows - (fixed and 1 or 0) then offset, page = 0, 1 end
  return { rows = rows, count = count, pending = pending, pinned = pinned or false, fixed = fixed,
    edit = edit or false, history = history, group = offset, page = page, undo = undo or false,
    completed = items and #items > count or false }
end

refresh = function() act:set(state()) end

-- 偏好只展示初始示例，试写的内容不进入预览。
local example = view(state())
local sample = { key = "sample", text = "下楼跑步", todo = true, done = 0, alarm = { at = 1110, days = 21 } }
island.preview(function(request)
  if request.channel == "due" then return { view = due(sample), accent = yellow } end
  return { view = example, accent = yellow }
end)
island.on("presentation", function(id, mode)
  if id ~= "notes" then return end
  if expanded and mode ~= "expanded" then home(); refresh() end
  expanded = mode == "expanded"
end)
island.on("unload", forget_undo)
act = island.activity { id = "notes", channel = "notes", accent = yellow, view = view, state = state() }
