-- 进度来自客户端已保存的字节数。用单调时钟对最近几次可用的进度变化做平滑。
local M={}
local segments=require "fx_segments"
local labels={[0]="排队中",[1]="下载中",[2]="已暂停",[3]="下载完成",[4]="下载失败",[5]="准备中"}
local rank={[1]=1,[5]=2,[0]=3,[2]=4}
local function order(a,b)
  if a.status~=b.status then return rank[a.status]<rank[b.status] end
  if a.created~=b.created then return a.created>b.created end
  return a.id<b.id
end
function M.size(bytes)
  if not bytes or bytes<0 then return "—" end
  local units={"B","KB","MB","GB","TB","PB"}
  local i=1
  while bytes>=1024 and i<#units do i,bytes=i+1,bytes/1024 end
  local fmt=(i==1 or bytes>=100) and "%.0f" or "%.1f"
  return string.format(fmt,bytes):gsub("%.0$","").." "..units[i]
end
function M.eta(seconds)
  if not seconds then return "—" end
  local n=math.max(1,math.ceil(seconds))
  if n<60 then return n.." 秒" end
  if n<3600 then return math.floor(n/60).." 分 "..string.format("%02d",n%60).." 秒" end
  if n<86400 then return math.floor(n/3600).." 时 "..math.floor(n%3600/60).." 分" end
  return math.floor(n/86400).." 天 "..math.floor(n%86400/3600).." 时"
end
function M.percent(r,precise)
  if r.total<=0 then return nil end
  if precise and r.done<r.total then
    local value=math.min(99.99,r.done*100/r.total)
    local label=string.format("%.2f",value):gsub("0+$",""):gsub("%.$","")
    return label.."%"
  end
  local percent=math.min(100,math.floor(r.done*100/r.total))
  return percent.."%"
end
function M.same(a,b)
  return a and b and a.id==b.id and a.created==b.created
end
local function rate(r,old,ms)
  if r.status~=1 then return end
  local points=old and old.samples
  if not points or r.epoch~=old.epoch or r.done<old.done or ms<old.ms or ms-old.ms>10000 then
    points={{ms=ms,done=r.done}}
    r.last_move=ms
  else
    r.last_move=r.done>old.done and ms or old.last_move
    if ms>points[#points].ms then points[#points+1]={ms=ms,done=r.done} end
    while #points>2 and points[2].ms<=ms-5000 do table.remove(points,1) end
    local dt=ms-points[1].ms
    if ms-r.last_move>6000 then r.speed=0
    elseif dt>=400 then
      local delta=r.done-points[1].done
      if delta>0 then r.speed=delta*1000/dt else r.speed=old.speed end
    end
    if r.speed and r.speed>0 and r.total>r.done then r.eta=(r.total-r.done)/r.speed end
  end
  r.samples,r.ms=points,ms
end
function M.aggregate(rows)
  local s={rows=rows,running=0,queued=0,speed=0,done=0,total=0,unknown=false}
  for _,r in ipairs(rows) do
    if r.status==1 then s.running=s.running+1 end
    if r.status==0 or r.status==5 then s.queued=s.queued+1 end
    if r.status~=2 then
      s.speed=s.speed+(r.speed or 0)
      if r.speed~=nil then s.measured=true end
    end
  end
  s.paused=#rows-s.running-s.queued
  for _,r in ipairs(rows) do
    if r.status~=2 or s.paused==#rows then
      if r.total<=0 then s.unknown=true end
      s.done=s.done+math.min(r.done,r.total)
      s.total=s.total+r.total
    end
  end
  if s.unknown then s.total=0 end
  return s
end
function M.track()
  local old,previous_at=nil,nil
  return function(input,ms,wall)
    local new,active,events={},{},{[3]={},[4]={}}
    local fresh=old and wall>=previous_at-2 and wall-previous_at<90
    for _,r in ipairs(input) do
      local last=old and old[r.id]
      if not M.same(r,last) then last=nil end
      r.label=labels[r.status] or "未知状态"
      if rank[r.status] then
        segments.mark_motion(r,last,ms)
        rate(r,last,ms)
        active[#active+1]=r
      elseif fresh and events[r.status] then
        -- 已存在的历史记录在启动、重载和长时间休眠后不会补报。
        if (last and rank[last.status]) or (not last and r.created>=previous_at-1) then
          local list=events[r.status]
          list[#list+1]=r
        end
      end
      new[r.id]=r
    end
    old,previous_at=new,wall
    table.sort(active,order)
    return M.aggregate(active),events
  end
end
return M
