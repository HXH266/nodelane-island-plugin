-- 时间与胶囊模板渲染、闪烁冒号片段、倒计时文案与剪贴板导出格式。

local M = {}

function M.clean_line(text, fallback)
  if type(text) ~= "string" then return fallback or "" end
  local s = text
    :gsub("[\r\n%c]", " ")
    :gsub("\u{85}", " ")
    :gsub("\u{2028}", " ")
    :gsub("\u{2029}", " ")
    :gsub("%s+", " ")
    :match("^%s*(.-)%s*$")
  if not s or s == "" then return fallback or "" end
  return s
end

local function hour12(h)
  local v = h % 12
  return v == 0 and 12 or v
end

local function short_countdown_token(focused)
  if not focused then return "" end
  if focused.days_left == 0 then return "今天" .. focused.name end
  if focused.days_left == 1 then return "明天" .. focused.name end
  return focused.name .. focused.days_left .. "天"
end

-- 按最长优先匹配的占位符词法表，单遍扫描防止替换结果被后续短标记二次污染（如 PM 中的 M、Wed 中的 W）。
local TOKENS = {
  "YYYY", "WEEK", "NEXT",
  "LMD", "DOY", "HOL", "JQC",
  "YY", "MM", "DD", "HH", "hh", "mm", "ss", "AA", "WW", "LM", "LD", "LY", "GZ", "SX", "SC", "JQ",
  "M", "D", "H", "h", "A", "P", "p", "W", "E",
}

local function eval_token(tok, snap, focused)
  if tok == "YYYY" then return string.format("%04d", snap.year)
  elseif tok == "YY" then return string.format("%02d", snap.year % 100)
  elseif tok == "MM" then return string.format("%02d", snap.month)
  elseif tok == "M" then return tostring(snap.month)
  elseif tok == "DD" then return string.format("%02d", snap.day)
  elseif tok == "D" then return tostring(snap.day)
  elseif tok == "HH" then return string.format("%02d", snap.hour)
  elseif tok == "H" then return tostring(snap.hour)
  elseif tok == "hh" then return string.format("%02d", hour12(snap.hour))
  elseif tok == "h" then return tostring(hour12(snap.hour))
  elseif tok == "mm" then return string.format("%02d", snap.min)
  elseif tok == "ss" then return string.format("%02d", snap.sec)
  elseif tok == "AA" then return snap.period_cn
  elseif tok == "A" then return snap.ampm_cn
  elseif tok == "P" then return snap.period_en
  elseif tok == "p" then return snap.period_en:lower()
  elseif tok == "WW" then return snap.wday_long
  elseif tok == "W" then return snap.wday_short
  elseif tok == "E" then return snap.wday_en
  elseif tok == "LMD" then return snap.lunar.month_day_name
  elseif tok == "LM" then return snap.lunar.month_name
  elseif tok == "LD" then return snap.lunar.day_name
  elseif tok == "LY" then return snap.lunar.gz_year .. snap.lunar.zodiac .. "年"
  elseif tok == "GZ" then return snap.lunar.gz_year
  elseif tok == "SX" then return snap.lunar.zodiac
  elseif tok == "SC" then return snap.pillars.shichen
  elseif tok == "JQ" then return snap.today_term and snap.today_term.name or ""
  elseif tok == "JQC" then return snap.term_window.current.name
  elseif tok == "HOL" then
    if snap.primary_festival then return snap.primary_festival.name end
    return snap.work_tag or ""
  elseif tok == "NEXT" then return short_countdown_token(focused)
  elseif tok == "WEEK" then return "W" .. string.format("%02d", snap.week_no)
  elseif tok == "DOY" then return tostring(snap.yday)
  end
  return tok
end

function M.render_template(tpl, snap, focused)
  if type(tpl) ~= "string" or tpl == "" then
    return string.format("%02d:%02d", snap.hour, snap.min)
  end
  local out = {}
  local i, len = 1, #tpl
  while i <= len do
    local ch = tpl:sub(i, i)
    if ch == "[" then
      local close = tpl:find("]", i + 1, true)
      if close then
        out[#out + 1] = tpl:sub(i + 1, close - 1)
        i = close + 1
      else
        out[#out + 1] = tpl:sub(i + 1)
        break
      end
    else
      local matched = nil
      for _, tok in ipairs(TOKENS) do
        local tlen = #tok
        if tpl:sub(i, i + tlen - 1) == tok then
          matched = tok
          break
        end
      end
      if matched then
        out[#out + 1] = eval_token(matched, snap, focused)
        i = i + #matched
      else
        out[#out + 1] = ch
        i = i + 1
      end
    end
  end
  return M.clean_line(table.concat(out), string.format("%02d:%02d", snap.hour, snap.min))
end

function M.format_primary_time(snap, focused, cfg)
  local fmt = cfg.time_format or "hm_24"
  if fmt == "hm_24" then
    return string.format("%02d:%02d", snap.hour, snap.min)
  elseif fmt == "hms_24" then
    return string.format("%02d:%02d:%02d", snap.hour, snap.min, snap.sec)
  elseif fmt == "hm_12" then
    return string.format("%s %d:%02d", snap.ampm_cn, hour12(snap.hour), snap.min)
  elseif fmt == "hms_12" then
    return string.format("%s %d:%02d:%02d", snap.ampm_cn, hour12(snap.hour), snap.min, snap.sec)
  elseif fmt == "period_24" then
    return string.format("%s %02d:%02d", snap.period_cn, snap.hour, snap.min)
  elseif fmt == "hm_12_en" then
    return string.format("%02d:%02d %s", hour12(snap.hour), snap.min, snap.period_en)
  elseif fmt == "hms_12_en" then
    return string.format("%02d:%02d:%02d %s", hour12(snap.hour), snap.min, snap.sec, snap.period_en)
  elseif fmt == "shichen_24" then
    return string.format("%s %02d:%02d", snap.pillars.shichen, snap.hour, snap.min)
  elseif fmt == "custom" then
    return M.render_template(cfg.custom_format, snap, focused)
  end
  return string.format("%02d:%02d", snap.hour, snap.min)
end

-- 启用冒号呼吸闪烁时，仅调暗冒号片段透明度，不替换为空格，确保等宽数字列绝不左右跳动。
function M.time_spans(text, blink_dim, dim_color)
  if not blink_dim or not text:find(":", 1, true) then
    return text
  end
  local spans = {}
  local pos = 1
  while pos <= #text do
    local at = text:find(":", pos, true)
    if not at then
      spans[#spans + 1] = text:sub(pos)
      break
    end
    if at > pos then
      spans[#spans + 1] = text:sub(pos, at - 1)
    end
    spans[#spans + 1] = { text = ":", color = dim_color or "#FFFFFF38" }
    pos = at + 1
  end
  return #spans > 0 and spans or text
end

-- 返回收起胶囊的附加文案与点击展开直达页 Key（用于 ui.pager 的 open_from）。
function M.format_compact_extra(snap, focused, cfg)
  local mode = cfg.compact_extra or "holiday_or_lunar"
  if mode == "none" then return nil, nil end

  local work_suffix = ""
  if cfg.show_work_badge ~= false and snap.work_tag then
    work_suffix = "·" .. snap.work_tag
  end

  if mode == "date_week" then
    return string.format("%02d/%02d %s%s", snap.month, snap.day, snap.wday_short, work_suffix), "calendar"
  elseif mode == "weekday" then
    return snap.wday_short .. work_suffix, "calendar"
  elseif mode == "lunar" then
    return snap.lunar.month_day_name, "calendar"
  elseif mode == "holiday_or_lunar" then
    if snap.primary_festival then
      return snap.primary_festival.name .. work_suffix, "countdown"
    elseif snap.today_term then
      return snap.today_term.name .. work_suffix, "calendar"
    end
    return snap.lunar.month_day_name .. work_suffix, "calendar"
  elseif mode == "countdown" then
    if not focused then return snap.lunar.month_day_name, "calendar" end
    if focused.days_left == 0 then
      return "今天 " .. focused.name, "countdown"
    elseif focused.days_left == 1 then
      return "明天 " .. focused.name, "countdown"
    end
    return string.format("%s %d天", focused.name, focused.days_left), "countdown"
  elseif mode == "date_lunar" then
    return string.format("%02d/%02d %s", snap.month, snap.day, snap.lunar.month_day_name), "calendar"
  elseif mode == "shichen" then
    return snap.pillars.shichen .. "·" .. snap.pillars.shichen_alias, "calendar"
  elseif mode == "custom" then
    return M.render_template(cfg.compact_custom or "MM/DD W", snap, focused), "calendar"
  end

  return snap.lunar.month_day_name, "calendar"
end

function M.format_countdown_badge(ev)
  if not ev then return "暂无节日" end
  if ev.days_left == 0 then return "今天 · " .. ev.name end
  if ev.days_left == 1 then return "明天 · " .. ev.name end
  return string.format("距%s %d天", ev.name, ev.days_left)
end

function M.format_countdown_spotlight(ev, precision)
  if not ev then return "—", "" end
  local secs = ev.seconds_left
  local full_days = math.floor(secs / 86400)
  local hrs = math.floor((secs % 86400) / 3600)
  local mins = math.floor((secs % 3600) / 60)
  local s = secs % 60

  if ev.days_left == 0 then
    if precision == "days" then return "今天", "节日当天" end
    return "今天", string.format("今日还剩 %02d:%02d:%02d", hrs, mins, s)
  end

  local big = ev.days_left .. " 天"
  if precision == "days" then
    return big, ev.days_left == 1 and "明天到来" or "按日历天计"
  elseif precision == "dh" then
    return big, string.format("剩余 %d 天 %02d 小时", full_days, hrs)
  end
  return big, string.format("剩余 %d 天 %02d:%02d:%02d", full_days, hrs, mins, s)
end

function M.format_copy_text(snap, focused, epoch_sec, cfg)
  local mode = cfg.copy_format or "full_cn"
  if mode == "iso" then
    return string.format("%04d-%02d-%02d %02d:%02d:%02d",
      snap.year, snap.month, snap.day, snap.hour, snap.min, snap.sec)
  elseif mode == "unix" then
    return tostring(math.floor(epoch_sec))
  elseif mode == "custom" then
    return M.render_template(cfg.copy_custom or "YYYY-MM-DD HH:mm:ss", snap, focused)
  end
  local extra = snap.primary_festival and (" · " .. snap.primary_festival.name) or ""
  return string.format(
    "%04d年%02d月%02d日 %s %02d:%02d:%02d · 农历%s%s年%s%s",
    snap.year, snap.month, snap.day, snap.wday_long,
    snap.hour, snap.min, snap.sec,
    snap.lunar.gz_year, snap.lunar.zodiac, snap.lunar.month_day_name, extra
  )
end

local function template_uses_seconds(tpl)
  if type(tpl) ~= "string" then return false end
  -- 剔除方括号转义的原样文本后再检查 ss
  local stripped = tpl:gsub("%b[]", "")
  return stripped:find("ss", 1, true) ~= nil
end

function M.needs_second_tick(cfg, is_expanded)
  if is_expanded then return true end
  if cfg.blink_colon then return true end
  if (cfg.leading_style or "analog") == "analog" and cfg.analog_seconds then return true end
  local fmt = cfg.time_format or "hm_24"
  if fmt == "hms_24" or fmt == "hms_12" or fmt == "hms_12_en" then return true end
  if fmt == "custom" and template_uses_seconds(cfg.custom_format) then return true end
  if cfg.compact_extra == "custom" and template_uses_seconds(cfg.compact_custom) then return true end
  return false
end

M.PLACEHOLDER_ROWS = {
  { "YYYY / YY", "四位 / 两位公历年", "2026 / 26" },
  { "MM / M · DD / D", "公历月、日（补零 / 不补零）", "12 / 12 · 19 / 19" },
  { "HH / H · hh / h", "24 小时 / 12 小时制时针", "15 / 15 · 03 / 3" },
  { "mm · ss", "分钟 · 秒钟（含 ss 时自动按秒刷新）", "39 · 36" },
  { "A / AA · P / p", "上下午 / 八段时段 · AM/PM", "下午 / 下午 · PM / pm" },
  { "W / WW / E", "周几 / 星期几 / 英文缩写", "周六 / 星期六 / Sat" },
  { "LMD / LM / LD", "农历月日 / 农历月 / 农历日", "冬月十一 / 冬月 / 十一" },
  { "LY / GZ / SX", "干支生肖年 / 干支 / 生肖", "丙午马年 / 丙午 / 马" },
  { "SC · JQ / JQC", "传统时辰 · 当日节气 / 当前节气", "申时 · 冬至 / 大雪" },
  { "HOL · NEXT", "当日节日或调休 · 最近节日倒计时", "元旦 · 冬至3天" },
  { "WEEK · DOY", "年中周序 · 年中第几天", "W51 · 353" },
  { "[原样文本]", "方括号内字符不作占位符替换", "[UTC+8] -> UTC+8" },
}

return M
