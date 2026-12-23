-- ESPN 网页比分板。月历和比赛日返回相同结构，按赛事代码和日期查询。
local json, ffi = require "island.json", require "ffi"
local M = {}

ffi.cdef [[
    int __stdcall SystemTimeToFileTime(const uint16_t *, uint64_t *);
]]

local function utc(date)
    -- 源时间为 UTC。交给系统校验日期，避免用当前本地偏移换算跨夏令时的比赛。
    local y, mo, d, h, m = date:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)T(%d%d):(%d%d)Z$")
    if not y or tonumber(y) < 2000 or tonumber(y) > 2099 then return end
    local st = ffi.new("uint16_t[8]", tonumber(y), tonumber(mo), 0, tonumber(d), tonumber(h), tonumber(m), 0, 0)
    local ft = ffi.new("uint64_t[1]")
    if ffi.C.SystemTimeToFileTime(st, ft) ~= 0 then
        return tonumber(ft[0] / 10000000ULL) - 11644473600
    end
end

local special = {
    STATUS_POSTPONED = "postponed", STATUS_CANCELED = "cancelled", STATUS_CANCELLED = "cancelled",
    STATUS_ABANDONED = "cancelled", STATUS_SUSPENDED = "suspended", STATUS_DELAYED = "delayed",
    STATUS_HALFTIME = "half", STATUS_HALF_TIME = "half",
}

local function phase(status, timed)
    local t = status.type
    if special[t.name] then return special[t.name] end
    if t.state == "in" then return "live" end
    if t.state == "post" and t.completed == true then return "over" end
    -- 待定场次同样带一个占位时间，不能据此提醒。
    if t.name == "STATUS_SCHEDULED" and timed == true and t.detail ~= "TBD" then return "pre" end
    return "tbd"
end

local function minute(clock)
    if type(clock) ~= "string" then return end
    local normal, added = clock:match("^(%d%d?%d?)'%+(%d%d?)'$")
    if normal then return normal .. "+" .. added .. "′" end
    normal = clock:match("^(%d%d?%d?)'$")
    if normal then return normal .. "′" end
end

local function team(side)
    local id = side.team.id
    assert(type(id) == "string" and id:match("^%d+$") and #id <= 12)
    return id
end

local function event(league, e, now)
    local c = e.competitions[1]
    local home, away = c.competitors[1], c.competitors[2]
    if home.homeAway == "away" then home, away = away, home end
    assert(home.homeAway == "home" and away.homeAway == "away")
    assert(type(e.id) == "string" and e.id:match("^%d+$") and #e.id <= 16)
    local m = {
        id = league.code .. ":" .. e.id, at = assert(utc(e.date)), synced = now,
        home = team(home), away = team(away), phase = phase(e.status, c.timeValid),
        minute = minute(e.status.displayClock), period = e.status.period,
    }
    assert(m.home ~= m.away)
    if m.phase == "live" or m.phase == "half" or m.phase == "over" or m.phase == "suspended" then
        local a, b = tostring(home.score), tostring(away.score)
        if a:match("^%d%d?$") and b:match("^%d%d?$") then m.score = a .. " – " .. b end
    end
    -- 升班马在更新译名表前也能正常显示、关注。
    for _, side in ipairs({ home, away }) do
        local id, abbr = side.team.id, side.team.abbreviation
        if not league.teams[id] and type(abbr) == "string" and abbr:match("^%w%w?%w?%w?$") then
            league.teams[id] = { abbr, abbr, "#A5B9DD", "#FFFFFF" }
        end
        assert(league.teams[id])
    end
    return m
end

function M.url(league, period)
    return "https://site.api.espn.com/apis/site/v2/sports/soccer/" .. league.code
        .. "/scoreboard?dates=" .. period .. "&limit=100"
end

function M.decode(league, reply, now)
    if not reply or reply.status ~= 200 then return end
    -- 一批数据必须整体有效。接口变动或响应截断时保留上次结果。
    local ok, games = pcall(function()
        local data = json.decode(reply.body)
        assert(data.leagues[1].slug == league.code and type(data.events) == "table")
        local result = {}
        for k, e in pairs(data.events) do
            assert(type(k) == "number" and k <= 100)
            local m = event(league, e, now)
            assert(not result[m.id])
            result[m.id] = m
        end
        return result
    end)
    if ok then return games end
end

return M
