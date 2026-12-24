# 窗口与标签栏控件边界

`island.obstacles` 随插件打包。模块只提供桌面物理像素边界，由 Lua 决定哪些目标参与、选取落点和归位时间。

```lua
local detector = require("island.obstacles")
local watcher = assert(detector.start())
local function refresh()
    local controls = assert(detector.snapshot(watcher, 0, 0, 1920, 1080))
    -- controls[i] = {left, top, right, bottom}，字段按名称访问
end
island.on("island.obstacles.changed", refresh)
island.on("unload", function() detector.stop(watcher) end)
refresh()
```

每代只创建一个观察器。`snapshot(watcher, ...)` 按每屏四个整数 `left, top, right, bottom` 传入完整观察范围；负原点有效。省略所有边界时清空观察范围，保留工作线程。无效输入或已停止时返回 `nil, err`。`stop` 可重复调用。

首次读取和换屏时枚举可见窗口。窗口移动、切换前台、显隐及关闭由 WinEvent 通知；DWM 提供标题栏按钮组。UI Automation 在后台只扫描窗口顶部及标签栏，结果后到时再发变化通知。控件未暴露或查询失败时仍可使用标题栏结果。旧窗口、旧代次与被完全遮挡的控件不参与。静止时没有采样定时器。

结合宿主 `island.positioning` 使用时，每块屏的矩形要乘本屏 `scale` 后四舍五入。反向转换示例：`x = r.left / t.scale - t.monitor.x`。不要将不同 DPI 的桌面坐标直接相减。
