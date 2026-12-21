--[[
==IslandPlugin==
@id          notifications
@name        系统通知
@description 在岛上收取 Windows 通知，按应用和内容筛选提醒，一键复制验证码或清空收件箱
@version     0.1.4
@author      NodeLane
@api         1
@min_host    0.4.7
@icon        notifications.store/icon.png
@tags        消息 系统 通知 验证码
==/IslandPlugin==

==Settings==
[content]
type = "select"
label = "通知预览"
default = "full"
options = [
  { value = "full", label = "完整内容" },
  { value = "title", label = "应用和标题" },
  { value = "source", label = "仅应用" },
]
description = "同时控制横幅和收件箱。隐藏的正文和头像会立即移除，切回后不会恢复。"

[extract_code]
type = "toggle"
label = "识别验证码"
default = true
description = "从可见内容中识别验证码，点提醒即可复制。"

[suppress_foreground]
type = "toggle"
label = "静默接收前台应用的通知"
default = true
description = "前台应用的普通通知不弹窗，只在收件箱开启时保留。内容规则和验证码优先。"

[merge_burst]
type = "toggle"
label = "合并连续通知"
default = true
description = "同一应用连续发来的普通通知共用一条横幅。"

[keep_inbox]
type = "toggle"
label = "保留待处理通知"
default = true
description = "保留最近 32 条静默或超时通知，原应用撤回时同步移除。关闭会清空收件箱，静默和「仅收件箱」通知将不再显示。"

[app_rules]
type = "custom"
label = "应用规则"
default = {}

[rules]
type = "custom"
label = "内容规则"
default = []
==/Settings==

==Channels==
[inbox]
label = "待处理通知"
description = "展开铃铛可查看详情、复制验证码或清空收件箱。没有待处理通知时自动隐藏。"
kind = "activity"
resident = "on_demand"

[code]
label = "验证码与快捷复制"
description = "识别到验证码或一次性口令时弹出，支持点击整条或按钮一键复制。"
kind = "alert"
level = "banner"

[message]
label = "常规新通知"
description = "默认应用发来的新系统通知。"
kind = "alert"
level = "banner"

[quiet]
label = "轻提示通知"
description = "应用或内容规则设为「轻提示」时，在胶囊上短暂显示。"
kind = "alert"
level = "peek"

[feedback]
label = "操作反馈"
description = "复制验证码、复制全文或调整应用分流规则后的简短确认。"
kind = "alert"
level = "peek"
==/Channels==
]]
local apps = require "island.apps"
local p = require "island.presentation"
local model = require "model"
local rules = require "rules"
local inbox = require "inbox"
local alerts = require "alerts"
local prefs_ui = require "prefs"

model.on_publish = inbox.publish
model.on_refresh_alerts_for_source = alerts.refresh_for_source

-- 应用快捷操作和宿主设置更新共用清理逻辑，避免误删内容规则放行的通知。
local function sync_notifications(redact)
  alerts.apply_settings_change(redact)
  if model.cfg.keep_inbox == false then return inbox.clear() end

  for i = #model.pending, 1, -1 do
    local row = model.pending[i]
    if rules.ignored_by_app(row) then
      inbox.remove_pending_at(i)
    elseif redact then
      model.redact_row(row)
    end
  end
  if model.cfg.content == "source" then model.selected_id = nil end
  inbox.publish()
end

model.on_apply_app_mode = function(source, mode)
  if not rules.VALID_MODES[mode] then return end
  -- 岛上操作可能早于偏好页挂载；恢复默认也要覆盖已保存的轻提示，待挂载时一起提交。
  model.runtime_modes[source] = mode
  rules.flush_runtime_modes(model.prefs_config)

  sync_notifications(false)
end

local watch = island.notifications.watch({ all = true, default_enabled = true }, function(batch)
  local now = os.clock()
  local changed = false

  local prev = model.sources
  model.sources = batch.sources or {}
  for app in pairs(model.sources) do
    if app ~= "*" and not prev[app] then model.ensure_app_resolved(app) end
  end

  for _, id in ipairs(batch.removed or {}) do
    changed = alerts.handle_removed(id) or changed
  end
  for _, item in ipairs(batch.added or {}) do
    model.clear_ignored(item.id)
    changed = alerts.handle_added(item, now) or changed
  end
  for _, item in ipairs(batch.updated or {}) do
    changed = alerts.handle_updated(item) or changed
  end
  if changed then inbox.publish() else model.refresh_prefs() end
end)

island.preferences { mount = prefs_ui.mount() }

island.on("settings", function(next_cfg)
  local prev_content = model.cfg.content or "full"
  local prev_code = model.cfg.extract_code ~= false
  local prev_app_rules = model.cfg.app_rules
  model.cfg = next_cfg or {}

  if (model.cfg.content or "full") ~= "full" then
    model.last_sample = nil
  end
  if model.cfg.app_rules ~= prev_app_rules and type(model.cfg.app_rules) == "table" then
    for source in pairs(model.cfg.app_rules) do
      model.runtime_modes[source] = nil
    end
  end

  sync_notifications((model.cfg.content or "full") ~= prev_content
      or (model.cfg.extract_code ~= false) ~= prev_code)
end)

island.on("presentation", inbox.on_presentation)

island.on("unload", function()
  model.last_sample = nil
  watch:cancel()
  apps.close()
end)

island.preview(function(request)
  local calendar = model.fill_row(
    { id = "preview_cal", source = "Microsoft.OutlookForWindows", order = 2, time = "13:50" },
    { texts = { "产品设计评审即将开始", "14:00 – 14:30 · 三楼会议室 B" } },
    false
  )
  calendar.app_label = "日历"

  local otp = model.fill_row(
    { id = "preview_otp", source = "MSEdge", order = 3, time = "13:52" },
    { texts = { "GitHub 登录验证", "您的登录验证码为 482910，5 分钟内有效。" } },
    false
  )
  otp.app_label = "Microsoft Edge"

  local quiet_item = model.fill_row(
    { id = "preview_dl", source = "Explorer.FileTransfer", order = 1, time = "13:45" },
    { texts = { "季度归档包.zip 已完成下载" } },
    false
  )
  quiet_item.app_label = "文件传输"

  if request.channel == "inbox" then
    return {
      view = inbox.view { rows = { otp, calendar, quiet_item }, selected_id = false },
      accent = otp.code and model.mint or model.blue,
    }
  elseif request.channel == "code" then
    otp.code = otp.code or "482910"
    return { view = alerts.single_alert_view(otp, "preview:code", false), accent = model.mint }
  elseif request.channel == "message" then
    return { view = alerts.single_alert_view(calendar, "preview:msg", false), accent = model.blue }
  elseif request.channel == "quiet" then
    return { view = alerts.single_alert_view(quiet_item, "preview:quiet", false), accent = model.amber }
  elseif request.channel == "feedback" then
    return {
      view = p.feedback { kind = "success", title = "已复制验证码 482910", subtitle = "Microsoft Edge" },
      accent = model.color.positive,
    }
  end
end)
