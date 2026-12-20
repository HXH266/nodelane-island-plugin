-- SDK 的 island.presentation 使用原实现。模拟宿主事件和控件，系统 API、目录和 SQLite 都用真对象。
local ffi = require "ffi"
ffi.cdef [[ uint32_t __stdcall WaitForSingleObject(void *, uint32_t); ]]
local kernel = ffi.load("kernel32")
local ui = {}
for _, name in ipairs { "image", "text", "symbol", "button", "hstack", "vstack", "spacer", "zstack" } do
  ui[name] = function(...) return { kind = name, ... } end
end
function ui.canvas(w,h,draw,opts)
  local rects = {}
  draw({rect=function(_,...) rects[#rects+1]={...} end})
  return {kind="canvas",w=w,h=h,rects=rects,options=opts}
end
function read_preview(view)
  local rows=view.expanded.center[1]
  local panel=view.expanded.bottom[1][1][1]
  local fields=panel[2][1]
  assert(rows[1][1][1][1]=="主题" and rows[2][1][1][1]=="发件人")
  assert(panel[1].kind=="canvas" and #panel[1].rects==2 and fields[1][1]=="正文")
  return fields[2][1],rows[1][1][2][1],rows[2][1][2][1]
end
calls, waits, events, alerts, opened = {}, {}, {}, {}, 0
island = { ui = ui, settings = { show_zero = true, duration = 6, preview = true } }

function island.activity(a)
  function a:set(patch)
    for k,v in pairs(patch) do self.state[k] = v end
    self.latest = self.view(self.state)
  end
  function a:finish() self.finished = true end
  a:set {}
  inbox = a
  return a
end
function island.alert(a)
  function a:update(patch) self.view = patch.view end
  function a:dismiss() self.dismissed = true end
  alerts[#alerts+1] = a
  return a
end
function island.on(ev, cb) events[ev] = cb end
function island.preview(cb) preview = cb end
function island.preferences(spec) mount_settings=spec.mount end
function island.open_settings() setup_count=(setup_count or 0)+1 end
island.prefs=setmetatable({},{__index=function(_,kind)
  return function(obj) obj.kind=kind;return obj end
end})
local secrets={}
island.secrets={
  get=function(k) return secrets[k] end, has=function(k) return secrets[k]~=nil end,
  set=function(k,v) secrets[k]=v end, delete=function(k) secrets[k]=nil end
}
function island.every(ms, cb)
  periodic = { ms = ms, fire = cb, cancel = function(self) self.off = true end }
  return periodic
end
function island.after(ms, cb)
  local item = { fire = cb, cancel = function(self) self.off = true end }
  calls[#calls+1] = item
  return item
end
function island.wait(h, cb)
  waits[h] = cb
  return { cancel = function() waits[h] = nil end }
end

function signal()
  local hit = false
  for h, cb in pairs(waits) do
    if kernel.WaitForSingleObject(ffi.cast("void *", h), 1000) == 0 then cb(); hit = true end
  end
  assert(hit, "directory change not detected")
  assert(#calls == 1, "events were not combined")
  table.remove(calls, 1).fire()
end
function check(n, count, status)
  assert(inbox.state.status == (status or "ready"), inbox.state.status)
  assert(inbox.state.unread == n, "unexpected unread count: "..inbox.state.unread)
  assert(#alerts == count, "unexpected alerts: "..#alerts)
end

local win = require "mm_win"
assert(not win.local_path([[\\server\dir]]) and not win.local_path("relative"))
assert(not win.local_path("C:\\bad\0name"))
win.open = function(...) assert(select("#",...)==0);opened=opened+1;return not fail_launch end
local reply = require "mm_reply"
reply.start = function(info) requested = info end
reply.dispose = function() requested=nil end
local sync = require "mm_sync"
sync.start=function(account,target,row,code,done)
  assert(not submitted and code=="test-only")
  submitted={account=account,uid=target.uid,validity=target.validity,id=row.id,done=done}
end
sync.cancel=function() submitted=nil end
function finish_mark(...)
  local job=submitted
  submitted=nil
  job.done(...)
end
require "init"
