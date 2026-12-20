--[[
==IslandPlugin==
@id          timer
@name        计时器
@description 常驻倒计时、预设切换、快捷加时与到期提醒
@version     0.1.5
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        timer.store/icon.png
==/IslandPlugin==

==Settings==
[minutes]
type = "number"
label = "默认倒计时"
default = 25
min = 0
max = 1000000
unit = "分钟"

[presets]
type = "tags"
label = "计时预设"
default = [5, 15, 25, 45]
item_type = "float"
unit = "分钟"
unique = true
min = 0
max = 1000000

[step_seconds]
type = "number"
label = "每次加时"
default = 60
min = 1
step = 1
unit = "秒"

[accent]
type = "color"
label = "计时器强调色"
default = "#FF9F0A"
==/Settings==

==Channels==
[timer]
label = "倒计时"
description = "显示当前倒计时、预设与快捷操作。"
kind     = "activity"
resident = "always"

[done]
label = "计时结束"
description = "倒计时归零后横幅提醒 30 秒，未处理时在岛上保留「计时结束」。"
kind  = "alert"
level = "banner"
==/Channels==
]]
local ffi = require "ffi"
ffi.cdef [[ uint64_t __stdcall GetTickCount64(void); ]]

local p = require "island.presentation"
local ui, cfg = island.ui, island.settings
local color = p.color
local act, tick, done_alert
local max_seconds = 2^53 - 1

local function fmt_time(seconds)
  seconds = math.ceil(seconds)
  local minutes = math.floor(seconds / 60)
  local hours = math.floor(minutes / 60)
  local mmss = string.format("%02d:%02d", minutes % 60, seconds % 60)
  local time = hours == 0 and mmss or string.format("%d:%s", hours, mmss)
  if hours < 100 then return time, time end
  -- 22 DIP 窄槽按天拆分；超大加时超过三位天数时回退到 Minimal 表盘。
  local days = math.floor(hours / 24)
  if days > 999 then return time end
  return time, string.format("%d:天:%02d:%s", days, hours % 24, mmss)
end

local function preset_state(minutes)
  -- 消除负零标签；先换成整秒，避免 8.3 分钟的浮点尾差延长一拍。
  if minutes == 0 then minutes = 0 end
  local seconds = math.floor(minutes * 60 + 0.5)
  return { preset_min = minutes, preset_sec = seconds, left = seconds, total = seconds, phase = "ready" }
end

local function at_preset(s)
  return s.phase == "ready" and s.left == s.preset_sec
end

local function cancel_tick()
  if tick then
    tick:cancel()
    tick = nil
  end
end

local function dismiss_alert()
  if done_alert then
    done_alert:dismiss()
    done_alert = nil
  end
end

local function reset_to(minutes)
  dismiss_alert()
  cancel_tick()
  act:set(preset_state(minutes))
end

local finish_round
local function start_countdown()
  local s = act.state
  if s.phase == "done" then
    -- 再来一次沿用本轮预设，不带入临时加时，也不先发布空闲态。
    dismiss_alert()
    s = preset_state(s.preset_min)
  end
  if s.left <= 0 then
    finish_round(s.preset_min)
    return
  end
  local last_tick = tonumber(ffi.C.GetTickCount64())
  s.phase = "running"
  act:set(s)
  tick = island.every(1000, function()
    -- 保留不足一秒的余量；消息泵延迟或系统唤醒后一次补齐经过的整秒。
    local now = tonumber(ffi.C.GetTickCount64())
    local elapsed = math.max(1, math.floor((now - last_tick) / 1000))
    last_tick = last_tick + elapsed * 1000
    local s = act.state
    if s.left <= elapsed then
      finish_round(s.preset_min)
    else
      act:set { left = s.left - elapsed }
    end
  end)
end

local function pause()
  cancel_tick()
  -- 首次计时前暂停、暂停后加满都必须保留「继续」。
  act:set { phase = "paused" }
end

local function on_reset()
  reset_to(act.state.preset_min)
end

local function on_cycle_preset()
  local current, presets = act.state.preset_min, cfg.presets
  local next_min = presets[1] or cfg.minutes
  for i, minutes in ipairs(presets) do
    if minutes == current then
      next_min = presets[i + 1] or presets[1]
      break
    end
  end
  reset_to(next_min)
end

local function step_seconds()
  -- 超出 Lua 精确整数范围的 TOML 整数由 LuaJIT 以 int64_t 传入。
  return math.min(max_seconds, tonumber(cfg.step_seconds))
end

local function on_add_step()
  local s = act.state
  -- 超大步长或多次加时后，剩余时间仍须能用 Lua number 精确减去一秒。
  local left = math.min(s.left + step_seconds(), max_seconds)
  act:set { left = left, total = math.max(s.total, left) }
end

local function done_view(minutes, kind)
  local spec = {
    icon = "Bell", color = cfg.accent,
    title = "计时结束", subtitle = minutes .. " 分钟预设", status = ui.text("计时结束"),
  }
  if kind == "activity" then
    spec.size = "m"
    spec.bottom = p.actions {
      { key = "again", label = "再来一次", on_click = start_countdown },
      { key = "dismiss", label = "知道了", on_click = on_reset, accent = cfg.accent },
    }
    local view = p.activity(spec)
    view.active = true
    return view
  end
  spec.size = "s"
  spec.trailing = ui.hstack { spacing = p.gap.controls,
    ui.button(ui.symbol("Refresh"), start_countdown, { key = "again", accessible_name = "再来一次" }),
    ui.button(ui.symbol("Dismiss"), on_reset, { key = "dismiss", accessible_name = "知道了" }),
  }
  return p.alert(spec)
end

finish_round = function(minutes)
  cancel_tick()
  -- 横幅超时或被抑制不算确认；按需模式也要保留岛上的处理入口。
  act:set { phase = "done", left = 0 }
  done_alert = island.alert {
    id = "done", channel = "done", duration = 30, accent = cfg.accent,
    on_end = function() done_alert = nil end,
    view = function() return done_view(minutes, "alert") end,
  }
end

local function timer_view(s)
  if s.phase == "done" then return done_view(s.preset_min, "activity") end
  local time, vertical = fmt_time(s.left)
  local running, paused = s.phase == "running", s.phase == "paused"
  local icon = paused and "Pause" or "Timer"
  local caption = running and "正在倒计时" or (paused and "已暂停" or s.preset_min .. " 分钟预设")
  local toggle = running and "暂停" or (paused and "继续" or "开始")
  local step = step_seconds()
  local add = step % 60 == 0 and "+" .. (step / 60) .. " 分钟" or "+" .. step .. " 秒"
  local progress = s.total > 0 and 1 - s.left / s.total or 0
  local reset_disabled = at_preset(s)
  local dial = p.dial(icon, cfg.accent, progress, p.size.minimal, 14)
  local ink = running and color.primary or color.secondary
  local column = { spacing = 2, dial }
  for part in (vertical or ""):gmatch("[^:]+") do
    column[#column + 1] = ui.text(part, { style = "caption", transition = "numeric", color = ink })
  end
  return {
    active = running,
    compact = {
      leading = ui.symbol(icon, { key = "icon", color = cfg.accent }),
      trailing = ui.text(time, { key = "left", style = "metric", color = ink, transition = "numeric" }),
      vertical = vertical and ui.vstack(column),
    },
    minimal = dial,
    expanded = {
      size = "m",
      leading = p.dial(icon, cfg.accent, progress, 48, 20),
      center = ui.vstack { spacing = p.gap.title, align = "start",
        ui.text(time, { key = "left", style = "kpi", transition = "numeric" }),
        ui.text(caption, { key = "sub", style = "caption" }),
      },
      trailing = ui.button(ui.hstack { spacing = 4, align = "center",
        ui.symbol("Clock", { size = 14, color = color.secondary }),
        ui.text(s.preset_min .. "m", { key = "preset_val", style = "metric", color = color.secondary, transition = "numeric" }),
      }, on_cycle_preset, { key = "preset", frame = { w = 72, h = p.size.control } }),
      bottom = p.actions {
        { key = running and "pause" or (paused and "resume" or "start"), label = toggle,
          on_click = running and pause or start_countdown, accent = cfg.accent },
        { key = "reset", label = "重置", disabled = reset_disabled, on_click = not reset_disabled and on_reset or nil },
        { key = "add", label = add, on_click = on_add_step },
      },
    },
  }
end

island.preview(function(request)
  if request.kind == "activity" and request.channel == "timer" then
    local s = preset_state(cfg.minutes)
    s.phase, s.left = "running", math.floor(s.total / 2)
    return { view = timer_view(s), accent = cfg.accent }
  elseif request.kind == "alert" and request.channel == "done" then
    return { view = done_view(cfg.minutes, "alert"), accent = cfg.accent }
  end
end)

local function publish(s)
  act = island.activity {
    id = "timer", channel = "timer", priority = 80, accent = cfg.accent,
    state = s, view = timer_view,
  }
end

island.on("unload", cancel_tick)
island.on("settings", function(next_cfg)
  local s = act and act.state or preset_state(next_cfg.minutes)
  if next_cfg.minutes ~= cfg.minutes and at_preset(s) then
    s = preset_state(next_cfg.minutes)
  end
  local accent_changed = cfg.accent ~= next_cfg.accent
  cfg = next_cfg
  publish(s)
  if accent_changed and done_alert then done_alert:update { accent = cfg.accent } end
end)

publish(preset_state(cfg.minutes))
