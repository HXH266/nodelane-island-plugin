-- 国务院法定节假日与调休安排联网自动同步（多源 HTTPS 回退 + 本机 %LOCALAPPDATA% 原子缓存 + 离线内置兜底）。
local ffi = require "ffi"
local http = require "island.http"
local cal = require "calendar"

ffi.cdef [[
  uint32_t __stdcall GetEnvironmentVariableW(const uint16_t *lpName, uint16_t *lpBuffer, uint32_t nSize);
  int __stdcall SHCreateDirectoryExW(void *hwnd, const uint16_t *pszPath, void *psa);
  void *__stdcall CreateFileW(const uint16_t *lpFileName, uint32_t dwDesiredAccess, uint32_t dwShareMode,
                              void *lpSecurityAttributes, uint32_t dwCreationDisposition,
                              uint32_t dwFlagsAndAttributes, void *hTemplateFile);
  int __stdcall ReadFile(void *hFile, void *lpBuffer, uint32_t nNumberOfBytesToRead,
                         uint32_t *lpNumberOfBytesRead, void *lpOverlapped);
  int __stdcall WriteFile(void *hFile, const void *lpBuffer, uint32_t nNumberOfBytesToWrite,
                          uint32_t *lpNumberOfBytesWritten, void *lpOverlapped);
  int __stdcall CloseHandle(void *hObject);
  int __stdcall MoveFileExW(const uint16_t *lpExistingFileName, const uint16_t *lpNewFileName, uint32_t dwFlags);
]]

local kernel32 = ffi.load("kernel32")
local shell32 = ffi.load("shell32")
local INVALID_HANDLE = ffi.cast("void *", ffi.cast("intptr_t", -1))

local M = {}

local cache_data = {} -- year -> { fetched_at = epoch, tags = { ["YYYY-MM-DD"] = "休"|"班" }, names = { ["YYYY-MM-DD"] = name } }
local inflight = {}   -- year -> cancel_fn
local last_status = { state = "idle", detail = "使用内置与本机缓存节假日" }

local function wide_ascii(str)
  local buf = ffi.new("uint16_t[?]", #str + 1)
  for i = 1, #str do buf[i - 1] = str:byte(i) end
  buf[#str] = 0
  return buf
end

local env_name = wide_ascii("LOCALAPPDATA")
local dir_suffix = wide_ascii("\\Island\\state")
local file_suffix = wide_ascii("\\Island\\state\\clock-holidays.tsv")
local tmp_suffix = wide_ascii("\\Island\\state\\clock-holidays.tsv.tmp")

local function concat_wide(base, base_len, suffix, suffix_len)
  local out = ffi.new("uint16_t[?]", base_len + suffix_len + 1)
  ffi.copy(out, base, base_len * 2)
  ffi.copy(out + base_len, suffix, (suffix_len + 1) * 2)
  return out
end

local function cache_paths()
  local cap = kernel32.GetEnvironmentVariableW(env_name, nil, 0)
  if cap == 0 or cap > 4096 then return nil end
  local base = ffi.new("uint16_t[?]", cap)
  local len = kernel32.GetEnvironmentVariableW(env_name, base, cap)
  if len == 0 or len >= cap then return nil end
  return
    concat_wide(base, len, dir_suffix, 13),
    concat_wide(base, len, file_suffix, 32),
    concat_wide(base, len, tmp_suffix, 36)
end

local function read_file_utf16(wpath)
  local h = kernel32.CreateFileW(wpath, 0x80000000, 1, nil, 3, 0x80, nil) -- GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING
  if h == nil or h == INVALID_HANDLE then return nil end
  local chunks = {}
  local buf = ffi.new("uint8_t[4096]")
  local got = ffi.new("uint32_t[1]")
  local total = 0
  while total < 262144 do
    if kernel32.ReadFile(h, buf, 4096, got, nil) == 0 or got[0] == 0 then break end
    chunks[#chunks + 1] = ffi.string(buf, got[0])
    total = total + got[0]
  end
  kernel32.CloseHandle(h)
  return table.concat(chunks)
end

local function write_file_atomic(wdir, wfile, wtmp, content)
  shell32.SHCreateDirectoryExW(nil, wdir, nil)
  local h = kernel32.CreateFileW(wtmp, 0x40000000, 0, nil, 2, 0x80, nil) -- GENERIC_WRITE, CREATE_ALWAYS
  if h == nil or h == INVALID_HANDLE then return false end
  local written = ffi.new("uint32_t[1]")
  local ok = kernel32.WriteFile(h, content, #content, written, nil) ~= 0 and written[0] == #content
  kernel32.CloseHandle(h)
  if not ok then return false end
  return kernel32.MoveFileExW(wtmp, wfile, 0x9) ~= 0 -- MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH
end

local function codepoint_to_utf8(cp)
  if cp < 0x80 then
    return string.char(cp)
  elseif cp < 0x800 then
    return string.char(0xC0 + math.floor(cp / 64), 0x80 + (cp % 64))
  elseif cp < 0x10000 then
    return string.char(
      0xE0 + math.floor(cp / 4096),
      0x80 + (math.floor(cp / 64) % 64),
      0x80 + (cp % 64)
    )
  end
  return ""
end

local function unescape_json_str(s)
  if type(s) ~= "string" then return "" end
  return (s:gsub("\\u(%x%x%x%x)", function(hex)
    return codepoint_to_utf8(tonumber(hex, 16) or 32)
  end):gsub('\\"', '"'):gsub("\\\\", "\\"))
end

local function compute_lengths(tags, names)
  local counts = {}
  local function bump(id)
    counts[id] = (counts[id] or 0) + 1
  end
  for date, tag in pairs(tags) do
    if tag == "休" then
      local n = names[date] or ""
      if n:find("元旦", 1, true) then bump("new_year") end
      if n:find("春节", 1, true) then bump("spring"); bump("new_year_eve") end
      if n:find("清明", 1, true) then bump("qingming") end
      if n:find("劳动", 1, true) then bump("labor") end
      if n:find("端午", 1, true) then bump("dragon_boat") end
      if n:find("中秋", 1, true) then bump("mid_autumn") end
      if n:find("国庆", 1, true) then bump("national") end
    end
  end
  local out = {}
  for id, c in pairs(counts) do
    out[id] = "休" .. c .. "天"
  end
  return out
end

-- 解析 holiday-cn 与 timor.tech 两种公开节假日 JSON 格式
function M.parse_holiday_json(year, body)
  if type(body) ~= "string" or #body < 20 or #body > 262144 then return nil end
  local tags, names, count = {}, {}, 0

  -- 格式 1：holiday-cn ({ "year": 2026, "days": [ { "name": "...", "date": "2026-01-01", "isOffDay": true } ] })
  local days_arr = body:match('"days"%s*:%s*(%b[])')
  if days_arr then
    for obj in days_arr:gmatch("%b{}") do
      local d = obj:match('"date"%s*:%s*"(%d%d%d%d%-%d%d%-%d%d)"')
      local off = obj:match('"isOffDay"%s*:%s*(%a+)')
      local raw_name = obj:match('"name"%s*:%s*"([^"]*)"')
      local y = d and cal.parse_ymd(d)
      if y == year and (off == "true" or off == "false") then
        tags[d] = (off == "true") and "休" or "班"
        names[d] = unescape_json_str(raw_name or "")
        count = count + 1
      end
    end
    if count >= 5 then
      return tags, names, compute_lengths(tags, names)
    end
  end

  -- 格式 2：timor.tech ({ "code": 0, "holiday": { "01-01": { "holiday": true, "name": "...", "date": "2026-01-01" } } })
  if body:match('"code"%s*:%s*0') then
    local hol_obj = body:match('"holiday"%s*:%s*(%b{})')
    if hol_obj and #hol_obj > 2 then
      for obj in hol_obj:sub(2, -2):gmatch("%b{}") do
        local d = obj:match('"date"%s*:%s*"(%d%d%d%d%-%d%d%-%d%d)"')
        local hol = obj:match('"holiday"%s*:%s*(%a+)')
        local raw_name = obj:match('"name"%s*:%s*"([^"]*)"')
        local y = d and cal.parse_ymd(d)
        if y == year and (hol == "true" or hol == "false") then
          tags[d] = (hol == "true") and "休" or "班"
          names[d] = unescape_json_str(raw_name or "")
          count = count + 1
        end
      end
      if count >= 5 then
        return tags, names, compute_lengths(tags, names)
      end
    end
  end

  return nil
end

local function save_cache()
  local wdir, wfile, wtmp = cache_paths()
  if not wdir then return end
  local lines = {}
  local years = {}
  for y in pairs(cache_data) do years[#years + 1] = y end
  table.sort(years)
  for _, y in ipairs(years) do
    local entry = cache_data[y]
    lines[#lines + 1] = string.format("#YEAR\t%d\t%d", y, math.floor(entry.fetched_at or 0))
    local dates = {}
    for d in pairs(entry.tags) do dates[#dates + 1] = d end
    table.sort(dates)
    for _, d in ipairs(dates) do
      local clean_n = (entry.names[d] or ""):gsub("[\t\r\n]", " ")
      lines[#lines + 1] = string.format("%s\t%s\t%s", d, entry.tags[d], clean_n)
    end
  end
  write_file_atomic(wdir, wfile, wtmp, table.concat(lines, "\n") .. "\n")
end

function M.load_cache()
  local _, wfile = cache_paths()
  if not wfile then return end
  local raw = read_file_utf16(wfile)
  if not raw or raw == "" then return end

  local cur_y, cur_entry = nil, nil
  for line in raw:gmatch("[^\r\n]+") do
    if line:sub(1, 6) == "#YEAR\t" then
      local ys, ts = line:match("^#YEAR\t(%d+)\t(%d+)$")
      local y = tonumber(ys)
      if y and y >= 1900 and y <= 2100 then
        cur_y = y
        cur_entry = { fetched_at = tonumber(ts) or 0, tags = {}, names = {} }
        cache_data[y] = cur_entry
      else
        cur_y, cur_entry = nil, nil
      end
    elseif cur_entry then
      local d, tag, name = line:match("^(%d%d%d%d%-%d%d%-%d%d)\t([^\t]+)\t(.*)$")
      local y = d and cal.parse_ymd(d)
      if y == cur_y and (tag == "休" or tag == "班") then
        cur_entry.tags[d] = tag
        cur_entry.names[d] = name
      end
    end
  end

  local loaded = 0
  for y, entry in pairs(cache_data) do
    local n = 0
    for _ in pairs(entry.tags) do n = n + 1 end
    if n >= 5 then
      cal.apply_remote_year(y, entry.tags, compute_lengths(entry.tags, entry.names))
      loaded = loaded + 1
    else
      cache_data[y] = nil
    end
  end
  if loaded > 0 then
    last_status = { state = "cached", detail = "已载入本机同步缓存（" .. loaded .. " 个年份）" }
  end
end

local function candidate_urls(year)
  return {
    string.format("https://cdn.jsdelivr.net/gh/NateScarlet/holiday-cn@master/%d.json", year),
    string.format("https://fastly.jsdelivr.net/gh/NateScarlet/holiday-cn@master/%d.json", year),
    string.format("https://timor.tech/api/holiday/year/%d", year),
  }
end

local function sync_year_from(year, urls, idx, on_done)
  if idx > #urls then
    inflight[year] = nil
    on_done(false)
    return
  end

  local token = {}
  local cancel = http.request_async({
    url = urls[idx],
    accept_encoding = "",
    timeout_ms = 6000,
    connect_timeout_ms = 3000,
  }, function(reply, err)
    if inflight[year] ~= token then return end
    if not err and reply and reply.status == 200 and type(reply.body) == "string" then
      local tags, names, lengths = M.parse_holiday_json(year, reply.body)
      if tags then
        inflight[year] = nil
        cache_data[year] = { fetched_at = os.time(), tags = tags, names = names }
        cal.apply_remote_year(year, tags, lengths)
        save_cache()
        on_done(true)
        return
      end
    end
    -- 404 通常表示次年国务院放假通知尚未发布，直接尝试备用源确认
    sync_year_from(year, urls, idx + 1, on_done)
  end)

  if not cancel then
    sync_year_from(year, urls, idx + 1, on_done)
    return
  end
  token.cancel = cancel
  inflight[year] = token
end

function M.is_syncing()
  return next(inflight) ~= nil
end

function M.status()
  local years = cal.holiday_coverage()
  local y_strs = {}
  for _, y in ipairs(years) do y_strs[#y_strs + 1] = tostring(y) end
  return {
    syncing = M.is_syncing(),
    state = last_status.state,
    detail = last_status.detail,
    years_text = table.concat(y_strs, " / "),
  }
end

function M.cancel_all()
  for y, tok in pairs(inflight) do
    inflight[y] = nil
    if tok and tok.cancel then pcall(tok.cancel) end
  end
end

-- 按需异步同步指定年份列表（默认本机缓存未满 24 小时则跳过；force=true 时立即强制重拉）
function M.ensure_years(years, force, on_updated)
  local now = os.time()
  local started = 0
  local succeeded = 0
  local pending = 0

  for _, y in ipairs(years) do
    if type(y) == "number" and y >= 2010 and y <= 2100 and not inflight[y] then
      local cached = cache_data[y]
      local fresh = cached and cached.fetched_at and (now - cached.fetched_at < 86400)
      if force or not fresh then
        started = started + 1
        pending = pending + 1
        last_status = { state = "syncing", detail = "正在联网同步国务院节假日安排…" }
        sync_year_from(y, candidate_urls(y), 1, function(ok)
          if ok then succeeded = succeeded + 1 end
          pending = pending - 1
          if pending <= 0 then
            if succeeded > 0 then
              last_status = {
                state = "ok",
                detail = "已联网同步最新官方放假调休（" .. os.date("%m-%d %H:%M", os.time()) .. "）",
              }
            elseif force then
              last_status = {
                state = "fallback",
                detail = "暂未获取到新年度线上通知，当前使用内置与已缓存数据",
              }
            end
          end
          if on_updated then on_updated(ok, pending <= 0) end
        end)
      end
    end
  end

  if started == 0 and force and on_updated then
    on_updated(false, true)
  end
end

return M
