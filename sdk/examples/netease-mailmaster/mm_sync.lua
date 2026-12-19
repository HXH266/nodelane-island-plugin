-- 通过只让本次子进程继承读端的匿名管道传入单封请求。命令行、文件和日志不含授权码。
local ffi,win = require "ffi",require "mm_win"
require "mm_reply" -- 共用 MMStartup、MMProcess 与进程 API 的声明
local kernel=ffi.load("kernel32")
ffi.cdef[[
  typedef struct { MMStartup startup; void *attributes; } MMStartupEx;
  int __stdcall CreatePipe(void **, void **, void *, uint32_t);
  int __stdcall SetHandleInformation(void *, uint32_t, uint32_t);
  int __stdcall InitializeProcThreadAttributeList(void *, uint32_t, uint32_t, size_t *);
  int __stdcall UpdateProcThreadAttribute(void *, uint32_t, uintptr_t, void *, size_t, void *, size_t *);
  void __stdcall DeleteProcThreadAttributeList(void *);
  int __stdcall WriteFile(void *, const void *, uint32_t, uint32_t *, void *);
  int __stdcall TerminateProcess(void *, uint32_t);
]]
local M,current={},nil
local messages={
  [2]="邮件信息不完整，请在邮箱大师中核对",
  [3]="登录被拒，请检查 IMAP 开关和授权码",
  [4]="原信未匹配，请在邮箱大师中检查",
  [5]="服务器未确认已读，请在邮箱大师中核对",
  [6]="连接失败，请稍后核对邮箱状态",
  [7]="连接超时，请稍后核对邮箱状态",
  [8]="同步组件不可用，请检查插件安装",
  [9]="服务器未允许更改这封邮件的状态",
  [10]="收件箱已变化，请在邮箱大师中核对"
}
local function release(job)
  if job.attrs then kernel.DeleteProcThreadAttributeList(job.attrs); job.attrs=nil end
  if job.reader then kernel.CloseHandle(job.reader); job.reader=nil end
  if job.writer then kernel.CloseHandle(job.writer); job.writer=nil end
end
local function close(job,cancel)
  release(job)
  if job.timer then job.timer:cancel();job.timer=nil end
  if job.process then
    if cancel then kernel.TerminateProcess(job.process,7) end
    kernel.CloseHandle(job.process)
    job.process=nil
  end
  if current==job then current=nil end
end

local function packet(account,target,row,code)
  local p=ffi.new("uint8_t[4096]")
  local n=0
  local function put(v)
    assert(n+#v<=4096)
    ffi.copy(p+n,v,#v)
    n=n+#v
  end
  local function number(v)
    put(ffi.string(ffi.new("uint32_t[1]",v),4))
  end
  put("MMS1")
  number(target.uid);number(target.validity or 0)
  for _,v in ipairs{account,row.address,row.message_id,code} do number(#v);put(v) end
  return p,n
end
local function launch(job,account,target,row,code)
  local dir=assert(package.path:match("^(.-)%?%.lua"))
  local helper=assert(win.local_path(dir.."MailSeen\\MailSeen.exe"))
  local input,output=ffi.new("void *[1]"),ffi.new("void *[1]")
  assert(kernel.CreatePipe(input,output,nil,8192)~=0)
  job.reader,job.writer=input[0],output[0]
  assert(kernel.SetHandleInformation(job.reader,1,1)~=0)
  local size=ffi.new("size_t[1]")
  kernel.InitializeProcThreadAttributeList(nil,1,0,size)
  assert(size[0]>0)
  local attrs=ffi.new("uint8_t[?]",tonumber(size[0]))
  assert(kernel.InitializeProcThreadAttributeList(attrs,1,0,size)~=0)
  job.attrs=attrs
  assert(kernel.UpdateProcThreadAttribute(attrs,0,0x20002,input,ffi.sizeof("void *"),nil,nil)~=0)
  local si,pi=ffi.new("MMStartupEx[1]"),ffi.new("MMProcess")
  si[0].attributes=attrs
  si[0].startup.size=ffi.sizeof("MMStartupEx")
  si[0].startup.flags=0x100 -- STARTF_USESTDHANDLES
  si[0].startup.input=job.reader
  assert(kernel.CreateProcessW(win.wide(helper),nil,nil,nil,1,0x08080000,nil,nil,
    ffi.cast("MMStartup *",si),pi)~=0)
  kernel.CloseHandle(pi.thread)
  job.process=pi.process
  local p,n=packet(account,target,row,code)
  local sizeout=ffi.new("uint32_t[1]")
  local ok=kernel.WriteFile(job.writer,p,n,sizeout,nil)
  ffi.fill(p,4096,0)
  release(job)
  assert(ok~=0 and sizeout[0]==n)
end
function M.cancel()
  if current then close(current,true) end
end
function M.start(account,target,row,code,done)
  if current then return done(false,"正在同步上一封，请稍候") end
  local job={}
  current=job
  if not pcall(launch,job,account,target,row,code) then
    close(job,true)
    return done(false,messages[8])
  end
  local tries=0
  local function poll()
    if current~=job then return end
    job.timer=nil
    local out=ffi.new("uint32_t[1]")
    tries=tries+1
    if kernel.GetExitCodeProcess(job.process,out)==0 then out[0]=8 end
    if out[0]==259 and tries<170 then job.timer=island.after(150,poll);return end
    local result=tonumber(out[0])
    close(job,result==259)
    if result==259 then result=7 end
    if result==0 then return done(true) end
    done(false,messages[result] or messages[8],result==3)
  end
  job.timer=island.after(150,poll)
end
return M
