--[[
==IslandPlugin==
@id          translate
@name        划词翻译
@description 选中文字后点击光标旁的「译」，将选区发送给所选翻译服务
@version     0.1.10
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        translate.store/icon.png
==/IslandPlugin==

==Settings==
[provider]
type = "select"
label = "翻译服务"
description = "点击「译」才向所选服务发送选中文字，长文分段发送。Google 和微软使用免密钥的非官方接口，可能受限。"
default = "google"
style = "dropdown"
options = [
  { value = "google", label = "Google · 免密钥" },
  { value = "microsoft", label = "微软翻译 · 免密钥" },
  { value = "deepl", label = "DeepL API" },
]

[target]
type = "select"
label = "目标语言"
description = "翻译服务自动识别原文语言，译成这里选择的语言。"
default = "zh"
options = [{ value = "zh", label = "简体中文" }, { value = "en", label = "英语" }]

[deepl_key]
type = "secret_ref"
label = "DeepL API 密钥"
description = "仅 DeepL 需要，保存在本机 Windows 凭据库。"
default = ""

[copy_fallback]
type = "toggle"
label = "兼容取词（模拟复制）"
description = "部分软件无法直接读取选区时，点击「译」会尝试 Ctrl+C。会替换剪贴板，原文可能进入剪贴板历史或云同步。"
default = false
==/Settings==

==Channels==
[default]
label = "划词翻译"
description = "在光标旁显示「译」，点击展开译文。"
kind = "activity"
resident = "on_demand"
==/Channels==
]]
local p = require "island.presentation"
local selection = require "island.selection"
local clipboard = require "island.clipboard"
local http = require "island.http"
local json = require "island.json"
local utf8 = require "island.utf8"
local ui, cfg = island.ui, island.settings
local active

local function post_json(url, text, template, headers)
  local quoted = json.quote(text)
  if not quoted then return end
  headers = headers or {}
  headers["Content-Type"] = "application/json"
  return { url = url, method = "POST", headers = headers, body = template:format(quoted) }
end

local providers = {
  google = {
    name = "Google",
    request = function(text, target)
      local encoded = text:gsub("[^A-Za-z0-9_.~-]", function(b) return string.format("%%%02X", b:byte()) end)
      -- 使用表单 POST 对应的 at 参数；宿主发送同一表单时 gtx 返回 429。
      return {
        url = "https://translate.googleapis.com/translate_a/single?client=at&dt=t&dj=1",
        method = "POST",
        headers = { ["Content-Type"] = "application/x-www-form-urlencoded;charset=UTF-8" },
        body = "sl=auto&tl=" .. (target == "zh" and "zh-CN" or "en") .. "&q=" .. encoded,
      }
    end,
    parse = function(data)
      if type(data.sentences) ~= "table" then return end
      local parts, count = {}, 0
      for i, item in pairs(data.sentences) do
        if type(i) ~= "number" or type(item) ~= "table" then return end
        count = count + 1
        if type(item.trans) == "string" then
          parts[i] = item.trans
        elseif type(item.src_translit) == "string" then
          parts[i] = ""
        else
          return
        end
      end
      for i = 1, count do if not parts[i] then return end end
      return table.concat(parts), data.src
    end,
  },
  microsoft = {
    name = "微软翻译",
    request = function(text, target)
      -- Edge 接收字符串数组，留空 from 由服务识别源语言。每次只发一个完整段落。
      local to = target == "zh" and "zh-Hans" or "en"
      return post_json("https://edge.microsoft.com/translate/translatetext?from=&to=" .. to
        .. "&isEnterpriseClient=false", text, "[%s]")
    end,
    parse = function(data)
      local item = data[1]
      if type(item) ~= "table" or type(item.translations) ~= "table" then return end
      local result = item.translations[1]
      if type(result) == "table" then
        return result.text, type(item.detectedLanguage) == "table" and item.detectedLanguage.language
      end
    end,
  },
  deepl = {
    name = "DeepL", secret = "deepl_key",
    request = function(text, target, key)
      local host = key:sub(-3) == ":fx" and "api-free.deepl.com" or "api.deepl.com"
      return post_json("https://" .. host .. "/v2/translate", text,
        '{"text":[%s],"target_lang":"' .. (target == "zh" and "ZH-HANS" or "EN-US") .. '"}',
        { Authorization = "DeepL-Auth-Key " .. key })
    end,
    parse = function(data)
      local item = type(data.translations) == "table" and data.translations[1]
      if type(item) == "table" then return item.text, item.detected_source_language end
    end,
  },
}

local languages = { zh = "简体中文", en = "英语" }

local function language(source)
  if type(source) ~= "string" or #source > 12 then return "自动" end
  local code = source:match("^%a%a%a?$") or source:match("^(%a%a%a?)%-%a+$")
  if code then return languages[code:lower()] or code:upper() end
  return "自动"
end

local function result_size(job)
  if job.long or (#job.original > 36 and utf8.len(job.original) > 20) then return "xl" end
  local length = utf8.len(job.translated)
  if length > 72 then return "xl" end
  return (length <= 32 or #job.translated <= 40) and "m" or "l"
end

local function result(job)
  local mark = ui.text("译", { key = "mark", style = "title" })
  local provider = providers[cfg.provider].name
  local target = languages[cfg.target]
  local action, center, body, size
  if job.error then
    local hint = job.count > 0 and ("第 " .. (job.count + 1) .. " 段 · 点右侧续译") or provider .. " · 点右侧重试"
    center = p.titles(job.error, hint)
    action = ui.button(ui.symbol("Refresh"), job.resume, {
      key = "resume", accessible_name = job.count > 0 and "继续翻译" or "重新翻译",
    })
  else
    action = ui.button(ui.symbol(job.feedback == "已复制" and "Check" or "Copy"), job.copy, {
      key = "copy", accessible_name = "复制完整译文", disabled = not job.done,
    })
  end
  if job.count == 0 then
    center = center or p.titles(job.long and "正在翻译第 1 段…" or "正在翻译…", provider .. " · " .. target)
  else
    local pair = job.from .. " → " .. target
    size = result_size(job)
    local source = job.show_source
    local text = source and job.original or job.translated
    local next_view = source and "译" or "原"
    local toggle = ui.button(ui.text(next_view, { style = "label", transition = "none" }),
      job.toggle, { key = "toggle", accessible_name = "显示" .. next_view .. "文" })
    action = ui.hstack { spacing = p.gap.controls, toggle, action }
    if not center then
      local status = job.feedback or (not job.done and "已译 " .. job.count .. " 段 · 继续中")
      if size ~= "xl" and not source then
        center = ui.vstack { spacing = p.gap.title, align = "start",
          ui.text(status or pair .. " · " .. provider, { key = "pair", style = "subtitle", color = p.color.secondary }),
          ui.text(job.original, { key = "original", style = "label", lines = 2 }),
        }
      else
        center = p.titles(pair, status or provider .. (job.count > 1 and (" · 共 " .. job.count .. " 段") or ""))
      end
    end
    body = ui.scroll_text(text, { key = source and "source" or "translation", style = "title" })
  end
  return {
    compact = { leading = mark }, minimal = mark,
    expanded = {
      size = size or "s",
      leading = ui.text("译", { key = "mark", style = "kpi", color = p.color.accent, frame = { w = "fill" } }),
      center = center, bottom = body, trailing = action,
    },
  }
end

island.preview(function(request)
  if request.kind == "activity" and request.channel == "default" then
    local en = cfg.target == "en"
    local zh_text, en_text = "一只蓝色的风筝升起。", "A blue kite rises."
    local function preview() end
    return { view = result {
      count = 1, done = true, from = en and languages.zh or languages.en,
      original = en and zh_text or en_text, translated = en and en_text or zh_text,
      copy = preview, toggle = preview,
    }, accent = p.color.accent }
  end
end)

local function finish(dismiss)
  local job = active
  active = nil
  if not job then return end
  if job.cancel then job.cancel() end
  job.key, job.cancel, job.part, job.cursor, job.original, job.translated = nil
  if dismiss then job.handle:dismiss() end
end

local function on_selection(token)
  if active and active.token == token then return end
  finish(true)
  if not token then return end
  local provider = providers[cfg.provider]
  local job = { token = token, original = "", translated = "", count = 0 }
  active = job

  local function current(ready)
    if active ~= job then return false end
    local valid = selection.current(token, ready)
    if valid == false then finish(true) end
    return valid
  end
  local function update()
    job.handle:update { view = result(job) }
  end
  function job.toggle()
    if not current() then return end
    job.show_source, job.feedback = not job.show_source, nil
    update()
  end
  function job.copy()
    if not current() or not job.done then return end
    local ok, written = pcall(clipboard.write, job.translated)
    job.feedback = ok and written and "已复制" or "复制失败，请重试"
    update()
  end
  function job.resume()
    if job.cancel or job.done or not current(job.resume) then return end
    if job.error then job.error = nil; update() end
    local function fail(message)
      job.key, job.cancel, job.error = nil, nil, message
      update()
    end
    local function append(text, source)
      local part = job.part
      job.original = job.original .. part
      job.translated = job.translated .. (text or part)
      job.part, job.cancel, job.key = nil, nil, nil
      if text then
        local name = language(source)
        job.from = job.from and job.from ~= name and "多种语言" or name
        job.count = job.count + 1
      end
      job.done = not job.cursor
      if job.done and job.count == 0 then
        job.done, job.original, job.translated = false, "", ""
        return fail("请选择含文字的内容")
      end
      if job.count > 0 and (job.done or text) then update() end
      if job.cursor then job.resume() end
    end
    local function received(reply, err)
      if not current(function() received(reply, err) end) then return end
      if err == "timeout" then return fail("请求超时") end
      if not reply then return fail("连接失败，请检查网络") end
      if reply.status == 429 then return fail("请求受限，请稍后重试") end
      if provider.secret and reply.status == 456 then return fail("请检查翻译额度") end
      if provider.secret and (reply.status == 401 or reply.status == 403) then
        return fail("请检查偏好中的密钥")
      end
      if reply.status ~= 200 then return fail("服务不可用") end
      -- JSON 模块最多解码 1 MiB，在复制单段响应前先拒绝超限数据。
      if #reply.body > 1024 * 1024 then return fail("服务响应过大") end
      local data = json.decode(reply.body)
      local text, source
      if type(data) == "table" then text, source = provider.parse(data) end
      if type(text) ~= "string" or not text:find("%S") or text:find("%z") then
        return fail("译文无效")
      end
      -- 有的服务丢弃首尾空白，段间的缩进和换行以选区为准。
      local head, tail = job.part:match("^%s*"), job.part:reverse():match("^%s*"):reverse()
      if head ~= "" then text = head .. text:gsub("^%s+", "") end
      if tail ~= "" then text = text:reverse():gsub("^%s+", ""):reverse() .. tail end
      append(text, source)
    end
    local function send()
      if active ~= job then return end
      if not job.part:find("%S") then return append() end
      local request = provider.request(job.part, cfg.target, job.key)
      if not request then return fail("选区无效，请重新选择") end
      if not current(send) then return end
      job.key = nil
      local ok, stop = pcall(http.request_async, request, received)
      if not ok or not stop then return fail("请求失败") end
      job.cancel = stop
    end
    if provider.secret then
      local slot = cfg[provider.secret]
      local ok, value = pcall(island.secrets.get, slot ~= "" and slot or provider.secret)
      if not ok or not value or not value:match("^[!-~]+$") then return fail("请在偏好中配置密钥") end
      job.key = value
    end
    if job.part then return send() end
    job.cancel = selection.read(token, function(text, err, cursor)
      if current() == false then return end
      if err or not text then return fail("选区读取失败") end
      job.part, job.cursor, job.cancel = text, cursor, nil
      if cursor and not job.long then
        job.long = true
        update()
      end
      send()
    end, job.cursor)
    if not job.cancel then fail("选区读取失败") end
  end

  job.handle = island.transient {
    view = result(job), accent = p.color.accent,
    on_expand = job.resume,
    on_end = function() if active == job then finish(false) end end,
  }
end

local function listen()
  return assert(selection.watch(on_selection, cfg.copy_fallback == true), "无法监听文字选区，请重载插件")
end
local stop = listen()
island.on("settings", function(settings)
  finish(true)
  local restart = (settings.copy_fallback == true) ~= (cfg.copy_fallback == true)
  cfg = settings
  -- 兼容取词授权属于本次监听，切换时不能沿用旧手势或游标。
  if restart then stop(); stop = listen() end
end)
island.on("unload", function()
  stop()
  finish(false)
end)
