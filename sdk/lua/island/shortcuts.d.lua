---@meta island.shortcuts

---@class IslandShortcutIconResult
---@field path string # 请求的原始路径
---@field kind "file"|"folder"|"missing" # 目标当前类型
---@field icon? string # 64×64 RGBA PNG 字节；失败时省略
---@field error? string # "missing" 或 "unavailable"

---@class IslandShortcuts
---@field open fun(target: string): boolean?, string? # 用系统默认程序打开网址、文件、文件夹或快捷方式；失败返回 nil, err
---@field path_kind fun(path: string): "file"|"folder"|"missing" # 同步查询目标是否存在及类型
---@field icon fun(path: string, callback: fun(result: IslandShortcutIconResult)): boolean # 异步提取 Shell 图标；返回是否已入队，回调在插件线程触发
---@field close fun() # 清空队列并阻塞回收后台工作线程，可重复调用；卸载时自动执行
local shortcuts = {}

return shortcuts
