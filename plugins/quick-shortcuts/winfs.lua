-- 宽字符路径的本机文件读写与缓存目录。Lua 的 io 库按 ANSI 代码页解析路径，无法处理含非 ASCII 用户名的目录。
local ffi = require "ffi"

ffi.cdef [[
  int __stdcall MultiByteToWideChar(uint32_t CodePage, uint32_t dwFlags, const char *lpMultiByteStr,
                                    int cbMultiByte, uint16_t *lpWideCharStr, int cchWideChar);
  int __stdcall WideCharToMultiByte(uint32_t CodePage, uint32_t dwFlags, const uint16_t *lpWideCharStr,
                                    int cchWideChar, char *lpMultiByteStr, int cbMultiByte,
                                    const char *lpDefaultChar, int *lpUsedDefaultChar);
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
  int __stdcall DeleteFileW(const uint16_t *lpFileName);
]]

local kernel32 = ffi.load("kernel32")
local shell32 = ffi.load("shell32")
local INVALID_HANDLE = ffi.cast("void *", ffi.cast("intptr_t", -1))

local M = {}

local function wide(text)
  if type(text) ~= "string" or text == "" or text:find("%z") then return nil end
  local cap = #text * 2 + 1
  local buf = ffi.new("uint16_t[?]", cap)
  local n = kernel32.MultiByteToWideChar(65001, 0, text, #text, buf, cap)
  if n <= 0 then return nil end
  buf[n] = 0
  return buf, n
end

local function unwide(buf, n)
  if not n or n <= 0 then return nil end
  local cap = n * 3
  local out = ffi.new("char[?]", cap)
  local len = kernel32.WideCharToMultiByte(65001, 0, buf, n, out, cap, nil, nil)
  if len <= 0 then return nil end
  return ffi.string(out, len)
end

function M.env(name)
  local wname = wide(name)
  if not wname then return nil end
  local buf = ffi.new("uint16_t[32768]")
  local n = kernel32.GetEnvironmentVariableW(wname, buf, 32768)
  if n == 0 or n >= 32768 then return nil end
  return unwide(buf, n)
end

function M.mkdir(path)
  local wpath = wide(path)
  if not wpath then return false end
  shell32.SHCreateDirectoryExW(nil, wpath, nil)
  return true
end

-- 读取整个文件，超过 max_bytes 视为失败并返回 nil, "too_large"。
function M.read(path, max_bytes)
  local wpath = wide(path)
  if not wpath then return nil, "invalid" end
  local handle = kernel32.CreateFileW(wpath, 0x80000000, 1, nil, 3, 0x80, nil) -- GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING
  if handle == nil or handle == INVALID_HANDLE then return nil, "missing" end
  local chunks, total = {}, 0
  local buf = ffi.new("uint8_t[65536]")
  local got = ffi.new("uint32_t[1]")
  local failure
  while true do
    got[0] = 0
    if kernel32.ReadFile(handle, buf, 65536, got, nil) == 0 then failure = "unavailable"; break end
    if got[0] == 0 then break end
    total = total + got[0]
    if max_bytes and total > max_bytes then failure = "too_large"; break end
    chunks[#chunks + 1] = ffi.string(buf, got[0])
  end
  kernel32.CloseHandle(handle)
  if failure then return nil, failure end
  return table.concat(chunks)
end

function M.write_atomic(path, bytes)
  local wpath = wide(path)
  if not wpath then return false end
  local wtmp = wide(path .. ".tmp")
  if not wtmp then return false end
  local handle = kernel32.CreateFileW(wtmp, 0x40000000, 0, nil, 2, 0x80, nil) -- GENERIC_WRITE, CREATE_ALWAYS
  if handle == nil or handle == INVALID_HANDLE then return false end
  local offset, total = 0, #bytes
  local wrote = ffi.new("uint32_t[1]")
  local ok = true
  while offset < total do
    local part = math.min(65536, total - offset)
    local chunk = ffi.cast("const uint8_t *", bytes) + offset
    if kernel32.WriteFile(handle, chunk, part, wrote, nil) == 0 or wrote[0] == 0 then ok = false; break end
    offset = offset + wrote[0]
  end
  kernel32.CloseHandle(handle)
  if ok then
    -- MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH
    ok = kernel32.MoveFileExW(wtmp, wpath, 9) ~= 0
  end
  if not ok then kernel32.DeleteFileW(wtmp) end
  return ok
end

function M.remove(path)
  local wpath = wide(path)
  if not wpath then return false end
  return kernel32.DeleteFileW(wpath) ~= 0
end

return M
