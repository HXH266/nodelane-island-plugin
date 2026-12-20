--[[
==IslandPlugin==
@id          privacy
@name        隐私指示
@description 麦克风与摄像头实时占用隐私指示
@version     0.1.3
@author      NodeLane
@api         1
@icon        privacy.store/icon.png
==/IslandPlugin==

==Settings==
[show_app_name]
type = "toggle"
label = "显示占用应用名称"
default = true
==/Settings==

==Channels==
[capture]
label = "摄像头与麦克风"
description = "应用占用摄像头或麦克风时显示。"
kind     = "activity"
resident = "always"
==/Channels==
]]
local ffi = require "ffi"
local bit = require "bit"
local ui = island.ui
local p = require "island.presentation"

ffi.cdef [[
  typedef void *HKEY;
  typedef void *HANDLE;
  HANDLE __stdcall CreateEventW(void *attributes, int manual_reset, int initial, const uint16_t *name);
  int __stdcall CloseHandle(HANDLE handle);
  int __stdcall WideCharToMultiByte(uint32_t page, uint32_t flags, const uint16_t *wide, int count,
                                    char *bytes, int capacity, const char *fallback, int *used_fallback);
  int32_t __stdcall RegOpenKeyExW(HKEY parent, const uint16_t *name, uint32_t options,
                                  uint32_t access, HKEY *key);
  int32_t __stdcall RegCloseKey(HKEY key);
  int32_t __stdcall RegEnumKeyExW(HKEY key, uint32_t index, uint16_t *name, uint32_t *length,
                                  uint32_t *reserved, uint16_t *class_name, uint32_t *class_length,
                                  void *last_write);
  int32_t __stdcall RegQueryValueExW(HKEY key, const uint16_t *name, uint32_t *reserved,
                                     uint32_t *kind, void *data, uint32_t *size);
  int32_t __stdcall RegNotifyChangeKeyValue(HKEY key, int subtree, uint32_t filter,
                                            HANDLE event, int asynchronous);
]]
local kernel = ffi.load("kernel32")
local reg = ffi.load("advapi32")
local KEY_READ, REG_QWORD, CP_UTF8 = 0x20019, 11, 65001
local changes = bit.bor(0x01, 0x04) -- REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET
local consent = [[Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\]]

-- Only registry literals are ASCII. Enumerated names stay UTF-16 until displayed.
local function wide_literal(text)
  local wide = ffi.new("uint16_t[?]", #text + 1)
  for i = 1, #text do wide[i - 1] = text:byte(i) end
  return wide
end

local function utf8_name(wide, length)
  local bytes = ffi.new("char[?]", length * 3) -- at most three UTF-8 bytes per UTF-16 code unit
  local count = kernel.WideCharToMultiByte(CP_UTF8, 0, wide, length, bytes, ffi.sizeof(bytes), nil, nil)
  return ffi.string(bytes, count)
end

local function open_key(parent, name)
  local key = ffi.new("HKEY[1]")
  if reg.RegOpenKeyExW(parent, name, 0, KEY_READ, key) == 0 then
    return ffi.gc(key[0], reg.RegCloseKey)
  end
end

local function close_key(key)
  reg.RegCloseKey(ffi.gc(key, nil))
end

local function each_subkey(parent, visit)
  local name = ffi.new("uint16_t[256]") -- 255 code units plus the terminator
  local length = ffi.new("uint32_t[1]")
  local index = 0
  while true do
    length[0] = 256
    if reg.RegEnumKeyExW(parent, index, name, length, nil, nil, nil, nil) ~= 0 then return end
    local key = open_key(parent, name)
    if key then
      visit(key, utf8_name(name, length[0]))
      close_key(key)
    end
    index = index + 1
  end
end

local start_value = wide_literal("LastUsedTimeStart")
local stop_value = wide_literal("LastUsedTimeStop")

local function qword(key, field)
  local value = ffi.new("uint64_t[1]")
  local kind = ffi.new("uint32_t[1]")
  local size = ffi.new("uint32_t[1]", ffi.sizeof(value))
  if reg.RegQueryValueExW(key, field, nil, kind, value, size) == 0
      and kind[0] == REG_QWORD and size[0] == ffi.sizeof(value) then
    return value[0]
  end
end

local camera = { capability = "webcam", symbol = "Video", accent = p.color.destructive, label = "摄像头", status = "拍摄中" }
local microphone = { capability = "microphone", symbol = "Mic", accent = p.color.warning, label = "麦克风", status = "收音中" }

local function app_name(name, desktop)
  if desktop then
    local path = name:gsub("#", "\\")
    local file = path:match("[^\\]+$") or path
    return file:match("^(.+)%.[Ee][Xx][Ee]$") or file
  end
  local package = name:match("^(.+)_[^_]+$") or name
  return package:match("([^.]+)$") or package
end

local function scan(watch, records)
  local function record(key, name, desktop)
    local start = qword(key, start_value)
    if start and start > 0 and qword(key, stop_value) == 0 then
      records[#records + 1] = { sensor = watch.sensor, name = app_name(name, desktop), start = start }
    end
  end
  each_subkey(watch.key, function(key, name)
    if name:lower() == "nonpackaged" then
      each_subkey(key, function(child, path) record(child, path, true) end)
    else
      record(key, name, false)
    end
  end)
end

local function app_names(records, sensor)
  local names, seen = {}, {}
  for _, record in ipairs(records) do
    if not sensor or record.sensor == sensor then
      local id = record.name:lower()
      if not seen[id] then
        names[#names + 1] = record.name
        seen[id] = true
      end
    end
  end
  return names
end

local function compact_names(names)
  if #names == 1 then return names[1] end
  return names[1] .. " +" .. (#names - 1)
end

local function expanded_names(names)
  if #names <= 2 then return table.concat(names, "、") end
  return names[1] .. " 等 " .. #names .. " 个应用"
end

local function dot(sensor)
  return ui.canvas(6, 6, function(g)
    g:rect(0, 0, 6, 6, { corner = 3, color = sensor.accent })
  end)
end

local function symbol(sensor, size)
  return ui.symbol(sensor.symbol, { key = sensor.capability, size = size, color = sensor.accent })
end

local function changing_text(value, key, style, color)
  return ui.text(value, { key = key, style = style, color = color })
end

local function source(sensor, key, value)
  return ui.hstack { spacing = p.gap.inline, frame = { w = "fill" },
    dot(sensor), ui.text(sensor.label, { style = "caption" }),
    ui.zstack { align = "start", frame = { w = "fill" }, changing_text(value, key, "label") },
  }
end

local function views(s)
  local primary = s.cam and camera or microphone
  local both = s.cam and s.mic
  local icon = symbol(primary, p.size.icon)
  local compact = { leading = icon, trailing = changing_text(s.compact_app, "app", "label") }
  local minimal = icon
  local expanded = {
    size = both and "m" or "s",
    leading = p.badge(primary.symbol, primary.accent, primary.capability),
    center = ui.vstack { spacing = p.gap.title, align = "start",
      changing_text(s.expanded_app, "app", "title"),
      changing_text("正在使用" .. (both and "摄像头与麦克风" or primary.label), "desc", "subtitle"),
    },
  }
  if both then
    compact.leading = ui.hstack { spacing = p.gap.inline, icon, symbol(microphone, p.size.icon) }
    minimal = ui.zstack { align = "center", symbol(camera, 14),
      ui.canvas(p.size.minimal, p.size.minimal, function(g)
        g:rect(14, 14, 8, 8, { corner = 4, color = p.color.background })
        g:rect(15, 15, 6, 6, { corner = 3, color = microphone.accent })
      end, { key = microphone.capability }),
    }
    expanded.trailing = symbol(microphone, 20)
    expanded.bottom = ui.hstack { spacing = p.gap.columns,
      source(camera, "cam_app", s.cam_app), source(microphone, "mic_app", s.mic_app),
    }
  else
    expanded.trailing = ui.hstack { spacing = p.gap.inline,
      dot(primary), ui.text(primary.status, { style = "caption", color = primary.accent }),
    }
  end
  return { compact = compact, minimal = minimal, expanded = expanded }
end

local watches = {}
local act

island.preview(function(request)
  if request.kind == "activity" and request.channel == "capture" then
    local show = island.settings.show_app_name
    return { view = views {
      cam = true, mic = true,
      compact_app = show and "相机 +1" or "音视频",
      expanded_app = show and "相机、录音机" or "摄像头与麦克风",
      cam_app = show and "相机" or camera.status, mic_app = show and "录音机" or microphone.status,
    }, accent = camera.accent }
  end
end)

local function same_state(previous, state)
  for field, value in pairs(state) do
    if previous[field] ~= value then return false end
  end
  return true
end

local function refresh()
  local records = {}
  for watch in pairs(watches) do scan(watch, records) end
  if #records == 0 then
    if act then
      act:finish()
      act = nil
    end
    return
  end
  table.sort(records, function(a, b)
    if a.start == b.start then return a.name < b.name end
    return a.start > b.start -- FILETIME stays uint64_t, including above 2^53
  end)
  local cams, mics, all = app_names(records, camera), app_names(records, microphone), app_names(records)
  local cam, mic = #cams > 0, #mics > 0
  local both = cam and mic
  local primary = cam and camera or microphone
  local show = island.settings.show_app_name
  local state = {
    cam = cam, mic = mic,
    compact_app = show and compact_names(all) or (both and "音视频" or primary.label),
    expanded_app = show and expanded_names(all) or (both and "摄像头与麦克风" or primary.label .. "使用中"),
    cam_app = both and (show and compact_names(cams) or camera.status),
    mic_app = both and (show and compact_names(mics) or microphone.status),
  }
  if act and same_state(act.state, state) then return end
  -- The accent is part of the Activity spec. Upsert the same ID across sensor changes.
  act = island.activity { channel = "capture", priority = 95, accent = primary.accent, state = state, view = views }
end

local function close_watch(watch)
  close_key(watch.key) -- ends a pending registry notification before the event is closed
  kernel.CloseHandle(ffi.gc(watch.event, nil))
end

local function watch_root(hive, sensor)
  local key = open_key(hive, wide_literal(consent .. sensor.capability))
  if not key then return end
  local event = kernel.CreateEventW(nil, 0, 0, nil)
  if event == nil then
    close_key(key)
    island.log.warn("CreateEventW", sensor.capability)
    return
  end
  local watch = { key = key, event = ffi.gc(event, kernel.CloseHandle), sensor = sensor }
  local function arm()
    return reg.RegNotifyChangeKeyValue(key, 1, changes, event, 1)
  end
  local function on_change()
    -- Arm first so a release during the scan leaves another wake pending.
    local status = arm()
    if status ~= 0 then
      watches[watch]:cancel()
      watches[watch] = nil
      close_watch(watch)
      island.log.warn("RegNotifyChangeKeyValue", sensor.capability, status)
    end
    refresh()
  end
  local status = arm()
  if status ~= 0 then
    close_watch(watch)
    island.log.warn("RegNotifyChangeKeyValue", sensor.capability, status)
    return
  end
  local ok, subscription = pcall(island.wait, event, on_change)
  if not ok then
    close_watch(watch)
    island.log.warn("island.wait", sensor.capability, subscription)
    return
  end
  watches[watch] = subscription
end

island.on("unload", function()
  for _, subscription in pairs(watches) do subscription:cancel() end
  for watch in pairs(watches) do close_watch(watch) end
end)
island.on("settings", refresh)

for _, hive in ipairs({ 0x80000001, 0x80000002 }) do -- HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE
  local root = ffi.cast("HKEY", ffi.cast("intptr_t", bit.tobit(hive)))
  watch_root(root, camera)
  watch_root(root, microphone)
end
refresh()
