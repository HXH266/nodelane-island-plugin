local http,win,store=require "island.http",require "fx_win",require "fx_store"
local model=require "fx_model"
local M={}
local key="management_token"
local missing="请先在插件设置中填写 FluxDown 访问令牌"
local function message(status)
  if status==401 or status==403 then return "授权未通过，请核对访问令牌" end
  if status==404 then return "任务不存在或管理 API 未开启" end
  return "无法确认请求结果，请在 FluxDown 中核对"
end
function M.configured()
  local ok,yes=pcall(island.secrets.has,key)
  return ok and yes
end
local function request(job,method,path,fn)
  if job.closed then return end
  local port=job.port
  if type(port)~="number" or port~=math.floor(port) or port<1024 or port>65535 or not win.trusted(port) then
    return fn(nil,"请启动 FluxDown 并确认端口仅限本机访问")
  end
  local ok,token=pcall(island.secrets.get,key)
  if not ok or not token or token=="" or token:find("%c") then return fn(nil,missing) end
  local success,cancel=pcall(http.request_async,{
    url="http://127.0.0.1:"..port.."/api/v1/"..path,method=method,
    headers={Authorization="Bearer "..token,Accept="application/json"},
    follow_redirects=false,proxy="",no_proxy="*",connect_timeout_ms=900,timeout_ms=4000
  },function(response)
    if job.closed then return end
    job.cancel=nil
    if not response or response.status~=200 then return fn(nil,message(response and response.status)) end
    local body=store.response(response.body)
    if not body then return fn(nil,"响应格式异常，请核对管理 API 版本") end
    fn(body)
  end)
  if not success or not cancel then return fn(nil,"未能连接本机管理 API") end
  job.cancel=cancel
end
function M.cancel(job)
  job.closed=true
  if job.cancel then job.cancel();job.cancel=nil end
end
function M.test(job,done)
  request(job,"GET","info",function(res,err)
    if not res then return done(false,err) end
    if not res.name:lower():find("fluxdown",1,true) or res.version=="" then
      return done(false,"未能确认 FluxDown 版本")
    end
    done(true,"已连接本机 FluxDown，授权有效")
  end)
end
function M.action(status)
  if status==2 then return "continue" end
  if status==0 or status==1 or status==5 then return "pause" end
end
function M.control(job,row,done)
  local verb=M.action(row.status)
  local changed="任务状态已变化，请刷新后重试"
  local function matches(item)
    return model.same(row,item) and verb==M.action(item.status)
  end
  if not verb or not store.valid_id(row.id) or not matches(store.one(row.id)) then return done(false,changed) end
  local task="tasks/"..row.id
  request(job,"GET",task,function(remote,err)
    if not remote then return done(false,err) end
    if not matches(remote) or not matches(store.one(row.id)) then return done(false,changed) end
    request(job,"PUT",task.."/"..verb,function(ack,why)
      if not ack or not ack.success then return done(false,why or "操作未成功，请在 FluxDown 中核对") end
      done(true)
    end)
  end)
end

function M.mount(ctx)
  local p=island.prefs
  local pending
  local function cancel()
    if pending then M.cancel(pending);pending=nil end
  end
  local function update(session,msg,ok)
    session:set{notice=msg,ok=ok,busy=false}
  end
  return {
    state={busy=false},
    actions={
      save_token=function(value,session)
        cancel()
        if type(value)~="string" or value:find("%c") then return update(session,"请粘贴单行访问令牌",false) end
        local value=value:match("^%s*(.-)%s*$")
        if value=="" or #value>2560 then return update(session,"请核对访问令牌长度",false) end
        ctx.secrets.set(key,value)
        update(session,"已保存到本机，可点「测试连接」验证",true)
      end,
      clear_token=function(_,session)
        cancel()
        ctx.secrets.delete(key)
        update(session,"已移除插件的访问令牌，仍可查看下载进度",true)
      end,
      probe=function(_,session)
        if pending then return end
        local job={port=ctx.config.get("port")}
        pending=job
        session:set{busy=true,notice=""}
        M.test(job,function(ok,note)
          if pending~=job or not session:is_open() then return end
          pending=nil
          if job.port~=ctx.config.get("port") then return update(session,"端口已更改，请重新测试",false) end
          update(session,note,ok)
        end)
      end
    },
    view=function(s)
      local ready=ctx.secrets.has(key)
      local children={
        p.secret{id="access",label="访问令牌",placeholder="粘贴本机 FluxDown 的访问令牌",
          has_value=ready,on_change="save_token",on_clear="clear_token"},
        p.setting{key="port"},
        p.action{label="测试连接",on_click="probe",disabled=not ready or s.busy,loading=s.busy,style="secondary"}
      }
      if s.notice and s.notice~="" then
        children[#children+1]=p.callout{title=s.notice,tone=s.ok and "positive" or "warning"}
      end
      return p.page{tabs={{id="settings",title="设置",children={
        p.section{title="暂停与继续",description="在 FluxDown 的「设置 → API 服务」中启用管理 API，保持仅本机访问。把访问令牌填在这里，保存在 Windows 凭据管理器。查看进度与接收提醒无需授权。",children=children},
        p.settings_section{title="显示与提醒",keys={"paused","speed","names","duration"}}
      }}}}
    end,
    close=cancel
  }
end
return M
