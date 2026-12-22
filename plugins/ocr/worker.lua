-- 每次操作独占一个辅助进程。进度由自动复位事件唤醒，正文只在进程正常退出后读取。
local ffi = require "ffi"
ffi.cdef [[
typedef struct {
  uint32_t size; uint16_t *reserved, *desktop, *title; uint32_t x, y, w, h, cols, rows, fill, flags;
  uint16_t show, nreserved; uint8_t *data; void *input, *output, *error;
} OcrStartup;
typedef struct { void *process, *thread; uint32_t pid, tid; } OcrProcess;
typedef struct {
  uint32_t stage, done, total, length, incomplete;
  char text[65536];
} OcrResult;
int32_t __stdcall CoCreateGuid(void *);
int __stdcall MultiByteToWideChar(uint32_t, uint32_t, const char *, int, uint16_t *, int);
void * __stdcall CreateFileMappingW(void *, void *, uint32_t, uint32_t, uint32_t, const uint16_t *);
void * __stdcall MapViewOfFile(void *, uint32_t, uint32_t, uint32_t, size_t);
int __stdcall UnmapViewOfFile(const void *);
void * __stdcall CreateEventW(void *, int, int, const uint16_t *);
int __stdcall CreateProcessW(const uint16_t *, uint16_t *, void *, void *, int, uint32_t, void *,
                            const uint16_t *, OcrStartup *, OcrProcess *);
int __stdcall AllowSetForegroundWindow(uint32_t);
int __stdcall GetExitCodeProcess(void *, uint32_t *);
int __stdcall TerminateProcess(void *, uint32_t);
int __stdcall CloseHandle(void *);
uint32_t __stdcall GetLastError(void);
]]
local kernel, ole, user = ffi.load("kernel32"), ffi.load("ole32"), ffi.load("user32")
local helper = assert(package.path:match("^(.-)%?%.lua")) .. "helpers\\ocr_helper.exe"

local function wide(s)
  local buf = ffi.new("uint16_t[?]", #s + 1)
  assert(kernel.MultiByteToWideChar(65001, 8, s, #s, buf, #s) > 0)
  return buf
end

local function wait(handle, callback)
  return island.wait(tonumber(ffi.cast("intptr_t", handle)), callback)
end

local function start(mode, size, dir, progress, done)
  local process, map, event, data, changed, exited, timeout
  local function close(kill)
    if changed then changed:cancel() end
    if exited then exited:cancel() end
    if timeout then timeout:cancel() end
    if process ~= nil then
      if kill then kernel.TerminateProcess(process, 2) end
      kernel.CloseHandle(process)
      process = nil
    end
    if data ~= nil then kernel.UnmapViewOfFile(data); data = nil end
    if map ~= nil then kernel.CloseHandle(map); map = nil end
    if event ~= nil then kernel.CloseHandle(event); event = nil end
  end
  -- 模型目录只接受本地绝对路径。尾部反斜杠在 Windows 命令行中会转义右引号。
  local models = ""
  if dir:find("%S") then
    if not dir:match("^[A-Za-z]:[/\\]") or dir:find('[%c"<>|?*]') then return nil, 5 end
    models = ' --models "' .. dir:gsub("(\\+)$", "%1%1") .. '"'
  end
  local ok = pcall(function()
    local guid = ffi.new("uint8_t[16]")
    assert(ole.CoCreateGuid(guid) == 0)
    local id = "Local\\IslandOCR_" .. ffi.string(guid, 16):gsub(".", function(b)
      return string.format("%02x", b:byte())
    end)
    local bytes = ffi.sizeof("OcrResult")
    map = kernel.CreateFileMappingW(ffi.cast("void *", -1), nil, 4, 0, bytes, wide(id))
    assert(map ~= nil and kernel.GetLastError() ~= 183)
    data = ffi.cast("OcrResult *", kernel.MapViewOfFile(map, 4, 0, 0, bytes))
    assert(data ~= nil)
    event = kernel.CreateEventW(nil, 0, 0, wide(id .. "_progress"))
    assert(event ~= nil and kernel.GetLastError() ~= 183)
    local si, pi = ffi.new("OcrStartup"), ffi.new("OcrProcess")
    si.size = ffi.sizeof(si)
    local args = wide('"' .. helper .. '" --' .. mode .. " --ipc " .. id .. " --size " .. size .. models)
    assert(kernel.CreateProcessW(wide(helper), args, nil, nil, 0, 0x08000000, nil, nil, si, pi) ~= 0)
    kernel.CloseHandle(pi.thread)
    process = pi.process
    if mode == "select-region" then user.AllowSetForegroundWindow(pi.pid) end
    changed = wait(event, function()
      if process ~= nil then progress(data.stage, data.done, data.total) end
    end)
    exited = wait(process, function()
      if process == nil then return end
      local code, incomplete, text = ffi.new("uint32_t[1]", 1), data.incomplete ~= 0
      kernel.GetExitCodeProcess(process, code)
      if code[0] == 0 and data.length <= ffi.sizeof(data.text) then
        text = ffi.string(data.text, data.length)
      end
      close(false)
      done(tonumber(code[0]), text, incomplete)
    end)
    timeout = island.after(mode == "ensure-models" and 600000 or 120000, function()
      if process == nil then return end
      close(true)
      done("timeout")
    end)
  end)
  if not ok then close(true); return nil, 1 end
  return function() close(true) end
end

return { start = start }
