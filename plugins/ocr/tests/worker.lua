-- 回放辅助进程事件，故意保留已取消任务的回调以检查迟到结果。
local running, late
local copies, busy = 0, false
local text = "NodeLane Island 2026\n截图识别 测试 12345"
package.loaded["island.clipboard"] = {
  write = function(value)
    assert(value == text)
    copies = copies + 1
    return not busy
  end,
}

island.on("step", function(step)
  if step == "bytes" then
    assert(running.mode == "ensure-models")
    running.progress(2, 3000000, 6000000)
  elseif step == "load" or step == "detect" or step == "lines" then
    assert(running.mode == "select-region")
    if step == "lines" then running.progress(3, 2, 4)
    else running.progress(step == "load" and 1 or 2, 0, 0) end
  elseif step == "late" then
    late.finish(0, text)
  elseif step == "deleting" then
    assert(running.mode == "delete-models")
  elseif step == "busy" then
    busy = true
  elseif step:match("^copies") then
    assert(copies == tonumber(step:match("%d+")))
    busy = false
  else
    local job = running
    running = nil
    if step == "partial" then
      assert(job.mode == "check")
      job.finish(3, nil, true)
    elseif step == "text" then job.finish(0, text)
    elseif step == "empty" then job.finish(0, "")
    else job.finish(assert(tonumber(step))) end
  end
  island.activity { id = "receipt" }
end)

return { start = function(mode, size, dir, progress, finish)
  assert(not running)
  local job = { mode = mode, finish = finish, progress = progress }
  running = job
  return function()
    assert(running == job)
    running, late = nil, job
    local f = assert(io.open(island.native("cancelled"), "wb"))
    f:write(mode, ":", size, ":", dir)
    f:close()
  end
end }
