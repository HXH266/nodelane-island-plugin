local ui, p = island.ui, require "island.presentation"
local icon = ui.image_source("ocr.store/icon.png")
local accent = "#50C8FF"
local M = { accent = accent }

local function logo(side)
  return ui.image(icon, { key = "icon", size = side, fit = "contain" })
end

local function button(key, label, symbol, click)
  return ui.button(ui.symbol(symbol), click, { key = key, accessible_name = label })
end

local function meter(value, side)
  if not value then return ui.spinner { key = "progress", size = side } end
  return ui.ring(value, { key = "progress", frame = { w = side, h = side }, cap = "round", color = accent })
end

local function bar(value)
  if not value then return ui.progress(0, { indeterminate = true, color = accent }) end
  return p.progress_row { key = "progress-row", value = value, color = accent }
end

function M.model(m, actions)
  local compact, minimal, expanded
  local progress = m.download or m.scanning
  local settings = button("settings", "模型设置", "Settings", island.open_settings)
  if m.busy then
    minimal = meter(m.value, 18)
    compact = { leading = meter(m.value, 20), trailing = ui.text(m.percent or m.title, {
      key = "readout", style = "caption", transition = m.percent and "numeric" or "fade",
    }) }
    expanded = {
      size = progress and "m" or "s", leading = logo(38), center = p.titles(m.title, m.detail),
      trailing = m.cancel and button("cancel", m.cancel, "Dismiss", actions.cancel) or meter(nil, 20),
      bottom = progress and bar(m.value) or nil,
    }
  else
    local function trigger(side)
      if not m.ready then return logo(side) end
      return ui.button(logo(side), actions.capture, { key = "trigger", frame = { w = "fit" },
        accessible_name = "框选识别并复制" })
    end
    minimal = trigger(18)
    compact = { leading = trigger(22) }
    if m.hint then
      local warn = m.hint.kind and m.hint.kind ~= "success"
      compact.trailing = p.status { key = "outcome", icon = warn and "Warning" or "Check",
        color = warn and p.color.warning or p.color.positive, label = m.hint.label or m.hint.title }
    elseif not m.ready then
      compact.trailing = ui.symbol(m.error and "Warning" or "Download", {
        key = "model-state", size = 14, color = m.error and p.color.warning or accent,
      })
    end
    local primary = m.ready and button("capture", "框选识别并复制", "Camera", actions.capture)
      or button("download", m.action, m.error and "Refresh" or "Download", actions.download)
    expanded = {
      size = "s", leading = logo(38), center = p.titles(m.title, m.detail),
      trailing = ui.hstack { spacing = p.gap.inline, primary, settings },
    }
  end
  return { active = progress or m.hint ~= nil, compact = compact, minimal = minimal, expanded = expanded }
end

function M.feedback(job)
  if job.error then
    return { kind = job.empty and "warning" or "error", label = job.empty and "未发现文字" or "识别失败",
      title = job.empty and job.error or "截图识别失败", subtitle = job.empty and "请重新框选文字区域" or job.error }
  end
  if not job.copied then
    return { kind = "warning", title = "已识别，复制失败", label = "复制失败", subtitle = "剪贴板不可用，请重新框选" }
  end
  return { kind = "success", title = "已复制到剪贴板", label = "已复制 " .. job.count .. " 字",
    subtitle = ("%d 行 · %d 字 · 按 Ctrl+V 粘贴"):format(job.lines, job.count) }
end

M.notice = p.feedback

return M
