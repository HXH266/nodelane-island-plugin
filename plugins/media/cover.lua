local http = require "island.http"
local p = require "island.presentation"
local ui = island.ui
local M = {}
local pending, retry

local sizes = {
    compact  = { key = "cover", size = p.size.cover, corner = 6, fit = "cover", shrink = false },
    minimal  = { key = "cover", size = p.size.minimal, corner = 11, fit = "cover" },
    expanded = { key = "cover", size = 64, corner = 13, fit = "cover" },
}

function M.decode(source, themed)
    local ok, image = pcall(ui.image_source, source)
    if not ok then return {} end
    local images = {}
    for name, opts in pairs(sizes) do
        local ok, view = pcall(ui.image, image, opts)
        if not ok then return {} end
        images[name] = view
    end
    if themed then
        -- 宿主按 2.5 倍预缩放，模糊底图长边用 480 像素即可，避免大图滤镜阻塞插件线程。
        local ok, background = pcall(ui.image, image, {
            key = "artwork", size = 192, fit = "contain", blur = 24, brightness = 0.24, saturation = 0.85,
        })
        if ok then
            images.background = background
            -- 按调暗后最亮的背景校验文字对比度，灰阶图用浅灰强调色。
            images.accent = image:accent { background = "#3E3E3E", fallback = "#E4E4E9" }
        end
    end
    return images
end

function M.stop()
    local cancel = pending
    pending = nil
    if cancel then cancel() end
    if retry then retry:cancel(); retry = nil end
end

local function backoff()
    -- 失败后只放开下一次媒体事件的重试，不自行轮询。
    retry = island.after(5000, function() retry = nil end)
end

function M.update(s, previous, visible, publish)
    -- 状态浅合并，来源消失也要显式清掉。系统封面优先于网络补图。
    s.cover, s.cover_url = s.cover or false, s.cover_url or false
    local same = previous and previous.cover == s.cover and previous.cover_url == s.cover_url
    -- 换曲撤销在途请求；同专辑仍可复用已完成的封面，切换主题也无需重新下载。
    if not same or previous.track_id ~= s.track_id then M.stop() end
    local download = same and previous.images.download
    if s.cover or download then
        if same and previous.themed == s.themed then return previous.images end
        local images = M.decode({ bytes = s.cover or download }, s.themed)
        images.download = download
        return images
    end
    if not visible or not s.cover_url or pending or retry then return {} end
    local cancel
    cancel = http.request_async({ url = s.cover_url, timeout_ms = 5000, follow_redirects = false }, function(reply)
        if not cancel or pending ~= cancel then return end
        pending = nil
        if reply and reply.status == 200 and type(reply.body) == "string" and #reply.body <= 512 * 1024 then
            local images = M.decode({ bytes = reply.body }, s.themed)
            if images.compact then
                images.download = reply.body
                return publish { images = images }
            end
        end
        backoff()
    end)
    pending = cancel
    if not cancel then backoff() end
    return {}
end

return M
