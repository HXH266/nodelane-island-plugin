local store, win, ffi = require "mm_store", require "mm_win", require "ffi"
local M = {}
local providers = {
  ["qq.com"]="QQ 邮箱", ["vip.qq.com"]="QQ 邮箱", ["foxmail.com"]="QQ 邮箱",
  ["163.com"]="网易邮箱", ["126.com"]="网易邮箱", ["yeah.net"]="网易邮箱",
  ["gmail.com"]="Gmail", ["googlemail.com"]="Gmail"
}
local function provider(email) return providers[email:match("@(.+)$")] end

-- 按账号隔离，避免改换邮箱时旧授权码被用于另一台服务器。
ffi.cdef[[
  int32_t __stdcall BCryptOpenAlgorithmProvider(void **, const uint16_t *, const uint16_t *, uint32_t);
  int32_t __stdcall BCryptHash(void *, const void *, uint32_t, const char *, uint32_t, uint8_t *, uint32_t);
  int32_t __stdcall BCryptCloseAlgorithmProvider(void *, uint32_t);
]]
local bcrypt=ffi.load("bcrypt")
local function slot(email)
  local handle,data=ffi.new("void *[1]"),ffi.new("uint8_t[32]")
  assert(bcrypt.BCryptOpenAlgorithmProvider(handle,win.wide("SHA256"),nil,0)==0)
  local rc=bcrypt.BCryptHash(handle[0],nil,0,email,#email,data,32)
  bcrypt.BCryptCloseAlgorithmProvider(handle[0],0)
  assert(rc==0)
  return "imap_"..(ffi.string(data,32):gsub(".",function(c) return string.format("%02x",c:byte()) end))
end

function M.account(dir)
  local match
  for _,profile in ipairs(store.profiles() or {}) do
    if profile.dir:lower()==dir:lower() then
      if match then return nil,"此目录有多个账号，请在邮箱大师中操作" end
      match=profile.email
    end
  end
  if not match then return nil,"暂时无法核对账号，请稍后重试" end
  if not provider(match) then return nil,"此邮箱服务暂不支持同步，请在邮箱大师中标记" end
  return match
end
function M.get(email)
  return island.secrets.get(slot(email))
end

function M.mount(ctx)
  local p=island.prefs
  local rows,keys,actions={},{},{}
  for _,profile in ipairs(store.profiles() or {}) do
    local email=profile.email
    if not keys[email] then
      local key=slot(email)
      local id=key:sub(1,37)
      local name=provider(email)
      local row={id=id,email=email,name=name}
      rows[#rows+1]=row
      keys[email]=true
      if name then
        -- 只在挂载和用户操作时访问凭据库，重绘只读是否已保存。
        row.saved=ctx.secrets.has(key)
        actions["save_"..id]=function(value,session)
          if type(value)~="string" or value:find("%c") then
            return session:set{notice="请只粘贴授权码，不要包含换行",problem=true}
          end
          value=value:match("^%s*(.-)%s*$")
          if name=="Gmail" then value=value:gsub(" ","") end
          if #value==0 or #value>2560 then
            return session:set{notice="授权码长度无效，请重新填写",problem=true}
          end
          ctx.secrets.set(key,value)
          row.saved=true
          session:set{notice="已保存。请回到邮件点「标为已读」",problem=false}
        end
        actions["clear_"..id]=function(_,session)
          ctx.secrets.delete(key)
          row.saved=false
          session:set{notice="已从本机移除该账号的授权码",problem=false}
        end
      end
    end
  end
  return {
    state={}, actions=actions,
    view=function(s)
      local items={}
      for _,r in ipairs(rows) do
        if r.name then
          items[#items+1]=p.secret{
            id=r.id,label=r.email,has_value=r.saved,
            placeholder=r.name=="Gmail" and "应用专用密码" or (r.name.." IMAP 授权码"),
            on_change="save_"..r.id,on_clear="clear_"..r.id}
        else
          items[#items+1]=p.row{title=r.email,description="暂不支持此账号的已读同步"}
        end
      end
      if #items==0 then
        items[1]=p.callout{title="未读到账号",message="请在邮箱大师登录，再重新打开插件设置。"}
      end
      if s.notice then items[#items+1]=p.callout{title=s.notice,tone=s.problem and "warning" or "positive"} end
      local sync=p.section{title="同步已读",description="先在对应邮箱的网页设置中开启 IMAP，并生成客户端授权码。授权码保存在 Windows 凭据管理器中。只在点「标为已读」时登录，不使用邮箱登录密码。",children=items}
      return p.page{tabs={{id="options",title="设置",children={sync,p.settings_section{title="提醒与显示",keys={"preview","show_zero","duration"}}}}}}
    end
  }
end
return M
