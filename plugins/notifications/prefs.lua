-- 常用设置、按应用分流和有序内容规则。
local apps = require "island.apps"
local f = require "island.forms"
local inbox = require "inbox"
local model = require "model"
local rules = require "rules"

local prefs = island.prefs

local P = {}

local status_labels = {
  starting = "连接中",
  ready = "接收中",
  standby = "其他插件优先",
  denied = "Windows 未授权",
  unavailable = "监听不可用",
}

local custom_modes = {
  { value = "quiet", label = "轻提示" },
  { value = "inbox", label = "仅收件箱" },
  { value = "ignore", label = "忽略" },
}
local mode_options = { { value = "default", label = "常规横幅" }, unpack(custom_modes) }
local filter_options = { { value = "all", label = "全部方式" }, unpack(mode_options) }

local action_labels = {
  ignore = "忽略",
  inbox = "仅收件箱",
  quiet = "轻提示",
  banner = "始终横幅",
}

local scope_labels = {
  any = "标题或正文",
  title = "仅标题",
  body = "仅正文",
  app = "应用名/AUMID",
}

local function collect_app_entries()
  local seen, list = {}, {}
  local function add(source)
    if not source or source == "" or source == "*" or seen[source] then return end
    seen[source] = true
    list[#list + 1] = {
      source = source,
      name = model.friendly_source_name(source),
      mode = rules.app_mode(source),
      status = model.sources[source],
    }
  end
  for source in pairs(model.sources) do add(source) end
  for source in pairs(model.known_apps) do add(source) end
  for source in pairs(model.runtime_modes) do add(source) end
  if type(model.cfg.app_rules) == "table" then
    for source in pairs(model.cfg.app_rules) do add(source) end
  end
  table.sort(list, function(a, b)
    local a_custom = a.mode ~= "default"
    local b_custom = b.mode ~= "default"
    if a_custom ~= b_custom then return a_custom end
    if a.name ~= b.name then return a.name < b.name end
    return a.source < b.source
  end)
  return list
end

local function count_enabled_rules(ctx)
  local list = ctx and ctx.settings and ctx.settings.rules or model.cfg.rules
  if type(list) ~= "table" then return 0 end
  local n = 0
  for i = 1, #list do
    if type(list[i]) == "table" and list[i].enabled ~= false then
      n = n + 1
    end
  end
  return n
end

local function render_summary(ctx)
  local global_state = model.sources["*"]
  local state_text = global_state and (status_labels[global_state] or global_state) or "未开启"
  local state_tone = global_state == "ready" and "positive"
      or (global_state == "denied" or global_state == "unavailable") and "destructive"
      or "warning"

  return prefs.summary_strip {
    items = {
      { label = "系统通知", value = state_text, tone = state_tone, icon = "Bell" },
      { label = "待处理", value = tostring(#model.pending), tone = #model.pending > 0 and "accent" or "neutral", icon = "History" },
      { label = "已发现应用", value = tostring(#collect_app_entries()), icon = "List" },
      { label = "已启用规则", value = tostring(count_enabled_rules(ctx)), icon = "Search" },
    },
  }
end

local function render_status_help()
  local global_state = model.sources["*"]
  if not global_state then
    return prefs.callout {
      tone = "warning",
      title = "尚未接收系统通知",
      message = "请在上方开启「接收所有应用的系统通知」。",
    }
  elseif global_state == "denied" or global_state == "unavailable" then
    return prefs.callout {
      tone = "destructive",
      title = global_state == "denied" and "Windows 未授予通知访问权限" or "暂时无法读取通知中心",
      message = "检查 Windows 通知权限后，重新开启通知接收。",
    }
  end
end

local function render_inbox()
  return prefs.section {
    title = "收件箱",
    description = "清空只移除岛上的待处理通知，Windows 通知中心仍保留原记录。",
    actions = {
      prefs.action { label = "清空收件箱", icon = "Delete", disabled = #model.pending == 0, on_click = inbox.clear },
    },
    children = { prefs.setting { key = "keep_inbox" } },
  }
end

local function render_inbox_warning(ctx)
  if ctx.settings.keep_inbox ~= false then return end
  local affected = ctx.settings.suppress_foreground ~= false and "前台静默和「仅收件箱」" or "「仅收件箱」"
  return prefs.callout {
    tone = "warning",
    title = "收件箱已关闭",
    message = affected .. "的通知不会在岛上显示。要保留这些通知，请在「通知设置」开启「保留待处理通知」。",
  }
end

local function render_alerts(ctx)
  return prefs.section {
    title = "显示与提醒",
    children = {
      prefs.setting { key = "content" },
      prefs.setting { key = "extract_code", disabled = ctx.settings.content == "source" },
      prefs.setting { key = "suppress_foreground" },
      prefs.setting { key = "merge_burst" },
    },
  }
end

local function render_windows(ctx, state)
  return prefs.row {
    icon = "QuietHours",
    title = "避免重复弹窗",
    description = state.windows_error or "在 Windows 中开启勿扰模式，或只关闭应用的通知横幅，保留「在通知中心显示通知」。",
    trailing = prefs.action {
      label = "Windows 通知设置", icon = "Settings",
      on_click = function()
        state.windows_error = nil
        if not apps.open_notification_settings() then
          state.windows_error = "请手动打开 Windows「设置 → 系统 → 通知」。"
        end
        ctx.session:set {}
      end,
    },
  }
end

local function render_apps(ctx, state)
  local entries = collect_app_entries()
  local query = (state.query or ""):lower()
  local filter_mode = state.filter_mode or "all"
  local app_rows = {}

  for _, entry in ipairs(entries) do
    local match_mode = filter_mode == "all" or entry.mode == filter_mode
    local match_query = query == ""
        or entry.name:lower():find(query, 1, true) ~= nil
        or entry.source:lower():find(query, 1, true) ~= nil
    if match_mode and match_query then
      local target = entry.source
      local status = entry.status ~= "ready" and status_labels[entry.status]
      app_rows[#app_rows + 1] = prefs.row {
        id = "app:" .. target,
        title = entry.name,
        description = target ~= entry.name and target or nil,
        badge = status and prefs.badge { text = status } or nil,
        trailing = prefs.select {
          id = "mode:" .. target,
          value = entry.mode,
          options = mode_options,
          on_change = function(next_mode) model.on_apply_app_mode(target, next_mode) end,
        },
      }
    end
  end

  return prefs.stack {
    id = "apps_root",
    children = {
      prefs.filter_bar {
        children = {
          prefs.text {
            id = "search_apps",
            value = state.query or "",
            placeholder = "搜索应用名称或应用 ID",
            on_change = function(val)
              state.query = type(val) == "string" and val or ""
              ctx.session:set {}
            end,
          },
          prefs.select {
            id = "filter_mode",
            value = filter_mode,
            options = filter_options,
            on_change = function(val)
              state.filter_mode = type(val) == "string" and val or "all"
              ctx.session:set {}
            end,
          },
        },
      },
      prefs.section {
        title = "应用提醒方式",
        description = "已调整的应用排在前面。「忽略」只会拦截和移除未命中内容规则的通知。",
        children = #app_rows > 0 and app_rows or {
          prefs.empty {
            icon = "Bell",
            title = #entries == 0 and "暂无应用" or "没有匹配的应用",
            description = #entries == 0 and "收到通知后，来源应用会自动出现在这里。"
              or "试试清空搜索词或更换提醒方式。",
          },
        },
      },
      prefs.section {
        title = "手动添加应用",
        description = "可用 PowerShell 的 Get-StartApps 查询应用 ID（AUMID）。",
        collapsible = true,
        children = {
          prefs.text {
            id = "manual_aumid",
            value = state.manual_aumid or "",
            placeholder = "例如 MSEdge 或 Microsoft.Todos_8wekyb3d8bbwe!App",
            validation_error = state.manual_error,
            on_change = function(val)
              state.manual_aumid = type(val) == "string" and val or ""
              state.manual_error = nil
              ctx.session:set {}
            end,
          },
          prefs.filter_bar { children = {
            prefs.select {
              id = "manual_mode", value = state.manual_mode, options = custom_modes,
              on_change = function(mode) state.manual_mode = mode; ctx.session:set {} end,
            },
            prefs.action {
              label = "添加规则", icon = "Add",
              on_click = function()
                local source = model.clean_single_line(state.manual_aumid)
                if not model.is_valid_aumid(source) then
                  state.manual_error = "请输入有效的应用 ID，不支持通配符、相对路径或网址。"
                  ctx.session:set {}
                  return
                end
                state.manual_aumid, state.manual_error = "", nil
                state.query, state.filter_mode = "", "all"
                model.ensure_app_resolved(source)
                model.on_apply_app_mode(source, state.manual_mode)
              end,
            },
          } },
        },
      },
    },
  }
end

local function current_test_sample()
  if model.last_sample then
    return model.last_sample
  end
  return {
    source = "MSEdge",
    app_label = "Microsoft Edge",
    title = "【商城推送】限时特惠活动开启",
    body = "全场满减优惠券即将到期，点击查看详情",
  }
end

local function build_rules_entities()
  local editor = f.form {
    title = "编辑内容规则",
    fields = {
      f.text("name", "规则名称", {
        required = true,
        placeholder = "例如：忽略促销通知",
      }),
      f.select("kind", "匹配方式", {
        default = "keyword",
        options = {
          { value = "keyword", label = "关键词" },
          { value = "regex", label = "正则表达式" },
        },
      }),
      f.select("scope", "匹配范围", {
        default = "any",
        options = {
          { value = "any", label = "标题或正文" },
          { value = "title", label = "仅标题" },
          { value = "body", label = "仅正文" },
          { value = "app", label = "应用名或 AUMID" },
        },
      }),
      f.textarea("pattern", "匹配内容", {
        required = true,
        placeholder = "关键词用 | 或换行分隔，匹配任意一个即可，如 促销|优惠券\n正则示例：\\b(P0|URGENT)\\b",
        validate = function(value, values)
          return rules.validate_pattern(values.kind or "keyword", value)
        end,
      }),
      f.select("action", "匹配后", {
        default = "ignore",
        options = {
          { value = "ignore", label = action_labels.ignore },
          { value = "inbox", label = action_labels.inbox },
          { value = "quiet", label = action_labels.quiet },
          { value = "banner", label = action_labels.banner },
        },
      }),
      f.text("source_filter", "限定应用（可选）", {
        default = "",
        placeholder = "输入应用名称或 ID 的一部分，留空匹配所有应用",
      }),
      f.toggle("case_sensitive", "区分大小写", { default = false }),
      f.toggle("invert", "仅在不匹配时触发", { default = false }),
      f.toggle("time_limit", "限定时间段", { default = false }),
      f.time_picker("time_start", "开始时间", {
        default = "23:00",
        visible_when = { time_limit = true },
        validate = function(v) return rules.validate_hhmm(v) end,
      }),
      f.time_picker("time_end", "结束时间", {
        default = "08:00",
        visible_when = { time_limit = true },
        validate = function(v) return rules.validate_hhmm(v) end,
      }),
    },
    test = function(values)
      local candidate = rules.normalize_rule {
        id = values.id or "draft_preview",
        enabled = true,
        name = values.name,
        kind = values.kind,
        scope = values.scope,
        pattern = values.pattern,
        case_sensitive = values.case_sensitive,
        invert = values.invert,
        source_filter = values.source_filter,
        time_limit = values.time_limit,
        time_start = values.time_start,
        time_end = values.time_end,
        action = values.action,
      }
      return candidate ~= nil and rules.match_rule(candidate, current_test_sample(), os.date("%H:%M"))
    end,
  }
  editor.test_labels = { "测试规则", "样本匹配", "样本不匹配" }

  return f.entities {
    key = "rules",
    title = "匹配规则",
    add_label = "添加规则",
    searchable = true,
    toggleable = true,
    batch = true,
    reorderable = true,
    editor = editor,
    item = function(v)
      local kind_tag = v.kind == "regex" and "正则" or "关键词"
      local scope_tag = scope_labels[v.scope or "any"] or "标题或正文"
      local act_tag = action_labels[v.action] or action_labels.ignore
      local expr = model.clean_single_line(v.pattern or "")
      -- 由宿主按实际宽度省略，按字节截断会破坏混排中文，搜索也会漏掉后半段。
      local parts = {
        act_tag,
        kind_tag,
        (v.invert and "非 " or "") .. scope_tag,
      }
      if type(v.source_filter) == "string" and model.clean_single_line(v.source_filter) ~= "" then
        parts[#parts + 1] = "限 " .. model.clean_single_line(v.source_filter)
      end
      if v.time_limit then
        parts[#parts + 1] = (v.time_start or "23:00") .. "–" .. (v.time_end or "08:00")
      end
      if expr ~= "" then
        parts[#parts + 1] = "「" .. expr .. "」"
      end
      return {
        title = model.non_empty(v.name) or "未命名规则",
        subtitle = table.concat(parts, " · "),
        icon = v.action == "banner" and "Bell"
            or v.action == "quiet" and "QuietHours"
            or v.action == "inbox" and "History"
            or "Dismiss",
      }
    end,
  }
end

local function render_rules_intro()
  local sample = model.last_sample
  local sample_hint = sample
      and ("「测试规则」使用 " .. sample.app_label .. " 最近的一条通知。")
      or "「测试规则」使用内置的优惠券通知。"
  return prefs.callout {
    tone = "neutral",
    title = "只执行第一条匹配的规则",
    message = "内容规则优先于应用规则，包括「忽略」。清空搜索后可拖动排序。" .. sample_hint,
  }
end

function P.mount()
  return function(ctx)
    model.prefs_session = ctx.session
    model.prefs_config = ctx.config
    rules.flush_runtime_modes(ctx.config)

    local local_state = { manual_mode = "quiet" }

    local page_mount = f.page {
      tabs = {
        {
          id = "overview",
          title = "通知设置",
          children = {
            render_summary, render_status_help, render_inbox, render_inbox_warning, render_alerts,
            function(c) return render_windows(c, local_state) end,
          },
        },
        {
          id = "apps",
          title = "应用规则",
          children = {
            render_inbox_warning,
            function()
              if next(model.runtime_modes) then
                return prefs.callout { tone = "warning", title = "部分更改仅在本次运行生效",
                  message = "未能保存应用规则，请重新打开设置重试。" }
              end
            end,
            function(c) return render_apps(c, local_state) end,
          },
        },
        {
          id = "rules",
          title = "内容规则",
          children = { render_inbox_warning, render_rules_intro, build_rules_entities() },
        },
      },
      close = function()
        model.prefs_session = nil
        model.prefs_config = nil
      end,
    }
    return page_mount(ctx)
  end
end

return P
