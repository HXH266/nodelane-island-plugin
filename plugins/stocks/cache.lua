local ffi = require "ffi"
ffi.cdef [[
    uint32_t __stdcall GetEnvironmentVariableW(const uint16_t *, uint16_t *, uint32_t);
    int __stdcall SHCreateDirectoryExW(void *, const uint16_t *, void *);
    void *__stdcall CreateFileW(const uint16_t *, uint32_t, uint32_t, void *, uint32_t, uint32_t, void *);
    int __stdcall ReadFile(void *, void *, uint32_t, uint32_t *, void *);
    int __stdcall WriteFile(void *, const void *, uint32_t, uint32_t *, void *);
    int __stdcall CloseHandle(void *);
    uint32_t __stdcall GetTickCount(void);
    int __stdcall MoveFileExW(const uint16_t *, const uint16_t *, uint32_t);
    int __stdcall DeleteFileW(const uint16_t *);
]]
local win, shell = ffi.load("kernel32"), ffi.load("shell32")
local invalid = ffi.cast("void *", -1)
local limit = 256 * 1024 + 32 -- 正文和时间戳行
local M = {}

-- 用户目录全程保留 UTF-16，只拼接固定的 ASCII 文件名。
local function wide(text, base, n)
    n = n or 0
    local buf = ffi.new("uint16_t[?]", n + #text + 1)
    if base then ffi.copy(buf, base, n * 2) end
    for i = 1, #text do buf[n + i - 1] = text:byte(i) end
    return buf
end

local function paths()
    local base = ffi.new("uint16_t[32768]")
    local n = win.GetEnvironmentVariableW(wide("LOCALAPPDATA"), base, 32768)
    -- 缺失、截断或非本机绝对路径都放弃缓存，不能回落到工作目录。
    if n < 3 or n >= 32768 or base[1] ~= 58 or base[2] ~= 92 then return end
    local dir = [[\Island\state]]
    return wide(dir, base, n), wide(dir .. [[\stocks-symbols.cache]], base, n)
end

local dir, file = paths()

function M.read()
    if not file then return nil end
    local h = win.CreateFileW(file, 0x80000000, 5, nil, 3, 0x80, nil) -- 允许并发读取和替换
    if h == invalid then return nil end
    -- 多读一字节区分恰好到上限和截断文件。
    local buf, n = ffi.new("uint8_t[?]", limit + 1), ffi.new("uint32_t[1]")
    local ok = win.ReadFile(h, buf, limit + 1, n, nil)
    win.CloseHandle(h)
    if ok == 0 or n[0] > limit then return nil end
    return ffi.string(buf, n[0])
end

function M.write(bytes)
    if not file or type(bytes) ~= "string" or #bytes == 0 or #bytes > limit then return false end
    local err = shell.SHCreateDirectoryExW(nil, dir, nil)
    if err ~= 0 and err ~= 183 then return false end
    -- 同目录独占新建，临时文件重名时宁可跳过；完整写入并关闭后才原子替换。
    local tmp = wide("." .. win.GetTickCount() .. ".tmp", file, ffi.sizeof(file) / 2 - 1)
    local h = win.CreateFileW(tmp, 0x40000000, 0, nil, 1, 0x80, nil)
    if h == invalid then return false end
    local n = ffi.new("uint32_t[1]")
    local ok = win.WriteFile(h, bytes, #bytes, n, nil)
    if win.CloseHandle(h) ~= 0 and ok ~= 0 and n[0] == #bytes and win.MoveFileExW(tmp, file, 9) ~= 0 then
        return true
    end
    win.DeleteFileW(tmp)
    return false
end

return M
