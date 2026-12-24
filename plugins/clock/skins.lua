-- 节日皮肤：按节日日期切换强调色、表盘/徽标配色与展开卡片的静态氛围装饰。
-- 只负责数据与纯绘制，不依赖视图状态；views.lua 传入 480×260 背景画布。
local M = {}

local DEFAULT_ACCENT = "#5AC8FA"

local function with_alpha(hex, ratio)
  if type(hex) ~= "string" or #hex < 7 then return "#FFFFFF22" end
  local base = (#hex >= 9 and tonumber(hex:sub(8, 9), 16)) or 255
  return hex:sub(1, 7) .. string.format("%02X", math.floor(base * ratio + 0.5))
end

local function disc(g, x, y, r, tint)
  g:rect(x - r, y - r, r * 2, r * 2, { corner = r, color = tint })
end

local function star_points(cx, cy, outer, inner, rotation)
  local pts = {}
  local start = (rotation or 0) - math.pi / 2
  for i = 0, 9 do
    local r = (i % 2 == 0) and outer or inner
    local a = start + i * math.pi / 5
    pts[#pts + 1] = { cx + r * math.cos(a), cy + r * math.sin(a) }
  end
  return pts
end

local function firework(g, cx, cy, r, color, count, width)
  for i = 0, count - 1 do
    local a = (i / count) * math.pi * 2
    local inner = (i % 2 == 0) and r * 0.28 or r * 0.52
    g:line(
      cx + inner * math.cos(a), cy + inner * math.sin(a),
      cx + r * math.cos(a), cy + r * math.sin(a),
      { width = width or 1, color = with_alpha(color, 0.34) }
    )
  end
end

local function snowflake(g, x, y, r, color)
  for i = 0, 2 do
    local a = i * math.pi / 3
    local dx, dy = r * math.cos(a), r * math.sin(a)
    g:line(x - dx, y - dy, x + dx, y + dy, { width = 0.9, color = with_alpha(color, 0.42) })
  end
  disc(g, x, y, 1.1, with_alpha(color, 0.6))
end

local function snow_dots(g, color, seed)
  local spots = {
    { 28, 22, 2.2 }, { 62, 44, 1.5 }, { 96, 18, 2.6 }, { 132, 52, 1.6 }, { 172, 26, 2.0 },
    { 216, 48, 1.4 }, { 262, 20, 2.2 }, { 318, 42, 1.6 }, { 356, 24, 2.0 }, { 392, 70, 1.8 },
    { 452, 92, 1.4 }, { 466, 132, 2.0 }, { 16, 78, 1.4 }, { 44, 118, 1.8 }, { 70, 148, 1.2 },
  }
  for i = 1, #spots do
    local s = spots[i]
    if (i + (seed or 0)) % 3 ~= 0 then
      disc(g, s[1], s[2], s[3], with_alpha(color, 0.32))
    else
      snowflake(g, s[1], s[2], s[3] + 2.2, color)
    end
  end
end

local function lantern(g, x, y, scale, body, trim)
  g:line(x, 0, x, y, { width = 1, color = with_alpha(trim, 0.32) })
  g:rect(x - 5 * scale, y - 1.5 * scale, 10 * scale, 2.6 * scale, { corner = 1.2, color = with_alpha(trim, 0.75) })
  g:rect(x - 7.5 * scale, y + 1 * scale, 15 * scale, 17 * scale, { corner = 6.5 * scale, color = with_alpha(body, 0.34) })
  g:rect(x - 3.4 * scale, y + 2 * scale, 1.8 * scale, 15 * scale, { corner = 0.9, color = with_alpha(trim, 0.32) })
  g:rect(x + 1.6 * scale, y + 2 * scale, 1.8 * scale, 15 * scale, { corner = 0.9, color = with_alpha(trim, 0.32) })
  g:rect(x - 4.5 * scale, y + 18 * scale, 9 * scale, 2.6 * scale, { corner = 1.2, color = with_alpha(trim, 0.72) })
  for i = -2, 2 do
    g:line(
      x + i * 1.4 * scale, y + 21 * scale,
      x + i * 1.9 * scale, y + 31 * scale,
      { width = 0.9, color = with_alpha(trim, 0.42) }
    )
  end
end

local function moon(g, x, y, r, color)
  disc(g, x, y, r + 6, with_alpha(color, 0.08))
  disc(g, x, y, r, with_alpha(color, 0.26))
  disc(g, x - r * 0.18, y - r * 0.12, r * 0.72, with_alpha("#FFF4D0", 0.16))
  disc(g, x + r * 0.28, y + r * 0.18, r * 0.2, with_alpha(color, 0.12))
  disc(g, x - r * 0.3, y + r * 0.26, r * 0.13, with_alpha(color, 0.12))
  disc(g, x + r * 0.12, y - r * 0.36, r * 0.1, with_alpha(color, 0.1))
end

local function stars(g, color, points)
  for i = 1, #points do
    local p = points[i]
    g:fill(star_points(p[1], p[2], p[3], p[3] * 0.36), { color = with_alpha(color, p[4] or 0.34) })
  end
end

local function waves(g, y, color)
  for row = 0, 1 do
    local base = y + row * 10
    for start = -20 + row * 24, 500, 56 do
      local pts = {}
      for i = 0, 12 do
        local x = start + i * 4
        pts[#pts + 1] = { x, base + math.sin(i * 0.9) * 3 }
      end
      g:path(pts, { width = 1.1, color = with_alpha(color, 0.22 - row * 0.07) })
    end
  end
end

local function leaf(g, x, y, length, angle, color)
  local dx, dy = math.cos(angle) * length, math.sin(angle) * length
  local px, py = -math.sin(angle) * length * 0.28, math.cos(angle) * length * 0.28
  g:fill({
    { x, y },
    { x + dx * 0.5 + px, y + dy * 0.5 + py },
    { x + dx, y + dy },
    { x + dx * 0.5 - px, y + dy * 0.5 - py },
  }, { color = with_alpha(color, 0.26) })
end

local function tree(g, x, y, scale, color, trim)
  g:rect(x - 2.4 * scale, y, 4.8 * scale, 9 * scale, { corner = 1, color = with_alpha(trim, 0.4) })
  for tier = 0, 2 do
    local top = y - (11 + tier * 9 + 11) * scale
    local half = (8 + tier * 5) * scale
    local bottom = y - (tier * 9) * scale
    g:fill({
      { x, top },
      { x + half, bottom },
      { x - half, bottom },
    }, { color = with_alpha(color, 0.30 - tier * 0.05) })
  end
  g:fill(star_points(x, y - 39 * scale, 4.2 * scale, 1.7 * scale), { color = with_alpha(trim, 0.55) })
end

local PAINT = {}

function PAINT.new_year(g, w, h, c)
  local primary, secondary = c.decor_primary or "#FFD479", c.decor_secondary or "#64B5FF"
  snow_dots(g, "#D9F2FF", 1)
  disc(g, 404, 58, 52, with_alpha(secondary, 0.07))
  firework(g, 404, 58, 30, primary, 14, 1)
  firework(g, 452, 110, 18, secondary, 10, 0.9)
  stars(g, primary, { { 372, 30, 3.4, 0.4 }, { 432, 26, 2.2, 0.34 }, { 462, 84, 2.6, 0.3 } })
  disc(g, 90, 120, 1.6, with_alpha(primary, 0.3))
  disc(g, 140, 88, 1.2, with_alpha(primary, 0.26))
end

function PAINT.spring(g, w, h, c)
  local primary, secondary = c.decor_primary or "#FFD479", c.decor_secondary or "#FF453A"
  disc(g, 448, 54, 62, with_alpha(secondary, 0.08))
  lantern(g, 396, 12, 1.0, secondary, primary)
  lantern(g, 444, 34, 0.78, secondary, primary)
  firework(g, 78, 46, 26, primary, 12, 1)
  firework(g, 118, 86, 15, secondary, 8, 0.9)
  stars(g, primary, { { 48, 28, 2.6, 0.36 }, { 152, 38, 2.2, 0.32 }, { 186, 72, 2.8, 0.3 } })
end

function PAINT.lantern(g, w, h, c)
  local primary, secondary = c.decor_primary or "#FFD479", c.decor_secondary or "#FF9F0A"
  moon(g, 440, 46, 25, primary)
  g:line(24, 20, 370, 10, { width = 1, color = with_alpha(primary, 0.22) })
  lantern(g, 342, 14, 0.62, secondary, primary)
  lantern(g, 374, 16, 0.54, secondary, primary)
  stars(g, primary, { { 60, 34, 2.4, 0.34 }, { 116, 22, 2.0, 0.3 }, { 176, 52, 2.8, 0.32 } })
end

function PAINT.dragon_boat(g, w, h, c)
  local primary, secondary = c.decor_primary or "#30D158", c.decor_secondary or "#FFD479"
  disc(g, 430, 52, 52, with_alpha(primary, 0.08))
  leaf(g, 420, 96, 46, -0.72, primary)
  leaf(g, 446, 100, 40, -0.48, secondary)
  leaf(g, 394, 104, 32, -0.94, primary)
  waves(g, 232, primary)
  stars(g, secondary, { { 54, 32, 2.2, 0.3 }, { 100, 56, 1.8, 0.26 } })
end

function PAINT.qixi(g, w, h, c)
  local primary, secondary = c.decor_primary or "#BF5AF2", c.decor_secondary or "#FF8FB8"
  disc(g, 412, 58, 58, with_alpha(secondary, 0.08))
  g:arc(424, 78, 30, 180, 180, { width = 1.4, color = with_alpha(primary, 0.4) })
  disc(g, 394, 78, 2.6, with_alpha(secondary, 0.55))
  disc(g, 454, 78, 2.6, with_alpha(secondary, 0.55))
  stars(g, secondary, {
    { 60, 28, 3.0, 0.38 }, { 112, 54, 2.0, 0.32 }, { 168, 24, 2.6, 0.34 }, { 240, 42, 2.0, 0.3 },
    { 300, 22, 2.8, 0.32 }, { 354, 48, 2.0, 0.3 }, { 436, 24, 2.4, 0.34 }, { 462, 112, 2.2, 0.3 },
    { 24, 96, 2.0, 0.28 }, { 84, 122, 1.8, 0.26 },
  })
end

function PAINT.mid_autumn(g, w, h, c)
  local primary, secondary = c.decor_primary or "#FFD479", c.decor_secondary or "#FF9F0A"
  disc(g, 432, 46, 66, with_alpha(secondary, 0.08))
  moon(g, 432, 46, 30, primary)
  g:rect(376, 74, 42, 3, { corner = 1.5, color = with_alpha("#FFFFFF", 0.14) })
  g:rect(436, 82, 30, 2.6, { corner = 1.3, color = with_alpha("#FFFFFF", 0.12) })
  stars(g, primary, { { 50, 30, 2.8, 0.34 }, { 104, 58, 2.0, 0.3 }, { 162, 30, 2.4, 0.32 }, { 226, 56, 1.8, 0.28 } })
  disc(g, 86, 116, 1.8, with_alpha(primary, 0.28))
  disc(g, 146, 92, 1.4, with_alpha(primary, 0.24))
end

function PAINT.national(g, w, h, c)
  local primary, secondary = c.decor_primary or "#FF3B30", c.decor_secondary or "#FFD479"
  disc(g, 436, 54, 60, with_alpha(primary, 0.09))
  stars(g, secondary, {
    { 440, 36, 13, 0.52 },
    { 412, 20, 5.2, 0.44 }, { 406, 42, 5.2, 0.44 }, { 414, 62, 5.2, 0.44 }, { 428, 78, 5.2, 0.44 },
  })
  firework(g, 78, 44, 26, secondary, 12, 1)
  firework(g, 128, 88, 16, primary, 8, 0.9)
  g:rect(24, 112, 96, 2.4, { corner = 1.2, color = with_alpha(primary, 0.28) })
  g:rect(24, 121, 64, 2.0, { corner = 1, color = with_alpha(secondary, 0.24) })
end

function PAINT.christmas(g, w, h, c)
  local primary, secondary = c.decor_primary or "#30D158", c.decor_secondary or "#FF453A"
  disc(g, 436, 56, 60, with_alpha(primary, 0.08))
  tree(g, 436, 106, 1.0, primary, c.decor_tertiary or "#FFD479")
  snow_dots(g, "#FFFFFF", 2)
  disc(g, 398, 36, 2.0, with_alpha(secondary, 0.5))
  disc(g, 462, 76, 2.2, with_alpha(secondary, 0.46))
  disc(g, 414, 76, 1.8, with_alpha("#FFD479", 0.45))
end

-- 皮肤列表（按设置下拉顺序排列）；priority 决定同日多节日时的取舍。
local SKINS = {
  {
    id = "new_year", name = "元旦", priority = 20, decor = "new_year",
    festivals = { "new_year" },
    accent = "#64B5FF",
    colors = {
      glow = "#64B5FF", dial = "#FFD479", emblem_head = "#2563EB", emblem_body = "#121A2B",
      decor_primary = "#FFD479", decor_secondary = "#64B5FF", decor_tertiary = "#D9F2FF",
    },
  },
  {
    id = "spring", name = "春节", priority = 100, decor = "spring",
    festivals = { "new_year_eve", "spring" },
    accent = "#FF453A",
    colors = {
      glow = "#FF453A", dial = "#FFD479", emblem_head = "#B91C1C", emblem_body = "#231414",
      decor_primary = "#FFD479", decor_secondary = "#FF453A", decor_tertiary = "#FFFFFF",
    },
  },
  {
    id = "lantern", name = "元宵", priority = 80, decor = "lantern",
    festivals = { "lantern" },
    accent = "#FF9F0A",
    colors = {
      glow = "#FF9F0A", dial = "#FFD479", emblem_head = "#C2410C", emblem_body = "#231A12",
      decor_primary = "#FFE29A", decor_secondary = "#FF9F0A", decor_tertiary = "#FFFFFF",
    },
  },
  {
    id = "dragon_boat", name = "端午", priority = 70, decor = "dragon_boat",
    festivals = { "dragon_boat" },
    accent = "#30D158",
    colors = {
      glow = "#30D158", dial = "#FFD479", emblem_head = "#15803D", emblem_body = "#112018",
      decor_primary = "#30D158", decor_secondary = "#FFD479", decor_tertiary = "#FFFFFF",
    },
  },
  {
    id = "qixi", name = "七夕", priority = 60, decor = "qixi",
    festivals = { "qixi" },
    accent = "#BF5AF2",
    colors = {
      glow = "#BF5AF2", dial = "#FFB3D1", emblem_head = "#7E22CE", emblem_body = "#1A1226",
      decor_primary = "#BF5AF2", decor_secondary = "#FF8FB8", decor_tertiary = "#FFFFFF",
    },
  },
  {
    id = "mid_autumn", name = "中秋", priority = 90, decor = "mid_autumn",
    festivals = { "mid_autumn" },
    accent = "#FF9F0A",
    colors = {
      glow = "#FF9F0A", dial = "#FFE29A", emblem_head = "#B45309", emblem_body = "#221A10",
      decor_primary = "#FFE29A", decor_secondary = "#FF9F0A", decor_tertiary = "#FFFFFF",
    },
  },
  {
    id = "national", name = "国庆", priority = 85, decor = "national",
    festivals = { "national" },
    accent = "#FF3B30",
    colors = {
      glow = "#FF3B30", dial = "#FFD479", emblem_head = "#B91C1C", emblem_body = "#231313",
      decor_primary = "#FF3B30", decor_secondary = "#FFD479", decor_tertiary = "#FFFFFF",
    },
  },
  {
    id = "christmas", name = "圣诞", priority = 50, decor = "christmas",
    festivals = { "christmas_eve", "christmas" },
    accent = "#30D158",
    colors = {
      glow = "#30D158", dial = "#FFD479", emblem_head = "#15803D", emblem_body = "#122018",
      decor_primary = "#30D158", decor_secondary = "#FF453A", decor_tertiary = "#FFD479",
    },
  },
}

local BY_ID = {}
for i = 1, #SKINS do BY_ID[SKINS[i].id] = SKINS[i] end

function M.get(id)
  return type(id) == "string" and BY_ID[id] or nil
end

function M.options()
  local out = {}
  for i = 1, #SKINS do out[i] = { value = SKINS[i].id, label = SKINS[i].name } end
  return out
end

function M.default_accent()
  return DEFAULT_ACCENT
end

function M.resolve(snap, cfg)
  if type(cfg) ~= "table" then cfg = {} end
  local mode = cfg.skin_mode or "auto"
  if mode == "off" then return nil end
  if mode == "fixed" then
    local chosen = M.get(cfg.skin_holiday or "spring")
    if chosen then return chosen end
  end
  local hits = snap and snap.festivals
  if type(hits) ~= "table" then return nil end
  local best, best_priority = nil, -1
  for i = 1, #hits do
    local id = hits[i] and hits[i].id
    if type(id) == "string" then
      for j = 1, #SKINS do
        local skin = SKINS[j]
        if skin.priority > best_priority then
          for k = 1, #skin.festivals do
            if skin.festivals[k] == id then
              best, best_priority = skin, skin.priority
              break
            end
          end
        end
      end
    end
  end
  return best
end

function M.accent(snap, cfg)
  local skin = M.resolve(snap, cfg)
  if skin then return skin.accent, skin end
  local fallback = type(cfg) == "table" and cfg.accent or nil
  if type(fallback) ~= "string" or #fallback < 7 then fallback = DEFAULT_ACCENT end
  return fallback, nil
end

function M.style(cfg)
  return (type(cfg) == "table" and cfg.skin_style == "subtle") and "subtle" or "full"
end

function M.paint(g, w, h, skin)
  if type(skin) ~= "table" or not skin.decor then return end
  local draw = PAINT[skin.decor]
  if draw then draw(g, w, h, skin.colors or {}) end
end

return M
