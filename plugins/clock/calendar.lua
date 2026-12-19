-- 公历、农历（1900–2100）、二十四节气、干支四柱、数九三伏、法定调休与节日倒计时引擎。
local bit = require "bit"

local M = {}

-- 1900-01-31（庚子年正月初一）起共 201 年农历闰月与大小月掩码：
-- bit 16: 闰月是否为大月（30 天）；bit 15..4: 1..12 月大小月（1=30 天，0=29 天）；bit 3..0: 闰月月份（0 为无闰）。
-- 1901–2100 数据与 Windows System.Globalization.ChineseLunisolarCalendar 逐年核对一致。
local LUNAR_INFO = {
  0x04bd8,
  0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0, 0x055d2, 0x04ae0,
  0x0a5b6, 0x0a4d0, 0x0d250, 0x1d255, 0x0b540, 0x0d6a0, 0x0ada2, 0x095b0, 0x14977, 0x04970,
  0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2, 0x04970, 0x06566,
  0x0d4a0, 0x0ea50, 0x16a95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7, 0x0c950, 0x0d4a0,
  0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950, 0x0b557, 0x06ca0,
  0x0b550, 0x15355, 0x04da0, 0x0a5b0, 0x14573, 0x052b0, 0x0a9a8, 0x0e950, 0x06aa0, 0x0aea6,
  0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57, 0x056a0, 0x096d0,
  0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b6a0, 0x195a6, 0x095b0,
  0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60, 0x09570, 0x04af5,
  0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x05ac0, 0x0ab60, 0x096d5, 0x092e0, 0x0c960,
  0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0, 0x0cab5, 0x0a950,
  0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0, 0x0a930, 0x07954,
  0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65, 0x0d530, 0x05aa0,
  0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520, 0x0dd45, 0x0b5a0,
  0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20, 0x0ada0, 0x14b63,
  0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4, 0x0aae0, 0x092e0,
  0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0, 0x055d4, 0x052d0,
  0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0, 0x052b0, 0x0b273,
  0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4, 0x0d260, 0x0e968,
  0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a4d0, 0x0d150, 0x0f252, 0x0d520,
}

local BASE_JDN_1900 = 2415051 -- 1900-01-31

local STEMS = { "甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸" }
local BRANCHES = { "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥" }
local ZODIACS = { "鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪" }
local SHICHEN_ALIAS = {
  "夜半", "鸡鸣", "平旦", "日出", "食时", "隅中",
  "日中", "日昳", "哺时", "日入", "黄昏", "人定",
}
local SHICHEN_SPAN = {
  "23:00–00:59", "01:00–02:59", "03:00–04:59", "05:00–06:59",
  "07:00–08:59", "09:00–10:59", "11:00–12:59", "13:00–14:59",
  "15:00–16:59", "17:00–18:59", "19:00–20:59", "21:00–22:59",
}

local LUNAR_MONTHS = {
  "正月", "二月", "三月", "四月", "五月", "六月",
  "七月", "八月", "九月", "十月", "冬月", "腊月",
}
local LUNAR_MONTHS_CELL = {
  "正月", "二月", "三月", "四月", "五月", "六月",
  "七月", "八月", "九月", "十月", "冬月", "腊月",
}
local LUNAR_DAYS = {
  "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十",
  "十一", "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十",
  "廿一", "廿二", "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
}
local NINE_NUMS = { "一", "二", "三", "四", "五", "六", "七", "八", "九" }

local WEEK_CN_SHORT = { "周一", "周二", "周三", "周四", "周五", "周六", "周日" }
local WEEK_CN_LONG = { "星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日" }
local WEEK_EN_SHORT = { "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun" }

-- 每年按公历顺序排列的 24 节气（太阳视黄经 285° 小寒起，每 15° 一气）。
local SOLAR_TERM_NAMES = {
  "小寒", "大寒", "立春", "雨水", "惊蛰", "春分",
  "清明", "谷雨", "立夏", "小满", "芒种", "夏至",
  "小暑", "大暑", "立秋", "处暑", "白露", "秋分",
  "寒露", "霜降", "立冬", "小雪", "大雪", "冬至",
}

local KEY_SOLAR_TERMS = {
  ["立春"] = true, ["春分"] = true, ["立夏"] = true, ["夏至"] = true,
  ["立秋"] = true, ["秋分"] = true, ["立冬"] = true, ["冬至"] = true,
}

-- 国务院办公厅官方放假（"休"）与调休上班（"班"）日期表（2025–2027）。
local STATUTORY_TAGS = {}
local function register_year_tags(year, off_ranges, work_days)
  for _, r in ipairs(off_ranges) do
    for d = r[2], r[3] do
      STATUTORY_TAGS[string.format("%04d-%02d-%02d", year, r[1], d)] = "休"
    end
  end
  for _, w in ipairs(work_days) do
    STATUTORY_TAGS[string.format("%04d-%02d-%02d", year, w[1], w[2])] = "班"
  end
end

-- 2025 年国务院部分节假日安排
register_year_tags(2025, {
  { 1, 1, 1 }, { 1, 28, 31 }, { 2, 1, 4 }, { 4, 4, 6 },
  { 5, 1, 5 }, { 5, 31, 31 }, { 6, 1, 2 }, { 10, 1, 8 },
}, {
  { 1, 26 }, { 2, 8 }, { 4, 27 }, { 9, 28 }, { 10, 11 },
})

-- 2026 年国务院部分节假日安排（国办发明电〔2025〕7号）
register_year_tags(2026, {
  { 1, 1, 3 }, { 2, 15, 23 }, { 4, 4, 6 }, { 5, 1, 5 },
  { 6, 19, 21 }, { 9, 25, 27 }, { 10, 1, 7 },
}, {
  { 1, 4 }, { 2, 14 }, { 4, 26 }, { 9, 20 }, { 10, 10 },
})

-- 2027 年国务院部分节假日安排（国办发明电〔2026〕10号）
register_year_tags(2027, {
  { 1, 1, 3 }, { 2, 5, 13 }, { 4, 3, 5 }, { 5, 1, 5 },
  { 6, 9, 9 }, { 9, 15, 15 }, { 10, 1, 7 },
}, {
  { 1, 31 }, { 2, 14 }, { 5, 8 }, { 9, 26 }, { 10, 9 },
})

local STATUTORY_LENGTHS = {
  ["2026:new_year"] = "休3天", ["2026:spring"] = "休9天", ["2026:new_year_eve"] = "休9天",
  ["2026:qingming"] = "休3天", ["2026:labor"] = "休5天", ["2026:dragon_boat"] = "休3天",
  ["2026:mid_autumn"] = "休3天", ["2026:national"] = "休7天",
  ["2027:new_year"] = "休3天", ["2027:spring"] = "休9天", ["2027:new_year_eve"] = "休9天",
  ["2027:qingming"] = "休3天", ["2027:labor"] = "休5天", ["2027:dragon_boat"] = "休1天",
  ["2027:mid_autumn"] = "休1天", ["2027:national"] = "休7天",
}

local BUILTIN_YEARS = { [2025] = true, [2026] = true, [2027] = true }
local SYNCED_YEARS = {}

-- 用联网或本地缓存校验通过的整年国务院放假调休表热更新指定年份。
function M.apply_remote_year(year, tags_map, lengths_map)
  if type(year) ~= "number" or year < 1900 or year > 2100 or type(tags_map) ~= "table" then
    return false
  end
  local prefix = string.format("%04d-", year)
  for k in pairs(STATUTORY_TAGS) do
    if k:sub(1, 5) == prefix then STATUTORY_TAGS[k] = nil end
  end
  for k, v in pairs(tags_map) do
    if type(k) == "string" and k:sub(1, 5) == prefix and (v == "休" or v == "班") then
      STATUTORY_TAGS[k] = v
    end
  end
  local lprefix = tostring(year) .. ":"
  for k in pairs(STATUTORY_LENGTHS) do
    if k:sub(1, #lprefix) == lprefix then STATUTORY_LENGTHS[k] = nil end
  end
  if type(lengths_map) == "table" then
    for fid, span in pairs(lengths_map) do
      if type(fid) == "string" and type(span) == "string" then
        STATUTORY_LENGTHS[lprefix .. fid] = span
      end
    end
  end
  SYNCED_YEARS[year] = true
  return true
end

function M.holiday_coverage()
  local years, seen = {}, {}
  for y in pairs(BUILTIN_YEARS) do seen[y] = "builtin"; years[#years + 1] = y end
  for y in pairs(SYNCED_YEARS) do
    if not seen[y] then years[#years + 1] = y end
    seen[y] = "synced"
  end
  table.sort(years)
  return years, seen
end

function M.is_leap_gregorian(y)
  return (y % 4 == 0 and y % 100 ~= 0) or (y % 400 == 0)
end

local MONTH_DAYS = { 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31 }
function M.days_in_solar_month(y, m)
  if m == 2 and M.is_leap_gregorian(y) then return 29 end
  return MONTH_DAYS[m] or 30
end

function M.to_jdn(y, m, d)
  local a = math.floor((14 - m) / 12)
  local yy = y + 4800 - a
  local mm = m + 12 * a - 3
  return d + math.floor((153 * mm + 2) / 5) + 365 * yy
    + math.floor(yy / 4) - math.floor(yy / 100) + math.floor(yy / 400) - 32045
end

function M.from_jdn(jdn)
  local a = jdn + 32044
  local b = math.floor((4 * a + 3) / 146097)
  local c = a - math.floor(146097 * b / 4)
  local d = math.floor((4 * c + 3) / 1461)
  local e = c - math.floor(1461 * d / 4)
  local m = math.floor((5 * e + 2) / 153)
  local day = e - math.floor((153 * m + 2) / 5) + 1
  local month = m + 3 - 12 * math.floor(m / 10)
  local year = 100 * b + d - 4800 + math.floor(m / 10)
  return year, month, day
end

-- 返回 1..7（周一..周日）
function M.weekday(jdn)
  return jdn % 7 + 1
end

function M.gz_name(idx0)
  local i = idx0 % 60
  if i < 0 then i = i + 60 end
  return STEMS[i % 10 + 1] .. BRANCHES[i % 12 + 1]
end

local function lunar_code(ly)
  return LUNAR_INFO[ly - 1900 + 1]
end

function M.lunar_leap_month(ly)
  local code = lunar_code(ly)
  return code and bit.band(code, 0xf) or 0
end

function M.lunar_leap_days(ly)
  local leap = M.lunar_leap_month(ly)
  if leap == 0 then return 0 end
  return bit.band(lunar_code(ly), 0x10000) ~= 0 and 30 or 29
end

function M.lunar_month_days(ly, lm)
  local code = lunar_code(ly)
  if not code or lm < 1 or lm > 12 then return 29 end
  return bit.band(code, bit.lshift(1, 16 - lm)) ~= 0 and 30 or 29
end

function M.lunar_year_days(ly)
  local code = lunar_code(ly)
  if not code then return 354 end
  local sum = M.lunar_leap_days(ly)
  for m = 1, 12 do
    sum = sum + (bit.band(code, bit.lshift(1, 16 - m)) ~= 0 and 30 or 29)
  end
  return sum
end

-- 缓存每年正月初一对应的 JDN，O(1) 完成任意公农历互转。
local lunar_ny_jdn = {}
do
  local cur = BASE_JDN_1900
  for ly = 1900, 2100 do
    lunar_ny_jdn[ly] = cur
    cur = cur + M.lunar_year_days(ly)
  end
  lunar_ny_jdn[2101] = cur
end

function M.solar_to_lunar(y, m, d)
  local jdn = M.to_jdn(y, m, d)
  if jdn < lunar_ny_jdn[1900] or jdn >= lunar_ny_jdn[2101] then
    local idx = (y - 4) % 60
    return {
      year = y, month = m, day = 1, is_leap = false, month_days = 30,
      month_name = LUNAR_MONTHS[m] or "", day_name = "初一",
      month_day_name = (LUNAR_MONTHS[m] or "") .. "初一",
      gz_year = M.gz_name(idx), zodiac = ZODIACS[idx % 12 + 1],
    }
  end
  local ly = y
  if jdn < lunar_ny_jdn[ly] then ly = ly - 1 end
  while ly < 2100 and jdn >= lunar_ny_jdn[ly + 1] do ly = ly + 1 end

  local offset = jdn - lunar_ny_jdn[ly]
  local leap = M.lunar_leap_month(ly)
  local lm, is_leap, mdays = 1, false, 30

  for cur_m = 1, 12 do
    local reg = M.lunar_month_days(ly, cur_m)
    if offset < reg then
      lm, is_leap, mdays = cur_m, false, reg
      break
    end
    offset = offset - reg
    if leap == cur_m then
      local lp = M.lunar_leap_days(ly)
      if offset < lp then
        lm, is_leap, mdays = cur_m, true, lp
        break
      end
      offset = offset - lp
    end
  end

  local ld = offset + 1
  local m_name = (is_leap and "闰" or "") .. LUNAR_MONTHS[lm]
  local d_name = LUNAR_DAYS[ld] or tostring(ld)
  local y_idx = (ly - 4) % 60
  if y_idx < 0 then y_idx = y_idx + 60 end

  return {
    year = ly,
    month = lm,
    day = ld,
    is_leap = is_leap,
    month_days = mdays,
    month_name = m_name,
    day_name = d_name,
    month_day_name = m_name .. d_name,
    cell_name = ld == 1 and ((is_leap and "闰" or "") .. LUNAR_MONTHS_CELL[lm]) or d_name,
    gz_year = M.gz_name(y_idx),
    zodiac = ZODIACS[y_idx % 12 + 1],
  }
end

-- 将农历年月日转为 JDN；若该月无 30 日（如除夕或大月生日遇小月），clamp_day=true 时自动取月末最后一天。
function M.lunar_to_jdn(ly, lm, ld, want_leap, clamp_day)
  local start = lunar_ny_jdn[ly]
  if not start or lm < 1 or lm > 12 or ld < 1 then return nil end
  local leap = M.lunar_leap_month(ly)
  local offset = 0
  for cur_m = 1, lm - 1 do
    offset = offset + M.lunar_month_days(ly, cur_m)
    if leap == cur_m then offset = offset + M.lunar_leap_days(ly) end
  end
  local mdays
  if want_leap and leap == lm then
    offset = offset + M.lunar_month_days(ly, lm)
    mdays = M.lunar_leap_days(ly)
  else
    mdays = M.lunar_month_days(ly, lm)
  end
  if ld > mdays then
    if not clamp_day then return nil end
    ld = mdays
  end
  return start + offset + (ld - 1)
end

-- Jean Meeus Ch. 25 太阳视黄经（度，0..360），含章动、光行差与月球质心微扰。
local DEG2RAD = math.pi / 180.0
local function solar_longitude(jd_utc)
  local jde = jd_utc + 69.0 / 86400.0
  local t = (jde - 2451545.0) / 36525.0
  local l0 = 280.46646 + 36000.76983 * t + 0.0003032 * t * t
  local m = 357.52911 + 35999.05029 * t - 0.0001537 * t * t
  local mr = m * DEG2RAD
  local c = (1.914602 - 0.004817 * t - 0.000014 * t * t) * math.sin(mr)
    + (0.019993 - 0.000101 * t) * math.sin(2 * mr)
    + 0.000289 * math.sin(3 * mr)
  local omega = (125.04 - 1934.136 * t) * DEG2RAD
  local d_moon = (297.85 + 445267.11 * t) * DEG2RAD
  local lam = l0 + c - 0.00569 - 0.00478 * math.sin(omega) + 0.00178 * math.sin(d_moon)
  lam = lam % 360.0
  if lam < 0 then lam = lam + 360.0 end
  return lam
end

local terms_cache = {}
function M.solar_terms_of_year(year)
  local cached = terms_cache[year]
  if cached then return cached end
  local base_jd = M.to_jdn(year, 1, 1) - 0.5
  local list, by_jdn, by_name = {}, {}, {}

  for i = 1, 24 do
    local deg = (285 + (i - 1) * 15) % 360
    local jd = base_jd + 4.5 + (i - 1) * 15.2184
    for _ = 1, 5 do
      local diff = (solar_longitude(jd) - deg + 540.0) % 360.0 - 180.0
      jd = jd - diff / 0.98564736
    end
    -- 换算为东八区北京时间（UTC+8）
    local bjt_shifted = jd + 8.0 / 24.0 + 0.5
    local jdn = math.floor(bjt_shifted)
    local frac = (bjt_shifted - jdn) * 1440.0
    local total_min = math.floor(frac + 0.5)
    if total_min >= 1440 then
      jdn = jdn + 1
      total_min = total_min - 1440
    end
    local ty, tm, td = M.from_jdn(jdn)
    local item = {
      index = i,
      name = SOLAR_TERM_NAMES[i],
      year = ty,
      month = tm,
      day = td,
      hour = math.floor(total_min / 60),
      min = total_min % 60,
      jdn = jdn,
      time_text = string.format("%02d:%02d", math.floor(total_min / 60), total_min % 60),
    }
    list[i] = item
    by_jdn[jdn] = item
    by_name[item.name] = item
  end

  cached = { list = list, by_jdn = by_jdn, by_name = by_name }
  terms_cache[year] = cached
  return cached
end

function M.constellation(m, d)
  local cuts = {
    { 1, 20, "水瓶座" }, { 2, 19, "双鱼座" }, { 3, 21, "白羊座" },
    { 4, 20, "金牛座" }, { 5, 21, "双子座" }, { 6, 22, "巨蟹座" },
    { 7, 23, "狮子座" }, { 8, 23, "处女座" }, { 9, 23, "天秤座" },
    { 10, 24, "天蝎座" }, { 11, 23, "射手座" }, { 12, 22, "摩羯座" },
  }
  local row = cuts[m]
  if not row then return "摩羯座" end
  if d >= row[2] then return row[3] end
  return m == 1 and "摩羯座" or cuts[m - 1][3]
end

function M.day_period(hour)
  if hour < 5 then return "凌晨", "AM"
  elseif hour < 8 then return "早上", "AM"
  elseif hour < 11 then return "上午", "AM"
  elseif hour < 13 then return "中午", hour < 12 and "AM" or "PM"
  elseif hour < 17 then return "下午", "PM"
  elseif hour < 19 then return "傍晚", "PM"
  elseif hour < 23 then return "晚上", "PM"
  else return "深夜", "PM" end
end

-- 计算数九（冬至起九九八十一天）与三伏（初伏/中伏/末伏）标签。
local function seasonal_marker(y, jdn)
  local t_cur = M.solar_terms_of_year(y)
  local dz_cur = t_cur.by_name["冬至"].jdn
  if jdn >= dz_cur and jdn < dz_cur + 81 then
    local diff = jdn - dz_cur
    return NINE_NUMS[math.floor(diff / 9) + 1] .. "九第" .. (diff % 9 + 1) .. "天"
  end
  local dz_prev = M.solar_terms_of_year(y - 1).by_name["冬至"].jdn
  if jdn >= dz_prev and jdn < dz_prev + 81 then
    local diff = jdn - dz_prev
    return NINE_NUMS[math.floor(diff / 9) + 1] .. "九第" .. (diff % 9 + 1) .. "天"
  end

  -- 三伏：夏至后第 3 个庚日入初伏，第 4 个庚日入中伏，立秋当日或之后第 1 个庚日入末伏
  local xz = t_cur.by_name["夏至"].jdn
  local lq = t_cur.by_name["立秋"].jdn
  local first_geng_xz = xz + (6 - ((xz + 49) % 10)) % 10
  local chufu = first_geng_xz + 20
  local zhongfu = first_geng_xz + 30
  local mofu = lq + (6 - ((lq + 49) % 10)) % 10
  if jdn >= chufu and jdn < zhongfu then
    return "初伏第" .. (jdn - chufu + 1) .. "天"
  elseif jdn >= zhongfu and jdn < mofu then
    return "中伏第" .. (jdn - zhongfu + 1) .. "天"
  elseif jdn >= mofu and jdn < mofu + 10 then
    return "末伏第" .. (jdn - mofu + 1) .. "天"
  end
  return nil
end

-- 四柱八字：按交节切分年柱与月柱，按 JDN 算日柱，五鼠遁算时柱。
local function four_pillars(y, jdn, hour, min)
  local now_min = hour * 60 + min
  local function passed(term)
    return jdn > term.jdn or (jdn == term.jdn and now_min >= term.hour * 60 + term.min)
  end

  local t_cur = M.solar_terms_of_year(y)
  local lichun = t_cur.list[3]
  local bazi_year = passed(lichun) and y or (y - 1)
  local y_idx = (bazi_year - 4) % 60
  if y_idx < 0 then y_idx = y_idx + 60 end

  -- 收集前一年大雪(23)、本年 12 个节（奇数下标 1,3,5..23），定位当前所属节令月（1=寅..12=丑）
  local t_prev = M.solar_terms_of_year(y - 1)
  local jie_nodes = {
    { term = t_prev.list[23], ord = 11 }, -- 上年大雪 -> 子月
    { term = t_cur.list[1],   ord = 12 }, -- 小寒 -> 丑月
    { term = t_cur.list[3],   ord = 1 },  -- 立春 -> 寅月
    { term = t_cur.list[5],   ord = 2 },  -- 惊蛰 -> 卯月
    { term = t_cur.list[7],   ord = 3 },  -- 清明 -> 辰月
    { term = t_cur.list[9],   ord = 4 },  -- 立夏 -> 巳月
    { term = t_cur.list[11],  ord = 5 },  -- 芒种 -> 午月
    { term = t_cur.list[13],  ord = 6 },  -- 小暑 -> 未月
    { term = t_cur.list[15],  ord = 7 },  -- 立秋 -> 申月
    { term = t_cur.list[17],  ord = 8 },  -- 白露 -> 酉月
    { term = t_cur.list[19],  ord = 9 },  -- 寒露 -> 戌月
    { term = t_cur.list[21],  ord = 10 }, -- 立冬 -> 亥月
    { term = t_cur.list[23],  ord = 11 }, -- 大雪 -> 子月
  }
  local m_ord = 11
  for i = #jie_nodes, 1, -1 do
    if passed(jie_nodes[i].term) then
      m_ord = jie_nodes[i].ord
      break
    end
  end

  local ys0 = y_idx % 10
  local ms0 = (((ys0 % 5) * 2 + 2) + (m_ord - 1)) % 10
  local mb0 = (m_ord + 1) % 12
  local m_gz = STEMS[ms0 + 1] .. BRANCHES[mb0 + 1]

  local d_idx = (jdn + 49) % 60
  local d_gz = M.gz_name(d_idx)

  local hb0 = math.floor(((hour + 1) % 24) / 2)
  local ds_for_hour = hour == 23 and ((d_idx + 1) % 10) or (d_idx % 10)
  local hs0 = ((ds_for_hour % 5) * 2 + hb0) % 10
  local h_gz = STEMS[hs0 + 1] .. BRANCHES[hb0 + 1]

  return {
    year = M.gz_name(y_idx),
    month = m_gz,
    day = d_gz,
    hour = h_gz,
    shichen_index = hb0 + 1,
    shichen = BRANCHES[hb0 + 1] .. "时",
    shichen_alias = SHICHEN_ALIAS[hb0 + 1],
    shichen_span = SHICHEN_SPAN[hb0 + 1],
  }
end

-- 某月第 n 个星期 w（w: 1=周一..7=周日）的公历日
local function nth_weekday_of_month(y, m, w, n)
  local first_jdn = M.to_jdn(y, m, 1)
  local first_w = M.weekday(first_jdn)
  local delta = (w - first_w) % 7
  return 1 + delta + (n - 1) * 7
end

-- 内置节假日目录（用于当日识别、月历标注与倒计时）。
local BUILTIN_FESTIVALS = {
  -- 法定与重大传统节日
  { id = "new_year",     name = "元旦",   short = "元旦", category = "statutory", kind = "solar", month = 1, day = 1 },
  { id = "new_year_eve", name = "除夕",   short = "除夕", category = "statutory", kind = "lunar_eve" },
  { id = "spring",       name = "春节",   short = "春节", category = "statutory", kind = "lunar", month = 1, day = 1 },
  { id = "qingming",     name = "清明节", short = "清明", category = "statutory", kind = "term",  term = "清明" },
  { id = "labor",        name = "劳动节", short = "五一", category = "statutory", kind = "solar", month = 5, day = 1 },
  { id = "dragon_boat",  name = "端午节", short = "端午", category = "statutory", kind = "lunar", month = 5, day = 5 },
  { id = "mid_autumn",   name = "中秋节", short = "中秋", category = "statutory", kind = "lunar", month = 8, day = 15 },
  { id = "national",     name = "国庆节", short = "国庆", category = "statutory", kind = "solar", month = 10, day = 1 },

  -- 民俗传统节日
  { id = "lantern",      name = "元宵节", short = "元宵", category = "traditional", kind = "lunar", month = 1, day = 15 },
  { id = "longtaitou",   name = "龙抬头", short = "龙头", category = "traditional", kind = "lunar", month = 2, day = 2 },
  { id = "qixi",         name = "七夕节", short = "七夕", category = "traditional", kind = "lunar", month = 7, day = 7 },
  { id = "zhongyuan",    name = "中元节", short = "中元", category = "traditional", kind = "lunar", month = 7, day = 15 },
  { id = "chongyang",    name = "重阳节", short = "重阳", category = "traditional", kind = "lunar", month = 9, day = 9 },
  { id = "laba",         name = "腊八节", short = "腊八", category = "traditional", kind = "lunar", month = 12, day = 8 },
  { id = "xiaonian",     name = "小年",   short = "小年", category = "traditional", kind = "lunar", month = 12, day = 23 },

  -- 公众与国际节日
  { id = "valentine",    name = "情人节",   short = "情人", category = "public", kind = "solar", month = 2, day = 14 },
  { id = "women",        name = "妇女节",   short = "妇女", category = "public", kind = "solar", month = 3, day = 8 },
  { id = "arbor",        name = "植树节",   short = "植树", category = "public", kind = "solar", month = 3, day = 12 },
  { id = "youth",        name = "青年节",   short = "五四", category = "public", kind = "solar", month = 5, day = 4 },
  { id = "mothers",      name = "母亲节",   short = "母亲", category = "public", kind = "nth_wday", month = 5, wday = 7, nth = 2 },
  { id = "children",     name = "儿童节",   short = "六一", category = "public", kind = "solar", month = 6, day = 1 },
  { id = "fathers",      name = "父亲节",   short = "父亲", category = "public", kind = "nth_wday", month = 6, wday = 7, nth = 3 },
  { id = "teachers",     name = "教师节",   short = "教师", category = "public", kind = "solar", month = 9, day = 10 },
  { id = "programmer",   name = "程序员节", short = "1024", category = "public", kind = "solar", month = 10, day = 24 },
  { id = "christmas_eve",name = "平安夜",   short = "平安", category = "public", kind = "solar", month = 12, day = 24 },
  { id = "christmas",    name = "圣诞节",   short = "圣诞", category = "public", kind = "solar", month = 12, day = 25 },
}

function M.builtin_festival_options()
  local opts = { { value = "auto", label = "自动（最近下一节日）" } }
  for _, item in ipairs(BUILTIN_FESTIVALS) do
    opts[#opts + 1] = { value = item.id, label = item.name }
  end
  for _, name in ipairs({ "立春", "春分", "立夏", "夏至", "立秋", "秋分", "立冬", "冬至" }) do
    opts[#opts + 1] = { value = "term:" .. name, label = "节气 · " .. name }
  end
  return opts
end

function M.work_tag(y, m, d)
  return STATUTORY_TAGS[string.format("%04d-%02d-%02d", y, m, d)]
end

-- 查询某一日命中的全部节日与节气列表
function M.festivals_on_date(y, m, d, lunar, jdn)
  jdn = jdn or M.to_jdn(y, m, d)
  lunar = lunar or M.solar_to_lunar(y, m, d)
  local terms = M.solar_terms_of_year(y)
  local term = terms.by_jdn[jdn]
  local hits = {}

  for _, f in ipairs(BUILTIN_FESTIVALS) do
    local matched = false
    if f.kind == "solar" then
      matched = (m == f.month and d == f.day)
    elseif f.kind == "lunar" then
      matched = (not lunar.is_leap and lunar.month == f.month and lunar.day == f.day)
    elseif f.kind == "lunar_eve" then
      matched = (not lunar.is_leap and lunar.month == 12 and lunar.day == lunar.month_days)
    elseif f.kind == "term" then
      matched = (term ~= nil and term.name == f.term)
    elseif f.kind == "nth_wday" then
      matched = (m == f.month and d == nth_weekday_of_month(y, f.month, f.wday, f.nth))
    end
    if matched then
      hits[#hits + 1] = { id = f.id, name = f.name, short = f.short, category = f.category }
    end
  end

  if term and term.name ~= "清明" then
    hits[#hits + 1] = {
      id = "term:" .. term.name,
      name = term.name,
      short = term.name,
      category = "solar_term",
      time_text = term.time_text,
    }
  end

  return hits, term
end

-- 计算当前所处节气区间与下一节气
local function solar_term_window(y, jdn)
  local pool = {}
  for _, yr in ipairs({ y - 1, y, y + 1 }) do
    if yr >= 1900 and yr <= 2100 then
      for _, t in ipairs(M.solar_terms_of_year(yr).list) do
        pool[#pool + 1] = t
      end
    end
  end
  local prev_t, next_t = pool[1], pool[#pool]
  for i = 1, #pool do
    if pool[i].jdn <= jdn then
      prev_t = pool[i]
    else
      next_t = pool[i]
      break
    end
  end
  local span = math.max(1, next_t.jdn - prev_t.jdn)
  local elapsed = math.max(0, jdn - prev_t.jdn)
  return {
    current = prev_t,
    next = next_t,
    days_since = elapsed,
    days_until = math.max(0, next_t.jdn - jdn),
    progress = math.min(1, elapsed / span),
  }
end

-- 汇总指定时刻的完整日历快照
function M.snapshot(dt)
  local y, m, d = dt.year, dt.month, dt.day
  local hour, min, sec = dt.hour or 0, dt.min or 0, dt.sec or 0
  local jdn = M.to_jdn(y, m, d)
  local wday = M.weekday(jdn)
  local jan1 = M.to_jdn(y, 1, 1)
  local yday = jdn - jan1 + 1
  local ydays = M.is_leap_gregorian(y) and 366 or 365
  local jan1_w = M.weekday(jan1)
  local week_no = math.floor((yday + jan1_w - 2) / 7) + 1

  local lunar = M.solar_to_lunar(y, m, d)
  local pillars = four_pillars(y, jdn, hour, min)
  local hits, today_term = M.festivals_on_date(y, m, d, lunar, jdn)
  local term_win = solar_term_window(y, jdn)
  local period_cn, period_en = M.day_period(hour)
  local work = M.work_tag(y, m, d)
  local season_note = seasonal_marker(y, jdn)

  local day_sec = hour * 3600 + min * 60 + sec
  local day_progress = day_sec / 86400.0
  local year_progress = ((yday - 1) + day_progress) / ydays

  return {
    year = y, month = m, day = d,
    hour = hour, min = min, sec = sec,
    jdn = jdn,
    wday = wday,
    wday_short = WEEK_CN_SHORT[wday],
    wday_long = WEEK_CN_LONG[wday],
    wday_en = WEEK_EN_SHORT[wday],
    is_weekend = wday >= 6,
    yday = yday,
    year_days = ydays,
    week_no = week_no,
    period_cn = period_cn,
    period_en = period_en,
    ampm_cn = hour < 12 and "上午" or "下午",
    is_daytime = hour >= 6 and hour < 19,
    work_tag = work,
    lunar = lunar,
    pillars = pillars,
    festivals = hits,
    primary_festival = hits[1],
    today_term = today_term,
    term_window = term_win,
    season_note = season_note,
    constellation = M.constellation(m, d),
    day_seconds = day_sec,
    day_progress = day_progress,
    year_progress = year_progress,
  }
end

-- 解析某一节日定义在给定今起 JDN 之后的最近一次目标 JDN
local function next_builtin_jdn(f, today_jdn, today_y, today_lunar_y)
  if f.kind == "solar" then
    for yr = today_y, today_y + 4 do
      if f.month ~= 2 or f.day ~= 29 or M.is_leap_gregorian(yr) then
        local j = M.to_jdn(yr, f.month, f.day)
        if j >= today_jdn then return j end
      end
    end
  elseif f.kind == "nth_wday" then
    for yr = today_y, today_y + 2 do
      local d = nth_weekday_of_month(yr, f.month, f.wday, f.nth)
      local j = M.to_jdn(yr, f.month, d)
      if j >= today_jdn then return j end
    end
  elseif f.kind == "lunar" then
    for ly = today_lunar_y, math.min(2100, today_lunar_y + 2) do
      local j = M.lunar_to_jdn(ly, f.month, f.day, false, true)
      if j and j >= today_jdn then return j end
    end
  elseif f.kind == "lunar_eve" then
    for ly = today_lunar_y - 1, math.min(2100, today_lunar_y + 2) do
      if ly >= 1900 then
        local j = lunar_ny_jdn[ly + 1] and (lunar_ny_jdn[ly + 1] - 1) or nil
        if j and j >= today_jdn then return j end
      end
    end
  elseif f.kind == "term" then
    for yr = today_y, math.min(2100, today_y + 2) do
      local t = M.solar_terms_of_year(yr).by_name[f.term]
      if t and t.jdn >= today_jdn then return t.jdn end
    end
  end
  return nil
end

local function parse_ymd(str)
  if type(str) ~= "string" then return nil end
  local y, m, d = str:match("^(%d%d%d%d)%-(%d%d?)%-(%d%d?)$")
  y, m, d = tonumber(y), tonumber(m), tonumber(d)
  if not y or not m or not d or y < 1900 or y > 2100 or m < 1 or m > 12 then return nil end
  if d < 1 or d > M.days_in_solar_month(y, m) then return nil end
  return y, m, d
end
M.parse_ymd = parse_ymd

local function next_custom_jdn(ev, snap)
  if type(ev) ~= "table" or ev.enabled == false then return nil end
  local name = type(ev.name) == "string" and ev.name:match("^%s*(.-)%s*$") or ""
  if name == "" then return nil end
  local kind = ev.calendar or "solar"
  local m = tonumber(ev.month) or 1
  local d = tonumber(ev.day) or 1

  if kind == "once" then
    local oy, om, od = parse_ymd(ev.once_date)
    if not oy then return nil end
    local j = M.to_jdn(oy, om, od)
    if j >= snap.jdn then return j, name end
    return nil
  elseif kind == "monthly" then
    if d < 1 or d > 31 then return nil end
    local y, cm = snap.year, snap.month
    for _ = 1, 3 do
      local actual_d = math.min(d, M.days_in_solar_month(y, cm))
      local j = M.to_jdn(y, cm, actual_d)
      if j >= snap.jdn then return j, name end
      cm = cm + 1
      if cm > 12 then cm = 1; y = y + 1 end
    end
  elseif kind == "lunar" then
    if m < 1 or m > 12 or d < 1 or d > 30 then return nil end
    for ly = snap.lunar.year, math.min(2100, snap.lunar.year + 2) do
      local j = M.lunar_to_jdn(ly, m, d, false, true)
      if j and j >= snap.jdn then return j, name end
    end
  else
    if m < 1 or m > 12 or d < 1 or d > 31 then return nil end
    for yr = snap.year, snap.year + 4 do
      local max_d = M.days_in_solar_month(yr, m)
      if d <= max_d then
        local j = M.to_jdn(yr, m, d)
        if j >= snap.jdn then return j, name end
      end
    end
  end
  return nil
end

local CATEGORY_LABELS = {
  statutory = "法定节假日",
  traditional = "传统节日",
  solar_term = "二十四节气",
  public = "公众节日",
  custom = "自定义纪念日",
}

local CATEGORY_ORDER = { custom = 1, statutory = 2, traditional = 3, solar_term = 4, public = 5 }

local function build_event_entry(id, name, category, target_jdn, snap)
  local ty, tm, td = M.from_jdn(target_jdn)
  local tlunar = M.solar_to_lunar(ty, tm, td)
  local twday = WEEK_CN_SHORT[M.weekday(target_jdn)]
  local days_left = target_jdn - snap.jdn
  local secs_left = days_left > 0
    and ((days_left - 1) * 86400 + (86400 - snap.day_seconds))
    or (86400 - snap.day_seconds)
  local holiday_span = STATUTORY_LENGTHS[ty .. ":" .. id]

  return {
    id = id,
    name = name,
    category = category,
    category_label = CATEGORY_LABELS[category] or "节日",
    jdn = target_jdn,
    year = ty, month = tm, day = td,
    wday = twday,
    date_text = string.format("%04d-%02d-%02d", ty, tm, td),
    short_date = string.format("%02d/%02d", tm, td),
    lunar_text = tlunar.month_day_name,
    days_left = days_left,
    seconds_left = math.max(0, secs_left),
    holiday_span = holiday_span,
  }
end

-- 根据用户设置收集并排序即将到来的节日与自定义倒计时，同时解析当前重点关注（置顶）的目标。
function M.upcoming_events(snap, cfg, runtime_focus_id)
  cfg = cfg or {}
  local inc_trad = cfg.include_traditional ~= false
  local inc_pub = cfg.include_public == true
  local term_mode = cfg.include_solar_terms or "key" -- "all" | "key" | "none"
  local want_id = runtime_focus_id or cfg.focus_festival or "auto"

  local raw = {}

  -- 1. 用户自定义节日与纪念日
  local customs = type(cfg.custom_events) == "table" and cfg.custom_events or {}
  for i, ev in ipairs(customs) do
    local cid = "custom:" .. tostring(ev.id or i)
    local j, cname = next_custom_jdn(ev, snap)
    if j and cname then
      raw[#raw + 1] = build_event_entry(cid, cname, "custom", j, snap)
    end
  end

  -- 2. 内置法定、传统与公众节日
  for _, f in ipairs(BUILTIN_FESTIVALS) do
    local enabled = f.category == "statutory"
      or (f.category == "traditional" and inc_trad)
      or (f.category == "public" and inc_pub)
      or (want_id == f.id)
    if enabled then
      local j = next_builtin_jdn(f, snap.jdn, snap.year, snap.lunar.year)
      if j then
        raw[#raw + 1] = build_event_entry(f.id, f.name, f.category, j, snap)
      end
    end
  end

  -- 3. 二十四节气（避免与清明重复）
  if term_mode ~= "none" or want_id:sub(1, 5) == "term:" then
    for _, yr in ipairs({ snap.year, snap.year + 1 }) do
      if yr <= 2100 then
        for _, t in ipairs(M.solar_terms_of_year(yr).list) do
          if t.name ~= "清明" and t.jdn >= snap.jdn then
            local tid = "term:" .. t.name
            local keep = term_mode == "all"
              or (term_mode == "key" and KEY_SOLAR_TERMS[t.name])
              or (want_id == tid)
            if keep then
              raw[#raw + 1] = build_event_entry(tid, t.name, "solar_term", t.jdn, snap)
            end
          end
        end
      end
    end
  end

  -- 按同 ID 只保留最近一次，再按距离天数、类别优先级排序
  local seen_id, deduped = {}, {}
  table.sort(raw, function(a, b)
    if a.days_left ~= b.days_left then return a.days_left < b.days_left end
    local oa, ob = CATEGORY_ORDER[a.category] or 9, CATEGORY_ORDER[b.category] or 9
    if oa ~= ob then return oa < ob end
    return a.id < b.id
  end)

  local focused
  for _, item in ipairs(raw) do
    if not seen_id[item.id] then
      seen_id[item.id] = true
      deduped[#deduped + 1] = item
      if want_id ~= "auto" and item.id == want_id then
        focused = item
      end
    end
  end

  if not focused then
    focused = deduped[1]
  end

  return deduped, focused, want_id ~= "auto" and focused and focused.id == want_id
end

local function build_day_cell(j, today_jdn, sel_jdn, ref_y, ref_m)
  local cy, cm, cd = M.from_jdn(j)
  local w = M.weekday(j)
  local lunar = M.solar_to_lunar(cy, cm, cd)
  local hits, term = M.festivals_on_date(cy, cm, cd, lunar, j)

  local sub_short = lunar.cell_name
  local sub_full = lunar.cell_name
  local sub_kind = lunar.day == 1 and "lunar_month" or "lunar"
  local is_highlight = false

  if hits[1] and hits[1].category == "statutory" then
    sub_short = hits[1].short
    sub_full = #hits[1].name <= 9 and hits[1].name or hits[1].short
    sub_kind = "statutory"
    is_highlight = true
  elseif hits[1] and hits[1].category == "traditional" then
    sub_short = hits[1].short
    sub_full = #hits[1].name <= 9 and hits[1].name or hits[1].short
    sub_kind = "traditional"
    is_highlight = true
  elseif term then
    sub_short = term.name
    sub_full = term.name
    sub_kind = "term"
    is_highlight = true
  elseif hits[1] then
    sub_short = hits[1].short
    sub_full = #hits[1].name <= 9 and hits[1].name or hits[1].short
    sub_kind = "public"
  end

  local span_key = hits[1] and (cy .. ":" .. hits[1].id) or nil
  return {
    jdn = j,
    year = cy,
    month = cm,
    day = cd,
    in_month = (ref_y == nil) or (cy == ref_y and cm == ref_m),
    is_today = (j == today_jdn),
    is_selected = (j == sel_jdn),
    is_weekend = (w >= 6),
    wday_short = WEEK_CN_SHORT[w],
    work_tag = M.work_tag(cy, cm, cd),
    holiday_span = span_key and STATUTORY_LENGTHS[span_key] or nil,
    lunar = lunar,
    festivals = hits,
    term = term,
    sub_text = sub_short,
    full_sub = sub_full,
    sub_kind = sub_kind,
    is_highlight = is_highlight,
    delta_days = j - today_jdn,
  }
end

function M.inspect_day(jdn, today_jdn)
  return build_day_cell(jdn, today_jdn, jdn, nil, nil)
end

-- 生成三周全景双历矩阵（3 行 × 7 列 = 21 天：默认本周 + 未来两周，翻页步进 3 周）
function M.three_weeks_grid(today_jdn, page_offset, week_start_sunday, selected_jdn)
  local today_w = M.weekday(today_jdn)
  local lead = week_start_sunday and (today_w % 7) or (today_w - 1)
  local start_jdn = (today_jdn - lead) + (page_offset or 0) * 21
  local sel_jdn = selected_jdn or today_jdn

  local weeks, selected_cell = {}, nil
  for row = 1, 3 do
    local week = {}
    for col = 1, 7 do
      local j = start_jdn + (row - 1) * 7 + (col - 1)
      local cell = build_day_cell(j, today_jdn, sel_jdn, nil, nil)
      if cell.is_selected then selected_cell = cell end
      week[col] = cell
    end
    weeks[row] = week
  end

  local c_first = weeks[1][1]
  local c_last = weeks[3][7]
  local span_Months = (c_first.year ~= c_last.year) or (c_first.month ~= c_last.month)
  local range_label
  if c_first.year == c_last.year and c_first.month == c_last.month then
    range_label = string.format("%04d.%02d", c_first.year, c_first.month)
  elseif c_first.year == c_last.year then
    range_label = string.format("%04d.%02d–%02d", c_first.year, c_first.month, c_last.month)
  else
    range_label = string.format("%04d.%02d–%02d.%02d", c_first.year, c_first.month, c_last.year % 100, c_last.month)
  end

  return {
    range_label = range_label,
    span_months = span_Months,
    headers = week_start_sunday
      and { "日", "一", "二", "三", "四", "五", "六" }
      or { "一", "二", "三", "四", "五", "六", "日" },
    weeks = weeks,
    selected = selected_cell or build_day_cell(sel_jdn, today_jdn, sel_jdn, nil, nil),
  }
end

-- 生成单页整月矩阵（5 或 6 行 × 7 列，自动裁剪全属下月的冗余第 6 行）
function M.month_grid(y, m, today_jdn, week_start_sunday, selected_jdn)
  local first_jdn = M.to_jdn(y, m, 1)
  local first_w = M.weekday(first_jdn)
  local lead = week_start_sunday and (first_w % 7) or (first_w - 1)
  local start_jdn = first_jdn - lead
  local sel_jdn = selected_jdn or today_jdn

  local weeks, selected_cell = {}, nil
  for row = 1, 6 do
    local week = {}
    for col = 1, 7 do
      local j = start_jdn + (row - 1) * 7 + (col - 1)
      local cell = build_day_cell(j, today_jdn, sel_jdn, y, m)
      if cell.is_selected then selected_cell = cell end
      week[col] = cell
    end
    weeks[row] = week
  end

  if not selected_cell then
    selected_cell = weeks[1][lead + 1]
    if selected_cell then selected_cell.is_selected = true end
  end

  return {
    year = y,
    month = m,
    headers = week_start_sunday
      and { "日", "一", "二", "三", "四", "五", "六" }
      or { "一", "二", "三", "四", "五", "六", "日" },
    weeks = weeks,
    selected = selected_cell,
  }
end

return M
