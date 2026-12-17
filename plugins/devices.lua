--[[
==IslandPlugin==
@id          devices
@name        设备电量
@description 显示蓝牙与 2.4G 无线鼠标、键盘、耳机等设备电量，并提示蓝牙与音频外设连接、断开
@version     0.2.2
@author      NodeLane
@api         1
@icon        devices.store/icon.png
==/IslandPlugin==

==Settings==
[accent]
type = "color"
label = "设备强调色"
default = "#0A84FF"

[show_disconnected]
type = "toggle"
label = "提示设备断开"
default = true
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
==/Channels==
]]
local devices = require "island.devices"
local p = require "island.presentation"
local ui, cfg = island.ui, island.settings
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

local function battery_text(battery, tint)
  return ui.text(battery .. "%", { key = "bat", style = "metric", color = tint, transition = "numeric" })
end

local function connected_view(dev, kind)
  local compact_trailing, expanded_trailing
  local battery = dev.battery
  if battery ~= nil then
    local tone = battery <= 20 and color.warning or color.positive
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
    size = "s", icon = kind.symbol, color = cfg.accent, compact_title = true,
    title = dev.name, subtitle = "已连接 · " .. kind.label,
    status = compact_trailing, trailing = expanded_trailing,
  }
end

local function disconnected_view(dev, kind)
  return p.alert {
    size = "s", icon = kind.symbol, color = color.secondary, background = color.surface,
    title = dev.name, subtitle = kind.label .. "已断开连接", compact_title = true,
    status = ui.text("已断开", { color = color.tertiary }),
  }
end

local function battery_tone(level)
  return level <= 20 and color.warning or color.positive
end

local function battery_items(rows)
  local list = {}
  for _, dev in ipairs(rows or {}) do
    if type(dev) == "table" and type(dev.battery) == "number" and dev.connected ~= false then
      local info = kinds[dev.kind] or kinds.bluetooth
      local name = type(dev.name) == "string" and dev.name ~= "" and dev.name or info.label
      list[#list + 1] = {
        id = tostring(dev.id or name), name = name,
        symbol = info.symbol, kind_label = info.label, battery = dev.battery,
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
    if x.id ~= y.id or x.name ~= y.name or x.symbol ~= y.symbol
      or x.kind_label ~= y.kind_label or x.battery ~= y.battery then
      return false
    end
  end
  return true
end

local function battery_views(state)
  local list = state.devices or {}
  local first = list[1]
  if not first then
    local icon = ui.symbol("Bluetooth", { key = "icon", color = cfg.accent })
    return {
      compact = { leading = icon }, minimal = icon,
      expanded = { size = "s", leading = icon,
        center = p.titles("设备电量", "暂无设备") },
    }
  end
  local accent = cfg.accent
  -- 紧凑态显示电量最低的两台设备；更多设备折叠为 +N。
  local row = { spacing = p.gap.controls, frame = { w = "fit" } }
  for i = 1, math.min(#list, 2) do
    local item = list[i]
    row[#row + 1] = ui.hstack { spacing = 4, frame = { w = "fit" },
      ui.symbol(item.symbol, { key = "icon:" .. item.id, size = 16, color = accent }),
      ui.text(item.battery .. "%", { key = "battery:" .. item.id, style = "metric",
        color = battery_tone(item.battery), transition = "numeric" }),
    }
  end
  if #list > 2 then
    row[#row + 1] = ui.text("+" .. (#list - 2), { key = "more:compact", style = "caption",
      color = color.secondary })
  end
  local compact = { leading = ui.hstack(row) }
  compact.vertical = ui.vstack { spacing = 4, align = "center",
    ui.symbol(first.symbol, { key = "vertical:icon", size = 14, color = accent }),
    ui.text(first.battery .. "%", { key = "vertical:battery", style = "caption",
      color = battery_tone(first.battery), transition = "numeric" }),
  }
  local rows = { spacing = 7, align = "start", frame = { w = "fill" } }
  for i = 1, math.min(#list, 4) do
    local item = list[i]
    local tone = battery_tone(item.battery)
    rows[#rows + 1] = ui.hstack { spacing = p.gap.inline, frame = { w = "fill" },
      ui.symbol(item.symbol, { key = "row:icon:" .. item.id, size = 18, color = accent }),
      ui.text(item.name, { key = "row:name:" .. item.id, style = "label", color = color.primary,
        frame = { w = "fill" } }),
      ui.text(item.kind_label, { key = "row:kind:" .. item.id, style = "caption",
        color = color.secondary }),
      ui.ring(item.battery / 100, { key = "row:ring:" .. item.id, frame = { w = 20, h = 20 },
        width = 3, color = tone }),
      ui.text(item.battery .. "%", { key = "row:battery:" .. item.id, style = "metric",
        color = tone, transition = "numeric" }),
    }
  end
  if #list > 4 then
    rows[#rows + 1] = ui.text("另有 " .. (#list - 4) .. " 台设备", { key = "more:expanded",
      style = "caption", color = color.secondary })
  end
  local tone = battery_tone(first.battery)
  return {
    active = true,
    compact = compact,
    minimal = ui.ring(first.battery / 100, { key = "minimal", color = tone, width = 3,
      cap = "round", center = ui.symbol(first.symbol, { key = "minimal:icon", size = 10,
        color = accent }) }),
    expanded = {
      size = "xl",
      leading = p.badge("Bluetooth", accent, "badge"),
      center = p.titles("设备电量",
        (#list == 1 and "1 台设备已连接" or ("共 " .. #list .. " 台设备已连接"))),
      trailing = ui.hstack { spacing = p.gap.inline,
        ui.ring(first.battery / 100, { key = "summary:ring", frame = { w = 22, h = 22 },
          width = 3, color = tone }),
        ui.text(first.battery .. "%", { key = "summary:battery", style = "metric", color = tone,
          transition = "numeric" }),
      },
      bottom = ui.vstack(rows),
    },
  }
end

local known, pending, alerts = {}, {}, {}
local battery_act, battery_timer
local have_baseline = false

local function sync_battery(rows)
  local list = battery_items(rows)
  if #list == 0 then
    if battery_act then battery_act:finish(); battery_act = nil end
    return
  end
  if battery_act then
    if same_battery(battery_act.state.devices or {}, list) then return end
    battery_act:set { devices = list }
  else
    battery_act = island.activity {
      id = "battery", channel = "battery", priority = 25, accent = cfg.accent,
      state = { devices = list }, view = battery_views,
    }
  end
end

local function refresh_battery()
  local rows = devices.list()
  if rows then sync_battery(rows) end
end

island.preview(function(request)
  if request.kind == "activity" and request.channel == "battery" then
    local sample = battery_items {
      { id = "preview-headphones", name = "蓝牙耳机", kind = "headphones",
        connected = true, bluetooth = true, battery = 82 },
      { id = "preview-mouse", name = "无线鼠标", kind = "mouse",
        connected = true, bluetooth = true, battery = 64 },
    }
    return { view = battery_views { devices = sample }, accent = cfg.accent }
  end
  if request.kind ~= "alert" then return end
  local dev = { name = "蓝牙耳机", battery = 82 }
  if request.channel == "connected" then
    return { view = connected_view(dev, kinds.headphones), accent = cfg.accent }
  elseif request.channel == "disconnected" then
    return { view = disconnected_view(dev, kinds.headphones), accent = cfg.accent }
  end
end)

local function snapshot(settling_id)
  local rows, err = devices.list()
  if not rows then
    island.log.warn("读取设备列表失败", err)
    return
  end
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

battery_timer = island.every(30000, refresh_battery)

island.on("settings", function(settings)
  local previous = cfg.accent
  cfg = settings
  if battery_act and cfg.accent ~= previous then
    -- 强调色在创建 Activity 时指定，同一 id 重新发布即可接管现有电量面板。
    battery_act = island.activity {
      id = "battery", channel = "battery", priority = 25, accent = cfg.accent,
      state = { devices = battery_act.state.devices }, view = battery_views,
    }
  end
end)

island.on("unload", function()
  if battery_timer then battery_timer:cancel(); battery_timer = nil end
  watch:cancel()
  for _, timer in pairs(pending) do timer:cancel() end
end)
