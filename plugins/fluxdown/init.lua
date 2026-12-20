--[[
==IslandPlugin==
@id          fluxdown
@name        FluxDown
@description 按文件位置显示分段进度、速度和剩余时间，逐个暂停或继续。下载完成或失败时提醒。
@version     1.0.2
@author      HelloByeAll
@api         1
@min_host    0.4.9
@icon        fluxdown.store/icon.png
@tags        FluxDown 下载 进度 任务
==/IslandPlugin==

==Settings==
port = { type = "number", label = "本机 API 端口", default = 17800, min = 1024, max = 65535, step = 1, description = "仅连接 127.0.0.1，需与 FluxDown 的监听端口一致。" }
paused = { type = "toggle", label = "仅有暂停任务时仍显示", default = true, description = "方便在岛上继续未完成的任务。关闭后仅在下载、排队或准备时自动显示。" }
speed = { type = "toggle", label = "在胶囊显示总速度", default = true, description = "根据最近几秒已下载的字节数估算。展开可看每个任务的速度。" }
names = { type = "toggle", label = "提醒中显示文件名", default = true, description = "关闭后，完成和失败横幅只提示任务状态，展开列表仍能查看文件名。" }
duration = { type = "slider", label = "提醒时长", default = 5, min = 2, max = 20, step = 1, unit = "秒" }
==/Settings==

==Channels==
transfers = { kind = "activity", label = "下载进度", resident = "on_demand", description = "点进度环或数字展开任务。每页显示两项，可单独暂停或继续。" }
done = { kind = "alert", label = "下载完成", level = "banner", description = "点提醒打开 FluxDown。" }
failed = { kind = "alert", label = "下载失败", level = "banner", description = "点提醒打开 FluxDown 核对失败原因。" }
control = { kind = "alert", label = "操作提示", level = "banner", description = "操作未完成时提示原因，点提示打开插件设置。" }
==/Channels==
]]
local win,store,model=require "fx_win",require "fx_store",require "fx_model"
local view,api=require "fx_views",require "fx_api"
local segments=require "fx_segments"
local settings=island.settings
local cb,watch,timer,activity,refresh={}

local function state(s,page,busy,unavailable)
  s.page=math.min(page,math.max(1,math.ceil(#s.rows/2)))
  s.show_paused,s.show_speed=settings.paused,settings.speed
  s.busy,s.unavailable=busy,unavailable or false
  return s
end
local function problem(reason)
  island.alert{id="issue",channel="control",duration=5,view=view.failure(reason),on_click=island.open_settings}
end
function cb.open()
  if not win.open() then problem("请确认 FluxDown 桌面端已安装") end
end
local function notice(list,ok)
  if #list==0 then return end
  local channel=ok and "done" or "failed"
  island.alert{channel=channel,duration=settings.duration,accent=ok and "#72EABC" or "#FF8997",
    view=view.notice(list,ok,settings.names),on_click=cb.open}
end

island.preferences{mount=api.mount}
island.preview(function(request)
  local r={id="sample",created=1,status=1,name="城市漫步 · 4K.mp4",
    done=676331520,total=1073741824,speed=12582912,eta=32,label="下载中"}
  local idle=function()end
  if request.channel=="transfers" then
    local start=0
    for _,item in ipairs{{192,192},{128,79},{128,35},{64,64},{256,88},{128,96},{128,91}} do
      local stop=start+item[1]*1048576
      segments.add(r,start,stop-1,item[2]*1048576)
      start=stop
    end
    segments.finish(r)
    r.parts[2].moving,r.parts[5].moving=true,true
    return {view=view.activity(state(model.aggregate({r}),1,{}),{open=idle,control=idle,page=idle}),accent=view.color}
  elseif request.channel=="done" or request.channel=="failed" then
    return {view=view.notice({r},request.channel=="done",settings.names)}
  elseif request.channel=="control" then return {view=view.failure("请核对本机管理 API 设置")} end
end)
activity=island.activity{id="queue",channel="transfers",accent=view.color,
  state=state(model.aggregate({}),1,{}),view=function(s) return view.activity(s,cb) end}

local jobs={}
local function busy()
  local keys={}
  for id in pairs(jobs) do keys[id]=true end
  return keys
end
local function stop(job)
  api.cancel(job)
  jobs[job.row.id]=nil
end
local function stop_all()
  for _,job in pairs(jobs) do stop(job) end
end
function cb.control(row)
  if jobs[row.id] or activity.state.unavailable then return end
  if not api.configured() then island.open_settings();return end
  local job={port=settings.port,row=row,deadline=win.now()+11000}
  jobs[row.id]=job
  activity:set{busy=busy()}
  api.control(job,row,function(ok,reason)
    if jobs[row.id]~=job then return end
    if not ok then stop(job);problem(reason)
    else job.deadline=win.now()+5500 end
    refresh(true)
  end)
end
function cb.page(page)
  if page>=1 and page<=math.ceil(#activity.state.rows/2) then activity:set{page=page} end
end
local function updated(a,b)
  if a.page~=b.page or a.unavailable~=b.unavailable or a.show_paused~=b.show_paused
      or a.show_speed~=b.show_speed or #a.rows~=#b.rows then return true end
  for i,y in ipairs(b.rows) do
    local x=a.rows[i]
    if not model.same(x,y) or x.status~=y.status or x.name~=y.name or x.done~=y.done
       or x.total~=y.total or x.speed~=y.speed or x.eta~=y.eta or a.busy[x.id]~=b.busy[y.id]
       or segments.changed(x.parts,y.parts) then return true end
  end
  return false
end
local track=model.track()
local dirty,last,misses=true,0,0
local function ensure_watch()
  if not watch or not watch.alive() then watch=win.watch(function()dirty=true end) end
end
local function reconcile(rows,now)
  if not next(jobs) then return end
  local current={}
  for _,r in ipairs(rows) do current[r.id]=r end
  for id,job in pairs(jobs) do
    local r=current[id]
    if not model.same(r,job.row) or api.action(r.status)~=api.action(job.row.status) then
      stop(job)
    elseif now>=job.deadline then
      stop(job)
      problem("同步超时，请在 FluxDown 中核对状态")
    end
  end
end
refresh=function(force)
  local old,now=activity.state,win.now()
  if not force and not dirty and old.running+old.queued==0 and not next(jobs)
    and now-last<(misses>0 and 3000 or 8000) then return end
  dirty,last=false,now
  ensure_watch()
  local wall=os.time()
  local raw=store.snapshot(old.rows,wall-100)
  if not raw then
    misses=misses+1
    if misses>=3 and not old.unavailable then
      stop_all()
      activity:set(state(model.aggregate({}),1,{},true))
    end
    return
  end
  misses=0
  local summary,events=track(raw,now,wall)
  reconcile(summary.rows,now)
  local next_state=state(summary,old.page,busy())
  if updated(old,next_state) then activity:set(next_state) end
  notice(events[3],true)
  notice(events[4],false)
end
island.on("settings",function(v)
  if v.port~=settings.port then stop_all() end
  settings=v
  activity:set{show_paused=v.paused,show_speed=v.speed,busy=busy()}
  refresh(true)
end)
island.on("presentation",function(id,mode)
  if id~="queue" then return end
  if mode=="expanded" then dirty=true
  elseif activity.state.page~=1 then activity:set{page=1} end
end)
island.on("unload",function()
  if timer then timer:cancel() end
  if watch then watch.cancel() end
  stop_all()
  activity:finish()
end)
refresh(true)
timer=island.every(1000,function()refresh(false)end)
