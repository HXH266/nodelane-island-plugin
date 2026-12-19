local native, event = ...
local wechat = {}
local worker, callback
local listening, closed = false, false

local function cancel()
  if worker then native.cancel(worker) end
  worker, callback = nil, nil
end

local function dismiss_host(id)
  if island and island.dismiss_alert then pcall(island.dismiss_alert, id) end
end

local function drain()
  if not worker or not callback then return end
  local batch = native.poll(worker)
  if not batch then return end
  for _, id in ipairs(batch.removed or {}) do dismiss_host(id) end
  if not pcall(callback, batch) then error("wechat callback failed", 0) end
end

function wechat.watch(fn)
  if type(fn) ~= "function" then error("expected a wechat callback", 2) end
  if not island or worker or closed then return nil, "unavailable" end
  if not listening then
    island.on(event, drain)
    island.on("unload", function() closed = true; cancel() end)
    listening = true
  end
  local active, err = native.start()
  if not active then return nil, err end
  worker, callback = active, fn
  return function()
    if active == worker then cancel() end
  end
end

function wechat.activate(id)
  if type(id) ~= "string" or id == "" or id:find("%z") then
    error("expected a non-empty session id", 2)
  end
  if not worker or closed then return false end
  if native.activate(worker, id) ~= true then return false end
  dismiss_host(id)
  return true
end

return wechat
