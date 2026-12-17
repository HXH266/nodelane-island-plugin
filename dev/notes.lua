--[[
==IslandPlugin==
@id          notes
@name        随手记
@description 在岛内写便签、勾选待办，把最重要的一条钉在胶囊上
@version     0.1.0
@author      NodeLane
@api         1
@min_host    0.4.6
@icon        Edit
==/IslandPlugin==

==Settings==
[default_kind]
type = "select"
label = "默认新建"
default = "note"
options = [{ value = "note", label = "便签" }, { value = "todo", label = "待办" }]

[show_count]
type = "toggle"
label = "收起时显示数量"
description = "优先显示未完成待办数，没有待办时显示便签数。"
default = true

[show_pin]
type = "toggle"
label = "收起时显示置顶首行"
description = "关闭后仅显示图钉和数量。"
default = true

[show_pending]
type = "toggle"
label = "有未完成待办时自动常驻"
description = "渠道设为「按需」时生效。置顶内容始终自动常驻。"
default = true

[keep_days]
type = "select"
label = "已完成记录保留时间"
description = "启动和打开已完成列表时清理过期记录。"
default = 30
options = [{ value = 7, label = "7 天" }, { value = 30, label = "30 天" }, { value = 90, label = "90 天" }, { value = 0, label = "永久" }]
==/Settings==

==Channels==
[notes]
label = "便签与待办"
description = "点开记录或勾选，置顶一条到胶囊。"
kind = "activity"
resident = "always"
==/Channels==
]]
local ffi = require "ffi"
local ui, cfg = island.ui, island.settings
local color = require("island.presentation").color
local yellow = "#FFD60A"
-- 两代 Windows 图标字体都支持的斜图钉（空心 / 实心）和空心圆。
local pin_outline, pin_filled, circle = "\u{E840}", "\u{E842}", "\u{EA3A}"
assert(ui.text_editor, "随手记需要支持正文编辑框的开发版宿主")

-- 使用 Windows 自带的 SQLite；路径全程保留 UTF-16，正文单独绑定为 UTF-8。
ffi.cdef [[
  uint32_t __stdcall GetEnvironmentVariableW(const uint16_t *, uint16_t *, uint32_t);
  int __stdcall SHCreateDirectoryExW(void *, const uint16_t *, void *);
  typedef struct sqlite3 sqlite3;
  typedef struct sqlite3_stmt sqlite3_stmt;
  int sqlite3_open16(const void *, sqlite3 **);
  int sqlite3_close(sqlite3 *);
  int sqlite3_prepare_v2(sqlite3 *, const char *, int, sqlite3_stmt **, const char **);
  int sqlite3_bind_text(sqlite3_stmt *, int, const char *, int, void (*)(void *));
  int sqlite3_bind_int64(sqlite3_stmt *, int, int64_t);
  int sqlite3_step(sqlite3_stmt *);
  int sqlite3_finalize(sqlite3_stmt *);
  int64_t sqlite3_last_insert_rowid(sqlite3 *);
  int64_t sqlite3_column_int64(sqlite3_stmt *, int);
  const char *sqlite3_column_text(sqlite3_stmt *, int);
  int sqlite3_column_bytes(sqlite3_stmt *, int);
]]
local sql, shell = ffi.load("winsqlite3"), ffi.load("shell32")
local db

local function close()
  if db then sql.sqlite3_close(db); db = nil end
end

local function query(statement, ...)
  local out = ffi.new("sqlite3_stmt *[1]")
  if sql.sqlite3_prepare_v2(db, statement, -1, out, nil) ~= 0 then return end
  local stmt, rows = out[0], {}
  local rc = 0
  for i = 1, select("#", ...) do
    local value = select(i, ...)
    if type(value) == "string" then
      -- SQLITE_TRANSIENT：SQLite 在返回前复制正文，不借用 Lua 字符串。
      rc = sql.sqlite3_bind_text(stmt, i, value, #value, ffi.cast("void (*)(void *)", -1))
    else
      rc = sql.sqlite3_bind_int64(stmt, i, value)
    end
    if rc ~= 0 then break end
  end
  if rc == 0 then rc = sql.sqlite3_step(stmt) end
  while rc == 100 do -- SQLITE_ROW
    local id = tonumber(sql.sqlite3_column_int64(stmt, 0))
    local body = sql.sqlite3_column_text(stmt, 1)
    local len = sql.sqlite3_column_bytes(stmt, 1)
    if body == nil or len > 32767 * 3 or id < 1 or id >= 2^53 then break end
    local text = ffi.string(body, len)
    -- 复用宿主的 UTF-8、换行和长度校验，损坏的库不能当成空列表覆盖。
    if not pcall(ui.text_editor, text, { key = "validate", on_commit = function() end }) then break end
    rows[#rows + 1] = { id = id, key = tostring(id), text = text,
      todo = sql.sqlite3_column_int64(stmt, 2) ~= 0, done = tonumber(sql.sqlite3_column_int64(stmt, 3)),
      pin = sql.sqlite3_column_int64(stmt, 4) ~= 0 }
    rc = sql.sqlite3_step(stmt)
  end
  if sql.sqlite3_finalize(stmt) == 0 and rc == 101 then return rows end -- SQLITE_DONE
end

local function append(buffer, at, literal)
  for i = 1, #literal do buffer[at + i - 1] = literal:byte(i) end
  buffer[at + #literal] = 0
  return at + #literal
end

local function open()
  local path, name = ffi.new("uint16_t[32768]"), ffi.new("uint16_t[13]")
  append(name, 0, "LOCALAPPDATA")
  local n = ffi.C.GetEnvironmentVariableW(name, path, 32768)
  -- 拒绝相对路径或截断的环境变量，避免把便签写到工作目录。
  if n < 3 or n > 32768 - 32 or not (path[1] == 58 and path[2] == 92 or path[0] == 92 and path[1] == 92) then return end
  n = append(path, n, "\\Island\\state")
  local err = shell.SHCreateDirectoryExW(nil, path, nil)
  if err ~= 0 and err ~= 183 then return end
  append(path, n, "\\notes.sqlite3")
  local out = ffi.new("sqlite3 *[1]")
  local rc = sql.sqlite3_open16(path, out)
  db = out[0]
  if rc ~= 0 then return end
  if not query([[CREATE TABLE IF NOT EXISTS notes (
      id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL, todo INTEGER NOT NULL,
      done INTEGER NOT NULL, pinned INTEGER NOT NULL)]]) then return end
  -- 新建和修改都用同一条 REPLACE，换钉和写正文在同一个事务里完成。
  if not query([[CREATE TRIGGER IF NOT EXISTS one_pin AFTER INSERT ON notes WHEN NEW.pinned = 1
      BEGIN UPDATE notes SET pinned = 0 WHERE pinned = 1 AND id <> NEW.id; END]]) then return end
  return query("SELECT id, body, todo, done, pinned FROM notes ORDER BY id DESC")
end

local act, items, edit, undo, undo_timer, retry
local history, offset, page, serial = false, 0, 1, 0
local expanded = false
local refresh

local function forget_undo()
  if undo_timer then undo_timer:cancel() end
  undo, undo_timer = nil, nil
end

local function home()
  history, offset, page, edit = false, 0, 1, nil
  for _, item in ipairs(items) do item.recent, item.held = nil, nil end
  if undo then undo.recent, undo.held = nil, nil end
end

local function prune()
  if cfg.keep_days == 0 then return end
  local cutoff = os.time() - cfg.keep_days * 86400
  if not query("DELETE FROM notes WHERE done > 0 AND done <= ?", cutoff) then return end
  for i = #items, 1, -1 do
    if items[i].done > 0 and items[i].done <= cutoff then table.remove(items, i) end
  end
end

local function save(item)
  local function write()
    if not query("REPLACE INTO notes (id, body, todo, done, pinned) VALUES (NULLIF(?,0),?,?,?,?)",
        item.id or 0, item.text, item.todo and 1 or 0, item.done, item.pin and 1 or 0) then
      -- 保留原文，重试成功前不允许切换文档。
      retry = write
      return
    end
    if not item.id then
      item.id = tonumber(sql.sqlite3_last_insert_rowid(db))
      table.insert(items, 1, item)
    end
    if item.pin then
      for _, other in ipairs(items) do other.pin, other.held = other == item, nil end
    end
    retry = nil
  end
  write()
  refresh()
end

local function remove(item)
  local function erase()
    if not query("DELETE FROM notes WHERE id = ?", item.id) then retry = erase; return end
    retry = nil
    forget_undo()
    for i, other in ipairs(items) do
      if other == item then table.remove(items, i); break end
    end
    undo, edit = item, nil
    undo_timer = island.after(5000, function()
      undo, undo_timer = nil, nil
      refresh()
    end)
  end
  erase()
  refresh()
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
  -- 每张空白便签也有独立身份；首次提交分配数据库 ID 后保留原编辑框和选区。
  serial = serial + 1
  return { key = "new:" .. serial, text = "", todo = todo, done = 0, pin = false }
end

local function toggle_done(item)
  if item.done == 0 then
    -- 勾选时暂留原位，避免下一行跑到鼠标下。收起时再归入已完成。
    item.recent, item.held, item.done, item.pin = true, item.pin, os.time(), false
  else
    -- 暂留期间撤勾也还原图钉；收起或换钉已清除 held，不抢回新位置。
    item.done, item.recent, item.pin, item.held = 0, nil, item.held or false, nil
    if history then home() end
  end
  save(item)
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
  prune()
  history = true
  refresh()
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
    end, { key = "kind:" .. item.key, color = yellow, frame = { w = 124, h = 32 },
      { key = "note", label = "便签" }, { key = "todo", label = "待办" } })
  return {
    size = item.large and "xl" or "l", leading = leading,
    center = ui.hstack { key = group_key(item), mode, ui.spacer(4),
      item.id and icon("Delete", "删除", "delete:" .. item.key, function() remove(item) end) or nil },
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

local function row(item, first, archived)
  local label, done = title(item), item.done > 0
  local function select_item()
    -- 只在打开旧文档时选档，提交长正文不能把按下中的按钮挪走。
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
  local words = ui.vstack { align = "start", spacing = 2, frame = { w = "fill" }, padding = { left = first and 2 or 14, right = 6 },
    ui.text(label, { key = "title:" .. item.key, style = first and "title" or "label",
      color = done and color.tertiary or color.primary }),
    summary and ui.text(summary, { style = "subtitle", color = color.secondary }) or nil }
  local text = ui.button(words, select_item, { key = "open:" .. item.key, accessible_name = "打开 " .. label,
    frame = { w = "fill", h = first and 48 or 32 }, accent = "#FFFFFF14" })
  local action = archived and icon("Delete", "删除 " .. label, "delete:" .. item.key, function() remove(item) end)
    or not done and pin_button(item) or nil
  if first then return mark, ui.hstack { key = group_key(item), spacing = 4, text, action } end
  return ui.hstack { frame = { w = "fill", h = 32 }, padding = { left = 12 }, spacing = 12, mark, text, action }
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
    local stack = { key = "page:" .. i, frame = { w = "fill" }, spacing = 1 }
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
  if s.edit then return editor(s) end
  local bottom, head = pages(s)
  if s.history then
    return {
      size = #rows > 1 and "l" or "m",
      leading = icon("ChevronLeft", "返回列表", "home", back),
      center = ui.text("已完成 · " .. #rows, { style = "title" }),
      trailing = s.undo and undo_button(s.undo) or nil,
      bottom = bottom or ui.text("还没有已完成的待办", { color = color.secondary }),
    }
  end
  local mark, text = row(head, true)
  return {
    size = #rows == 1 and "s" or #rows == 2 and "m" or "l",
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
      if item.todo then pending = pending + 1 end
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

local function load()
  close()
  items = open()
  if not items then close(); retry = load; return end
  home()
  retry = nil
  prune()
end

local function current(s)
  if not retry then return view(s) end
  return {
    active = true, compact = { leading = ui.symbol("Warning", { color = color.warning }) },
    expanded = {
      size = "s", leading = ui.symbol("Warning", { color = color.warning }),
      center = ui.text(items and "改动尚未保存" or "无法读取随手记"),
      trailing = ui.button(ui.text("重试"), function() retry(); refresh() end,
        { key = "retry", frame = { w = 60, h = 32 } }),
    },
  }
end

island.preview(function(request)
  if request.kind ~= "activity" or request.channel ~= "notes" then return end
  local rows = {
    { key = "a", text = "15:00 产品评审\nB306 · 带上平板", todo = true, done = 0, pin = true },
    { key = "b", text = "给小林发设计稿", todo = true, done = 0 },
    { key = "c", text = "咖啡豆 · 水洗耶加雪菲", done = 0 },
    { key = "d", text = "下班取快递", todo = true, done = 0 },
  }
  return { view = view { rows = rows, pinned = rows[1], pending = 3, count = 4, group = 0, fixed = true }, accent = yellow }
end)

island.on("settings", function(next_cfg)
  if edit and not edit.id and cfg.default_kind ~= next_cfg.default_kind then
    edit.todo = next_cfg.default_kind == "todo"
  end
  cfg = next_cfg
  refresh()
end)
island.on("presentation", function(id, mode)
  if id ~= "notes" then return end
  if expanded and mode ~= "expanded" and items and not retry then
    home()
    refresh()
  end
  expanded = mode == "expanded"
end)
island.on("unload", function()
  if items and retry then retry() end
  forget_undo()
  close()
end)

load()
act = island.activity { id = "notes", channel = "notes", accent = yellow, view = current, state = state() }
