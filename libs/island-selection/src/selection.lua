local native, event = ...
local selection = {}
local worker, changed, current, pending, revoke, timer, resume
local listening, closed = false, false

local function reset()
  pending, revoke, resume = nil, nil, nil
  if timer then timer:cancel(); timer = nil end
end

local function finish(text, err, cursor)
  local done = pending
  reset()
  if not pcall(done, text, err, cursor) then error("selection read callback failed", 0) end
end

local function cancel()
  reset()
  if worker then native.cancel(worker) end
  worker, changed, current = nil, nil, nil
end

local function drain()
  if not worker then return end
  local token, text, err, cursor = native.poll(worker)
  if current ~= token then
    reset()
    current = token
    if not pcall(changed, token) then error("selection callback failed", 0) end
  elseif pending and (text or err) then
    finish(text, err, cursor)
  elseif resume and native.current(worker, token) then
    local ready = resume
    resume = nil
    if not pcall(ready) then error("selection continuation failed", 0) end
  end
end

function selection.watch(callback, copy_fallback)
  if type(callback) ~= "function" then error("expected a selection callback", 2) end
  if copy_fallback ~= nil and type(copy_fallback) ~= "boolean" then error("expected a boolean", 2) end
  if not island or worker or closed then return nil, "unavailable" end
  if not listening then
    island.on(event, drain)
    island.on("unload", function() closed = true; cancel() end)
    listening = true
  end
  local active, err = native.start(copy_fallback == true)
  if not active then return nil, err end
  worker, changed = active, callback
  return function()
    if active == worker then cancel() end
  end
end

function selection.current(token, ready)
  if ready ~= nil and type(ready) ~= "function" then error("expected a selection callback", 2) end
  if not worker or not current or token ~= current then return false end
  local valid = native.current(worker, token)
  -- 复核期间只保留一次续办。换选区时由 reset 丢弃，不靠延时猜测复核完成时间。
  if ready then resume = valid == nil and ready or nil end
  return valid
end

function selection.read(token, callback, cursor)
  if type(callback) ~= "function" then error("expected a selection read callback", 2) end
  -- Lua 只认已发布的令牌，原生层在受理请求时一并核对前台和令牌。
  if pending or not current or token ~= current or not native.request(worker, token, cursor) then
    return nil, "unavailable"
  end
  local function stop()
    if revoke ~= stop then return end
    native.abort(worker)
    reset()
  end
  pending, revoke = callback, stop
  -- 唤醒可能被淘汰或外部进程无响应。超时只撤销，避免计时器越过已排队的关闭事件交付原文。
  timer = island.after(1500, function()
    if revoke ~= stop then return end
    timer = nil
    native.abort(worker)
    finish(nil, "unavailable")
  end)
  return stop
end

return selection
