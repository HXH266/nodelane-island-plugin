local media = require "island.media"
local http = require "island.http"
local json = require "island.json"
local timing = require "timing"
local M = {}
local pending, duration
local serial = 0

function M.stop()
    local job = pending
    if not job then return end
    -- 先撤销身份和订阅，防止已入队的回执跨曲目或在隐藏后启动回退查询。
    pending = nil
    job.timer:cancel()
    if job.cancel then job.cancel() end
    if job.listener then
        job.listener:cancel()
        media.lyrics(nil)
    end
end

local function netease_lines(reply)
    if not reply or reply.status ~= 200 or type(reply.body) ~= "string" or #reply.body > 1024 * 1024 then return end
    local data = json.decode(reply.body)
    if type(data) ~= "table" or (data.code and data.code ~= 200) then return end
    local lrc = type(data.lrc) == "table" and data.lrc.lyric
    local yrc = type(data.yrc) == "table" and data.yrc.lyric
    if type(lrc) == "string" then return timing.parse(lrc, yrc) end
end

local function blank(text)
    -- LuaJIT 的 %s 只认 ASCII，按完整 UTF-8 字符补齐全角空格等 Unicode 空白。
    local spaces = "\u{85}\u{a0}\u{1680}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}"
    for ch in (text or ""):gmatch("%S[\128-\191]*") do
        if not spaces:find(ch, 1, true) and (ch < "\u{2000}" or ch > "\u{200a}") then return false end
    end
    return true
end

local function request(state, publish)
    local job = { state = state }
    pending = job

    local function finish(lines)
        if pending ~= job then return end
        M.stop()
        publish { lyrics = lines }
    end

    local function multisource()
        -- 编号足以直查；多源搜索必须同时有歌名和歌手。
        if blank(job.state.title) or blank(job.state.artist) then return finish({}) end
        serial = serial + 1
        local event = "island.media.lyrics." .. serial
        job.listener = island.on(event, function(text)
            if pending == job then finish(timing.parse(text or "")) end
        end)
        local ok, err = media.lyrics(job.state, event, job.state.online_lyrics)
        if not ok then
            island.log.warn(err)
            return finish({})
        end
        -- 本地缓存和四个在线来源各最多 3 秒；队列拥塞丢失回执时也要退出匹配状态。
        local timeout = job.state.supports_local_lyrics and job.state.online_lyrics and 18000 or 15000
        job.timer = island.after(timeout, function() finish({}) end)
    end

    local function received(reply)
        if pending ~= job or not job.cancel then return end
        local cancel = job.cancel
        job.cancel = nil
        if not reply then cancel() end
        local lines = netease_lines(reply)
        -- 时间已排序，偏移后首句可能跨过零点；整段落在曲外才回退。
        if lines and lines[1] and lines[1].time < job.state.duration and lines[#lines].time >= 0 then
            return finish(lines)
        end
        job.timer:cancel()
        multisource()
    end

    -- 连续切歌只查停稳的曲目；编号保持十进制字符串，避免大整数丢失精度。
    job.timer = island.after(300, function()
        if pending ~= job then return end
        duration = job.state.duration
        local id = job.state.netease_id
        if not id or not job.state.online_lyrics then return multisource() end
        job.cancel = http.request_async({
            url = "https://music.163.com/api/song/lyric?id=" .. id .. "&lv=-1&kv=-1&tv=-1&yv=-1&ytv=-1&yrv=-1",
            headers = { Referer = "https://music.163.com/" },
            timeout_ms = 5500, accept_encoding = "", follow_redirects = false,
        }, received)
        if not job.cancel then return multisource() end
        job.timer = island.after(7500, received)
    end)
end

function M.update(s, previous, visible, publish)
    -- 时长可能分多次修正，始终与实际查询时的时长比较。空表也是已完成的结果。
    -- 联网权限变化时撤销旧请求，重新按当前权限查词，不能复用离线未命中。
    if not previous or not s.can_lookup or previous.online_lyrics ~= s.online_lyrics
        or (duration and math.abs(duration - s.duration) > 4) then
        M.stop()
        duration = nil
    elseif previous.lyrics then
        return previous.lyrics
    end
    if not visible or not s.can_lookup then
        M.stop()
    elseif pending then
        pending.state = s
    else
        request(s, publish)
    end
    return false
end

return M
