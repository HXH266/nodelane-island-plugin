--[[
==IslandPlugin==
@id          devices
@name        设备电量
@description 显示蓝牙与 2.4G 无线鼠标、键盘、耳机等设备电量，并提示蓝牙与音频外设连接、断开
@version     0.3.0
@author      NodeLane
@api         1
@icon        devices.store/icon.png
==/IslandPlugin==

==Settings==
[accent]
type = "color"
label = "设备强调色"
default = "#0A84FF"

[show_battery]
type = "toggle"
label = "显示设备电量"
description = "在灵动岛上显示已连接无线设备的电量面板。"
default = true

[show_numbers]
type = "toggle"
label = "显示数字"
description = "在收起时的电量圆环旁显示百分比；关闭后只显示圆环。"
default = true

[warning]
type = "slider"
label = "预警阈值"
description = "电量不高于此值时使用预警颜色，并触发预警提示。"
default = 25
min = 5
max = 95
step = 1
unit = "%"
gte = "critical"

[critical]
type = "slider"
label = "告警阈值"
description = "电量不高于此值时使用告警颜色，并触发告警提示。"
default = 15
min = 1
max = 90
step = 1
unit = "%"
lte = "warning"

[battery_color]
type = "color"
label = "正常电量颜色"
default = "#30D158"

[warning_color]
type = "color"
label = "预警颜色"
default = "#FF9F0A"

[critical_color]
type = "color"
label = "告警颜色"
default = "#FF453A"

[notify_connect]
type = "toggle"
label = "设备接入时提示"
description = "蓝牙或音频外设连接时在岛上提示。"
default = true

[show_disconnected]
type = "toggle"
label = "提示设备断开"
default = true

[notify_battery]
type = "toggle"
label = "电量提示"
description = "设备电量降至预警或告警阈值时提示。"
default = true

[device_options]
type = "custom"
label = "设备选项"
default = []
==/Settings==

==Channels==
[connected]
label = "设备已连接"
description = "蓝牙或音频外设连接时提示。"
kind  = "alert"
level = "banner"

[disconnected]
label = "设备已断开"
description = "蓝牙或音频外设断开时提示。"
kind  = "alert"
level = "peek"

[battery]
label = "设备电量"
description = "在灵动岛上显示已连接蓝牙与 2.4G 无线设备的电量。"
kind  = "activity"
resident = "always"

[battery_low]
label = "设备电量提醒"
description = "设备电量降至预警或告警阈值时提醒。"
kind  = "alert"
level = "banner"
==/Channels==
]]
local devices = require "island.devices"
local p = require "island.presentation"
local forms = require "island.forms"
local ui, cfg = island.ui, island.settings
local prefs = island.prefs
local color = p.color

local kinds = {
  headphones = { symbol = "Headphones", label = "耳机" },
  speaker    = { symbol = "Volume",     label = "音频输出" },
  microphone = { symbol = "Mic",        label = "音频输入" },
  phone      = { symbol = "Phone",      label = "手机音频" },
  camera     = { symbol = "Video",      label = "视频设备" },
  bluetooth  = { symbol = "Bluetooth",  label = "蓝牙设备" },
  mouse      = { symbol = "Bluetooth",  label = "无线鼠标" },
  keyboard   = { symbol = "Bluetooth",  label = "无线键盘" },
  wireless   = { symbol = "Bluetooth",  label = "无线设备" },
}

local function color_or(value, fallback)
  if type(value) == "string" and value:match("^#%x%x%x%x%x%x$") then return value end
  return fallback
end

local function digest(value)
  local hash = 5381
  for i = 1, #value do
    hash = (hash * 33 + value:byte(i)) % 0x80000000
  end
  return string.format("%08x", hash)
end

local function battery_tone(level, item)
  if level <= cfg.critical then return cfg.critical_color end
  if level <= cfg.warning then return cfg.warning_color end
  return (item and item.color) or cfg.battery_color
end

local function item_tint(item)
  return (item and item.color) or cfg.accent
end

local function battery_text(battery, tint)
  return ui.text(battery .. "%", { key = "bat", style = "metric", color = tint, transition = "numeric" })
end

local function battery_ring(level, tint, size, width, key, center)
  return ui.ring(level / 100, {
    key = key, frame = { w = size, h = size }, width = width, color = tint, cap = "round", center = center,
  })
end

local function device_icon(kind, size, tint, key)
  if kind == "mouse" then
    return ui.canvas(24, 24, function(g)
      g:path({{10, 3}, {8, 4}, {6.5, 7}, {6, 11}, {6, 15}, {7, 19}, {9, 21},
        {15, 21}, {17, 19}, {18, 15}, {18, 11}, {17.5, 7}, {16, 4}, {14, 3}},
        { color = tint, width = 1.8, closed = true })
      g:line(12, 3, 12, 9.5, { color = tint, width = 1.8 })
      g:rect(11.1, 5.2, 1.8, 3.6, { corner = 0.9, color = tint })
    end, { key = key, frame = { w = size, h = size } })
  elseif kind == "keyboard" then
    return ui.canvas(24, 24, function(g)
      g:path({{5, 7}, {19, 7}, {21, 9}, {21, 16}, {19, 18}, {5, 18}, {3, 16}, {3, 9}},
        { color = tint, width = 1.8, closed = true })
      for i = 0, 4 do
        g:rect(6 + i * 2.8, 10, 1.5, 1.5, { corner = 0.4, color = tint })
      end
      for i = 0, 3 do
        g:rect(7.4 + i * 2.8, 12.8, 1.5, 1.5, { corner = 0.4, color = tint })
      end
      g:line(8, 16.2, 16, 16.2, { color = tint, width = 1.4 })
    end, { key = key, frame = { w = size, h = size } })
  end
  local info = kinds[kind] or kinds.wireless
  return ui.symbol(info.symbol or "Bluetooth", { key = key, size = size - 2, color = tint })
end

local function connected_view(dev, kind)
  local compact_trailing, expanded_trailing
  local battery = dev.battery
  if battery ~= nil then
    local tone = battery_tone(battery, nil)
    compact_trailing = battery_text(battery, tone)
    expanded_trailing = ui.hstack {
      spacing = p.gap.inline,
      ui.ring(battery / 100, { color = tone }),
      battery_text(battery, color.primary),
    }
  else
    compact_trailing = ui.text("已连接", { color = color.positive })
    expanded_trailing = ui.symbol("Check", { size = 20, color = color.positive })
  end
  return p.alert {
    size = "s", icon = kind.symbol or "Bluetooth", color = cfg.accent, compact_title = true,
    title = dev.name, subtitle = "已连接 · " .. kind.label,
    status = compact_trailing, trailing = expanded_trailing,
  }
end

local function disconnected_view(dev, kind)
  return p.alert {
    size = "s", icon = kind.symbol or "Bluetooth", color = color.secondary, background = color.surface,
    title = dev.name, subtitle = kind.label .. "已断开连接", compact_title = true,
    status = ui.text("已断开", { color = color.tertiary }),
  }
end

local function device_options()
  local map = {}
  for _, opt in ipairs(type(cfg.device_options) == "table" and cfg.device_options or {}) do
    if type(opt) == "table" and type(opt.id) == "string" then map[opt.id] = opt end
  end
  return map
end

local function battery_items(rows)
  local options = device_options()
  local list = {}
  for _, dev in ipairs(rows or {}) do
    if type(dev) == "table" and type(dev.battery) == "number" and dev.connected ~= false then
      local info = kinds[dev.kind] or kinds.wireless
      local name = type(dev.name) == "string" and dev.name ~= "" and dev.name or info.label
      local id = tostring(dev.id or name)
      local opt = options[id] or {}
      list[#list + 1] = {
        id = id, name = name, kind = dev.kind, symbol = info.symbol or "Bluetooth",
        kind_label = info.label, battery = dev.battery,
        read = opt.read ~= false, compact = opt.compact ~= false,
        expanded = opt.expanded ~= false, color = color_or(opt.color, nil),
      }
    end
  end
  table.sort(list, function(a, b)
    if a.battery ~= b.battery then return a.battery < b.battery end
    if a.name ~= b.name then return a.name < b.name end
    return a.id < b.id
  end)
  return list
end

local function same_battery(a, b)
  if #a ~= #b then return false end
  for i = 1, #a do
    local x, y = a[i], b[i]
    if x.id ~= y.id or x.name ~= y.name or x.kind ~= y.kind or x.symbol ~= y.symbol
      or x.kind_label ~= y.kind_label or x.battery ~= y.battery or x.read ~= y.read
      or x.compact ~= y.compact or x.expanded ~= y.expanded or x.color ~= y.color then
      return false
    end
  end
  return true
end

local function active_items(list)
  local out = {}
  for _, item in ipairs(list) do
    if item.read ~= false then out[#out + 1] = item end
  end
  return out
end

local function battery_views(state)
  local all = state.devices or {}
  local active, compact_items, expanded_items = {}, {}, {}
  for _, item in ipairs(all) do
    if item.read ~= false then
      active[#active + 1] = item
      if item.compact ~= false then compact_items[#compact_items + 1] = item end
      if item.expanded ~= false then expanded_items[#expanded_items + 1] = item end
    end
  end
  if #active == 0 then
    local icon = ui.symbol("Battery", { key = "icon", color = cfg.accent })
    return {
      compact = { leading = icon }, minimal = icon,
      expanded = { size = "s", leading = icon, center = p.titles("设备电量", "暂无设备") },
    }
  end
  local accent = cfg.accent
  local first = active[1]
  -- 收起时优先显示电量最低的设备；用户隐藏全部收起项时退回电池图标。
  local compact_list = #compact_items > 0 and compact_items or { first }
  local row = { spacing = p.gap.controls, frame = { w = "fit" } }
  for i = 1, math.min(#compact_list, 2) do
    local item = compact_list[i]
    local tone = battery_tone(item.battery, item)
    local tint = item_tint(item)
    row[#row + 1] = ui.hstack { spacing = cfg.show_numbers and 4 or 0, frame = { w = "fit" },
      battery_ring(item.battery, tone, 22, 3, "icon:" .. item.id,
        device_icon(item.kind, 12, tint, "ring:icon:" .. item.id)),
      cfg.show_numbers and ui.text(item.battery .. "%", { key = "battery:" .. item.id,
        style = "label", color = tone, transition = "numeric" }) or nil,
    }
  end
  if #compact_list > 2 then
    row[#row + 1] = ui.text("+" .. (#compact_list - 2), { key = "more:compact", style = "caption",
      color = color.secondary })
  end
  local compact = { leading = ui.hstack(row) }
  local first_tone = battery_tone(first.battery, first)
  compact.vertical = ui.vstack { spacing = 4, align = "center",
    battery_ring(first.battery, first_tone, 22, 3, "vertical:ring",
      device_icon(first.kind, 12, item_tint(first), "vertical:icon")),
    cfg.show_numbers and ui.text(first.battery .. "%", { key = "vertical:battery", style = "caption",
      color = first_tone, transition = "numeric" }) or nil,
  }
  local minimal = battery_ring(first.battery, first_tone, 22, 3, "minimal",
    device_icon(first.kind, 12, item_tint(first), "minimal:icon"))
  local rows = { spacing = 6, align = "start", frame = { w = "fill" } }
  if #expanded_items == 0 then
    rows[#rows + 1] = ui.text("未选择在展开页显示的设备", { key = "empty:expanded", style = "caption",
      color = color.secondary })
  else
    for i = 1, math.min(#expanded_items, 4) do
      local item = expanded_items[i]
      local tone = battery_tone(item.battery, item)
      local tint = item_tint(item)
      rows[#rows + 1] = ui.hstack { spacing = 10, frame = { w = "fill" },
        device_icon(item.kind, 20, tint, "row:icon:" .. item.id),
        ui.vstack { align = "start", spacing = 1, frame = { w = "fill" },
          ui.text(item.name, { key = "row:name:" .. item.id, color = color.primary, frame = { w = "fill" } }),
          ui.text(item.kind_label, { key = "row:kind:" .. item.id, style = "caption", color = color.secondary }),
        },
        ui.hstack { spacing = 6, frame = { w = "fit" },
          battery_ring(item.battery, tone, 22, 3, "row:ring:" .. item.id, nil),
          ui.zstack { align = "end", frame = { w = 38 },
            ui.text(item.battery .. "%", { key = "row:battery:" .. item.id, style = "metric",
              color = tone, transition = "numeric" }),
          },
        },
      }
    end
    if #expanded_items > 4 then
      rows[#rows + 1] = ui.text("另有 " .. (#expanded_items - 4) .. " 台设备", { key = "more:expanded",
        style = "caption", color = color.secondary })
    end
  end
  local shown = math.min(#expanded_items, 4)
  local size = (shown <= 1 and "m") or (shown <= 3 and "l") or "xl"
  return {
    active = true,
    compact = compact,
    minimal = minimal,
    expanded = {
      size = size,
      leading = p.badge("Battery", accent, "badge"),
      center = p.titles("设备电量",
        (#active == 1 and "1 台设备已连接" or ("共 " .. #active .. " 台设备已连接"))),
      trailing = ui.hstack { spacing = 6,
        battery_ring(first.battery, first_tone, 22, 3, "summary:ring", nil),
        ui.zstack { align = "end", frame = { w = 38 },
          ui.text(first.battery .. "%", { key = "summary:battery", style = "metric", color = first_tone,
            transition = "numeric" }),
        },
      },
      bottom = ui.vstack(rows),
    },
  }
end

local function sample_items()
  return battery_items {
    { id = "preview-headphones", name = "蓝牙耳机", kind = "headphones",
      connected = true, bluetooth = true, battery = 70 },
    { id = "preview-mouse", name = "无线鼠标", kind = "mouse",
      connected = true, bluetooth = false, battery = 95 },
  }
end

local known, pending, alerts = {}, {}, {}
local battery_act, battery_timer
local last_rows, last_items
local low_state, low_alerts = {}, {}
local have_baseline = false

local function dismiss_low_alert(id)
  local entry = low_alerts[id]
  if not entry then return end
  low_alerts[id] = nil
  if entry.handle then entry.handle:dismiss() end
end

local function low_alert_view(item, stage)
  local tone = battery_tone(item.battery, item)
  local label = stage >= 2 and "电量告急" or "电量偏低"
  return p.alert {
    size = "s", icon = "BatteryLow", color = tone, compact_title = true,
    title = item.name, subtitle = label .. " · 剩余 " .. item.battery .. "%",
    status = ui.text(item.battery .. "%", { style = "metric", color = tone, transition = "numeric" }),
    trailing = ui.hstack { spacing = p.gap.inline,
      battery_ring(item.battery, tone, 22, 3, "low:ring", nil),
      ui.text(item.battery .. "%", { style = "metric", color = tone, transition = "numeric" }),
    },
  }
end

local function update_low_alerts(items, quiet)
  local present = {}
  for _, item in ipairs(items) do
    if item.read ~= false then
      present[item.id] = true
      local previous = low_state[item.id]
      local level = item.battery
      local stage
      if level <= cfg.critical + ((previous == 2) and 3 or 0) then
        stage = 2
      elseif level <= cfg.warning + ((previous == 1) and 3 or 0) then
        stage = 1
      else
        stage = 0
      end
      if previous == nil then
        low_state[item.id] = stage
      else
        low_state[item.id] = stage
        if stage > previous and cfg.notify_battery and not quiet then
          dismiss_low_alert(item.id)
          local entry = { key = item.id .. ":" .. stage }
          entry.handle = island.alert {
            id = "battery-low:" .. digest(item.id),
            channel = "battery_low",
            accent = battery_tone(item.battery, item),
            duration = 5,
            view = low_alert_view(item, stage),
            on_end = function() if low_alerts[item.id] == entry then low_alerts[item.id] = nil end end,
          }
          low_alerts[item.id] = entry
        elseif stage == 0 or (stage == 1 and previous == 2) then
          dismiss_low_alert(item.id)
        end
        if not cfg.notify_battery then dismiss_low_alert(item.id) end
      end
    end
  end
  for id in pairs(low_state) do
    if not present[id] then
      low_state[id] = nil
      dismiss_low_alert(id)
    end
  end
end

local function sync_battery(rows, force, quiet)
  local list = battery_items(rows)
  last_items = list
  update_low_alerts(list, quiet)
  local active = active_items(list)
  if not cfg.show_battery or #active == 0 then
    if battery_act then battery_act:finish(); battery_act = nil end
    return
  end
  local state = { devices = list }
  if battery_act then
    if not force and same_battery(battery_act.state.devices or {}, list) then return end
    battery_act:set(state)
  else
    battery_act = island.activity {
      id = "battery", channel = "battery", priority = 25, accent = cfg.accent,
      state = state, view = battery_views,
    }
  end
end

local function refresh_battery(force, quiet)
  local rows = devices.list()
  if rows then
    last_rows = rows
    sync_battery(rows, force, quiet)
  end
end

island.preview(function(request)
  if request.kind == "activity" and request.channel == "battery" then
    return { view = battery_views { devices = sample_items() }, accent = cfg.accent }
  end
  if request.kind ~= "alert" then return end
  local dev = { name = "蓝牙耳机", battery = 82 }
  if request.channel == "connected" then
    return { view = connected_view(dev, kinds.headphones), accent = cfg.accent }
  elseif request.channel == "disconnected" then
    return { view = disconnected_view(dev, kinds.headphones), accent = cfg.accent }
  elseif request.channel == "battery_low" then
    local item = { id = "preview-low", name = "无线鼠标", kind = "mouse", battery = 15 }
    return { view = low_alert_view(item, 2), accent = cfg.accent }
  end
end)

local function snapshot(settling_id)
  local rows, err = devices.list()
  if not rows then
    island.log.warn("读取设备列表失败", err)
    return
  end
  last_rows = rows
  if not have_baseline then
    for _, dev in ipairs(rows) do
      -- 仅有待结算的设备需要保留防抖窗前的状态。
      if dev.id ~= settling_id and not pending[dev.id] then
        known[dev.id] = dev.connected ~= false or nil
      end
    end
    have_baseline = true
  end
  sync_battery(rows)
  return rows
end

local function settle(event)
  local id = event.id
  pending[id] = nil
  local rows = snapshot(id)
  if not rows then
    if not have_baseline and not pending[id] then known[id] = nil end
    return
  end

  -- 断开的设备可能已经移出列表，此时用末次事件中的名称与类别。
  local dev, online = event, false
  for _, row in ipairs(rows) do
    if row.id == id then
      dev, online = row, row.connected ~= false
      break
    end
  end
  local was_online = known[id] == true
  known[id] = online or nil
  if online == was_online then return end

  if alerts[id] then
    alerts[id]:dismiss()
    alerts[id] = nil
  end
  if not online and not cfg.show_disconnected then return end
  if online and not cfg.notify_connect then return end
  local kind = kinds[dev.kind] or kinds.bluetooth
  alerts[id] = island.alert {
    id = (online and "device:on:" or "device:off:") .. id,
    channel = online and "connected" or "disconnected",
    accent = cfg.accent,
    view = online and connected_view(dev, kind) or disconnected_view(dev, kind),
    on_end = function() alerts[id] = nil end,
  }
end

snapshot()
local subscription = island.on("island.devices", function()
  for _, event in ipairs(devices.poll()) do
    local id = event.id
    if not have_baseline and known[id] == nil then
      -- watch 只为真实连接变化投递事件：首次断开前在线，首次连接前离线。
      known[id] = event.action == "disconnected"
    end
    if pending[id] then pending[id]:cancel() end
    pending[id] = island.after(250, function() settle(event) end)
  end
end)

local watch, err = devices.watch()
if not watch then
  subscription:cancel()
  island.log.warn("订阅设备事件失败", err)
  return
end

battery_timer = island.every(30000, function() refresh_battery() end)

island.on("settings", function(settings)
  local previous_accent = cfg.accent
  cfg = settings
  if battery_act and previous_accent ~= cfg.accent then
    battery_act:finish()
    battery_act = nil
  end
  if last_rows then
    sync_battery(last_rows, true, true)
  else
    refresh_battery(true, true)
  end
end)

local function device_flags(id)
  local opt = device_options()[id] or {}
  return {
    compact = opt.compact ~= false,
    expanded = opt.expanded ~= false,
    read = opt.read ~= false,
    color = color_or(opt.color, cfg.accent),
  }
end

local function update_device_option(id, key, value)
  local options = {}
  local found = false
  for _, opt in ipairs(type(cfg.device_options) == "table" and cfg.device_options or {}) do
    if type(opt) == "table" and type(opt.id) == "string" then
      local next_opt = { id = opt.id, compact = opt.compact, expanded = opt.expanded,
        read = opt.read, color = opt.color }
      if opt.id == id then
        next_opt[key] = value
        found = true
      end
      options[#options + 1] = next_opt
    end
  end
  if not found then
    local next_opt = { id = id }
    next_opt[key] = value
    options[#options + 1] = next_opt
  end
  return options
end

local function device_section(ctx, ui_ctx)
  local items = last_items or {}
  if #items == 0 then
    return prefs.section {
      title = "设备",
      description = "连接蓝牙或 2.4G 无线鼠标、键盘、耳机等设备后，可在这里单独选择显示与读取。",
      children = { prefs.row { title = "尚未发现带电量数据的设备", icon = "Battery" } },
    }
  end
  local children = {}
  for _, item in ipairs(items) do
    local id = item.id
    local bind = forms.bind {
      id = "device-" .. digest(id),
      fields = {
        forms.toggle("compact", "收起时显示"),
        forms.toggle("expanded", "展开页显示"),
        forms.toggle("read", "读取电量"),
        forms.color("color", "主题色", { default = cfg.accent }),
      },
      values = function() return device_flags(id) end,
      on_change = function(key, value, c)
        local options = update_device_option(id, key, value)
        pcall(c.config.commit, { settings = { device_options = options } })
        if type(c.settings) == "table" then cfg = c.settings end
        sync_battery(last_rows or {}, true, true)
      end,
    }
    children[#children + 1] = prefs.section {
      title = item.name,
      description = item.kind_label .. " · " .. item.battery .. "%",
      children = { bind(ctx, ui_ctx) },
    }
  end
  return prefs.section {
    title = "设备",
    description = "按设备选择在收起时、展开页显示，或暂停读取电量。主题色用于该设备图标与正常电量颜色。",
    children = children,
  }
end

island.preferences { mount = forms.page { tabs = { {
  id = "devices", title = "显示与设备", children = {
    function()
      return prefs.section {
        title = "收起时",
        description = "灵动岛收起时的设备电量显示预览。",
        children = {
          prefs.island_preview { view = battery_views { devices = sample_items() }, accent = cfg.accent },
        },
      }
    end,
    prefs.settings_section { title = "电量显示", keys = { "show_battery", "show_numbers" } },
    prefs.settings_section {
      title = "电量阈值与颜色",
      keys = { "warning", "critical", "battery_color", "warning_color", "critical_color" },
    },
    prefs.settings_section {
      title = "提示",
      keys = { "notify_connect", "show_disconnected", "notify_battery" },
    },
    prefs.settings_section { title = "外观", keys = { "accent" } },
    device_section,
  },
} } } }

island.on("unload", function()
  if battery_timer then battery_timer:cancel(); battery_timer = nil end
  watch:cancel()
  for _, timer in pairs(pending) do timer:cancel() end
  for id in pairs(low_alerts) do dismiss_low_alert(id) end
end)
