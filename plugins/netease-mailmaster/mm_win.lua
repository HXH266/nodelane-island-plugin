-- Windows 边界。所有已知路径按 UTF-8 传给 SQLite，调用 Win32 时转 UTF-16。
local ffi = require "ffi"
ffi.cdef [[
  int __stdcall MultiByteToWideChar(uint32_t, uint32_t, const char *, int, uint16_t *, int);
  int __stdcall WideCharToMultiByte(uint32_t, uint32_t, const uint16_t *, int, char *, int, const char *, int *);
  uint32_t __stdcall GetEnvironmentVariableW(const uint16_t *, uint16_t *, uint32_t);
  uint32_t __stdcall GetFileAttributesW(const uint16_t *);
  int32_t __stdcall RegGetValueW(void *, const uint16_t *, const uint16_t *, uint32_t,
                                uint32_t *, void *, uint32_t *);
  intptr_t __stdcall ShellExecuteW(void *, const uint16_t *, const uint16_t *,
                                   const uint16_t *, const uint16_t *, int);
  void * __stdcall FindFirstChangeNotificationW(const uint16_t *, int, uint32_t);
  int __stdcall FindNextChangeNotification(void *);
  int __stdcall FindCloseChangeNotification(void *);
]]
local kernel, advapi, shell = ffi.load("kernel32"), ffi.load("advapi32"), ffi.load("shell32")
local M = {}

local function wide(s)
  local buf = ffi.new("uint16_t[?]", #s + 1)
  if #s == 0 then return buf end
  if kernel.MultiByteToWideChar(65001, 8, s, #s, buf, #s) == 0 then return end
  return buf
end

local function utf8(buf, len)
  if len <= 0 or len >= 32768 then return end
  local dest = ffi.new("char[?]", len * 3)
  local n = kernel.WideCharToMultiByte(65001, 0x80, buf, len, dest, len * 3, nil, nil)
  if n > 0 then return ffi.string(dest, n) end
end
M.wide, M.utf8 = wide, utf8

function M.env(key)
  local buf = ffi.new("uint16_t[32768]")
  return utf8(buf, kernel.GetEnvironmentVariableW(wide(key), buf, 32768))
end

function M.local_path(s)
  if not s or #s > 32700 or not s:match("^[A-Za-z]:[/\\]") or s:find("%z") then return end
  return (s:gsub("/", "\\"):gsub("\\+$", ""))
end

-- 辅助进程从入口目录启动，不从工作目录或系统 PATH 搜索。
function M.helper(name)
  local dir = assert(package.path:match("^(.-)%?%.lua"))
  return assert(M.local_path(dir .. "helpers\\" .. name .. ".exe"))
end

-- 只接受已注册的 mailmaster.exe 或固定安装目录，不通过命令行解释路径。
local app_key = wide([[Software\Microsoft\Windows\CurrentVersion\App Paths\mailmaster.exe]])
local function registered(root)
  local buf, size = ffi.new("uint16_t[32768]"), ffi.new("uint32_t[1]", 65536)
  if advapi.RegGetValueW(ffi.cast("void *", root), app_key, nil, 6, nil, buf, size) == 0 then
    local path = utf8(buf, size[0] / 2 - 1)
    return path and path:gsub('^"(.-)"$', '%1')
  end
end

local function executable(path)
  path = M.local_path(path)
  if not path or not path:lower():match("\\mailmaster%.exe$") then return end
  local file = wide(path)
  if file and kernel.GetFileAttributesW(file) ~= 0xffffffff then return path end
end

function M.client()
  -- HKEY_LOCAL_MACHINE、HKEY_CURRENT_USER 是符号扩展的 32 位常量。
  local file = executable(registered(-2147483646)) or executable(registered(-2147483647))
  if file then return file end
  for _, name in ipairs { "ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA" } do
    local root = M.env(name)
    file = root and executable(root .. [[\Netease\MailMaster\Application\mailmaster.exe]])
    if file then return file end
  end
end

function M.open()
  local path = M.client()
  if not path then return false end
  return shell.ShellExecuteW(nil, wide("open"), wide(path), nil, nil, 1) > 32
end

-- 只关注这个账号的目录本身，不递归查看任何附件。宿主在插件线程转发信号。
function M.watch(dir, changed)
  local w = wide(dir)
  if not w then return end
  local h = kernel.FindFirstChangeNotificationW(w, 0, 0x11) -- 文件名与末次写入
  if h == nil or h == ffi.cast("void *", -1) then return end
  local ticket
  local function cancel()
    if ticket then ticket:cancel(); ticket = nil end
    if h ~= nil then kernel.FindCloseChangeNotification(h); h = nil end
  end
  local ok, sub = pcall(island.wait, tonumber(ffi.cast("intptr_t", h)), function()
    if h == nil then return end
    if kernel.FindNextChangeNotification(h) == 0 then cancel() end
    changed()
  end)
  if not ok then cancel(); return end
  ticket = sub
  return { cancel = cancel, alive = function() return h ~= nil end }
end

return M
