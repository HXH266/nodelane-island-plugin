---@meta island.obstacles

local obstacles = {}

---@class IslandObstacleWatcher: userdata

---@class IslandObstacleRect
---@field left integer
---@field top integer
---@field right integer
---@field bottom integer

---每代一个观察器。变化通知为 island.obstacles.changed，在插件线程重新读取。
---@return IslandObstacleWatcher?
---@return string? err
function obstacles.start() end

---读取桌面物理像素矩形。空范围暂停观察，切屏复用后台线程。
---@param watcher IslandObstacleWatcher
---@param ... integer # 每屏按 left, top, right, bottom 传入。
---@return IslandObstacleRect[]?
---@return string? err
function obstacles.snapshot(watcher, ...) end

---@param watcher IslandObstacleWatcher
function obstacles.stop(watcher) end

return obstacles
