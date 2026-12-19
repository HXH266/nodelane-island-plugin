-- 单击后把已核对的原信传给本地客户端适配器。邮件内容不放入命令行或剪贴板。
local ffi, win = require "ffi", require "mm_win"
local M = {}
function M.line(s)
  return ((s or ""):gsub("[%z\1-\31\127]", " "):gsub("\226\128[\168-\174]", "")
    :gsub("\226\129[\166-\169]", ""):gsub("%s+", " "):gsub("^ ", ""):gsub(" $", ""))
end

-- 不猜测多收件人、不解析显示名。无法无歧义地取得一个地址时让客户端处理。
function M.address(s)
  if not s or #s > 254 then return end
  local box, domain = s:match("^([a-zA-Z0-9_.+%-]+)@([a-zA-Z0-9.%-]+)$")
  if not box or #box > 64 or not domain:find("%.") or s:find("%.%.")
      or box:match("^%.") or box:match("%.$") or domain:match("^[.%-]") or domain:match("[.%-]$") then return end
  for part in domain:gmatch("[^.]+") do
    if #part > 63 or part:find("^%-") or part:find("%-$") then return end
  end
  return s
end

ffi.cdef [[
typedef struct {
  uint32_t size; uint16_t *reserved,*desktop,*title; uint32_t x,y,w,h,cols,rows,fill,flags;
  uint16_t show,nreserved; uint8_t *data; void *input,*output,*error;
} MMStartup;
typedef struct { void *process,*thread; uint32_t pid,tid; } MMProcess;
int32_t __stdcall CoCreateGuid(void *);
void * __stdcall CreateFileMappingW(void *,void *,uint32_t,uint32_t,uint32_t,const uint16_t *);
void * __stdcall MapViewOfFile(void *,uint32_t,uint32_t,uint32_t,size_t);
int __stdcall UnmapViewOfFile(const void *);
int __stdcall CreateProcessW(const uint16_t *,uint16_t *,void *,void *,int,uint32_t,void *,const uint16_t *,MMStartup *,MMProcess *);
int __stdcall GetExitCodeProcess(void *,uint32_t *);
int __stdcall CloseHandle(void *);
uint32_t __stdcall GetLastError(void);
int __stdcall AllowSetForegroundWindow(uint32_t);
]]
local kernel, ole, user = ffi.load("kernel32"), ffi.load("ole32"), ffi.load("user32")
local current
local function close(job)
  if job.timer then job.timer:cancel(); job.timer=nil end
  if job.process then kernel.CloseHandle(job.process); job.process=nil end
  if job.map then kernel.CloseHandle(job.map); job.map=nil end
  if current==job then current=nil end
end
function M.dispose()
  if current then close(current) end
end

local function payload(row, client)
  local content=row.content or {}
  local parts={"NLM1"}
  for _,v in ipairs{client,row.message_id,row.address,row.sender,row.to,row.recipient or "",
      row.subject,tostring(math.floor(row.time/1000)),row.summary,tostring(content.kind or 0),
      tostring(content.compressed or 0),content.raw or ""} do
    parts[#parts+1]=ffi.string(ffi.new("uint32_t[1]",#v),4)
    parts[#parts+1]=v
  end
  return table.concat(parts)
end
local function launch(job,row)
  local client=assert(win.client())
  local dir=assert(package.path:match("^(.-)%?%.lua"))
  local helper=assert(win.local_path(dir.."MailReply.exe"))
  local guid=ffi.new("uint8_t[16]")
  assert(ole.CoCreateGuid(guid)==0)
  local token=ffi.string(guid,16):gsub(".", function(b) return string.format("%02x",b:byte()) end)
  local data=payload(row,client)
  job.map=kernel.CreateFileMappingW(ffi.cast("void *",-1),nil,4,0,#data,win.wide("Local\\IslandReply_"..token))
  assert(job.map~=nil and kernel.GetLastError()~=183)
  local dest=kernel.MapViewOfFile(job.map,2,0,0,#data)
  assert(dest~=nil)
  ffi.copy(dest,data,#data)
  assert(kernel.UnmapViewOfFile(dest)~=0)
  local si,pi=ffi.new("MMStartup"),ffi.new("MMProcess")
  si.size=ffi.sizeof(si)
  local args=win.wide('"'..helper..'" '..token)
  assert(kernel.CreateProcessW(win.wide(helper),args,nil,nil,0,0,nil,nil,si,pi)~=0)
  kernel.CloseHandle(pi.thread)
  job.process=pi.process
  user.AllowSetForegroundWindow(pi.pid)
end
local errors={
  [2]="原信信息不完整，请在邮箱大师中核对",
  [3]="邮箱大师未能打开原信",
  [4]="未匹配到原信，请在邮箱大师中核对",
  [5]="原信已打开，请点窗口中的「回复」",
  [6]="请检查邮箱大师的回复窗口",
}
function M.start(row,failed)
  if current then return end
  local job={}
  current=job
  if not pcall(launch,job,row) then
    close(job)
    return failed("请检查邮箱大师和插件安装文件")
  end
  local tries=0
  local function poll()
    if current~=job then return end
    job.timer=nil
    local result=ffi.new("uint32_t[1]")
    tries=tries+1
    if kernel.GetExitCodeProcess(job.process,result)==0 then result[0]=99 end
    if result[0]==259 and tries<100 then
      job.timer=island.after(180,poll)
      return
    end
    close(job)
    if result[0]~=0 then failed(errors[tonumber(result[0])] or "请打开邮箱大师核对原信") end
  end
  job.timer=island.after(180,poll)
end
return M
