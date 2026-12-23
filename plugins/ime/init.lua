--[[
==IslandPlugin==
@id          ime
@name        输入法指示
@description 在灵动岛查看和切换中英、大小写、全半角与标点，自选显示顺序、符号和配色
@version     0.2.5
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        ime.store/icon.png
@tags        效率 系统 输入法 键盘
==/IslandPlugin==

==Settings==
[indicators]
type = "custom"
label = "灵动岛显示项与顺序"
default = [
  { id = "mode", enabled = true },
  { id = "caps", enabled = true },
  { id = "shape", enabled = false },
  { id = "punct", enabled = false },
]

[only_caps_on]
type = "toggle"
label = "仅在大写锁定时显示大小写"
default = false

[compact_layout]
type = "select"
label = "横向布局"
default = "row"
options = [
  { value = "row", label = "单行" },
  { value = "stacked", label = "双行" },
  { value = "split", label = "两端" },
]

[badge_style]
type = "select"
label = "首项样式"
default = "plain"
options = [
  { value = "plain", label = "简洁" },
  { value = "keycap", label = "键帽" },
  { value = "line", label = "下划线" },
]

[spacing]
type = "slider"
label = "项目间距"
default = 6
min = 2
max = 8
step = 1

[mode_label]
type = "select"
label = "中英标签"
style = "dropdown"
default = "cn"
options = [
  { value = "cn", label = "中 / 英" },
  { value = "mix", label = "中 / EN" },
  { value = "latin", label = "ZH / EN" },
  { value = "custom", label = "自定义" },
]

[zh_tag]
type = "text"
label = "中文"
default = "中文"
max_length = 2
pattern = '^[^\s\p{C}\p{M}]+$'

[en_tag]
type = "text"
label = "英文"
default = "英文"
max_length = 2
pattern = '^[^\s\p{C}\p{M}]+$'

[zh_color]
type = "color"
label = "中文颜色"
default = "#4DA6FF"

[en_color]
type = "color"
label = "英文颜色"
default = "#58E1C2"

[upper_tag]
type = "text"
label = "大写"
default = "A"
max_length = 2
pattern = '^[^\s\p{C}\p{M}]+$'

[lower_tag]
type = "text"
label = "小写"
default = "a"
max_length = 2
pattern = '^[^\s\p{C}\p{M}]+$'

[caps_color]
type = "color"
label = "大写锁定颜色"
default = "#FF9F0A"

[shape_icon]
type = "toggle"
label = "用实心圆和半圆表示全角与半角"
description = "搜狗拼音可从右键菜单切换。要使用岛上按钮，请在搜狗「快捷键 → 输入切换」中开启「全半角切换」。"
default = true

[full_tag]
type = "text"
label = "全角"
default = "全角"
max_length = 2
pattern = '^[^\s\p{C}\p{M}]+$'

[half_tag]
type = "text"
label = "半角"
default = "半角"
max_length = 2
pattern = '^[^\s\p{C}\p{M}]+$'

[shape_color]
type = "color"
label = "全角颜色"
default = "#FFFFFF"

[wetype_shape]
type = "toggle"
label = "兼容微信输入法的全半角切换"
description = "从半角开始跟踪 Shift + 空格。请在微信输入法中启用此快捷键，否则点击全半角按钮可能输入空格。"
default = true

[punct_icon]
type = "toggle"
label = "用「。，」和「.,」表示标点"
description = "中文输入时可切换标点。搜狗拼音、微信输入法和微软拼音请启用 Ctrl + 句号。"
default = true

[zh_punct_tag]
type = "text"
label = "中文标点"
default = "中式"
max_length = 2
pattern = '^[^\s\p{C}\p{M}]+$'

[en_punct_tag]
type = "text"
label = "英文标点"
default = "英式"
max_length = 2
pattern = '^[^\s\p{C}\p{M}]+$'

[punct_color]
type = "color"
label = "中文标点颜色"
default = "#FFFFFF"

[alert_on_window_change]
type = "toggle"
label = "切换窗口时也提示输入法、中英和全半角变化"
description = "默认仅在同一窗口内切换时显示轻提醒。"
default = false
==/Settings==

==Channels==
[status]
label = "输入法状态"
description = "在插件设置中选择中英、大小写、全半角和标点。设为「按需」时，开启大写锁定会自动显示。"
kind     = "activity"
resident = "always"

[mode]
label = "输入法与中英切换提示"
description = "切换输入法时显示新名称，切换中英模式时显示当前模式。"
kind  = "alert"
level = "peek"

[caps]
label = "大小写切换提示"
description = "开启或关闭 Caps Lock 大写锁定时短暂提示。"
kind  = "alert"
level = "peek"

[shape]
label = "全半角切换提示"
description = "切换全角或半角字符时短暂提示。"
kind  = "alert"
level = "peek"
==/Channels==
]]

local ime = require "island.ime"
local p = require "island.presentation"
local ui, cfg, prefs = island.ui, island.settings, island.prefs
local color = p.color

local act, baseline
local alerts = {}

local function with_alpha(hex, ratio)
  local alpha = (#hex >= 9 and tonumber(hex:sub(8, 9), 16)) or 255
  return hex:sub(1, 7) .. string.format("%02X", math.floor(alpha * ratio + 0.5))
end

local titles = { mode = "输入模式", caps = "大小写", shape = "全角与半角", punct = "标点" }

-- custom 数组可由外部配置整体替换。忽略未知、重复或损坏的项目，补齐开关供用户重新编辑。
local function indicators(value)
  local rows, by_id = {}, {}
  local function add(id, enabled)
    if titles[id] and not by_id[id] and type(enabled) == "boolean" then
      local row = { id = id, enabled = enabled }
      rows[#rows + 1], by_id[id] = row, row
    end
  end
  if type(value) == "table" then
    for _, row in ipairs(value) do
      if type(row) == "table" then add(row.id, row.enabled) end
    end
  end
  for _, id in ipairs({ "mode", "caps", "shape", "punct" }) do
    add(id, id == "mode" or id == "caps")
  end
  return rows, by_id
end

local function mode_tags(c)
  if c.mode_label == "custom" then return c.zh_tag, c.en_tag end
  return c.mode_label == "latin" and "ZH" or "中", c.mode_label == "cn" and "英" or "EN"
end

local function build_state(raw, settings)
  local zh, en = mode_tags(settings)
  local mode_tint = raw.chinese and settings.zh_color or settings.en_color
  local title = (raw.chinese and "中文输入" or "英文输入") .. (raw.caps_lock and " · 大写锁定" or "")
  local width = raw.shape_available and (raw.full_shape and " · 全角" or " · 半角") or ""
  local sub = raw.convertible
      and (raw.name .. width .. " · "
        .. (raw.chinese_punctuation and "中文标点" or "英文标点"))
      or (raw.name .. " · " .. raw.lang)

  return {
    -- 同一轮输入事件共用设置快照；换设置时即使输入状态没变也要重新排版。
    settings = settings,
    chinese = raw.chinese,
    caps_lock = raw.caps_lock,
    full_shape = raw.full_shape,
    chinese_punctuation = raw.chinese_punctuation,
    controllable = raw.controllable,
    convertible = raw.convertible,
    shape_available = raw.shape_available,
    shape_controllable = raw.shape_controllable,
    name = raw.name,
    mode_tag = raw.chinese and zh or en,
    mode_tint = mode_tint,
    accent = raw.caps_lock and settings.caps_color or mode_tint,
    title = title,
    sub = sub,
  }
end

local function state_changed(prev, next_state)
  for k, v in pairs(next_state) do
    if prev[k] ~= v then return true end
  end
  return false
end

-- 标签最多两个码位。检查首字后是否还有 UTF-8 起始字节，避免把单个汉字当成宽标签。
local function two_chars(tag)
  return tag:find("[^\128-\191]", 2) ~= nil
end

local function wide(tag)
  return #tag > 2 and two_chars(tag)
end

local function mode_badge(s)
  return ui.zstack {
    key = "mode_badge",
    frame = { w = 48, h = 48 },
    ui.canvas(48, 48, function(g)
      local fill = g:linear_gradient(0, 0, 48, 48, {
        { 0, with_alpha(s.mode_tint, 0.30) }, { 1, with_alpha(s.mode_tint, 0.12) },
      })
      g:rect(0, 0, 48, 48, { corner = 14, color = fill })
      if s.caps_lock then
        g:rect(32, 32, 14, 14, { corner = 7, color = color.background })
        g:rect(34, 34, 10, 10, { corner = 5, color = s.settings.caps_color })
      end
    end),
    ui.text(s.mode_tag, { style = wide(s.mode_tag) and "title" or "kpi", color = s.mode_tint }),
  }
end

local function shape(g, full, ink)
  -- 同一圆形轮廓按字宽填满或填一半，单色下也能区分。
  g:arc(8, 8, 5.5, 0, 360, { width = 1.3, color = ink })
  g:clip(0, 0, full and 16 or 8, 16, function(ctx)
    ctx:rect(2.5, 2.5, 11, 11, { corner = 5.5, color = ink })
  end)
end

local function punctuation(g, chinese, ink)
  -- 字体中的句号和逗号都贴近基线。放大并居中这对符号，保留中文空心句号和英文实心点。
  if chinese then
    g:arc(4.5, 8, 2.6, 0, 360, { width = 1.5, color = ink })
  else
    g:rect(3.5, 6.5, 3, 3, { corner = 1.5, color = ink })
  end
  local x = chinese and 12.5 or 10.5
  g:rect(x - 1.5, 6.5, 3, 3, { corner = 1.5, color = ink })
  g:bezier({ { x + 0.7, 8 }, { x + 0.7, 10.5 }, { x - 1.5, 12 } }, { width = 1.4, color = ink })
end

local function indicator(item, style, format, dot)
  local stacked = format == "stacked"
  local narrow = format == "vertical" or format == "minimal"
  local tag = narrow and wide(item.tag) and item.short or item.tag
  -- 单行最宽 4 × 27 + 3 × 8 = 132 DIP。双行只有 24 DIP 高，去掉底板，按列对齐。
  if stacked then style = nil end
  local w = narrow and 22 or item.width
  if style == "keycap" then w = math.max(w, 22) end
  local h = stacked and 12 or 22
  local ink = item.tint
  local layers = { key = item.key, frame = { w = w, h = h } }
  if style == "keycap" or style == "line" then
    layers[1] = ui.canvas(w, h, function(g)
      if style == "keycap" then
        g:rect(0, 1, w, 20, { corner = 6, color = with_alpha(ink, 0.20) })
      else
        g:rect(w / 2 - 4, 19.5, 8, 1.5, { corner = 0.75, color = ink })
      end
    end)
  end
  if item.symbol then
    local side = stacked and 12 or p.size.icon
    layers[#layers + 1] = ui.canvas(16, 16, function(g) item.symbol(g, item.on, ink) end,
      { frame = { w = side, h = side } })
  else
    local font = (style == "plain" or tag == "a") and "title" or "metric"
    if stacked or (two_chars(tag) and (w <= 22 or style == "keycap")) then
      font = "caption"
    elseif two_chars(tag) then
      font = "label"
    end
    -- 独立的小写 a 没有上伸部，按字面中心对齐相邻的汉字和图标。
    layers[#layers + 1] = ui.text(tag, { style = font, color = ink,
      padding = tag == "a" and not stacked and { bottom = 3 } or nil })
  end
  if dot then
    layers[#layers + 1] = ui.canvas(w, h, function(g)
      g:rect(w - 6, h - 6, 6, 6, { corner = 3, color = color.background })
      g:rect(w - 5, h - 5, 4, 4, { corner = 2, color = dot })
    end)
  end
  return ui.zstack(layers)
end

local function compact_views(s)
  local c = s.settings
  local available = {}
  local function add(id, key, on, a, b, short, tint, symbol)
    -- 为两种状态预留同样宽度，切换时相邻项不跳动。
    local width = 16
    if not symbol and (two_chars(a) or two_chars(b)) then width = (wide(a) or wide(b)) and 27 or 22 end
    available[id] = { key = key, on = on, tag = on and a or b, short = short,
      tint = tint or color.secondary, width = width, symbol = symbol }
  end
  local zh, en = mode_tags(c)
  add("mode", "mode_badge", s.chinese, zh, en, s.chinese and "中" or "英", s.mode_tint)
  if not c.only_caps_on or s.caps_lock then
    add("caps", "caps_badge", s.caps_lock, c.upper_tag, c.lower_tag,
      s.caps_lock and "A" or "a", s.caps_lock and c.caps_color or color.primary)
  end
  -- 无转换上下文时返回的两个 false 不代表半角和英文标点。
  if s.shape_available then
    add("shape", "toggle_shape", s.full_shape, c.full_tag, c.half_tag,
      s.full_shape and "全" or "半", s.full_shape and c.shape_color, c.shape_icon and shape)
  end
  if s.convertible then
    add("punct", "toggle_punct", s.chinese_punctuation, c.zh_punct_tag, c.en_punct_tag,
      s.chinese_punctuation and "。" or ".", s.chinese_punctuation and c.punct_color, c.punct_icon and punctuation)
  end
  local rows, by_id = indicators(c.indicators)
  local visible = {}
  for _, row in ipairs(rows) do
    if row.enabled and available[row.id] then visible[#visible + 1] = available[row.id] end
  end
  if #visible == 0 then
    -- 保留展开入口，不用已关闭的项目冒充当前状态。
    local icon = ui.symbol("Edit", { key = "mode_badge", size = 16, color = color.secondary })
    return { leading = ui.hstack { frame = { w = "fit" }, icon }, vertical = icon }, icon
  end

  local layout = #visible == 1 and "row" or c.compact_layout
  local cut = layout == "row" and #visible or math.ceil(#visible / 2)
  if layout == "stacked" then
    for i = cut + 1, #visible do
      local top, bottom = visible[i - cut], visible[i]
      top.width = math.max(top.width, bottom.width)
      bottom.width = top.width
    end
  end
  local first = { spacing = c.spacing, frame = { w = "fit" } }
  local second, column = { spacing = c.spacing }, { spacing = c.spacing }
  for i, v in ipairs(visible) do
    local row = i <= cut and first or second
    local style = i == 1 and c.badge_style
    row[#row + 1] = indicator(v, style, layout)
    column[i] = indicator(v, style, "vertical")
  end
  local compact = { leading = ui.hstack(first), vertical = ui.vstack(column) }
  if layout == "stacked" then
    compact.leading = ui.vstack { frame = { w = "fit" }, spacing = 0, compact.leading, ui.hstack(second) }
  elseif layout == "split" then
    compact.trailing = ui.hstack(second)
  end
  local dot = by_id.caps.enabled and s.caps_lock and visible[1] ~= available.caps and c.caps_color
  return compact, indicator(visible[1], c.badge_style, "minimal", dot)
end

local sync_activity

local function toggle_action(fn)
  return function()
    baseline = fn()
    sync_activity(baseline)
  end
end

local on_toggle_mode = toggle_action(ime.toggle_mode)
local on_toggle_caps = toggle_action(ime.toggle_caps)
local on_toggle_shape = toggle_action(ime.toggle_shape)
local on_toggle_punct = toggle_action(ime.toggle_punctuation)

local function status_views(s)
  local compact, minimal = compact_views(s)
  local can_mode, can_punct = s.controllable, s.convertible and s.chinese
  return {
    active = s.caps_lock,
    compact = compact,
    minimal = minimal,
    expanded = {
      size = "l",
      leading = mode_badge(s),
      center = p.titles(s.title, s.sub),
      trailing = ui.hstack {
        spacing = 4,
        align = "center",
        ui.button(ui.symbol("Globe", { size = 15, color = color.secondary }), function()
          if not ime.open_settings() then island.log.warn("open_settings failed") end
        end, { key = "sys_ime", accessible_name = "打开系统语言与输入法设置", frame = { w = 34, h = 34 } }),
        ui.button(ui.symbol("Settings", { size = 15, color = color.secondary }),
          function() island.open_settings() end,
          { key = "plugin_prefs", accessible_name = "打开输入法指示设置", frame = { w = 34, h = 34 } }),
      },
      bottom = ui.vstack {
        spacing = 10,
        p.actions {
          {
            key = "toggle_mode",
            label = s.chinese and "中文输入" or "英文输入",
            selected = s.chinese,
            accent = s.chinese and s.mode_tint or nil,
            disabled = not can_mode,
            on_click = can_mode and on_toggle_mode or nil,
            accessible_name = "切换中英文输入模式",
          },
          {
            key = "caps_badge",
            icon = s.caps_lock and "Lock" or "Unlock",
            label = s.caps_lock and "大写已锁" or "小写输入",
            selected = s.caps_lock,
            accent = s.caps_lock and s.settings.caps_color or nil,
            on_click = on_toggle_caps,
            accessible_name = "切换 Caps Lock 大小写锁定",
          },
        },
        p.actions {
          {
            key = "toggle_shape",
            label = not s.shape_available and "全半角未启用" or (s.full_shape and "全角字符" or "半角字符"),
            selected = s.full_shape,
            accent = s.full_shape and s.mode_tint or nil,
            disabled = not s.shape_controllable,
            on_click = s.shape_controllable and on_toggle_shape or nil,
            accessible_name = "切换全角与半角字符",
          },
          {
            key = "toggle_punct",
            label = s.chinese_punctuation and "中文标点" or "英文标点",
            selected = s.chinese_punctuation,
            accent = s.chinese_punctuation and s.mode_tint or nil,
            disabled = not can_punct,
            on_click = can_punct and on_toggle_punct or nil,
            accessible_name = "切换中文与英文标点",
          },
        },
      },
    },
  }
end

local function peek_alert(icon, tint, title, subtitle, tag, key)
  return p.alert {
    size = "s",
    icon = icon,
    color = tint,
    compact_title = true,
    title = title,
    subtitle = subtitle,
    status = ui.text(tag, { key = key, style = "metric", color = tint }),
    trailing = ui.text(tag, { key = key, style = "kpi", color = tint }),
  }
end

local function mode_alert_views(s, switched)
  local title, sub = s.chinese and "中文输入" or "英文输入", s.name
  if switched then title, sub = sub, title end
  if s.shape_available then sub = sub .. (s.full_shape and " · 全角" or " · 半角") end
  return peek_alert("Edit", s.mode_tint, title, sub, s.mode_tag, "tag")
end

local function caps_alert_views(s)
  local on = s.caps_lock
  local tint = on and s.settings.caps_color or color.secondary
  return peek_alert(
    on and "Lock" or "Unlock",
    tint,
    on and "大写锁定已开启" or "大写锁定已关闭",
    on and "输入字母将保持大写 A–Z" or "已恢复正常小写输入 a–z",
    on and s.settings.upper_tag or s.settings.lower_tag,
    "caps_val"
  )
end

local function shape_alert_views(s)
  local c, full = s.settings, s.full_shape
  local tag = c.shape_icon and (full and "●" or "◐") or (full and c.full_tag or c.half_tag)
  return peek_alert("Edit", full and c.shape_color or color.secondary,
    full and "已切换到全角" or "已切换到半角", s.name, tag, "shape_val")
end

local function publish_alert(id, view, accent)
  if alerts[id] then
    alerts[id]:update { view = view, accent = accent }
  else
    alerts[id] = island.alert {
      id = id, channel = id, view = view, accent = accent,
      on_end = function() alerts[id] = nil end,
    }
  end
end

sync_activity = function(raw)
  local state = build_state(raw, cfg)
  local prev = act and act.state
  if not prev or prev.accent ~= state.accent then
    act = island.activity {
      id = "status", channel = "status", priority = 65,
      accent = state.accent, state = state, view = status_views,
    }
  elseif state_changed(prev, state) then
    act:set(state)
  end
  return state
end

local function refresh(notify)
  local snap = ime.status()
  local prev = baseline
  baseline = snap
  local state = sync_activity(snap)

  if not notify or not prev then return end
  if snap.caps_lock ~= prev.caps_lock then
    publish_alert("caps", caps_alert_views(state), snap.caps_lock and cfg.caps_color or color.secondary)
  end
  if snap.window ~= prev.window and not cfg.alert_on_window_change then return end
  -- 同一布局的两个输入法都可能处在中文模式；切换时合并提示，不把新输入法的宽度当成按键。
  local switched = snap.source_id ~= prev.source_id
  if switched or snap.chinese ~= prev.chinese then
    publish_alert("mode", mode_alert_views(state, switched), state.mode_tint)
  end
  if not switched and snap.shape_available and prev.shape_available
      and snap.full_shape ~= prev.full_shape then
    publish_alert("shape", shape_alert_views(state), snap.full_shape and cfg.shape_color or color.secondary)
  end
end

local function sample_state(settings, alternate)
  return build_state({
    chinese = not alternate, caps_lock = alternate,
    full_shape = alternate, chinese_punctuation = not alternate,
    controllable = true, convertible = true, shape_available = true, shape_controllable = true,
    name = "微软拼音", lang = "zh-CN",
  }, settings)
end

island.preview(function(request)
  local sample = sample_state(cfg, request.channel == "caps" or request.channel == "shape")
  if request.kind == "activity" and request.channel == "status" then
    return { view = status_views(sample), accent = sample.accent }
  elseif request.kind == "alert" and request.channel == "mode" then
    return { view = mode_alert_views(sample), accent = sample.mode_tint }
  elseif request.kind == "alert" and request.channel == "caps" then
    return { view = caps_alert_views(sample), accent = cfg.caps_color }
  elseif request.kind == "alert" and request.channel == "shape" then
    return { view = shape_alert_views(sample), accent = cfg.shape_color }
  end
end)

local function display_section(ctx)
  local c = ctx.settings
  local rows, by_id = indicators(c.indicators)
  local function save(items, only_caps_on)
    ctx.config.commit { settings = { indicators = items, only_caps_on = only_caps_on } }
    ctx.session:set {}
  end
  local function reorder(ids)
    if type(ids) ~= "table" or #ids ~= #rows then return end
    local ordered, used = {}, {}
    for i, id in ipairs(ids) do
      if not by_id[id] or used[id] then return end
      ordered[i], used[id] = by_id[id], true
    end
    save(ordered)
  end
  local zh, en = mode_tags(c)
  local examples = {
    mode = zh .. " / " .. en,
    caps = c.upper_tag .. " / " .. c.lower_tag,
    shape = c.shape_icon and "● / ◐" or c.full_tag .. " / " .. c.half_tag,
    punct = c.punct_icon and "。， / .," or c.zh_punct_tag .. " / " .. c.en_punct_tag,
  }
  local items = {}
  for i, row in ipairs(rows) do
    items[i] = prefs.entity_item {
      id = row.id, title = titles[row.id], enabled = row.enabled,
      badges = { prefs.badge { text = examples[row.id] } },
      on_toggle = function(enabled)
        if type(enabled) ~= "boolean" then return end
        local changed = indicators(rows)
        changed[i].enabled = enabled
        save(changed)
      end,
    }
  end
  return prefs.section {
    title = "显示内容",
    description = "拖动调整顺序。精简时保留第一项，自动跳过输入法不支持的状态。",
    actions = {
      prefs.action { label = "全部显示", on_click = function()
        local all = indicators(rows)
        for _, row in ipairs(all) do row.enabled = true end
        save(all, false)
      end },
      prefs.action { label = "恢复默认", style = "subtle", on_click = function() save(indicators({}), false) end },
    },
    children = {
      prefs.collection { id = "indicators", items = items, reorderable = true, on_reorder = reorder },
      prefs.setting { key = "only_caps_on", visible = by_id.caps.enabled },
    },
  }
end

island.preferences { mount = function(ctx)
  return {
    state = { alternate = false },
    view = function(state, session)
      local c = ctx.settings
      -- 两组互补示例覆盖每种标签，不读取或切换前台窗口的输入法。
      local sample = sample_state(c, state.alternate)
      local preview = prefs.island_preview { id = "preview", view = status_views(sample), accent = sample.accent }
      local function preview_section(content)
        return prefs.section {
          title = "效果预览",
          description = state.alternate and "英文 · 大写 · 全角 · 英文标点" or "中文 · 小写 · 半角 · 中文标点",
          actions = { prefs.action { label = "切换示例", icon = "Sync", style = "subtle", on_click = function()
            session:set { alternate = not state.alternate }
          end } },
          children = { content },
        }
      end
      local custom = c.mode_label == "custom"
      local function conversion(id, icon, on, off, tint)
        return prefs.section {
          title = titles[id], children = {
            prefs.setting { key = icon },
            prefs.setting { key = on, visible = not c[icon] },
            prefs.setting { key = off, visible = not c[icon] },
            prefs.setting { key = tint },
          },
        }
      end
      return prefs.page { tabs = {
        { id = "display", title = "灵动岛显示", children = {
          -- 预览与排版并排，窄窗由宿主改为上下排列。
          preview_section(prefs.grid { columns = 2, children = {
            preview,
            prefs.settings_section { keys = c.compact_layout == "stacked"
              and { "compact_layout", "spacing" } or { "compact_layout", "badge_style", "spacing" } },
          } }),
          display_section(ctx),
          prefs.settings_section { title = "输入法兼容", keys = { "wetype_shape" } },
          prefs.settings_section { title = "切换提示", keys = { "alert_on_window_change" } },
        } },
        { id = "labels", title = "标签与配色", children = {
          preview_section(preview),
          prefs.grid {
            columns = 2,
            children = {
              prefs.section {
                title = titles.mode,
                description = "标签限 1–2 个字符，侧边和精简时使用短标。",
                children = {
                  prefs.setting { key = "mode_label" },
                  prefs.setting { key = "zh_tag", visible = custom },
                  prefs.setting { key = "en_tag", visible = custom },
                  prefs.setting { key = "zh_color" }, prefs.setting { key = "en_color" },
                },
              },
              prefs.settings_section { title = titles.caps, keys = { "upper_tag", "lower_tag", "caps_color" } },
              conversion("shape", "shape_icon", "full_tag", "half_tag", "shape_color"),
              conversion("punct", "punct_icon", "zh_punct_tag", "en_punct_tag", "punct_color"),
            },
          },
        } },
      } }
    end,
  }
end }

island.on("island.ime", function() refresh(true) end)
island.on("settings", function(settings)
  local changed = cfg.wetype_shape ~= settings.wetype_shape
  cfg = settings
  if changed then ime.set_wetype_shape_hotkey(cfg.wetype_shape) end
  if baseline and not changed then sync_activity(baseline) else refresh(false) end
end)

ime.set_wetype_shape_hotkey(cfg.wetype_shape)
local watch, err = ime.watch()
if watch then
  island.on("unload", function() watch:cancel() end)
else
  island.log.warn("watch", err)
end
refresh(false)
