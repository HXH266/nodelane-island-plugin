---@meta island.devices

---@alias IslandDeviceKind "headphones"|"speaker"|"microphone"|"phone"|"camera"|"bluetooth"|"mouse"|"keyboard"|"wireless"

---@class IslandDevice
---@field id string
---@field name string
---@field kind IslandDeviceKind
---@field connected boolean
---@field bluetooth boolean
---@field battery? integer # 0–100；合并自 Windows 蓝牙 PnP 节点、AEP 属性或受支持的 2.4G HID 接收器。

---@class IslandDeviceEvent: IslandDevice
---@field action "connected"|"disconnected"

---@class IslandDevices
---@field list fun(refresh_battery?: boolean): IslandDevice[]?, string? # true 时开启后台采集并刷新（首次可能为空）；收到 island.devices.battery 后用 list() 读取缓存。
---@field watch fun(event?: string): IslandSubscription?, string? # Posts event (default "island.devices") when events are queued.
---@field poll fun(): IslandDeviceEvent[]
local devices = {}

return devices
