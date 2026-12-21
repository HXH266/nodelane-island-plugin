-- 岛上界面：收起胶囊与按分组翻页的图标网格。只读取模型快照，不发起网络或系统请求。
local ui, p = island.ui, require "island.presentation"

local M = {}

local ACCENT = "#FF9F0A"
local ALL_APPS = "\238\156\157" -- U+E71D，Win10/11 共有的应用网格字形
local ICON_PATH = "quick-shortcuts.store/icon.png"
local BODY_WIDTH = 432
local ICON_SIZE = 40
local TILE_GAP = 6
local ROW_GAP = 4
local NAMED_TILE_HEIGHT = 66
local PLAIN_TILE_HEIGHT = 50

local function brand_icon(size, key)
  local ok, view = pcall(ui.image, ICON_PATH, { key = key, size = size, fit = "contain" })
  if ok and view then return view end
  return ui.symbol(ALL_APPS, { key = key, size = math.floor(size * 0.82), color = ACCENT })
end

local ITEM_SYMBOLS = {
  url = "Globe",
  file = "Document",
  folder = "Folder",
  shortcut = ALL_APPS,
  app = ALL_APPS,
}

local ITEM_TINTS = {
  url = "#64B5FF",
  file = "#C7D0E0",
  folder = "#FFD479",
  shortcut = "#FFB86C",
  app = "#FFB86C",
}

local function placeholder(item, size)
  local glyph = ITEM_SYMBOLS[item.kind] or ALL_APPS
  local tint = ITEM_TINTS[item.kind] or "#C7D0E0"
  return ui.zstack {
    frame = { w = size, h = size },
    align = "center",
    ui.canvas(size, size, function(g)
      g:rect(0, 0, size, size, { corner = math.floor(size * 0.24), color = "#FFFFFF14" })
    end, { key = "ph-bg:" .. item.id }),
    ui.symbol(glyph, { key = "ph-fg:" .. item.id, size = math.floor(size * 0.5), color = tint }),
  }
end

local function emoji_tile(item, size)
  return ui.zstack {
    frame = { w = size, h = size },
    align = "center",
    ui.canvas(size, size, function(g)
      g:rect(0, 0, size, size, { corner = math.floor(size * 0.24), color = "#FFFFFF1F" })
    end, { key = "emoji-bg:" .. item.id }),
    ui.text(item.icon_emoji, { key = "emoji-fg:" .. item.id, style = "title", transition = "none" }),
  }
end

local function icon_view(item, entry, size)
  if item.icon_mode == "emoji" and item.icon_emoji ~= "" then
    return emoji_tile(item, size)
  end
  if entry and entry.status == "ok" and entry.bytes then
    -- 自定义图片或站点图标可能超出宿主支持范围，解码失败时退回占位图标。
    local ok, view = pcall(ui.image, { bytes = entry.bytes }, {
      key = "icon:" .. item.id,
      size = size,
      corner = math.floor(size * 0.22),
      fit = "contain",
    })
    if ok and view then return view end
  end
  return placeholder(item, size)
end

local function tile(item, entry, hooks, width)
  local show_names = hooks.model.show_names()
  local body = {
    align = "center",
    spacing = 3,
    frame = { w = "fill" },
    padding = { top = 4, bottom = 2, left = 2, right = 2 },
  }
  body[#body + 1] = icon_view(item, entry, ICON_SIZE)
  if show_names then
    -- 用 max_w 而非固定 w：短名称保持自身宽度，才能被上方居中的 vstack 对齐到图标正下方。
    body[#body + 1] = ui.text(item.name, {
      key = "name:" .. item.id,
      style = "caption",
      frame = { max_w = width - 4 },
      truncate = "tail",
    })
  end
  return ui.button(ui.vstack(body), function()
    hooks.open(item)
  end, {
    key = "tile:" .. item.id,
    accessible_name = "打开 " .. item.name,
    frame = { w = width, h = show_names and NAMED_TILE_HEIGHT or PLAIN_TILE_HEIGHT },
    shrink = false,
  })
end

local function build_page(page, hooks)
  local columns = hooks.model.columns()
  local tile_width = math.floor((BODY_WIDTH - (columns - 1) * TILE_GAP) / columns)
  local stack = {
    key = page.key,
    spacing = ROW_GAP,
    align = "start",
    frame = { w = "fill", h = 140 },
  }
  for first = 1, #page.items, columns do
    local row = { spacing = TILE_GAP, align = "center", frame = { w = "fill" } }
    for i = first, math.min(first + columns - 1, #page.items) do
      local item = page.items[i]
      row[#row + 1] = tile(item, hooks.model.icon(item), hooks, tile_width)
    end
    stack[#stack + 1] = ui.hstack(row)
  end
  return ui.vstack(stack)
end

function M.build(state, hooks)
  local compact = {
    leading = ui.hstack { frame = { w = "fit" }, spacing = 0, brand_icon(24, "compact-icon") },
  }
  local minimal = brand_icon(22, "minimal-icon")
  local pages = hooks.model.pages()
  if #pages == 0 then
    local add = ui.button(ui.text("添加"), island.open_settings, {
      key = "empty-settings",
      accent = ACCENT,
      accessible_name = "打开设置添加快捷方式",
      frame = { w = 68, h = 36 },
    })
    return {
      accent = ACCENT,
      compact = compact,
      minimal = minimal,
      expanded = {
        size = "s",
        leading = brand_icon(32, "empty-icon"),
        center = p.titles("快捷打开", "还没有快捷方式"),
        trailing = add,
      },
    }
  end

  local page_no = math.max(1, math.min(#pages, math.floor(tonumber(state.page) or 1)))
  local page = pages[page_no]
  local notice = type(state.notice) == "string" and state.notice ~= "" and state.notice or nil
  local subtitle
  if notice then
    subtitle = notice
  elseif #pages > 1 then
    local label = page.group_name
    if page.chunks > 1 then label = label .. " (" .. page.chunk .. "/" .. page.chunks .. ")" end
    subtitle = label .. " · 第 " .. page_no .. "/" .. #pages .. " 页"
  else
    subtitle = page.group_name .. " · " .. page.total_in_group .. " 项"
  end

  local refresh = ui.button(ui.symbol("Refresh", { size = 16 }), hooks.refresh, {
    key = "refresh",
    accessible_name = "刷新全部图标",
    frame = { w = 36, h = 36 },
  })
  local settings = ui.button(ui.symbol("Settings", { size = 17 }), island.open_settings, {
    key = "settings",
    accessible_name = "管理快捷方式与分组",
    frame = { w = 36, h = 36 },
  })

  local bottom
  if #pages > 1 then
    local pager = {
      key = "pages",
      initial_page = page_no,
      on_change = function(next_page)
        hooks.set_page(next_page)
      end,
    }
    for i = 1, #pages do
      pager[#pager + 1] = build_page(pages[i], hooks)
    end
    bottom = ui.pager(pager)
  else
    bottom = build_page(page, hooks)
  end

  return {
    accent = ACCENT,
    compact = compact,
    minimal = minimal,
    expanded = {
      size = "xl",
      leading = brand_icon(34, "app-icon"),
      center = p.titles("快捷打开", subtitle),
      trailing = ui.hstack { spacing = 6, refresh, settings },
      bottom = bottom,
    },
  }
end

return M
