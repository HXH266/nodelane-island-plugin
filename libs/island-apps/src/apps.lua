local native, event = ...
local apps = {}

local worker
local listening, closed = false, false
local cache, cache_order = {}, {}
local callbacks = {}
local MAX_CACHE = 128
local RETRY_SECONDS = 120

local function remember(source, entry)
  if not cache[source] then
    if #cache_order >= MAX_CACHE then
      local oldest = table.remove(cache_order, 1)
      if oldest then cache[oldest] = nil end
    end
    cache_order[#cache_order + 1] = source
  end
  cache[source] = entry
end

function apps.close()
  if worker then native.cancel(worker) end
  worker = nil
  callbacks = {}
end

local function drain()
  if not worker then return end
  local items = native.poll(worker)
  if not items then return end
  local now = os.time()
  for i = 1, #items do
    local item = items[i]
    local source = item.source
    local ok = item.name ~= nil or item.icon ~= nil
    local info = { source = source, name = item.name, icon = item.icon }
    remember(source, { info = info, ok = ok, at = now })
    local waiting = callbacks[source]
    callbacks[source] = nil
    if waiting then
      for j = 1, #waiting do
        local ok_cb, err = pcall(waiting[j], info)
        if not ok_cb then
          local msg = tostring(err)
          if msg:find("C++ exception", 1, true) then
            error(err, 0)
          elseif island and island.log and island.log.error then
            island.log.error("island.apps resolve callback failed: " .. msg)
          end
        end
      end
    end
  end
end

function apps.verification_code(text)
  if type(text) ~= "string" then error("expected UTF-8 text", 2) end
  if text == "" then return nil end
  return native.verification_code(text)
end

function apps.regex_match(pattern, text, case_sensitive)
  if type(pattern) ~= "string" or pattern:find("%z") then
    error("expected a UTF-8 regex pattern", 2)
  end
  if type(text) ~= "string" or text:find("%z") then
    error("expected UTF-8 text", 2)
  end
  if case_sensitive ~= nil and type(case_sensitive) ~= "boolean" then
    error("expected an optional boolean case_sensitive", 2)
  end
  return native.regex_match(pattern, text, case_sensitive == true)
end

function apps.is_foreground(source, app_name)
  if type(source) ~= "string" or source == "" or source:find("%z") then
    error("expected a non-empty AUMID string", 2)
  end
  if app_name ~= nil and (type(app_name) ~= "string" or app_name:find("%z")) then
    error("expected an optional UTF-8 app_name", 2)
  end
  return native.is_foreground(source, app_name) == true
end

function apps.activate(source, app_name)
  if type(source) ~= "string" or source == "" or source:find("%z") then
    error("expected a non-empty AUMID string", 2)
  end
  if app_name ~= nil and (type(app_name) ~= "string" or app_name:find("%z")) then
    error("expected an optional UTF-8 app_name", 2)
  end
  return native.activate(source, app_name)
end

function apps.open_notification_settings()
  return native.open_notification_settings() == true
end

function apps.resolve(source, fn)
  if type(source) ~= "string" or source == "" or source:find("%z") then
    error("expected a non-empty AUMID string", 2)
  end
  if type(fn) ~= "function" then
    error("expected a resolve callback", 2)
  end
  local hit = cache[source]
  if hit and (hit.ok or (os.time() - hit.at) < RETRY_SECONDS) then
    fn(hit.info)
    return true
  end
  if not island or closed then return false end
  if not listening then
    island.on(event, drain)
    island.on("unload", function()
      closed = true
      apps.close()
    end)
    listening = true
  end
  if not worker then
    local started = native.start()
    if not started then return false end
    worker = started
  end
  local waiting = callbacks[source]
  if waiting then
    waiting[#waiting + 1] = fn
    return true
  end
  callbacks[source] = { fn }
  if not native.enqueue(worker, source) then
    callbacks[source] = nil
    return false
  end
  return true
end

return apps
