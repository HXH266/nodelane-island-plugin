--[[
==IslandPlugin==
@id          ime
@name        输入法指示
@description 实时显示当前输入法中英模式与大小写锁定状态，切换时轻提示并支持快捷切换
@version     0.1.1
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        ime.store/icon.png
==/IslandPlugin==

==Settings==
[only_caps_on]
type = "toggle"
label = "仅在大写锁定开启时显示大小写"
description = "关闭后收起胶囊始终并排显示中英与大小写（A / a）；开启后平时只显示中英，仅在 Caps Lock 开启时追加大写标记。"
default = false

[mode_label]
type = "select"
label = "中英标签样式"
default = "cn"
options = [
  { value = "cn", label = "中 / 英" },
  { value = "mix", label = "中 / EN" },
]

[alert_on_window_change]
type = "toggle"
label = "切换窗口导致中英变化时也提示"
description = "默认仅在同一窗口内切换中英输入模式时弹出轻提示；开启后切到输入模式不同的其他窗口时也会提示。"
default = false

[zh_color]
type = "color"
label = "中文模式强调色"
default = "#4DA6FF"

[caps_color]
type = "color"
label = "大写锁定强调色"
default = "#FF9F0A"
==/Settings==

==Channels==
[status]
label = "输入法与大小写"
description = "实时显示当前输入法中英模式与大小写状态；设为「按需」时，开启大写锁定会自动显示。"
kind     = "activity"
resident = "always"

[mode]
label = "中英切换提示"
description = "切换中文或英文输入模式时短暂提示。"
kind  = "alert"
level = "peek"

[caps]
label = "大小写切换提示"
description = "开启或关闭 Caps Lock 大写锁定时短暂提示。"
kind  = "alert"
level = "peek"
==/Channels==
]]

local ime = require "island.ime"
local p = require "island.presentation"
local ui, cfg = island.ui, island.settings
local color = p.color
local en_tint = "#58E1C2"

local act, baseline
local alerts = {}

local function with_alpha(hex, ratio)
  local alpha = (#hex >= 9 and tonumber(hex:sub(8, 9), 16)) or 255
  return hex:sub(1, 7) .. string.format("%02X", math.floor(alpha * ratio + 0.5))
end

local function build_state(raw)
  local zh_tint, caps_tint = cfg.zh_color, cfg.caps_color
  local mode_tint = raw.chinese and zh_tint or en_tint
  local mode_tag = raw.chinese and "中" or (cfg.mode_label == "mix" and "EN" or "英")
  local title = (raw.chinese and "中文输入" or "英文输入") .. (raw.caps_lock and " · 大写锁定" or "")
  local sub = raw.convertible
      and (raw.name .. " · " .. (raw.full_shape and "全角" or "半角") .. " · "
        .. (raw.chinese_punctuation and "中文标点" or "英文标点"))
      or (raw.name .. " · " .. raw.lang)

  return {
    chinese = raw.chinese,
    caps_lock = raw.caps_lock,
    full_shape = raw.full_shape,
    chinese_punctuation = raw.chinese_punctuation,
    controllable = raw.controllable,
    convertible = raw.convertible,
    name = raw.name,
    mode_tag = mode_tag,
    show_case = not cfg.only_caps_on or raw.caps_lock,
    zh_tint = zh_tint,
    caps_tint = caps_tint,
    mode_tint = mode_tint,
    accent = raw.caps_lock and caps_tint or mode_tint,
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

local function mode_badge(s, w, h, corner, style, show_dot, gradient)
  local top = with_alpha(s.mode_tint, gradient and 0.30 or (s.chinese and 0.24 or 0.16))
  local bot = gradient and with_alpha(s.mode_tint, 0.12) or nil
  local ink = (gradient or s.chinese) and s.mode_tint or color.primary
  return ui.zstack {
    key = "mode_badge",
    frame = { w = w, h = h },
    ui.canvas(w, h, function(g)
      local fill = bot and g:linear_gradient(0, 0, w, h, { { 0, top }, { 1, bot } }) or top
      g:rect(0, 0, w, h, { corner = corner, color = fill })
      if show_dot and s.caps_lock then
        local outer = gradient and 14 or 8
        local inner = gradient and 10 or 6
        local pad = gradient and 2 or 1
        g:rect(w - outer - (gradient and 2 or 0), h - outer - (gradient and 2 or 0), outer, outer,
          { corner = outer / 2, color = color.background })
        g:rect(w - outer - (gradient and 2 or 0) + pad, h - outer - (gradient and 2 or 0) + pad,
          inner, inner, { corner = inner / 2, color = s.caps_tint })
      end
    end),
    ui.text(s.mode_tag, { style = style, color = ink, transition = "fade" }),
  }
end

local function case_badge(s)
  local locked = s.caps_lock
  local fill = locked and with_alpha(s.caps_tint, 0.26) or color.surface
  local ink = locked and s.caps_tint or color.secondary
  return ui.zstack {
    key = "caps_badge",
    frame = { w = 22, h = 20 },
    ui.canvas(22, 20, function(g)
      g:rect(0, 0, 22, 20, { corner = 6, color = fill })
      if locked then g:rect(6, 16.5, 10, 1.8, { corner = 0.9, color = s.caps_tint }) end
    end),
    ui.text(locked and "A" or "a", { style = "metric", color = ink, transition = "fade" }),
  }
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
  local mode_pill = mode_badge(s, 22, 20, 6, "caption", false, false)
  local row = { spacing = 5, frame = { w = "fit" }, mode_pill }
  local col = { spacing = 4, mode_pill }
  if s.show_case then
    local case_pill = case_badge(s)
    row[2], col[2] = case_pill, case_pill
  end

  local can_mode, can_conv = s.controllable, s.convertible
  return {
    active = s.caps_lock,
    compact = { leading = ui.hstack(row), vertical = ui.vstack(col) },
    minimal = mode_badge(s, 22, 22, 7, "caption", true, false),
    expanded = {
      size = "l",
      leading = mode_badge(s, 48, 48, 14, "kpi", true, true),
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
            accent = s.chinese and s.zh_tint or nil,
            disabled = not can_mode,
            on_click = can_mode and on_toggle_mode or nil,
            accessible_name = "切换中英文输入模式",
          },
          {
            key = "caps_badge",
            icon = s.caps_lock and "Lock" or "Unlock",
            label = s.caps_lock and "大写已锁" or "小写输入",
            selected = s.caps_lock,
            accent = s.caps_lock and s.caps_tint or nil,
            on_click = on_toggle_caps,
            accessible_name = "切换 Caps Lock 大小写锁定",
          },
        },
        p.actions {
          {
            key = "toggle_shape",
            label = s.full_shape and "全角字符" or "半角字符",
            selected = s.full_shape,
            accent = s.full_shape and s.mode_tint or nil,
            disabled = not can_conv,
            on_click = can_conv and on_toggle_shape or nil,
            accessible_name = "切换全角与半角字符",
          },
          {
            key = "toggle_punct",
            label = s.chinese_punctuation and "中文标点" or "英文标点",
            selected = s.chinese_punctuation,
            accent = s.chinese_punctuation and s.mode_tint or nil,
            disabled = not can_conv,
            on_click = can_conv and on_toggle_punct or nil,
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

local function mode_alert_views(s)
  local sub = s.convertible and (s.name .. " · " .. (s.full_shape and "全角" or "半角")) or s.name
  return peek_alert("Edit", s.mode_tint, s.chinese and "中文输入" or "英文输入", sub, s.mode_tag, "tag")
end

local function caps_alert_views(s)
  local on = s.caps_lock
  local tint = on and s.caps_tint or color.secondary
  return peek_alert(
    on and "Lock" or "Unlock",
    tint,
    on and "大写锁定已开启" or "大写锁定已关闭",
    on and "输入字母将保持大写 A–Z" or "已恢复正常小写输入 a–z",
    on and "A" or "a",
    "caps_val"
  )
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
  local state = build_state(raw)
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
    publish_alert("caps", caps_alert_views(state), snap.caps_lock and state.caps_tint or color.secondary)
  end
  if snap.chinese ~= prev.chinese and (snap.window == prev.window or cfg.alert_on_window_change) then
    publish_alert("mode", mode_alert_views(state), state.mode_tint)
  end
end

island.preview(function(request)
  local sample = build_state {
    chinese = true, caps_lock = request.channel == "caps",
    full_shape = false, chinese_punctuation = true,
    controllable = true, convertible = true,
    name = "微软拼音", lang = "zh-CN",
  }
  if request.kind == "activity" and request.channel == "status" then
    return { view = status_views(sample), accent = sample.accent }
  elseif request.kind == "alert" and request.channel == "mode" then
    return { view = mode_alert_views(sample), accent = sample.mode_tint }
  elseif request.kind == "alert" and request.channel == "caps" then
    return { view = caps_alert_views(sample), accent = sample.caps_tint }
  end
end)

island.on("island.ime", function() refresh(true) end)
island.on("settings", function(settings)
  cfg = settings
  if baseline then sync_activity(baseline) else refresh(false) end
end)

local watch, err = ime.watch()
if watch then
  island.on("unload", function() watch:cancel() end)
else
  island.log.warn("watch", err)
end
refresh(false)
