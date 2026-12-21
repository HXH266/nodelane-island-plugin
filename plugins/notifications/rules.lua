-- 规则引擎与分流 Schema（v1）：
-- 1. `settings.rules`（有序实体数组 `default = []`）：按从上到下顺序评估关键词 / 正则 / 时段 / 应用过滤与预留复合条件槽 `conditions`。
-- 2. `settings.app_rules`（字典 `default = {}`）：O(1) 应用级默认策略兜底。
local apps = require "island.apps"
local model = require "model"

local R = {}

R.SCHEMA_VERSION = 1

R.VALID_MODES = { default = true, quiet = true, inbox = true, ignore = true }
R.VALID_ACTIONS = { ignore = true, inbox = true, quiet = true, banner = true }
R.VALID_KINDS = { keyword = true, regex = true }
R.VALID_SCOPES = { any = true, title = true, body = true, app = true }

-- 规范化单条有序内容规则 Schema，保留未知扩展字段供未来版本无损演进。
function R.normalize_rule(raw)
  if type(raw) ~= "table" then return nil end
  local id = type(raw.id) == "string" and model.non_empty(raw.id) or nil
  if not id then return nil end
  local out = {}
  for k, v in pairs(raw) do out[k] = v end
  out.id = id
  out.schema = tonumber(raw.schema) or R.SCHEMA_VERSION
  out.enabled = raw.enabled ~= false
  out.name = model.non_empty(raw.name) or "未命名规则"
  out.kind = R.VALID_KINDS[raw.kind] and raw.kind or "keyword"
  out.scope = R.VALID_SCOPES[raw.scope] and raw.scope or "any"
  out.pattern = type(raw.pattern) == "string" and model.sanitize_multiline(raw.pattern) or ""
  out.case_sensitive = raw.case_sensitive == true
  out.invert = raw.invert == true
  out.source_filter = type(raw.source_filter) == "string" and model.clean_single_line(raw.source_filter) or ""
  out.time_limit = raw.time_limit == true
  out.time_start = type(raw.time_start) == "string" and raw.time_start ~= "" and raw.time_start or "23:00"
  out.time_end = type(raw.time_end) == "string" and raw.time_end ~= "" and raw.time_end or "08:00"
  out.action = R.VALID_ACTIONS[raw.action] and raw.action or "ignore"
  -- 预留复合多条件槽：`match = "all" | "any"` + `conditions = { { scope, kind, pattern, invert, case_sensitive }, ... }`
  out.match = raw.match == "all" and "all" or "any"
  if type(raw.conditions) ~= "table" then out.conditions = nil end
  return out
end

local function parse_hhmm(hhmm)
  if type(hhmm) ~= "string" then return nil end
  local h, m = hhmm:match("^(%d%d):(%d%d)$")
  local hn, mn = tonumber(h), tonumber(m)
  if not hn or not mn or hn > 23 or mn > 59 then return nil end
  return hn * 60 + mn
end

function R.validate_hhmm(hhmm)
  if not parse_hhmm(hhmm) then
    return "请填写 24 小时制时间（如 23:00）"
  end
  return nil
end

function R.in_time_window(now_hhmm, start_hhmm, end_hhmm)
  local cur = parse_hhmm(now_hhmm)
  local s = parse_hhmm(start_hhmm)
  local e = parse_hhmm(end_hhmm)
  if not cur or not s or not e then return true end
  if s == e then return true end
  if s < e then
    return cur >= s and cur < e
  end
  -- 跨零点时段（例如 23:00 – 08:00）
  return cur >= s or cur < e
end

local function split_keywords(pattern)
  local tokens = {}
  if type(pattern) ~= "string" or pattern == "" then return tokens end
  for part in pattern:gsub("\r\n", "\n"):gmatch("[^|\n]+") do
    local kw = model.clean_single_line(part)
    if kw ~= "" then
      tokens[#tokens + 1] = kw
    end
  end
  return tokens
end

function R.validate_pattern(kind, pattern)
  local text = type(pattern) == "string" and model.sanitize_multiline(pattern) or ""
  if text == "" then
    return "请填写匹配关键词或正则表达式"
  end
  if kind == "regex" then
    local ok, err = apps.regex_match(text, "")
    if ok == nil then
      return err or "无效的正则表达式"
    end
    return nil
  end
  if #split_keywords(text) == 0 then
    return "请至少填写一个有效关键词"
  end
  return nil
end

local function scope_text(scope, probe)
  local title = probe.title or ""
  local body = probe.body or ""
  if scope == "title" then return title end
  if scope == "body" then return body end
  if scope == "app" then return (probe.app_label or "") .. "\n" .. (probe.source or "") end
  return body ~= "" and (title .. "\n" .. body) or title
end

local function match_single_clause(clause, probe)
  local kind = R.VALID_KINDS[clause.kind] and clause.kind or "keyword"
  local scope = R.VALID_SCOPES[clause.scope] and clause.scope or "any"
  local pattern = type(clause.pattern) == "string" and model.sanitize_multiline(clause.pattern) or ""
  if pattern == "" then return false end

  local target = scope_text(scope, probe)
  local case_sensitive = clause.case_sensitive == true
  local hit = false

  if kind == "regex" then
    local matched = apps.regex_match(pattern, target, case_sensitive)
    hit = matched == true
  else
    local hay = case_sensitive and target or target:lower()
    local keywords = split_keywords(pattern)
    for i = 1, #keywords do
      local needle = case_sensitive and keywords[i] or keywords[i]:lower()
      if hay:find(needle, 1, true) ~= nil then
        hit = true
        break
      end
    end
  end

  if clause.invert == true then
    return not hit
  end
  return hit
end

function R.match_rule(raw_rule, probe, now_hhmm)
  local rule = R.normalize_rule(raw_rule)
  if not rule or not rule.enabled then return false end

  if rule.time_limit and not R.in_time_window(now_hhmm or os.date("%H:%M"), rule.time_start, rule.time_end) then
    return false
  end

  if rule.source_filter ~= "" then
    local filter_low = rule.source_filter:lower()
    local src_low = (probe.source or ""):lower()
    local app_low = (probe.app_label or ""):lower()
    if not src_low:find(filter_low, 1, true) and not app_low:find(filter_low, 1, true) then
      return false
    end
  end

  -- 若使用预留的复合多条件数组 `conditions`，按 `match = all | any` 求值；否则评估顶层单条件字段。
  if type(rule.conditions) == "table" and #rule.conditions > 0 then
    local require_all = rule.match == "all"
    for i = 1, #rule.conditions do
      local cond_ok = match_single_clause(rule.conditions[i], probe)
      if cond_ok ~= require_all then
        return not require_all
      end
    end
    return require_all
  end

  return match_single_clause(rule, probe)
end

-- 按有序数组从上到下返回第一条命中的规则动作与规范化规则表。
function R.evaluate_rules(items, probe, now_hhmm)
  if type(items) ~= "table" then return nil, nil end
  for i = 1, #items do
    local raw = items[i]
    if type(raw) == "table" and raw.enabled ~= false then
      local norm = R.normalize_rule(raw)
      if norm and R.match_rule(norm, probe, now_hhmm) then
        return norm.action, norm
      end
    end
  end
  return nil, nil
end

function R.app_mode(source)
  local override = model.runtime_modes[source]
  if override and R.VALID_MODES[override] then return override end
  local rules_tbl = type(model.cfg.app_rules) == "table" and model.cfg.app_rules or nil
  local entry = rules_tbl and rules_tbl[source]
  if type(entry) == "table" and R.VALID_MODES[entry.mode] then return entry.mode end
  if type(entry) == "string" and R.VALID_MODES[entry] then return entry end
  return "default"
end

function R.flush_runtime_modes(config)
  if not config or next(model.runtime_modes) == nil then return end
  local merged = {}
  local current = type(model.cfg.app_rules) == "table" and model.cfg.app_rules or {}
  for k, v in pairs(current) do
    local m = type(v) == "table" and v.mode or v
    if type(m) == "string" and R.VALID_MODES[m] and m ~= "default" then
      local n = type(v) == "table" and v.name or model.known_apps[k]
      merged[k] = { mode = m, name = n }
    end
  end
  for source, mode in pairs(model.runtime_modes) do
    if mode == "default" then
      merged[source] = nil
    else
      merged[source] = { mode = mode, name = model.friendly_source_name(source) }
    end
  end
  local ok, saved = pcall(config.set, "app_rules", merged)
  if ok and type(saved) == "table" then
    model.cfg.app_rules = saved
    model.runtime_modes = {}
  end
end

-- 超时入箱和设置变更沿用上次匹配结果，不为重新匹配而保存隐私模式下的原文。
function R.ignored_by_app(row)
  return not row.rule_action and R.app_mode(row.source) == "ignore"
end

-- 首条内容规则决定去向；没有命中时才应用默认策略。
function R.decide(row, probe, now_hhmm)
  row.rule_action = R.evaluate_rules(model.cfg.rules, probe, now_hhmm)
  if row.rule_action == "banner" then return row.code and "code" or "message" end
  if row.rule_action then return row.rule_action end

  local mode = R.app_mode(row.source)
  if mode == "ignore" then return "ignore" end
  if row.code then return "code" end
  if mode == "inbox" then return "inbox" end
  if model.cfg.suppress_foreground ~= false and apps.is_foreground(row.source, row.app_label) then
    return "inbox"
  end
  return mode == "quiet" and "quiet" or "message"
end

return R
