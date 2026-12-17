local M = {}

-- 宿主滚动只接受单行；只整理显示文本，不改播控和匹配用的原始元数据。
function M.single_line(text)
    return (text:gsub("[\r\n\v\f]+", " "):gsub("\u{85}", " "):gsub("\u{2028}", " "):gsub("\u{2029}", " "))
end

local function words(text)
    -- 分别定位首尾非空白字节，避免在句中长空白上反复回溯。
    text = M.single_line(text)
    local first = text:find("%S")
    return first and text:sub(first, text:match("^.*()%S")) or ""
end

-- YRC 只提供首字时间，正文和行序以 LRC 为准。副歌可能重复，不能按行号拼接。
local function refine(lines, yrc)
    if type(yrc) ~= "string" or #yrc > 1024 * 1024 then return end
    local by_text = {}
    for row in yrc:gmatch("[^\r\n]+") do
        local start, span, body = row:match("^%[(%d+),(%d+)%](.+)$")
        if start and #body < 8192 then
            local first = tonumber(body:match("^%((%d+),%d+,%d+%)"))
            if first and first >= tonumber(start) and first < tonumber(start) + tonumber(span) then
                local text = words(body:gsub("%(%d+,%d+,%d+%)", ""))
                local times = by_text[text] or {}
                times[#times + 1] = first / 1000
                by_text[text] = times
            end
        end
    end
    -- 两份时间轴分别排序，同一句只向前找，避免重复副歌或密集时间戳阻塞插件线程。
    for _, times in pairs(by_text) do table.sort(times) end
    for i, line in ipairs(lines) do
        local times = by_text[line.text]
        if times then
            local j = times.first or 1
            while times[j] and times[j] < line.time - 0.75 do j = j + 1 end
            times.first = j
            -- 前后 750 毫秒内必须唯一，只允许推迟，且给下一句留出 50 毫秒。
            local target = times[j]
            if target and target > line.time and target <= line.time + 0.75
                and (not times[j + 1] or times[j + 1] > line.time + 0.75)
                and (not lines[i + 1] or target < lines[i + 1].time - 0.05) then
                line.time = target
            end
        end
    end
end

function M.parse(text, yrc)
    local lines = {}
    if text:sub(1, 3) == "\u{feff}" then text = text:sub(4) end
    local offset = tonumber(text:match("%[offset:([+-]?%d+)%]")) or 0
    -- 时间戳最多三位分钟，超出整段可表示范围的偏移（含溢出）按无偏移处理。
    if math.abs(offset) >= 1000 * 60 * 1000 then offset = 0 end
    for row in text:gmatch("[^\r\n]+") do
        local times, at = {}, 1
        while true do
            local m, s, fraction, tail = row:match("^%[(%d%d?%d?):([0-5]%d)(%.?%d*)%]()", at)
            if not tail or (fraction ~= "" and fraction:sub(1, 1) ~= ".") then break end
            times[#times + 1] = tonumber(m) * 60 + tonumber(s .. fraction) - offset / 1000
            at = tail
        end
        if #times > 0 and #row - at < 1024 then
            local line = words(row:sub(at):gsub("<%d+:%d+%.%d+>", ""))
            if line ~= "" then
                for _, time in ipairs(times) do lines[#lines + 1] = { time = time, text = line } end
            end
        end
    end
    table.sort(lines, function(a, b) return a.time < b.time end)
    -- 有显式时间偏移时不再用另一份时间轴二次校正。
    if offset == 0 then refine(lines, yrc) end
    return lines
end

local function current(lines, seconds)
    -- 跳转可能向前或向后；找最后一个已到达的时间戳，前奏期间不提前高亮。
    local lo, hi = 0, lines and #lines or 0
    while lo < hi do
        local mid = math.ceil((lo + hi) / 2)
        if lines[mid].time <= seconds then lo = mid else hi = mid - 1 end
    end
    return lo
end

-- 换时钟、切句和收到歌词时重建绑定；音频采样沿用原绑定。
function M.locate(patch, state)
    local lines = patch.lyrics or state.lyrics
    patch.line = current(lines, patch.position)
    if not patch.clock and not patch.lyrics and patch.line == state.line then return end
    patch.scroll = false
    local row = lines and lines[patch.line]
    if not row then return end
    -- 句首句尾短暂停留；长间奏不拉长滚动，实际是否溢出由宿主排版决定。
    local following = lines[patch.line + 1]
    local start = row.time * 1000
    local finish = math.min(following and following.time or state.duration, state.duration) * 1000
    local span = math.min(12000, finish - start)
    local from = start + math.min(320, span * 0.09)
    local to = start + span - math.min(450, span * 0.14)
    if from < to then
        local clock = patch.clock or state.clock
        patch.scroll = { progress = clock:progress(from, to) }
    end
end

return M
