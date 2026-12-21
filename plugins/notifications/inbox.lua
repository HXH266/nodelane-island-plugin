-- 待处理通知收件箱：32 条上限队列、双槽锚点分页记忆、一级列表与二级全文滚动详情。
local apps = require "island.apps"
local clipboard = require "island.clipboard"
local p = require "island.presentation"
local model = require "model"
local rules = require "rules"

local ui = island.ui
local color = model.color
local blue, mint, amber = model.blue, model.mint, model.amber

local I = {}
-- 宿主每个分页器最多 8 页，每页两行；32 条待处理通知分成最新和更早两组。
local GROUP_SIZE = 8 * 2

function I.find_pending(id)
  for i, row in ipairs(model.pending) do
    if row.id == id then return i, row end
  end
end

local function trim_pending_avatars()
  -- 旧消息仍可查看全文，只给最新一组保留头像。
  for i = GROUP_SIZE + 1, #model.pending do
    model.pending[i].avatar_src = nil
  end
end

function I.remove_pending_at(index)
  local removed = table.remove(model.pending, index)
  if removed.id == model.selected_id then model.selected_id = nil end
  if removed.id == model.last_anchor_id then
    local neighbor = model.pending[index] or model.pending[index - 1]
    model.last_anchor_id = neighbor and neighbor.id
  end
end

function I.insert_pending(row)
  if model.cfg.keep_inbox == false or model.is_ignored(row.id) or rules.ignored_by_app(row) then
    return false
  end
  local existing = I.find_pending(row.id)
  if existing then I.remove_pending_at(existing) end
  local pos = 1
  while model.pending[pos] and model.pending[pos].order > row.order do
    pos = pos + 1
  end
  table.insert(model.pending, pos, row)
  while #model.pending > model.MAX_PENDING do
    I.remove_pending_at(#model.pending)
  end
  trim_pending_avatars()
  return true
end

function I.clear()
  -- 只处理岛上已入列的通知，保留 Windows 原通知和仍在展示的横幅。
  for _, row in ipairs(model.pending) do model.mark_ignored(row.id) end
  model.pending = {}
  I.publish()
end

local function dismiss(row)
  model.mark_ignored(row.id)
  local index = I.find_pending(row.id)
  if index then
    I.remove_pending_at(index)
    I.publish()
  end
end

local function open_app(row)
  if apps.activate(row.source, row.app_label) then
    dismiss(row)
  else
    model.show_feedback("warning", "无法打开 " .. row.app_label)
  end
end

function I.copy_code(row, on_before_feedback)
  if not row.code then return end
  if clipboard.write(row.code) then
    if on_before_feedback then on_before_feedback() end
    dismiss(row)
    model.show_feedback("success", "已复制验证码 " .. row.code, row.app_label)
  else
    model.show_feedback("error", "无法写入剪贴板，请重试")
  end
end

function I.copy_full(row)
  if row.code then
    return I.copy_code(row)
  end
  local text = row.title and (row.body and (row.title .. "\n" .. row.body) or row.title) or row.app_label
  if clipboard.write(text) then
    model.show_feedback("success", "已复制通知内容", row.app_label)
  else
    model.show_feedback("error", "无法写入剪贴板，请重试")
  end
end

-- 翻页、切换详情只更新岛上视图，避免打断设置页正在编辑的输入。
local function navigate(selected_id, anchor_id)
  model.selected_id = selected_id
  model.last_anchor_id = anchor_id or model.last_anchor_id
  model.inbox_handle:set { selected_id = selected_id or false, anchor_id = model.last_anchor_id or false }
end

local function inbox_row_view(row)
  local vis = model.row_visuals(row)
  local title = (row.title and model.strip_mention_prefix(row.title)) or row.app_label
  local subtitle
  if not row.title then
    subtitle = "收到新通知"
  elseif row.body_single and not row.code then
    subtitle = row.app_label .. " · " .. row.body_single
  else
    subtitle = row.app_label
  end

  local main = ui.hstack {
    frame = { w = "fill" },
    padding = { x = 8 },
    spacing = 8,
    vis.list,
    ui.vstack {
      frame = { w = "fill" },
      align = "start",
      spacing = 1,
      ui.hstack {
        spacing = 5, ui.text(title),
        row.mention and ui.text("@我", { style = "caption", color = blue, shrink = false }) or nil,
      },
      ui.text(subtitle, { style = "caption", color = color.secondary }),
    },
    ui.text(row.time, { style = "caption", color = color.secondary, shrink = false }),
  }

  local launch = model.cfg.content == "source"
  local open_btn = ui.button(main, function()
    if launch then open_app(row) else navigate(row.id, row.id) end
  end, {
    key = (launch and "launch:" or "open:") .. row.id,
    accessible_name = launch and ("打开 " .. row.app_label) or ("查看通知：" .. title),
    frame = { w = "fill", h = 44 },
  })

  -- 验证码和复制图标共用一个点击区，保留完整码值，标题优先省略。
  local copy_btn = row.code and ui.button(ui.hstack {
    spacing = 4, padding = { x = 6 },
    ui.text(row.code, { style = "caption", color = mint, shrink = false }),
    ui.symbol("Copy", { size = 14, color = mint }),
  }, function() I.copy_code(row) end, {
    key = "copy:" .. row.id, accessible_name = "复制验证码 " .. row.code,
    frame = { h = 32 }, accent = mint, shrink = false,
  }) or nil
  return ui.hstack {
    frame = { w = "fill", h = 44 }, spacing = 6, open_btn, copy_btn,
    model.close_button("ignore:" .. row.id, title, function() dismiss(row) end),
  }
end

local function icon_circle(key_id, symbol_name, tint, label, on_click, selected)
  return ui.button(
    ui.symbol(symbol_name, { size = 16, color = tint }),
    on_click,
    {
      key = key_id,
      selected = selected,
      accessible_name = label,
      frame = { w = 36, h = 36 },
      shrink = false,
    }
  )
end

local function inbox_detail_view(row)
  local is_quiet = rules.app_mode(row.source) == "quiet"
  local sub = row.time .. (row.code and (" · 验证码 " .. row.code) or "") .. (is_quiet and " · 轻提示" or "")
  return {
    size = "l",
    -- 宿主默认将 leading 在头像栏居中；右侧补 spacer 使返回按钮紧贴左边界，与下方滚动正文严格左对齐。
    leading = ui.hstack {
      icon_circle(
        "back",
        "ChevronLeft",
        color.primary,
        "返回通知列表",
        function() navigate(nil) end
      ),
      ui.spacer(),
    },
    -- 宿主 trailing 栏宽上限为 88 DIP 且栏间距固定 12 DIP：忽略占右栏与列表删除列对齐，其余按钮置于中栏保持一致 12 DIP 间距与固定尺寸。
    center = ui.hstack {
      key = "detail_head:" .. row.id,
      frame = { w = "fill" },
      spacing = 12,
      ui.vstack {
        frame = { w = "fill", min_w = 48 },
        align = "start",
        spacing = 2,
        ui.text(row.app_label, { style = "title", color = color.primary, scroll = { mode = "bounce" } }),
        ui.text(sub, { style = "caption", color = color.secondary, scroll = { mode = "bounce" } }),
      },
      icon_circle(
        "detail_copy:" .. row.id,
        "Copy",
        row.code and mint or color.primary,
        row.code and ("复制验证码 " .. row.code) or "复制通知全文",
        function() I.copy_full(row) end
      ),
      icon_circle(
        "detail_quiet:" .. row.id,
        "QuietHours",
        is_quiet and amber or color.secondary,
        is_quiet and ("恢复 " .. row.app_label .. " 常规横幅") or ("将 " .. row.app_label .. " 设为轻提示"),
        function()
          local next_mode = is_quiet and "default" or "quiet"
          model.on_apply_app_mode(row.source, next_mode)
          local sub_note = model.runtime_modes[row.source] and "打开插件设置后保存" or nil
          model.show_feedback(
            "info",
            next_mode == "quiet" and ("已将 " .. row.app_label .. " 设为轻提示")
              or ("已恢复 " .. row.app_label .. " 常规横幅"),
            sub_note
          )
        end,
        is_quiet
      ),
      ui.button(
        ui.text("打开"),
        function() open_app(row) end,
        { key = "detail_open:" .. row.id, accessible_name = "打开 " .. row.app_label, frame = { w = 52, h = 36 }, shrink = false }
      ),
    },
    trailing = model.close_button("detail_ignore:" .. row.id, row.title or row.app_label, function() dismiss(row) end, 36),
    bottom = ui.scroll_text(model.full_detail_text(row), { key = "text:" .. row.id }),
  }
end

function I.view(s)
  local rows = s.rows
  local count = #rows
  local app_set, app_count, codes, mentions = {}, 0, 0, 0
  local selected_row, anchor = nil, 1
  for index, r in ipairs(rows) do
    if r.id == s.selected_id then selected_row = r end
    if r.id == s.anchor_id then anchor = index end
    if not app_set[r.source] then
      app_set[r.source] = true
      app_count = app_count + 1
    end
    if r.code then codes = codes + 1 end
    if r.mention then mentions = mentions + 1 end
  end

  local accent = codes > 0 and mint or blue
  local bell_compact = ui.symbol("Bell", { key = "bell", size = 16, color = accent })
  local count_compact = ui.text(tostring(count), { key = "count", style = "metric", transition = "numeric" })

  local expanded_slot
  if selected_row then
    expanded_slot = inbox_detail_view(selected_row)
  else
    local summary = { count .. " 条待处理" }
    if app_count > 1 then
      summary[#summary + 1] = " · " .. app_count .. " 个应用"
    end
    if codes > 0 then
      summary[#summary + 1] = " · "
      summary[#summary + 1] = { text = codes .. " 个验证码", color = mint }
    elseif mentions > 0 then
      summary[#summary + 1] = " · "
      summary[#summary + 1] = { text = mentions .. " 条@我", color = blue }
    end

    local older = anchor > GROUP_SIZE
    local offset = older and GROUP_SIZE or 0
    local pages = {
      key = older and "older_pages" or "pages",
      initial_page = math.ceil((anchor - offset) / 2),
      on_change = function(_, key)
        -- 用页首通知的稳定 ID 记位置，新消息插入后仍可返回原条目。
        local id = key and key:match("^page:(.+)$")
        if id and I.find_pending(id) then navigate(nil, id) end
      end,
    }
    for first = offset + 1, math.min(count, offset + GROUP_SIZE), 2 do
      local second = rows[first + 1]
      pages[#pages + 1] = ui.vstack {
        key = "page:" .. rows[first].id,
        spacing = 8,
        frame = { w = "fill" },
        inbox_row_view(rows[first]),
        second and inbox_row_view(second),
      }
    end
    expanded_slot = {
      size = count == 1 and "m" or "l",
      leading = p.badge("Bell", accent, "bell"),
      center = ui.hstack {
        frame = { w = "fill" }, spacing = 8,
        ui.vstack {
          frame = { w = "fill" }, align = "start", spacing = 2,
          ui.text(older and "更早通知" or "系统通知", { key = "title", style = "title" }),
          ui.text(summary, { key = "sub", style = "subtitle", color = color.secondary,
            scroll = { mode = "bounce", delay_ms = 1000, end_delay_ms = 1000 } }),
        },
        count > GROUP_SIZE and ui.button(ui.text(older and "最新" or "更早"), function()
          navigate(nil, rows[older and 1 or GROUP_SIZE + 1].id)
        end, {
          key = older and "latest" or "older", frame = { w = 48, h = 36 }, shrink = false,
          accessible_name = older and "返回最新通知" or "查看更早的通知",
        }) or nil,
      },
      trailing = ui.hstack {
        spacing = 6,
        icon_circle("settings", "Settings", color.secondary, "打开系统通知插件设置", island.open_settings),
        ui.button(ui.text("清空"), I.clear, {
          key = "clear", frame = { w = 46, h = 36 }, shrink = false,
          accessible_name = "清空岛上全部 " .. count .. " 条待处理通知",
        }),
      },
      bottom = #pages > 1 and ui.pager(pages) or pages[1],
    }
  end

  return {
    active = true,
    minimal = ui.symbol("Bell", { key = "bell", size = 16, color = accent }),
    compact = {
      leading = ui.hstack { frame = { w = "fit" }, spacing = 5, bell_compact, count_compact },
      vertical = ui.vstack { spacing = 4, bell_compact, count_compact },
    },
    expanded = expanded_slot,
  }
end

function I.publish()
  if #model.pending == 0 or model.cfg.keep_inbox == false then
    model.selected_id, model.last_anchor_id = nil, nil
    if model.inbox_handle then
      model.inbox_handle:finish()
      model.inbox_handle = nil
    end
  elseif model.inbox_handle then
    model.inbox_handle:set {
      rows = model.pending,
      selected_id = model.selected_id or false,
      anchor_id = model.last_anchor_id or false,
    }
  else
    model.inbox_handle = island.activity {
      id = "inbox",
      channel = "inbox",
      accent = blue,
      state = { rows = model.pending },
      view = I.view,
    }
  end
  -- 横幅超时、单条处理和整箱清理都可能发生在通知批次之外。
  model.refresh_prefs()
end

function I.on_presentation(id, mode)
  if id == "inbox" and mode ~= "expanded" and model.selected_id then
    navigate(nil)
  end
end

return I
