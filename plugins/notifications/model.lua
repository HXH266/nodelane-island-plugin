-- 共享运行时状态、Unicode/控制字符清洗、应用名称与图标缓存及视觉构件。
local apps = require "island.apps"
local p = require "island.presentation"
local ui = island.ui

local M = {}

M.color = p.color
M.blue = "#64B5FF"
M.mint = "#58E1C2"
M.amber = "#FFB340"

M.MAX_PENDING = 32
M.MAX_APP_ICONS = 48
M.MAX_KNOWN_APPS = 128
M.MAX_IGNORED = 256
M.MAX_BURST_ROWS = 6
M.BURST_WINDOW = 2.5

M.cfg = island.settings or {}
M.sources = {}
M.known_apps = {}
M.known_app_order = {}
M.runtime_modes = {}
M.app_icons = {}
M.app_icon_order = {}

M.pending = {}
M.sequence = 0
M.active_alerts = {} -- alert_key -> group
M.id_to_alert = {}   -- item.id -> alert_key
M.ignored_ids = {}
M.ignored_order = {}

M.inbox_handle = nil
M.selected_id = nil
M.last_anchor_id = nil
M.last_sample = nil  -- 仅在完整预览时保留一条规则测试样本，处理或撤回后同步清除。

M.prefs_session = nil
M.prefs_config = nil

-- 由 init.lua 装配的跨模块刷新钩子，消除循环 require
M.on_publish = function() end
M.on_refresh_alerts_for_source = function(_) end

local palette = { "#64B5FF", "#58E1C2", "#A78BFA", "#FF9F43", "#FF6B8A", "#4ADE80" }

local unicode_spaces = {
  "\u{85}", "\u{a0}", "\u{1680}", "\u{2000}", "\u{2001}", "\u{2002}", "\u{2003}",
  "\u{2004}", "\u{2005}", "\u{2006}", "\u{2007}", "\u{2008}", "\u{2009}", "\u{200a}",
  "\u{2028}", "\u{2029}", "\u{202f}", "\u{205f}", "\u{3000}",
}

function M.clean_single_line(text)
  if type(text) ~= "string" or text == "" then return "" end
  local line = text:gsub("[\r\n\t]+", " ")
  for i = 1, #unicode_spaces do
    line = line:gsub(unicode_spaces[i], " ")
  end
  line = line:gsub("%c", ""):gsub("%s+", " "):gsub("^%s+", ""):gsub("%s+$", "")
  return line
end

function M.sanitize_multiline(text)
  if type(text) ~= "string" or text == "" then return "" end
  local s = text:gsub("\r\n", "\n"):gsub("\r", "\n"):gsub("\u{2028}", "\n"):gsub("\u{2029}", "\n"):gsub("\u{85}", "\n")
  s = s:gsub("[%z\1-\9\11-\31\127]", "")
  return M.clean_single_line(s) ~= "" and s or ""
end

function M.non_empty(text)
  local line = M.clean_single_line(text)
  return line ~= "" and line or nil
end

function M.is_valid_aumid(raw)
  if type(raw) ~= "string" or raw == "" or #raw > 256 then return false end
  if raw:match("^[-/\\]") or raw:find("..", 1, true) or raw:find("://", 1, true) then
    return false
  end
  if raw:find("%c") or raw:find('["|<>?*]') then return false end
  return M.clean_single_line(raw) == raw
end

function M.mark_ignored(id)
  if not id or id == "" then return end
  if M.last_sample and M.last_sample.id == id then M.last_sample = nil end
  if not M.ignored_ids[id] then
    if #M.ignored_order >= M.MAX_IGNORED then
      local oldest = table.remove(M.ignored_order, 1)
      if oldest then M.ignored_ids[oldest] = nil end
    end
    M.ignored_order[#M.ignored_order + 1] = id
  end
  M.ignored_ids[id] = true
end

function M.clear_ignored(id)
  if id then M.ignored_ids[id] = nil end
end

function M.is_ignored(id)
  return id ~= nil and M.ignored_ids[id] == true
end

function M.remember_app_name(source, raw_name)
  local cleaned = M.non_empty(raw_name)
  if not cleaned or not source or source == "" then return false end
  if M.known_apps[source] == cleaned then return false end
  if not M.known_apps[source] then
    if #M.known_app_order >= M.MAX_KNOWN_APPS then
      local oldest = table.remove(M.known_app_order, 1)
      if oldest then M.known_apps[oldest] = nil end
    end
    M.known_app_order[#M.known_app_order + 1] = source
  end
  M.known_apps[source] = cleaned
  return true
end

function M.friendly_source_name(source)
  if not source or source == "" then return "系统应用" end
  local saved = M.non_empty(M.known_apps[source])
  if saved then return saved end
  local rules_tbl = type(M.cfg.app_rules) == "table" and M.cfg.app_rules or nil
  local rule = rules_tbl and type(rules_tbl[source]) == "table" and rules_tbl[source] or nil
  local rule_name = rule and M.non_empty(rule.name) or nil
  if rule_name then return rule_name end

  local tail = source:match("([^\\/]+)$") or source
  tail = tail:gsub("%.[eE][xX][eE]$", "")
  local base = tail:match("^([^!]+)") or tail
  base = base:match("^([^_]+)") or base
  local last = base:match("%.([^.]+)$") or base
  local lower_last = last:lower()
  if lower_last == "app" or lower_last == "main" or lower_last == "desktop" or lower_last == "client" then
    local prev = base:match("([^.]+)%.[^.]+$")
    if prev and prev ~= "" then last = prev end
  elseif #last > 7 and lower_last:sub(-7) == "desktop" then
    last = last:sub(1, -8)
  end
  return M.non_empty(last) or source
end

local function source_tint(source)
  local h = 0
  for i = 1, #source do
    h = (h * 31 + source:byte(i)) % 2147483647
  end
  return palette[(h % #palette) + 1]
end

local function source_symbol(source, label)
  local probe = ((source or "") .. " " .. (label or "")):lower()
  if probe:find("mail", 1, true) or probe:find("outlook", 1, true) or probe:find("邮箱", 1, true) then
    return "Mail"
  elseif probe:find("calendar", 1, true) or probe:find("日历", 1, true) then
    return "Calendar"
  elseif probe:find("edge", 1, true) or probe:find("chrome", 1, true) or probe:find("firefox", 1, true)
      or probe:find("browser", 1, true) or probe:find("浏览器", 1, true) then
    return "Globe"
  elseif probe:find("download", 1, true) or probe:find("下载", 1, true) then
    return "Download"
  elseif probe:find("security", 1, true) or probe:find("defender", 1, true) or probe:find("auth", 1, true)
      or probe:find("安全", 1, true) then
    return "Lock"
  elseif probe:find("phone", 1, true) or probe:find("call", 1, true) or probe:find("手机", 1, true) then
    return "Phone"
  elseif probe:find("cloud", 1, true) or probe:find("onedrive", 1, true) or probe:find("drive", 1, true) then
    return "Cloud"
  end
  return "Bell"
end

function M.cache_app_icon(source, png_bytes)
  if not png_bytes or png_bytes == "" then return false end
  local ok, img_src = pcall(ui.image_source, { bytes = png_bytes })
  if not ok or not img_src then return false end
  if not M.app_icons[source] then
    if #M.app_icon_order >= M.MAX_APP_ICONS then
      local evicted = table.remove(M.app_icon_order, 1)
      if evicted then M.app_icons[evicted] = nil end
    end
    M.app_icon_order[#M.app_icon_order + 1] = source
  end
  M.app_icons[source] = img_src
  return true
end

function M.refresh_prefs()
  if M.prefs_session and M.prefs_session:is_open() then
    M.prefs_session:set {}
  end
end

function M.ensure_app_resolved(source, provided_name)
  if not M.is_valid_aumid(source) then return end
  if provided_name then
    M.remember_app_name(source, provided_name)
  end
  -- 原生缓存命中会同步回调，不重复解码已有图标或刷新同一应用的所有横幅。
  if M.app_icons[source] then return end
  apps.resolve(source, function(info)
    local updated = false
    if info.name and not M.known_apps[source] then
      updated = M.remember_app_name(source, info.name) or updated
    end
    if info.icon and not M.app_icons[source] and M.cache_app_icon(source, info.icon) then
      updated = true
    end
    if updated then
      M.on_refresh_alerts_for_source(source)
      local inbox_hit = false
      for _, row in ipairs(M.pending) do
        if row.source == source then
          row.app_label = M.friendly_source_name(source)
          inbox_hit = true
        end
      end
      if inbox_hit then M.on_publish() else M.refresh_prefs() end
    end
  end)
end

function M.row_visuals(row)
  local tint = row.code and M.mint or source_tint(row.source)
  local sym = source_symbol(row.source, row.app_label)
  local app_src = M.app_icons[row.source]
  local avatar_src = (M.cfg.content or "full") == "full" and row.avatar_src or nil

  local small, list, large
  if avatar_src then
    small = ui.image(avatar_src, { size = 22, corner = 11, fit = "cover" })
    list = ui.image(avatar_src, { size = 30, corner = 15, fit = "cover" })
    large = ui.image(avatar_src, { size = 48, corner = 24, fit = "cover" })
  elseif app_src then
    small = ui.image(app_src, { size = 22, corner = 5, fit = "cover" })
    list = ui.image(app_src, { size = 30, corner = 7, fit = "cover" })
    large = ui.image(app_src, { size = 48, corner = 11, fit = "cover" })
  else
    small = ui.symbol(sym, { size = 16, color = tint })
    list = ui.symbol(sym, { size = 16, color = tint, badge = tint .. "30", frame = { w = 30, h = 30 } })
    large = p.badge(sym, tint)
  end
  return { small = small, list = list, large = large, tint = tint, sym = sym }
end

local mention_patterns = { "%[有人@我%]", "%[@我%]", "@所有人", "@全体成员" }
local function has_mention(title, body)
  for _, pat in ipairs(mention_patterns) do
    if (title and title:find(pat)) or (body and body:find(pat)) then
      return true
    end
  end
  return false
end

function M.strip_mention_prefix(text)
  if not text then return nil end
  local stripped = text:gsub("^%s*%[有人@我%]%s*", ""):gsub("^%s*%[@我%]%s*", "")
  return M.non_empty(stripped)
end

function M.redact_row(row)
  local mode = M.cfg.content or "full"
  if mode ~= "full" then
    row.body = nil
    row.body_single = nil
    row.avatar_src = nil
  end
  if mode == "source" then
    row.title = nil
    row.code = nil
    row.mention = false
  elseif mode == "title" then
    -- 隐藏正文后，摘要中的 @我 和验证码也只能来自可见标题。
    row.mention = has_mention(row.title)
    if row.code then row.code = row.title and apps.verification_code(row.title) or nil end
  end
  if M.cfg.extract_code == false then
    row.code = nil
  end
  return row
end

-- 解析原始通知并返回 (脱敏后的展示行 row, 仅用于瞬时规则判定的 probe)。
function M.fill_row(row, item, keep_avatar_budget)
  local lines = {}
  for _, t in ipairs(item.texts or {}) do
    if type(t) == "string" then
      local cleaned = M.sanitize_multiline(t)
      if cleaned ~= "" then
        lines[#lines + 1] = cleaned:gsub("^%s+", ""):gsub("%s+$", "")
      end
    end
  end
  row.app_label = M.non_empty(M.friendly_source_name(row.source)) or "系统应用"

  local raw_title = M.clean_single_line(lines[1] or "")
  if raw_title == "" then
    raw_title = item.has_inline_image and "图片通知" or "收到新通知"
  end
  local raw_body
  if #lines > 1 then
    raw_body = M.sanitize_multiline(table.concat(lines, "\n", 2))
    if raw_body == "" then raw_body = nil end
    if item.has_inline_image then
      raw_body = raw_body and (raw_body .. "\n[图片]") or "[图片]"
    end
  elseif item.has_inline_image and lines[1] then
    raw_body = "[图片]"
  end

  local probe = {
    id = row.id,
    source = row.source,
    app_label = row.app_label,
    title = raw_title,
    body = raw_body or "",
  }
  if (M.cfg.content or "full") == "full" and keep_avatar_budget then
    M.last_sample = probe
  end

  local mode = M.cfg.content or "full"
  if mode == "source" then
    return M.redact_row(row), probe
  end

  row.title = raw_title
  row.body = raw_body
  row.body_single = raw_body and M.non_empty(raw_body) or nil
  row.mention = has_mention(raw_title, raw_body)

  if M.cfg.extract_code ~= false then
    local code_input = mode == "full" and raw_body and (raw_title .. "\n" .. raw_body) or raw_title
    row.code = apps.verification_code(code_input)
  else
    row.code = nil
  end

  row.avatar_src = nil
  if keep_avatar_budget and mode == "full" and item.avatar and item.avatar ~= "" then
    local ok, src = pcall(ui.image_source, { bytes = item.avatar })
    if ok then row.avatar_src = src end
  end
  return M.redact_row(row), probe
end

function M.full_detail_text(row)
  if not row.title then
    return row.app_label .. " 发来一条新通知（当前处于隐私模式，已隐藏具体内容）。"
  end
  if row.body and row.body ~= "" then
    return row.title .. "\n\n" .. row.body
  end
  return row.title
end

function M.show_feedback(kind, title, subtitle)
  local line = M.clean_single_line(title)
  if line == "" then return end
  local sub = subtitle and M.clean_single_line(subtitle) or nil
  if sub == "" then sub = nil end
  island.alert {
    id = "notifications:feedback",
    channel = "feedback",
    view = p.feedback { kind = kind, title = line, subtitle = sub },
  }
end

function M.close_button(key_id, label, on_click, side)
  local s = side or 32
  return ui.button(
    ui.symbol("Dismiss", { size = 14, color = M.color.secondary }),
    on_click,
    {
      key = key_id,
      frame = { w = s, h = s },
      shrink = false,
      accessible_name = "忽略通知：" .. (M.non_empty(label) or "通知"),
    }
  )
end

return M
