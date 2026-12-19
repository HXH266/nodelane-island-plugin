-- Island 控件保留参数和回调，不打开真实窗口，不连接真实 API。
local ui={}
function ui.canvas(w,h,draw,opts)
  local rectangles={}
  local pen={left=0,right=w}
  function pen:clip(x,y,width,height,paint)
    local part=setmetatable({left=x,right=x+width},{__index=self})
    paint(part)
  end
  function pen:rect(x,y,width,height,style)
    local a,b=math.max(self.left,x),math.min(self.right,x+width)
    assert(a>=0 and b<=w and a<b and y==0 and height==h)
    rectangles[#rectangles+1]={a,b,style.color}
  end
  draw(pen)
  return {kind="canvas",w=w,h=h,ink=rectangles,opts=opts}
end
function bar(id,view)
  return assert(walk(view or activity.current.expanded,function(v)
    return v.kind=="canvas" and v.opts.key=="bar:"..id
  end),"expected segment canvas")
end
function color_at(canvas,position)
  local x=canvas.w*position
  for i=#canvas.ink,1,-1 do
    local rect=canvas.ink[i]
    if rect[1]<=x and x<rect[2] then return rect[3] end
  end
end
for _,kind in ipairs{"text","symbol","image","ring","progress","hstack","vstack","button","spacer"} do
  ui[kind]=function(...)return {kind=kind,...} end
end
events,alerts,requests,opened,configOpen,tick={},{},{},0,0,1000
local secrets={}
island={ui=ui,settings={duration=5,port=17800,names=true,speed=true,paused=true},
  prefs=setmetatable({},{__index=function(t,k)return function(s)s.kind=k;return s end end}),
  secrets={get=function(key)return secrets[key]end,set=function(key,v)secrets[key]=v end,
    has=function(key)return secrets[key]~=nil end,delete=function(key)secrets[key]=nil end}}
function island.preferences(v) mount=v.mount end
function island.preview(fn) preview=fn end
function island.open_settings() configOpen=configOpen+1 end
function island.on(name,fn)events[name]=fn end
function island.every(ms,fn)
  periodic={fire=fn,cancel=function(self)self.off=true end}
  assert(ms==1000)
  return periodic
end
function island.wait(h,fn)
  watching=true
  change=fn
  return {cancel=function()watching=false end}
end
function island.alert(a)alerts[#alerts+1]=a end
function island.activity(a)
  activity=a
  function a:set(patch)
    for k,v in pairs(patch)do a.state[k]=v end
    self.current=self.view(self.state)
  end
  function a:finish() self.closed=true end
  a:set{}
  return a
end
function update(t)
  tick=tick+(t or 1000)
  events.presentation("queue","expanded")
  periodic.fire()
end
function walk(v,fn)
  if type(v)~="table" then return end
  if fn(v) then return v end
  for _,child in pairs(v) do
    local found=walk(child,fn)
    if found then return found end
  end
end
function button(prefix,v)
  local found=walk(v or activity.current.expanded,function(node)
    return node.kind=="button" and node[3].key:sub(1,#prefix)==prefix
  end)
  assert(found,"missing button "..prefix)
  return found
end
function click(prefix,v)
  local b=button(prefix,v)
  assert(not b[3].disabled)
  b[2]()
end
function contains(v,s)
  return walk(v,function(t)return t.kind=="text" and type(t[1])=="string" and t[1]:find(s,1,true) end)~=nil
end
local win=require "fx_win"
win.now=function()return tick end
win.open=function()opened=opened+1;return not open_error end
win.trusted=function(port)return port==17800 and not wrongService end
package.loaded["island.http"]={
  request_async=function(opt,callback)
    assert(opt.url:sub(1,23)=="http://127.0.0.1:17800/" and opt.proxy=="" and opt.follow_redirects==false)
    assert(opt.headers.Authorization=="Bearer mock-grant")
    local pending={url=opt.url,method=opt.method,fn=callback}
    requests[#requests+1]=pending
    return function()pending.cancelled=true end
  end}
function ack(method,path,status,body)
  local q=table.remove(requests,1)
  assert(q and q.method==method and q.url=="http://127.0.0.1:17800/api/v1/"..path,"unexpected request for "..path)
  assert(not q.cancelled)
  q.fn({status=status,body=body})
end
function validate(n,active,count)
  assert(#activity.state.rows==n,"row count "..#activity.state.rows)
  assert(activity.current.active==active,"visibility")
  assert(#alerts==count,"alerts "..#alerts)
end
require "init"
settingsPage=mount{secrets=island.secrets,config={get=function(key)return island.settings[key]end}}
session={set=function(self,patch)self.last=patch end,is_open=function()return true end}
function save() settingsPage.actions.save_token(" mock-grant ",session) end
function info() settingsPage.actions.probe(nil,session) end
function dto(id,status,created)
  return string.format('{"taskId":"%s","status":%d,"createdAt":"%d"}',id,status,created or now)
end
