--[[
==IslandPlugin==
@id          devices
@name        显示与设备
@description 显示蓝牙与 2.4G 无线鼠标、键盘、耳机、手柄等设备电量，并提示无线外设连接、断开
@version     0.4.6
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        devices.store/icon.png
@tags        设备 蓝牙 电量
==/IslandPlugin==

==Settings==
[accent]
type = "color"
label = "设备强调色"
default = "#0A84FF"

[show_numbers]
type = "toggle"
label = "显示数字"
description = "在收起时的电量圆环旁显示百分比；关闭后只显示圆环。"
default = true

[auto_refresh]
type = "toggle"
label = "自动刷新"
description = "按刷新间隔定时读取蓝牙和 2.4G 无线设备电量；关闭后仅在设备接入、断开或手动刷新时更新。"
default = true

[refresh_interval]
type = "select"
label = "自动刷新间隔"
description = "仅在开启自动刷新时生效。"
default = 30
options = [
    { value = 15, label = "15 秒" },
    { value = 30, label = "30 秒" },
    { value = 60, label = "1 分钟" },
    { value = 300, label = "5 分钟" },
]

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
local ui, cfg = island.ui, {}
-- 偏好会话关闭时宿主会清空 ctx.settings；运行配置只保留自己的快照。
local function configure(settings)
  for key, value in pairs(settings) do cfg[key] = value end
end
configure(island.settings)
local prefs = island.prefs
local color = p.color

local kinds = {
  headphones = { symbol = "Headphones", label = "耳机" },
  speaker    = { symbol = "Volume",     label = "音频输出" },
  microphone = { symbol = "Mic",        label = "音频输入" },
  phone      = { symbol = "Phone",      label = "手机音频" },
  camera     = { symbol = "Video",      label = "视频设备" },
  bluetooth  = { symbol = "Bluetooth",  label = "蓝牙设备" },
  mouse      = { symbol = string.char(0xEE, 0xA5, 0xA2), label = "无线鼠标" },
  keyboard   = { symbol = string.char(0xEE, 0x9D, 0xA5), label = "无线键盘" },
  gamepad    = { symbol = string.char(0xEE, 0x9F, 0xBC), label = "无线手柄" },
  wireless   = { symbol = "Bluetooth",  label = "无线设备" },
}

local PART_KEYS = {
  { "left",  "左" },
  { "right", "右" },
  { "case",  "盒" },
}

local function normalize_parts(raw)
  if type(raw) ~= "table" then return nil end
  local out, has_any = {}, false
  for _, spec in ipairs(PART_KEYS) do
    local key = spec[1]
    local entry = raw[key]
    if type(entry) == "table" and type(entry.battery) == "number" then
      out[key] = {
        battery = entry.battery,
        charging = type(entry.charging) == "boolean" and entry.charging or nil,
      }
      has_any = true
    end
  end
  return has_any and out or nil
end

local function same_parts(a, b)
  if a == nil and b == nil then return true end
  if a == nil or b == nil then return false end
  for _, spec in ipairs(PART_KEYS) do
    local key = spec[1]
    local pa, pb = a[key], b[key]
    if (pa == nil) ~= (pb == nil) then return false end
    if pa and (pa.battery ~= pb.battery or pa.charging ~= pb.charging) then
      return false
    end
  end
  return true
end

local function format_parts(parts)
  if not parts then return nil, false end
  local segs, any_part_charging = {}, false
  for _, spec in ipairs(PART_KEYS) do
    local p_entry = parts[spec[1]]
    if p_entry then
      if p_entry.charging == true then any_part_charging = true end
      segs[#segs + 1] = spec[2] .. " " .. p_entry.battery .. "%"
        .. (p_entry.charging == true and " 充电" or "")
    end
  end
  if #segs == 0 then return nil, false end
  return table.concat(segs, " · "), any_part_charging
end

local function row_subtitle(item)
  local parts_text, any_part_charging = format_parts(item.parts)
  if parts_text then
    if item.charging == true and not any_part_charging then
      return parts_text .. " · 充电中"
    end
    return parts_text
  end
  return item.kind_label .. (item.charging == true and " · 充电中" or "")
end

local function prefs_subtitle(item)
  if item.battery == nil then return row_subtitle(item) end
  local pct = (item.approximate and "≈" or "") .. item.battery .. "%"
  local parts_text, any_part_charging = format_parts(item.parts)
  if parts_text then
    local extra = (item.charging == true and not any_part_charging) and " · 充电中" or ""
    return item.kind_label .. " · " .. pct .. "（" .. parts_text .. "）" .. extra
  end
  return item.kind_label .. " · " .. pct .. (item.charging == true and " · 充电中" or "")
end

local function base_device_id(id)
  if type(id) == "string" and id:sub(1, 4) == "usb:" then
    local sharp = id:find("#", 5, true)
    if sharp then return id:sub(1, sharp - 1) end
  end
  return id
end

local function digest(value)
  local hash = 5381
  for i = 1, #value do
    hash = (hash * 33 + value:byte(i)) % 0x80000000
  end
  return string.format("%08x", hash)
end

local function battery_tone(level)
  if level == nil then return cfg.battery_color end
  if level <= cfg.critical then return cfg.critical_color end
  if level <= cfg.warning then return cfg.warning_color end
  return cfg.battery_color
end

local function battery_text(battery, tint)
  return ui.text(battery .. "%", { key = "bat", style = "metric", color = tint, transition = "numeric" })
end

local function battery_ring(level, tint, size, width, key, center)
  -- 部分手柄充电时只报状态，用充电图标代替没有依据的电量环。
  if level == nil then return ui.symbol("BatteryCharging", { key = key, size = size, color = tint }) end
  return ui.ring(level / 100, {
    key = key, frame = { w = size, h = size }, width = width, color = tint, cap = "round", center = center,
  })
end

local function device_icon(kind, size, tint, key)
  local info = kinds[kind] or kinds.wireless
  -- 鼠标/键盘使用 Segoe MDL2 Assets 与 Segoe Fluent Icons 共有的字形（U+E962 / U+E765）。
  return ui.symbol(info.symbol or "Bluetooth", { key = key, size = size - 2, color = tint })
end

local function connected_view(dev, kind)
  local compact_trailing, expanded_trailing
  local battery = dev.battery
  if battery ~= nil then
    local tone = battery_tone(battery)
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
    title = dev.name, subtitle = "已连接 · " .. kind.label .. (dev.charging == true and " · 充电中" or ""),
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
    if type(dev) == "table" and dev.connected ~= false
      and (type(dev.battery) == "number" or (dev.battery == nil and dev.charging == true)) then
      local info = kinds[dev.kind] or kinds.wireless
      local name = type(dev.name) == "string" and dev.name ~= "" and dev.name or info.label
      local id = tostring(dev.id or name)
      local opt = options[id] or {}
      list[#list + 1] = {
        id = id, name = name, kind = dev.kind, symbol = info.symbol or "Bluetooth",
        kind_label = info.label, battery = dev.battery,
        charging = type(dev.charging) == "boolean" and dev.charging or nil,
        approximate = dev.approximate == true,
        parts = normalize_parts(dev.parts),
        show = opt.show ~= false,
      }
    end
  end
  table.sort(list, function(a, b)
    if a.battery ~= b.battery then return (a.battery or 101) < (b.battery or 101) end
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
      or x.kind_label ~= y.kind_label or x.battery ~= y.battery
      or x.charging ~= y.charging or x.approximate ~= y.approximate
      or not same_parts(x.parts, y.parts) or x.show ~= y.show then
      return false
    end
  end
  return true
end

local function active_items(list)
  local out = {}
  for _, item in ipairs(list) do
    if item.show ~= false then out[#out + 1] = item end
  end
  return out
end

local function circle(key, symbol, label, click, loading)
  return ui.button(ui.symbol(symbol, { size = 16 }), click, {
    key = key, accessible_name = label, frame = { w = 36, h = 36 }, shrink = false, loading = loading,
  })
end

local refresh_devices

local function battery_views(state)
  local active = state.devices
  if #active == 0 then
    local icon = ui.symbol("Battery", { key = "icon", color = cfg.accent })
    return {
      compact = { leading = icon }, minimal = icon,
      expanded = { size = "s", leading = icon, center = p.titles("设备电量", "暂无设备") },
    }
  end
  local accent = cfg.accent
  local first = active[1]
  local row = { spacing = p.gap.controls, frame = { w = "fit" } }
  for i = 1, math.min(#active, 2) do
    local item = active[i]
    local tone = battery_tone(item.battery)
    row[#row + 1] = ui.hstack { spacing = cfg.show_numbers and 4 or 0, frame = { w = "fit" },
      battery_ring(item.battery, tone, 22, 3, "icon:" .. item.id,
        device_icon(item.kind, 14, accent, "ring:icon:" .. item.id)),
      cfg.show_numbers and item.battery and ui.text(item.battery .. "%", { key = "battery:" .. item.id,
        style = "label", color = tone, transition = "numeric" }) or nil,
    }
  end
  if #active > 2 then
    row[#row + 1] = ui.text("+" .. (#active - 2), { key = "more:compact", style = "caption",
      color = color.secondary })
  end
  local compact = { leading = ui.hstack(row) }
  -- 侧边竖排宽 22 DIP、内容至多 128 DIP：列出所有设备，而不是只画第一台。
  -- 带百分比时每台占 40 DIP（三台正好 128）；超过三台时省略百分比但保留全部图标（最多五台，多于五台用 +N 收口）。
  local vertical = { spacing = 4, align = "center" }
  local numbers = cfg.show_numbers and #active <= 3
  local shown = numbers and math.min(#active, 3) or math.min(#active, #active > 5 and 4 or 5)
  for i = 1, shown do
    local item = active[i]
    local tone = battery_tone(item.battery)
    vertical[#vertical + 1] = battery_ring(item.battery, tone, 22, 3, "vertical:ring:" .. item.id,
      device_icon(item.kind, 14, accent, "vertical:icon:" .. item.id))
    if numbers and item.battery then
      vertical[#vertical + 1] = ui.text(item.battery .. "%", { key = "vertical:battery:" .. item.id,
        style = "caption", color = tone, transition = "numeric" })
    end
  end
  if #active > shown then
    vertical[#vertical + 1] = ui.text("+" .. (#active - shown), { key = "vertical:more",
      style = "caption", color = color.secondary })
  end
  compact.vertical = ui.vstack(vertical)
  local first_tone = battery_tone(first.battery)
  local minimal = battery_ring(first.battery, first_tone, 22, 3, "minimal",
    device_icon(first.kind, 14, accent, "minimal:icon"))
  local rows = { spacing = 6, align = "start", frame = { w = "fill" } }
  for i = 1, math.min(#active, 4) do
    local item = active[i]
    local tone = battery_tone(item.battery)
    local metric_label = item.battery and (item.approximate and "≈" or "") .. item.battery .. "%"
    rows[#rows + 1] = ui.hstack { spacing = 10, frame = { w = "fill" },
      device_icon(item.kind, 20, accent, "row:icon:" .. item.id),
      ui.vstack { align = "start", spacing = 1, frame = { w = "fill" },
        ui.text(item.name, { key = "row:name:" .. item.id, color = color.primary, frame = { w = "fill" } }),
        ui.text(row_subtitle(item), { key = "row:kind:" .. item.id, style = "caption", color = color.secondary }),
      },
      ui.hstack { spacing = 6, frame = { w = "fit" },
        battery_ring(item.battery, tone, 22, 3, "row:ring:" .. item.id, nil),
        metric_label and ui.zstack { align = "end", frame = { w = 48 },
          ui.text(metric_label, { key = "row:battery:" .. item.id, style = "metric",
            color = tone, transition = "numeric" }),
        },
      },
    }
  end
  if #active > 4 then
    rows[#rows + 1] = ui.text("另有 " .. (#active - 4) .. " 台设备", { key = "more:expanded",
      style = "caption", color = color.secondary })
  end
  local shown = math.min(#active, 4)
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
      trailing = ui.hstack { spacing = 6, frame = { w = "fit" },
        circle("refresh", "Refresh", "刷新设备电量", function()
          if refresh_devices then refresh_devices() end
        end, state.refreshing == true),
        circle("settings", "Settings", "设备设置", island.open_settings),
      },
      -- 表头只说明连接数量，不再重复最低设备的电量环和百分比。
      bottom = ui.vstack(rows),
    },
  }
end

local function sample_items()
  return battery_items {
    { id = "preview-gamepad", name = "Xbox 无线手柄", kind = "gamepad",
      connected = true, bluetooth = false, battery = 60, approximate = true },
    { id = "preview-headphones", name = "AirPods Pro", kind = "headphones",
      connected = true, bluetooth = true, battery = 70, approximate = true,
      parts = {
        left = { battery = 80, charging = false },
        right = { battery = 70, charging = false },
        case = { battery = 95, charging = true },
      } },
    { id = "preview-mouse", name = "2.4G 无线鼠标", kind = "mouse",
      connected = true, bluetooth = false, battery = 86 },
    { id = "preview-keyboard", name = "无线机械键盘", kind = "keyboard",
      connected = true, bluetooth = false, battery = 92, charging = true },
  }
end

local known, pending, alerts = {}, {}, {}
local battery_act, battery_timer, page, save_failed, refreshing, refresh_timeout = nil, nil, nil, nil, false, nil
local last_rows, last_items
local low_state, low_alerts = {}, {}
local have_baseline = false

local function set_refreshing(value)
  if refreshing == value then return end
  refreshing = value
  if battery_act then battery_act:set { refreshing = refreshing } end
  if page and page:is_open() then page:set {} end
end

local function dismiss_low_alert(id)
  local entry = low_alerts[id]
  if not entry then return end
  low_alerts[id] = nil
  if entry.handle then entry.handle:dismiss() end
end

local function low_alert_view(item, stage)
  local tone = battery_tone(item.battery)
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
    if item.show ~= false then
      present[item.id] = true
      local previous = low_state[item.id]
      local level = item.battery
      local stage
      -- 充电中不触发低电量告警，并在接入充电时撤回已存在的提醒；放电时回升超过阈值 3 个百分点才解除。
      if item.charging == true then
        stage = 0
      elseif level <= cfg.critical + ((previous == 2) and 3 or 0) then
        stage = 2
      elseif level <= cfg.warning + ((previous == 1) and 3 or 0) then
        stage = 1
      else
        stage = 0
      end
      low_state[item.id] = stage
      if previous ~= nil then
        if stage > previous and cfg.notify_battery and not quiet then
          dismiss_low_alert(item.id)
          local entry = {}
          entry.handle = island.alert {
            id = "battery-low:" .. digest(item.id),
            channel = "battery_low",
            accent = battery_tone(item.battery),
            view = low_alert_view(item, stage),
            on_end = function() if low_alerts[item.id] == entry then low_alerts[item.id] = nil end end,
          }
          low_alerts[item.id] = entry
        elseif not cfg.notify_battery or stage ~= previous then
          dismiss_low_alert(item.id)
        end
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
  local changed = not last_items or not same_battery(last_items, list)
  last_items, last_rows = list, rows
  if changed and page and page:is_open() then page:set {} end
  if not changed and not force then return false end
  update_low_alerts(list, quiet)
  local active = active_items(list)
  if #active == 0 then
    if battery_act then battery_act:finish(); battery_act = nil end
    return changed
  end
  local state = { devices = active, refreshing = refreshing }
  if battery_act then
    battery_act:set(state)
  else
    battery_act = island.activity {
      id = "battery", channel = "battery", priority = 25, accent = cfg.accent,
      state = state, view = battery_views,
    }
  end
  return true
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

local function snapshot(settling_id, cached)
  local rows, err = devices.list(not cached)
  if not rows then
    island.log.warn("读取设备列表失败", err)
    return
  end
  -- 后台首轮尚未返回时可能是空数组，此时仍需根据首次连接事件推断旧状态。
  if not have_baseline and #rows > 0 then
    for _, dev in ipairs(rows) do
      -- 仅有待结算的设备需要保留防抖窗前的状态；多槽位 USB 接收器同步登记物理根 ID。
      if dev.id ~= settling_id and not pending[dev.id] then
        known[dev.id] = dev.connected ~= false or nil
      end
      local base_id = base_device_id(dev.id)
      if base_id ~= dev.id and base_id ~= settling_id and not pending[base_id] and dev.connected ~= false then
        known[base_id] = true
      end
    end
    have_baseline = true
  end
  return rows, sync_battery(rows)
end

refresh_devices = function()
  if refreshing then return end
  refreshing = true
  local rows, changed = snapshot()
  if not rows then
    refreshing = false
    return
  end
  if not changed then
    if battery_act then battery_act:set { refreshing = true } end
    if page and page:is_open() then page:set {} end
  end
  if refresh_timeout then refresh_timeout:cancel() end
  refresh_timeout = island.after(8000, function()
    refresh_timeout = nil
    set_refreshing(false)
  end)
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
  -- 多槽位 2.4G 接收器在电量快照中可能展开为 `usb:...#<slot>`，按物理根 ID 归并在线状态。
  local dev, online, slot_matches = event, false, 0
  local slot_dev
  for _, row in ipairs(rows) do
    if row.id == id then
      dev, online = row, row.connected ~= false
      slot_matches = 0
      break
    elseif base_device_id(row.id) == id and row.connected ~= false then
      online = true
      slot_matches = slot_matches + 1
      slot_dev = row
    end
  end
  if slot_matches == 1 and slot_dev then
    dev = slot_dev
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

-- 回执只读取已完成的快照，不触发下一轮查询。
island.on("island.devices.battery", function()
  local was_refreshing = refreshing
  refreshing = false
  if refresh_timeout then refresh_timeout:cancel(); refresh_timeout = nil end
  local _, changed = snapshot(nil, true)
  if was_refreshing and not changed then
    if battery_act then battery_act:set { refreshing = false } end
    if page and page:is_open() then page:set {} end
  end
end)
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
end

-- 连接事件不可用时，仍可按周期刷新电量、修改设置并正常卸载。
local function refresh_seconds()
  local seconds = tonumber(cfg.refresh_interval)
  return (seconds == 15 or seconds == 30 or seconds == 60 or seconds == 300) and seconds or 30
end

local function schedule_battery_timer()
  if battery_timer then battery_timer:cancel(); battery_timer = nil end
  if cfg.auto_refresh == false then return end
  battery_timer = island.every(refresh_seconds() * 1000, function()
    if not refreshing then snapshot() end
  end)
end
schedule_battery_timer()

island.on("settings", function(settings)
  local previous_accent, previous_auto, previous_interval = cfg.accent, cfg.auto_refresh, cfg.refresh_interval
  -- 旧阈值的滞回区不适用于新阈值，按当前电量静默重建基线。
  if cfg.warning ~= settings.warning or cfg.critical ~= settings.critical then
    for id in pairs(low_alerts) do dismiss_low_alert(id) end
    low_state = {}
  end
  configure(settings)
  if cfg.auto_refresh ~= previous_auto or cfg.refresh_interval ~= previous_interval then
    schedule_battery_timer()
  end
  if battery_act and previous_accent ~= cfg.accent then
    battery_act:finish()
    battery_act = nil
  end
  local _, refreshed = false, false
  if previous_auto == false and cfg.auto_refresh ~= false and not refreshing then
    _, refreshed = snapshot()
  end
  if not refreshed and last_rows then sync_battery(last_rows, true, true) end
end)

local function update_device_option(id, show)
  local options = {}
  -- 只保存偏离默认值的隐藏项，保留暂时断开的设备选择。
  for key, opt in pairs(device_options()) do
    if key ~= id and opt.show == false then
      options[#options + 1] = opt
    end
  end
  if not show then options[#options + 1] = { id = id, show = false } end
  return options
end

local function device_section(ctx)
  page = ctx.session
  local items = last_items or {}
  if #items == 0 then
    return prefs.section {
      title = "设备",
      description = "连接蓝牙或 2.4G 无线鼠标、键盘、耳机、手柄等设备后，可在这里单独选择是否显示。",
      children = { prefs.row { title = "尚未发现带电量数据的设备", icon = "Battery" } },
    }
  end
  local rows = {}
  for _, item in ipairs(items) do
    rows[#rows + 1] = prefs.entity_item {
      id = digest(item.id),
      title = item.name,
      subtitle = prefs_subtitle(item),
      icon = item.symbol,
      enabled = item.show,
      on_toggle = function(value)
        local options = update_device_option(item.id, value)
        local ok = pcall(ctx.config.commit, { settings = { device_options = options } })
        save_failed = not ok
        if ok then
          cfg.device_options = options
          sync_battery(last_rows or {}, true, true)
        else
          ctx.session:set {}
        end
      end,
    }
  end
  local children = { prefs.collection { items = rows } }
  if save_failed then
    table.insert(children, 1, prefs.callout { title = "保存失败，已保留原来的设备设置。", tone = "warning" })
  end
  return prefs.section {
    title = "设备",
    description = "关闭后不显示该设备，也不再提醒它的低电量。",
    children = children,
  }
end

local function refresh_section(ctx)
  page = ctx.session
  return prefs.section {
    title = "刷新",
    description = "自动刷新按间隔读取设备电量；关闭后仍会响应设备接入、断开，也可随时手动刷新。",
    actions = { prefs.action { label = "立即刷新", icon = "Refresh", loading = refreshing,
      on_click = function() refresh_devices() end } },
    children = {
      prefs.setting { key = "auto_refresh" },
      prefs.setting { key = "refresh_interval" },
    },
  }
end

island.preferences { mount = forms.page { tabs = { {
  id = "devices", title = "显示与设备", children = {
    device_section,
    refresh_section,
    prefs.settings_section { title = "电量显示", keys = { "show_numbers" } },
    prefs.settings_section {
      title = "电量阈值与颜色",
      keys = { "warning", "critical", "battery_color", "warning_color", "critical_color" },
    },
    prefs.settings_section {
      title = "提示",
      keys = { "notify_connect", "show_disconnected", "notify_battery" },
    },
    prefs.settings_section { title = "外观", keys = { "accent" } },
  },
} } } }

island.on("unload", function()
  if battery_timer then battery_timer:cancel() end
  if refresh_timeout then refresh_timeout:cancel() end
  if watch then watch:cancel() end
  for _, timer in pairs(pending) do timer:cancel() end
  for id in pairs(low_alerts) do dismiss_low_alert(id) end
end)
