--[[
==IslandPlugin==
@id          ocr
@name        截图识别
@description 框选屏幕，用本机 PP-OCRv6 识别文字并自动复制到剪贴板。
@version     0.1.4
@author      NodeLane
@api         1
@min_host    0.4.10
@tags        效率 OCR
@icon        ocr.store/icon.png
==/IslandPlugin==

==Commands==
capture = { label = "框选识别并复制", description = "拖动框选屏幕文字并复制到剪贴板，Esc 或右键取消。缺少模型时显示下载入口。" }
==/Commands==

==Settings==
[size]
type = "select"
label = "模型规格"
default = "tiny"
style = "dropdown"
options = [
  { value = "tiny", label = "Tiny · 轻量 · 6.3 MB" },
  { value = "small", label = "Small · 均衡 · 31.2 MB" },
  { value = "medium", label = "Medium · 精度优先 · 138.7 MB" },
]

[models]
type = "text"
label = "模型目录"
description = "留空使用 %LOCALAPPDATA%\\Island\\ocr\\models，也可填写本机文件夹的完整路径。"
default = ""
==/Settings==

==Channels==
[default]
kind = "activity"
label = "截图识别"
description = "点击图标框选识别。主岛显示模型下载和识别进度。"
resident = "always"

[feedback]
kind = "alert"
label = "识别结果"
level = "banner"
description = "提示已复制的字数、空选区或失败原因。通知中不显示识别原文。"
==/Channels==
]]
local worker, view = require "worker", require "view"
local clipboard, prefs = require "island.clipboard", island.prefs
local names = { tiny = "Tiny", small = "Small", medium = "Medium" }
local errors = {
  [1] = "请检查插件运行库",
  [4] = "下载失败，请检查网络",
  [5] = "请检查文件占用或目录权限",
  [6] = "下载文件校验失败",
  [7] = "无法截取该区域",
  [8] = "模型推理失败",
  [9] = "内容过多，请缩小选区",
  timeout = "操作超时，请重试",
}
local cfg, actions = island.settings, {}
local act, session, current, problem, notice, pending, hint, hint_timer
local ready, partial = false, false

local function model()
  local name = names[cfg.size]
  local m = { ready = ready, error = problem, hint = hint, busy = current ~= nil }
  if current and current.total then
    m.value = current.done / current.total
    m.percent = math.floor(m.value * 100) .. "%"
  end
  if current and current.mode == "ensure-models" then
    m.cancel, m.download = "取消下载", true
    m.title, m.detail = "正在准备 " .. name, "正在检查本地模型"
    if current.total then
      m.title = name .. (current.stage == 1 and " · 下载检测模型" or " · 下载识别模型")
      m.detail = ("%.1f / %.1f MB"):format(current.done / 1e6, current.total / 1e6)
    end
  elseif current and current.mode == "select-region" then
    m.scanning, m.cancel = current.stage ~= nil, "取消识别"
    m.title, m.detail = "拖动框选文字", m.scanning and name or "Esc 或右键取消"
    if current.total then
      m.title = ("识别中 · %d/%d 行"):format(current.done, current.total)
      m.percent = "识别中 " .. m.percent
    elseif m.scanning then
      m.title = current.stage == 1 and "正在加载模型" or "正在定位文字"
    end
  elseif current then
    m.title = current.mode == "check" and "正在检查模型" or "正在删除模型"
    m.detail = "PP-OCRv6 · " .. name
  elseif not ready then
    m.title = problem or (hint and hint.title) or (partial and "模型不完整" or "需要下载模型")
    m.detail = "PP-OCRv6 · " .. name
    m.action = problem and not partial and "重试下载" or "下载模型"
  else
    m.title = hint and hint.title or "截图识别"
    m.detail = hint and hint.subtitle or name .. " · " .. (island.command_hotkey("capture") or "框选并复制")
  end
  return m
end

local function refresh()
  if act then
    act:set { model = model() }
  else
    act = island.activity {
      id = "main", channel = "default", accent = view.accent,
      state = { model = model() },
      view = function(s) return view.model(s.model, actions) end,
    }
  end
  if session and session:is_open() then session:set {} end
end

local function feedback(info, duration)
  if hint_timer then hint_timer:cancel() end
  hint = info
  hint_timer = island.after(duration, function()
    hint, hint_timer = nil, nil
    refresh()
  end)
  refresh()
end

local function dismiss()
  if pending then pending:cancel(); pending = nil end
  if notice then notice:dismiss(); notice = nil end
  if hint_timer then hint_timer:cancel(); hint_timer, hint = nil, nil end
end

local function recognized(code, text)
  if code == 2 then return refresh() end
  local result = {}
  if code ~= 0 then
    result.error = code == 3 and "模型缺失，请重新下载" or errors[code] or errors[1]
  elseif not text or not text:find("%S") or text:find("%z") then
    result.empty, result.error = true, "未识别到文字"
  else
    local ok, written = pcall(clipboard.write, text)
    -- 只统计非空白字符的 UTF-8 首字节，通知不保留识别原文。
    local _, chars = text:gsub("[^%s\128-\191]", "")
    local _, breaks = text:gsub("\n", "")
    result.copied, result.count, result.lines = ok and written == true, chars, breaks + 1
  end
  local info = view.feedback(result)
  feedback(info, 4500)
  -- 框选遮罩退出后宿主有 150 ms 的全屏防抖。立即复制和更新主岛，只延后横幅。
  pending = island.after(280, function()
    pending = nil
    notice = island.alert {
      id = "result", channel = "feedback", ttl = 5,
      accent = view.accent, view = view.notice(info),
    }
  end)
end

local function stop()
  local job = current
  current = nil
  if job and job.cancel then job.cancel() end
  dismiss()
end

local function run(mode, issue)
  if current then return end
  dismiss()
  local job = { mode = mode }
  current, problem = job, issue
  refresh()
  local function progress(stage, done, total)
    if current ~= job then return end
    job.stage = stage
    if total > 0 and done <= total then job.done, job.total = done, total end
    refresh()
  end
  local function finish(code, text, incomplete)
    if current ~= job then return end
    current, job.cancel = nil, nil
    if mode == "ensure-models" or mode == "delete-models" then
      if code ~= 0 then
        -- 两个文件可能只处理了一份。失败后按磁盘实况恢复操作入口，保留失败原因。
        local message = errors[code] or errors[1]
        return run("check", mode == "delete-models" and "删除失败，" .. message or message)
      end
      ready, partial = mode == "ensure-models", false
      return feedback({ title = ready and "模型已就绪" or names[cfg.size] .. " 模型已删除" }, 2200)
    end
    if mode == "check" or code == 3 then
      ready, partial = code == 0, incomplete
      if not ready and code ~= 3 then problem = problem or errors[code] or errors[1] end
    end
    if mode == "select-region" then return recognized(code, text) end
    refresh()
  end
  local cancel, err = worker.start(mode, cfg.size, cfg.models, progress, finish)
  job.cancel = cancel
  if not cancel then finish(err) end
end

function actions.capture()
  if ready then run("select-region") else island.open_settings() end
end
function actions.download() run("ensure-models") end
function actions.cancel()
  if not current then return end
  local mode = current.mode
  if mode ~= "ensure-models" and mode ~= "select-region" then return end
  stop()
  if mode == "ensure-models" then run("check") else refresh() end
end

island.commands {
  capture = function(ctx)
    if ready then actions.capture() else ctx:expand(act) end
  end,
}

island.preferences {
  mount = function(ctx)
    session = ctx.session
    return {
      -- 进度刷新会替换整页，命名动作让刷新前按下的取消按钮仍然有效。
      actions = { cancel = actions.cancel },
      close = function(s) if session == s then session = nil end end,
      view = function()
        local m, buttons, status = model(), {}
        if m.download then
          buttons[1] = prefs.action { label = "取消下载", on_click = "cancel" }
          status = prefs.progress { value = m.value or 0, tone = "accent",
            text = m.title .. (m.percent and " · " .. m.percent or ""), sub = m.detail }
        elseif m.scanning and m.value then
          status = prefs.progress { value = m.value, tone = "accent", text = m.title, sub = m.percent }
        elseif m.busy then
          status = prefs.loading { title = m.title }
        else
          if not ready then
            buttons[1] = prefs.action { label = m.action, icon = "Download", style = "primary", on_click = actions.download }
          end
          if ready or partial then
            -- 按下后若已切换规格或目录，旧页面的操作不能删到新目标。
            local target = cfg
            buttons[#buttons + 1] = prefs.action { label = "删除模型", icon = "Delete", style = "destructive",
              on_click = function() if cfg == target then run("delete-models") end end }
          end
          if m.error then
            status = prefs.status { text = m.error, tone = "destructive" }
          elseif ready then
            status = prefs.status { text = names[cfg.size] .. " 已就绪", icon = "Check", tone = "positive" }
          else
            status = prefs.status { text = m.title, tone = partial and "warning" or "neutral" }
          end
        end
        return prefs.page { tabs = { { id = "ocr", title = "截图识别", children = {
          prefs.section { title = "PP-OCRv6", description = "从 ModelScope 下载。删除仅移除当前目录下所选规格的检测和识别模型。",
            actions = buttons, children = { prefs.setting { key = "size" }, status, prefs.setting { key = "models" } } },
          prefs.key_value { label = "框选识别并复制", value = island.command_hotkey("capture") or "可在「快捷键」中绑定" },
        } } } }
      end,
    }
  end,
  preview = function(request)
    local info = view.feedback { copied = true, lines = 2, count = 28 }
    if request.kind == "alert" and request.channel == "feedback" then
      return { accent = view.accent, view = view.notice(info) }
    end
    if request.kind ~= "activity" or request.channel ~= "default" then return end
    return { accent = view.accent, view = view.model({
      ready = true, hint = info, title = info.title, detail = info.subtitle,
    }, actions) }
  end,
}

island.on("presentation", function(id, mode)
  -- 快捷键可独立改绑，展开时重新查询。
  if id == "main" and mode == "expanded" and ready and not current then refresh() end
end)
island.on("settings", function(settings)
  stop()
  cfg, ready, partial = settings, false, false
  run("check")
end)
island.on("unload", function()
  stop()
  if act then act:finish() end
end)
run("check")
