local ui,p,model=island.ui,require "island.presentation",require "fx_model"
local segments=require "fx_segments"
local M={color="#62D9FF"}
local cyan,mint,amber,gray,light,red=M.color,"#72EABC","#FFD082","#A7B3C2","#E4EBF2","#FF8997"
local function icon(size)
  return ui.image("fluxdown.store/icon.png",{size=size,corner=0,fit="contain",key="fluxdown-icon"})
end
local function text(v,style,color,opts)
  opts=opts or {}
  opts.style,opts.color=style,color
  return ui.text(v,opts)
end
local function action(title,id,width,fn,color,disabled,name,height)
  return ui.button(text(title,"label",disabled and gray or color or light),fn,
    {key=id,accessible_name=name or title,accent=color,disabled=disabled or false,
    shrink=false,frame={w=width,h=height or 32}})
end
local function open(cb)
  return action("打开","open",62,cb.open,cyan,false,"打开 FluxDown")
end
local function tint(row) return row.status==2 and amber or cyan end
local function fraction(row) return row.total>0 and math.min(row.done/row.total,1) or 0 end
local function ring(s,d)
  local paused=#s.rows>0 and s.paused==#s.rows
  local color=paused and amber or cyan
  return ui.ring(fraction(s),{key="transfer",frame={w=d,h=d},width=d>30 and 4 or 2.4,
    cap="round",color=color,center=icon(d>30 and 31 or 14)})
end
local function bytes(r)
  return model.size(r.done)..(r.total>0 and " / "..model.size(r.total) or " · 大小未知")
end
local function rate(r)
  if r.status~=1 then return "—" end
  return r.speed and model.size(r.speed).."/s" or "测速中"
end
local function name(r)
  return text(r.name,"subtitle",light,{key="file:"..r.id,frame={w="fill"},
    truncate="middle",scroll={mode="bounce",speed=28,delay_ms=1300}})
end
local function control(r,s,cb,big)
  local paused=r.status==2
  local pending=s.busy[r.id]
  local label=pending and "处理中" or paused and "继续" or "暂停"
  local key=(paused and "go:" or "hold:")..r.id..":"..r.created
  return action(label,key,big and 92 or 68,function() cb.control(r) end,paused and mint or cyan,
    pending or s.unavailable,label.." "..r.name,big and 43 or 35)
end
local function progress(r,h)
  if r.parts and (#r.parts>1 or r.parts[1].lo>0) then
    return segments.bar(ui,r,h>5 and 432 or 352,h>5 and 10 or 6,tint(r))
  end
  return ui.progress(fraction(r),{key="bar:"..r.id,frame={w="fill",h=h},color=tint(r),
    indeterminate=r.total<=0 and r.status~=2,track="#343B45"})
end
local function single(s,cb)
  local r=s.rows[1]
  local pct=model.percent(r,true)
  local function metric(label,value,key)
    return ui.vstack{spacing=5,frame={w="fill"},align="start",
      text(label,"label",gray),text(value,"metric",light,{key=key,transition="none",frame={w="fill"}})}
  end
  local status=s.unavailable and "进度暂不可用" or r.label
  local count=r.parts and #r.parts>1 and ("   ·   "..#r.parts.." 段") or ""
  local sub=text(status..(pct and "   ·   "..pct or "")..count,"subtitle",tint(r),{key="phase:"..r.id})
  return {size="xl",leading=ring(s,46),trailing=open(cb),
    center=ui.vstack{spacing=6,frame={w="fill"},align="start",name(r),sub},
    bottom=ui.vstack{spacing=14,frame={w="fill"},
      ui.hstack{spacing=8,frame={w="fill"},text("已下载","label",gray),ui.spacer(),
        text(bytes(r),"metric",light,{key="size:"..r.id,transition="none"})},
      progress(r,7),
      ui.hstack{frame={w="fill"},spacing=14,
        metric("下载速度",rate(r),"speed:"..r.id),
        metric("剩余时间",model.eta(r.eta),"eta:"..r.id),
        control(r,s,cb,true)}
    }}
end
local function taskrow(r,s,cb)
  local pct=model.percent(r,true)
  local right=r.status==1 and (rate(r)..(r.eta and "  ·  剩 "..model.eta(r.eta) or "")) or r.label
  return ui.hstack{spacing=12,frame={w="fill",h=65},
    ui.vstack{frame={w="fill"},spacing=5,
      ui.hstack{spacing=7,frame={w="fill"},name(r),
        text(pct or "—","metric",tint(r),{shrink=false,key="pct:"..r.id,transition="none"})},
      progress(r,4),
      ui.hstack{spacing=6,frame={w="fill"},
        text(bytes(r),"caption",gray,{frame={w="fill"},key="size:"..r.id,transition="none"}),
        text(right,"caption",r.status==2 and amber or light,{key="rate:"..r.id,transition="none",shrink=false})}},
    control(r,s,cb,false)}
end
local function multiple(s,cb)
  local total=math.ceil(#s.rows/2)
  local page=math.min(total,s.page)
  local list={frame={w="fill"},spacing=8}
  for i=page*2-1,math.min(page*2,#s.rows) do list[#list+1]=taskrow(s.rows[i],s,cb) end
  local trailing=open(cb)
  if total>1 then
    trailing=ui.vstack{spacing=4,
      ui.hstack{spacing=4,action("上页","prev:"..page,44,function()cb.page(page-1)end,nil,page==1),
        action("下页","next:"..page,44,function()cb.page(page+1)end,nil,page==total)},
      action("打开","open",92,cb.open,cyan,false,"打开 FluxDown",28)}
  end
  local sub=s.running>0 and (s.measured and model.size(s.speed).."/s" or "测速中")
    or s.queued>0 and "等待下载" or "全部暂停"
  if total>1 then sub=sub.."  ·  "..page.."/"..total.." 页" end
  return {size="xl",leading=ring(s,46),center=p.titles("FluxDown  ·  "..#s.rows.." 项",s.unavailable and "进度暂不可用" or sub),
    trailing=trailing,bottom=ui.vstack(list)}
end
local function expanded(s,cb)
  if #s.rows==0 then return {size="s",leading=icon(44),
    center=p.titles("FluxDown",s.unavailable and "未读到本机任务" or "暂无下载任务"),trailing=open(cb)} end
  if #s.rows==1 then return single(s,cb) end
  return multiple(s,cb)
end
function M.activity(s,cb)
  local n=#s.rows
  local indicator=n>0 and ring(s,22) or icon(22)
  local label=model.percent(s) or n.." 项"
  if n==0 then label=s.unavailable and "—" or "空闲" end
  if s.unavailable then label="—" end
  local speed=s.show_speed and s.measured and s.running>0 and not s.unavailable
  return {active=n>0 and (s.show_paused or s.running+s.queued>0),
    compact={
      leading=ui.hstack{spacing=6,frame={w="fit"},indicator,
        text(label,"metric",light,{key="total",transition="numeric"}),
        speed and text(model.size(s.speed).."/s","caption",cyan,{key="sum",transition="none"}) or nil},
      vertical=indicator
    },minimal=indicator,expanded=expanded(s,cb)}
end
function M.notice(list,ok,names)
  local r=list[1]
  local color=ok and mint or red
  local title=ok and "下载完成" or "下载失败"
  if #list>1 then title=#list.." 个任务"..title end
  local desc=names and #list==1 and r.name or "FluxDown · 点击查看"
  local glyph=ok and "Check" or "Warning"
  return {compact={leading=icon(22),trailing=text(title,"label",color)},
    expanded={size="s",leading=icon(44),
      center=ui.vstack{spacing=4,frame={w="fill"},align="start",
        text(title,"title",color),
        text(desc,"subtitle",light,{frame={w="fill"},truncate="middle"})},
      trailing=ui.symbol(glyph,{color=color,size=23})}}
end
function M.failure(note)
  return {compact={leading=icon(22),trailing=text("操作未完成","label",red)},
    expanded={size="s",leading=icon(44),center=p.titles("FluxDown · 操作未完成",note)}}
end
return M
