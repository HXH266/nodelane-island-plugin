-- 提醒生命周期、同应用连续刷屏原地合并、动态升级验证码渠道与唤醒失败兜底。
local apps = require "island.apps"
local p = require "island.presentation"
local model = require "model"
local rules = require "rules"
local inbox = require "inbox"

local ui = island.ui
local color = model.color
local blue, mint, amber = model.blue, model.mint, model.amber

local A = {}

function A.detach_alert_group(alert_key, dismiss_host)
  local group = model.active_alerts[alert_key]
  if not group then return nil end
  model.active_alerts[alert_key] = nil
  for _, row in ipairs(group.rows) do
    if model.id_to_alert[row.id] == alert_key then
      model.id_to_alert[row.id] = nil
    end
  end
  if dismiss_host and group.handle then
    group.handle:dismiss()
  end
  group.handle = nil
  return group
end

local function find_alert_row(id)
  local group = model.active_alerts[model.id_to_alert[id]]
  if not group then return end
  for i, row in ipairs(group.rows) do
    if row.id == id then return i, row, group end
  end
end

local function remove_alert_row(group, index)
  local row = table.remove(group.rows, index)
  if model.id_to_alert[row.id] == group.key then model.id_to_alert[row.id] = nil end
  return row
end

function A.refresh_for_source(source)
  for _, group in pairs(model.active_alerts) do
    if group.source == source then
      for _, row in ipairs(group.rows) do
        row.app_label = model.friendly_source_name(source)
      end
      if group.refresh then group.refresh() end
    end
  end
end

function A.single_alert_view(row, alert_key, expanded_detail)
  local vis = model.row_visuals(row)
  local display_title = (row.title and model.strip_mention_prefix(row.title)) or row.app_label
  if row.mention and row.title then
    display_title = "[@我] " .. display_title
  end
  local compact_text = row.code and ("验证码 " .. row.code) or display_title
  local compact = {
    leading = vis.small,
    trailing = ui.text(compact_text, { color = row.code and mint or color.primary }),
  }

  local dismiss_fn = function()
    model.mark_ignored(row.id)
    A.detach_alert_group(alert_key, true)
  end

  if row.code then
    return {
      compact = compact,
      expanded = {
        size = "l",
        leading = vis.large,
        center = p.titles(display_title, row.app_label .. " · 验证码 " .. row.code),
        trailing = model.close_button("dismiss:" .. row.id, display_title, dismiss_fn),
        bottom = p.actions {
          {
            key = "copy_code:" .. row.id,
            icon = "Copy",
            label = "复制 " .. row.code,
            accent = mint,
            accessible_name = "复制验证码 " .. row.code,
            on_click = function()
              inbox.copy_code(row, function() A.detach_alert_group(alert_key, true) end)
            end,
          },
          {
            key = "open_app:" .. row.id,
            label = "打开应用",
            accessible_name = "打开 " .. row.app_label,
            on_click = function()
              if apps.activate(row.source, row.app_label) then
                model.mark_ignored(row.id)
                A.detach_alert_group(alert_key, true)
              else
                local saved = inbox.insert_pending(row)
                A.detach_alert_group(alert_key, true)
                if saved then inbox.publish() end
                model.show_feedback("warning", "未找到可唤醒的 " .. row.app_label .. " 窗口",
                  saved and "已移入铃铛待处理" or nil)
              end
            end,
          },
        },
      },
    }
  end

  local sub = row.title and (row.app_label .. " · " .. row.time) or ("收到新通知 · " .. row.time)
  local body_text = expanded_detail and (row.body or row.title) or row.body_single
  local size = expanded_detail and "l" or (body_text and "m" or "s")
  return {
    compact = compact,
    expanded = {
      size = size,
      leading = vis.large,
      center = p.titles(expanded_detail and row.app_label or display_title, expanded_detail and row.time or sub),
      trailing = model.close_button("dismiss:" .. row.id, display_title, dismiss_fn),
      bottom = body_text and ui.text(
        expanded_detail and model.full_detail_text(row) or body_text,
        { key = "body:" .. row.id, lines = expanded_detail and 5 or 2, color = expanded_detail and color.primary or color.secondary }
      ) or nil,
    },
  }
end

local function burst_alert_view(group)
  local rows = group.rows
  local latest = rows[1]
  local vis = model.row_visuals(latest)
  local count = #rows
  local heading = latest.app_label .. " · " .. count .. " 条新通知"
  local lines = {}
  for i = 1, math.min(count, 2) do
    local r = rows[i]
    local item_line = (r.title and model.strip_mention_prefix(r.title)) or "收到新通知"
    if r.body_single and r.body_single ~= "" then
      item_line = item_line .. "：" .. r.body_single
    end
    lines[#lines + 1] = "• " .. item_line
  end
  local summary = table.concat(lines, "\n")
  return {
    compact = {
      leading = vis.small,
      trailing = ui.text(heading),
    },
    expanded = {
      size = "m",
      leading = vis.large,
      center = p.titles(heading, latest.time .. " 连续到达"),
      trailing = model.close_button("dismiss:" .. group.key, heading, function()
        for _, r in ipairs(group.rows) do model.mark_ignored(r.id) end
        A.detach_alert_group(group.key, true)
      end),
      bottom = summary ~= "" and ui.text(summary, { key = "burst_body:" .. group.source, lines = 2, color = color.secondary }) or nil,
    },
  }
end

local function group_accent(group)
  local head = group.rows[1]
  if group.channel == "code" and head and head.code then return mint end
  if group.channel == "quiet" then return amber end
  return blue
end

function A.show_alert_group(group, duration_override)
  local alert_key = group.key
  local view = #group.rows > 1 and burst_alert_view(group)
      or A.single_alert_view(group.rows[1], alert_key, group.expanded_detail)

  local on_click = function()
    local rows = group.rows
    local head = rows[1]
    if not head then return end
    local burst = #rows > 1
    if group.channel == "code" and head.code then
      inbox.copy_code(head, function() A.detach_alert_group(alert_key, true) end)
      return
    end
    if apps.activate(group.source, head.app_label) then
      for _, r in ipairs(rows) do model.mark_ignored(r.id) end
      return
    end
    if not burst and not group.expanded_detail and head.title then
      group.expanded_detail = true
      A.show_alert_group(group, 8)
      return
    end
    local changed = false
    for i = #rows, 1, -1 do
      changed = inbox.insert_pending(rows[i]) or changed
    end
    if changed then inbox.publish() end
    model.show_feedback(
      "warning",
      "未找到可唤醒的 " .. head.app_label .. " 窗口",
      changed and "已收入铃铛列表" or nil
    )
  end

  local handle
  handle = island.alert {
    id = alert_key,
    channel = group.channel,
    accent = group_accent(group),
    duration = duration_override,
    view = view,
    on_click = on_click,
    on_end = function(reason)
      if group.handle ~= handle then return end
      A.detach_alert_group(alert_key, false)
      if reason == "timeout" or reason == "expired" or reason == "preempted" then
        local changed = false
        for i = #group.rows, 1, -1 do
          changed = inbox.insert_pending(group.rows[i]) or changed
        end
        if changed then inbox.publish() end
      end
    end,
  }
  group.handle = handle
  group.refresh = function()
    if model.active_alerts[alert_key] ~= group or not group.handle then return end
    if #group.rows == 0 then return A.detach_alert_group(alert_key, true) end
    if not group.rows[1].title then group.expanded_detail = false end
    group.handle:update {
      view = #group.rows > 1 and burst_alert_view(group)
          or A.single_alert_view(group.rows[1], alert_key, group.expanded_detail),
      accent = group_accent(group),
      on_click = on_click,
    }
  end
  model.active_alerts[alert_key] = group
  for _, r in ipairs(group.rows) do
    model.id_to_alert[r.id] = alert_key
  end
end

local function find_coalesce_target(source, now)
  if model.cfg.merge_burst == false then return nil end
  for _, group in pairs(model.active_alerts) do
    if group.channel == "message" and group.source == source and (now - group.started_at) <= model.BURST_WINDOW then
      return group
    end
  end
  return nil
end

local function deliver(row, channel, now, key)
  if channel == "ignore" then return false end
  if channel == "inbox" then return inbox.insert_pending(row) end
  if channel == "message" then
    -- 通知切回原渠道时，原键可能仍被同组的其他消息占用。
    local target = model.active_alerts[key] or find_coalesce_target(row.source, now)
    if target then
      table.insert(target.rows, 1, row)
      target.started_at = now
      model.id_to_alert[row.id] = target.key
      local overflow_changed = false
      while #target.rows > model.MAX_BURST_ROWS do
        local evicted = remove_alert_row(target, #target.rows)
        overflow_changed = inbox.insert_pending(evicted) or overflow_changed
      end
      target.refresh()
      return overflow_changed
    end
  end

  A.show_alert_group {
    key = key,
    channel = channel,
    source = row.source,
    rows = { row },
    started_at = now,
    expanded_detail = false,
  }
  return false
end

function A.handle_added(item, now)
  local source = item.source or "System"
  model.ensure_app_resolved(source, item.app_name)
  model.sequence = model.sequence + 1
  local row, probe = model.fill_row({
    id = item.id,
    source = source,
    order = model.sequence,
    time = os.date("%H:%M"),
  }, item, true)
  return deliver(row, rules.decide(row, probe, row.time), now, "alert:" .. row.id)
end

function A.handle_updated(item)
  local id = item.id
  model.ensure_app_resolved(item.source or "System", item.app_name)
  if model.is_ignored(id) then return false end
  local index, row, group = find_alert_row(id)
  if not group then index, row = inbox.find_pending(id) end
  if not row then return false end

  local previous = row.rule_action
  local _, probe = model.fill_row(row, item, group ~= nil or index <= 16)
  local channel = rules.decide(row, probe, os.date("%H:%M"))
  if group then
    if channel == group.channel then
      group.refresh()
      return false
    end
    remove_alert_row(group, index)
    group.refresh()
  else
    -- 已入箱的通知只在新命中提醒动作时再弹，避免同一进度通知反复打扰。
    local new_alert = previous ~= row.rule_action and (row.rule_action == "banner" or row.rule_action == "quiet")
    if channel ~= "ignore" and not new_alert then return true end
    inbox.remove_pending_at(index)
  end

  -- 切换渠道时不能覆盖仍在显示其他消息的原合并横幅。
  local changed = deliver(row, channel, os.clock(), channel .. ":" .. id)
  return changed or not group
end

function A.handle_removed(id)
  model.clear_ignored(id)
  if model.last_sample and model.last_sample.id == id then model.last_sample = nil end
  local index, _, group = find_alert_row(id)
  if group then
    remove_alert_row(group, index)
    group.refresh()
  end
  local idx = inbox.find_pending(id)
  if not idx then return false end
  inbox.remove_pending_at(idx)
  return true
end

function A.apply_settings_change(redact)
  for _, group in pairs(model.active_alerts) do
    -- 同一应用的合并横幅可能同时包含规则指定的告警和普通消息。
    local count = #group.rows
    for i = count, 1, -1 do
      local row = group.rows[i]
      if rules.ignored_by_app(row) then
        remove_alert_row(group, i)
      elseif redact then
        model.redact_row(row)
      end
    end
    if redact or #group.rows ~= count then group.refresh() end
  end
end

return A
