-- 宿主执行真实插件、JSON 模块和头像解码；网页、图片、凭据和时钟只用合成样本。
local pending, late, target, delay, auth, worker, opened = {}, {}, "", nil, nil, false, 0
local function schedule(id, fn)
    assert(not pending[id], id)
    pending[id] = fn
    return function() late[id], pending[id] = fn, nil end
end
local guid = "10101010-1234-1234-1234-1234567890ab"
local waiting, now, daily = nil, 1800000000, false
local attempts, fail_open
os.time = function() return now end
island.secrets.get = function(slot)
    if slot:sub(-5) == ":sign" then return attempts end
    if slot == "retry" then return "clear:v2:" .. guid end
    if slot == "limited" then return "wait:1800000000:1800001201:v2:" .. guid end
    if slot == "rollback" then return "wait:1800000600:1800001201:v2:" .. guid end
    if slot == "invalid" then return "wait:1800000000:999999999999999:v2:" .. guid end
    assert(slot == "demo" or slot == "fail")
    return "v2:" .. guid
end
island.secrets.set = function(slot, value)
    if slot:sub(-5) == ":sign" then
        if slot == "fail:sign" then error("synthetic failure") end
        attempts = value
        return
    end
    if value == "v2:" .. guid then waiting = false; return end
    if value == "wait:1800000000:1800001201:v2:" .. guid then waiting = true; return end
    assert(value:match("^clear:v2:") and #value == 45)
    if slot == "fail" then error("synthetic failure") end
end
island.secrets.delete = function(slot)
    if slot:sub(-5) == ":sign" then attempts = nil end
    return true
end
island.after = function(ms, fn)
    delay = ms
    return { cancel = schedule("timer", fn) }
end
package.loaded["island.http"] = {
    request_async = function(opts, done)
        assert(not opts.body and opts.timeout_ms and not opts.method)
        assert(opts.headers["User-Agent"] == "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36")
        for name in pairs(opts.headers) do assert(name == "User-Agent") end
        if opts.url == "https://rss.nodeseek.com/" then
            return schedule("posts", done)
        end
        assert(opts.timeout_ms == 10000)
        local post = opts.url:match("^https://www%.nodeseek%.com/post%-([1-9]%d*)%-1$")
        if post then return schedule("post" .. post, done) end
        local id = assert(opts.url:match("^https://www%.nodeseek%.com/avatar/([1-9]%d*)%.png$"))
        return schedule("face" .. id, done)
    end,
}
-- 用 1×1 GIF 的蓝色分量区分作者，同时验证解码不依赖网址后缀。
local function pixel(id)
    return "GIF89a\1\0\1\0\128\0\0\0\0" .. string.char(id) .. "\0\0\0,\0\0\0\0\1\0\1\0\0\2\2D\1\0;"
end
island.on("step", function(input)
    local op, arg = input:match("^(%S+)%s*(.*)$")
    if op == "idle" then assert(not next(pending) and not worker)
    elseif op == "daily" then
        daily = true
        if arg ~= "" then attempts = arg end
    elseif op == "attempts" then assert((attempts or "") == arg)
    elseif op == "opened" then assert(target == arg); target = ""
    elseif op == "fail-open" then fail_open = true
    elseif op == "webviews" then assert(tonumber(arg) == opened)
    elseif op == "authorized" then assert(auth == "accepted" and worker)
    elseif op == "waiting" then assert(waiting == (arg == "yes"))
    elseif op == "authorization" then assert(auth == "pending"); auth = arg
    elseif op == "absent" then assert(not pending[arg])
    elseif op == "pending" then assert(pending[arg])
    elseif op == "advance" then now = now + tonumber(arg)
    else
        local queue = op:sub(1,1) == "!" and late or pending
        op = op:gsub("^!", "")
        local done = assert(queue[op], op)
        queue[op] = nil
        if op == "timer" then assert(tonumber(arg) == delay); done()
        elseif op:match("^face") and arg == "503 plain" then done({status=503})
        elseif (op:match("^post") or op:match("^face")) and tonumber(arg) then
            done({status=tonumber(arg),headers={["retry-after"]="1200"}})
        elseif op:match("^face") then
            local mime, body = "image/png", arg
            if arg == "png" then body = png
            elseif arg == "pixel" then mime, body = "image/gif", pixel(tonumber(op:sub(5)))
            elseif arg == "mime" then mime, body = "text/plain", png
            elseif arg == "missing" then mime, body = nil, png
            elseif arg == "large" then body = png .. string.rep(" ", 512 * 1024)
            elseif arg == "svg" or arg == "broken" then
                mime = "Image/SVG+XML ; charset=utf-8"
                body = arg == "svg" and '<svg xmlns="http://www.w3.org/2000/svg"><rect width="100%" height="100%" fill="#1234ab"/></svg>' or "<svg"
            end
            done({status=200,headers={["content-type"]=mime},body=body})
        elseif op == "posts" then done({status=200,body=arg})
        elseif op:match("^post%d+$") then done({status=200,body='<script id="temp-script">' .. arg .. '</script>'})
        elseif arg:sub(1,1) == "{" then done(arg)
        elseif arg:match("^limited %d+$") then done(nil,"limited",tonumber(arg:sub(9)))
        else done(nil, arg) end
    end
    island.activity { id = "receipt" }
end)
return {
    -- 仅解析 RSS、原帖或 SVG 时加载真实模块，避免所有 VM 同时加载网络模块。
    posts = function(body) return require("island_nodeseek").posts(body) end,
    post_uid = function(...) return require("island_nodeseek").post_uid(...) end,
    avatar_png = function(bytes) return require("island_nodeseek").avatar_png(bytes) end,
    open = function(profile, kind, id, floor)
        assert(#profile == 39 and profile:match("^v2:"))
        if fail_open then fail_open = false; return nil, "unavailable" end
        target = kind .. (id and (":" .. id) or "") .. (floor and (":" .. floor) or "")
        if kind == "login" or kind == "verify" then
            auth, worker, opened = "pending", true, opened + 1
        end
        return 1
    end,
    request = function(profile, kind, cb)
        assert(#profile == 39 and profile:match("^v2:"))
        worker = true
        -- 非签到用例模拟已经在其他客户端领过奖励的账号。
        if kind == "attendance" and not daily then
            cb('{"signed":true,"gain":3}')
            return function() end
        end
        return schedule(kind, cb)
    end,
    close = function() auth, worker = nil, false end,
    authorization = function() return auth end,
    retry_after = function(value) return tonumber(value) * 1000 end,
}
