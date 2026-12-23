-- 只存单场选择、预约基线和已发提醒；不把赛中比分当成重启后的实况。
local ffi = require "ffi"
ffi.cdef [[
    uint32_t __stdcall GetEnvironmentVariableW(const uint16_t *, uint16_t *, uint32_t);
    int __stdcall SHCreateDirectoryExW(void *, const uint16_t *, void *);
    void *__stdcall CreateFileW(const uint16_t *, uint32_t, uint32_t, void *, uint32_t, uint32_t, void *);
    int __stdcall ReadFile(void *, void *, uint32_t, uint32_t *, void *);
    int __stdcall WriteFile(void *, const void *, uint32_t, uint32_t *, void *);
    int __stdcall CloseHandle(void *);
    int __stdcall MoveFileExW(const uint16_t *, const uint16_t *, uint32_t);
    uint32_t __stdcall GetLastError(void);
]]
local win, shell = ffi.load("kernel32"), ffi.load("shell32")
local invalid = ffi.cast("void *", -1)
local M = {}

local function append(buf, n, ascii)
    for i = 1, #ascii do buf[n + i - 1] = ascii:byte(i) end
    buf[n + #ascii] = 0
    return buf
end

local function path(suffix)
    local buf = ffi.new("uint16_t[32768]")
    local key = append(ffi.new("uint16_t[13]"), 0, "LOCALAPPDATA")
    local n = win.GetEnvironmentVariableW(key, buf, 32768)
    if n == 0 or n + #suffix >= 32768 then return end
    return append(buf, n, suffix)
end

local dir = path([[\Island\state]])
local file = path([[\Island\state\football.tsv]])
local tmp = path([[\Island\state\football.tsv.tmp]])
local flags = { y = true, n = false }

function M.load()
    if not file then return end
    local h = win.CreateFileW(file, 0x80000000, 1, nil, 3, 0x80, nil)
    if h == invalid then
        local code = win.GetLastError()
        if code == 2 or code == 3 then return {} end
        return
    end
    local buf, n = ffi.new("uint8_t[131072]"), ffi.new("uint32_t[1]")
    local ok = win.ReadFile(h, buf, ffi.sizeof(buf), n, nil)
    win.CloseHandle(h)
    if ok == 0 or n[0] == ffi.sizeof(buf) then return end
    local records = {}
    for line in ffi.string(buf, n[0]):gmatch("[^\n]+") do
        local id, date, book, hide, plan, sent =
            line:match("^([%w.%-]+:%d+)\t(%d+)\t([yn-])\t([yn-])\t(%w+)\t(%d+)$")
        if not id or #date > 10 or #plan > 10 or #sent > 10 then return end
        records[id] = { date = tonumber(date), book = flags[book], hide = flags[hide],
            plan = plan ~= "none" and plan or nil, sent = tonumber(sent) }
    end
    return records
end

local function flag(value)
    if value == nil then return "-" end
    return value and "y" or "n"
end

function M.save(records, now)
    if not tmp then return false end
    local rows = {}
    for id, r in pairs(records) do
        if r.date >= now - 90 * 86400 then
            rows[#rows + 1] = table.concat({ id, r.date, flag(r.book), flag(r.hide),
                r.plan or "none", r.sent or 0 }, "\t") .. "\n"
        else
            records[id] = nil
        end
    end
    local data = table.concat(rows)
    if #data >= 131072 then return false end
    -- 先完整写临时文件，再原子替换，避免关机时丢失防剧透和去重记录。
    shell.SHCreateDirectoryExW(nil, dir, nil)
    local h = win.CreateFileW(tmp, 0x40000000, 0, nil, 2, 0x80, nil)
    if h == invalid then return false end
    local n = ffi.new("uint32_t[1]")
    local ok = win.WriteFile(h, data, #data, n, nil)
    win.CloseHandle(h)
    return ok ~= 0 and n[0] == #data and win.MoveFileExW(tmp, file, 9) ~= 0
end

return M
