local native, event = ...
local shortcuts = {}

local worker
local listening, closed = false, false
local callbacks = {}

local function check_text(value, what)
  if type(value) ~= "string" or value == "" or value:find("%z") then
    error("expected a non-empty " .. what .. " string", 3)
  end
end

function shortcuts.close()
  if worker then native.cancel(worker) end
  worker = nil
  callbacks = {}
end

local function drain()
  if not worker then return end
  local items = native.poll(worker)
  if not items then return end
  for i = 1, #items do
    local item = items[i]
    local waiting = callbacks[item.path]
    callbacks[item.path] = nil
    if waiting then
      for j = 1, #waiting do
        local ok, err = pcall(waiting[j], item)
        if not ok then
          local msg = tostring(err)
          if msg:find("C++ exception", 1, true) then
            error(err, 0)
          elseif island and island.log and island.log.error then
            island.log.error("island.shortcuts icon callback failed: " .. msg)
          end
        end
      end
    end
  end
end

function shortcuts.icon(path, fn)
  check_text(path, "path")
  if type(fn) ~= "function" then
    error("expected an icon callback", 2)
  end
  if not island or closed then return false end
  if not listening then
    island.on(event, drain)
    island.on("unload", function()
      closed = true
      shortcuts.close()
    end)
    listening = true
  end
  if not worker then
    local started = native.start()
    if not started then return false end
    worker = started
  end
  local waiting = callbacks[path]
  if waiting then
    waiting[#waiting + 1] = fn
    return true
  end
  callbacks[path] = { fn }
  if not native.enqueue(worker, path) then
    callbacks[path] = nil
    return false
  end
  return true
end

function shortcuts.open(target)
  check_text(target, "target")
  return native.open(target)
end

function shortcuts.path_kind(path)
  check_text(path, "path")
  return native.path_kind(path)
end

return shortcuts
