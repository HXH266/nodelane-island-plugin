-- 本机边界。只启动安装目录中固定的程序，只向 FluxDown 占用的回环端口传递用户授权。
local ffi=require "ffi"
ffi.cdef[[
  uint32_t __stdcall GetEnvironmentVariableW(const uint16_t *, uint16_t *, uint32_t);
  int __stdcall MultiByteToWideChar(uint32_t, uint32_t, const char *, int, uint16_t *, int);
  int __stdcall WideCharToMultiByte(uint32_t, uint32_t, const uint16_t *, int, char *, int, const char *, int *);
  uint32_t __stdcall GetFileAttributesW(const uint16_t *);
  uint64_t __stdcall GetTickCount64(void);
  intptr_t __stdcall ShellExecuteW(void *,const uint16_t *,const uint16_t *,const uint16_t *,const uint16_t *,int);
  int __stdcall CloseHandle(void *);
  uint32_t __stdcall GetExtendedTcpTable(void *,uint32_t *,int,uint32_t,int,uint32_t);
  void * __stdcall OpenProcess(uint32_t,int,uint32_t);
  int __stdcall QueryFullProcessImageNameW(void *,uint32_t,uint16_t *,uint32_t *);
  void * __stdcall FindFirstChangeNotificationW(const uint16_t *,int,uint32_t);
  int __stdcall FindNextChangeNotification(void *);
  int __stdcall FindCloseChangeNotification(void *);
]]
local k,shell,ip=ffi.load("kernel32"),ffi.load("shell32"),ffi.load("iphlpapi")
local function wide(s)
  local w=ffi.new("uint16_t[?]",#s+1)
  if k.MultiByteToWideChar(65001,8,s,#s,w,#s)>0 then return w end
end
local function utf8(w,n)
  if n==0 or n>=32768 then return end
  local bytes=ffi.new("char[?]",n*3)
  local len=k.WideCharToMultiByte(65001,0x80,w,n,bytes,n*3,nil,nil)
  if len>0 then return ffi.string(bytes,len) end
end
local function env(name)
  local v=ffi.new("uint16_t[32768]")
  local root=utf8(v,k.GetEnvironmentVariableW(wide(name),v,32768))
  if root and root:match("^[A-Za-z]:\\") then return (root:gsub("\\+$","")) end
end
local root=env("LOCALAPPDATA")
local folders={}
if root then folders[1]=root..[[\Programs\FluxDown\]] end
for _,key in ipairs{"ProgramFiles","ProgramFiles(x86)"} do
  local base=env(key)
  if base then folders[#folders+1]=base..[[\FluxDown\]] end
end
local M={dir=root and root..[[\FluxDown]]}
function M.now() return tonumber(k.GetTickCount64()) end
function M.client()
  for _,dir in ipairs(folders) do
    local app=dir.."fluxdown-desktop.exe"
    if k.GetFileAttributesW(wide(app))~=0xffffffff then return app end
  end
end
function M.open()
  local path=M.client()
  return path and shell.ShellExecuteW(nil,wide("open"),wide(path),nil,nil,1)>32 or false
end

-- 校验目标端口仅属于本机 FluxDown agent。防止软件退出后把令牌交给其他占用该端口的程序。
local function same_app(pid)
  local h=k.OpenProcess(0x1000,0,pid)
  if h==nil then return false end
  local n,w=ffi.new("uint32_t[1]",32768),ffi.new("uint16_t[32768]")
  local ok=k.QueryFullProcessImageNameW(h,0,w,n)
  k.CloseHandle(h)
  local path=ok~=0 and utf8(w,n[0])
  if path then
    for _,dir in ipairs(folders) do
      if path:lower()==dir:lower().."fluxdown-agent.exe" then return true end
    end
  end
  return false
end
function M.trusted(port)
  local count=ffi.new("uint32_t[1]")
  ip.GetExtendedTcpTable(nil,count,0,2,3,0) -- AF_INET, TCP_TABLE_OWNER_PID_LISTENER
  if count[0]<4 or count[0]>4194304 then return false end
  local buf=ffi.new("uint32_t[?]",math.ceil(count[0]/4))
  if ip.GetExtendedTcpTable(buf,count,0,2,3,0)~=0 or buf[0]*24+4>count[0] then return false end
  local match=false
  for i=0,buf[0]-1 do
    local off=1+i*6
    local p=buf[off+2]
    if bit.band(p,255)*256+bit.band(bit.rshift(p,8),255)==port then
      if buf[off+1]~=0x0100007f or not same_app(buf[off+5]) then return false end
      match=true
    end
  end
  return match
end
function M.watch(changed)
  if not M.dir then return end
  local h=k.FindFirstChangeNotificationW(wide(M.dir),0,0x11)
  if h==nil or h==ffi.cast("void *",-1) then return end
  local sub
  local function stop()
    if sub then sub:cancel();sub=nil end
    if h~=nil then k.FindCloseChangeNotification(h);h=nil end
  end
  local ok,ticket=pcall(island.wait,tonumber(ffi.cast("intptr_t",h)),function()
    if h==nil then return end
    if k.FindNextChangeNotification(h)==0 then stop() end
    changed()
  end)
  if not ok then stop();return end
  sub=ticket
  return {cancel=stop,alive=function()return h~=nil end}
end
return M
