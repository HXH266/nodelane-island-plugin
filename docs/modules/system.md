# 系统订阅与采样

## 订阅变化

`island.devices`、`island.power` 和 [island.media](media.md) 都提供 `watch(event?)`。默认事件名为模块名。成功返回可 `:cancel()` 的订阅，失败返回 `nil, err`。

```lua
local devices = require "island.devices"
island.on("island.devices", function()
  for _, device in ipairs(devices.poll()) do
    island.log.info(device.action, device.name)
  end
end)
local watch = assert(devices.watch())
island.on("unload", function() watch:cancel() end)
```

**`island.devices`**：随包文件 `island/devices.dll`。`list()` 返回设备数组或 `nil, err`。初始枚举不投递事件。之后的连接和断开事件入队时唤醒，`poll()` 一次取走当前队列，空队列返回空数组。每项含设备字段及 `action`（`connected` 或 `disconnected`）。`battery` 为 0–100 的整数，来自 Windows 蓝牙 PnP 节点属性 `{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2`（按设备容器 ID 或蓝牙地址匹配，同设备多节点取最低值），并保留 AEP 属性作为回退；`list()` 每次重新读取，电量变化不单独投递事件。设备身份优先使用 `System.Devices.Aep.ContainerId` 等容器 ID。对无线 HID 设备还会按 BrimDeck 的协议表只读查询电量（`bluetooth = false`）：
- 标准 HID 电池用途页（`0x06/0x20`、`0x0D/0x3B`、`0x85/0x64/0x65/0x66`）：读取特征/输入报告并用逻辑范围换算百分比；蓝牙和电源设备集合跳过。
- Compx 17 字节帧（`0xFF02/0x0002`，已知型号表含 ATK、VXE、VGN、Pulsar 等品牌）：写入 `08 04` 查询帧，校验和总和为 `0x55`，700 ms 内读取回复。
- ATK/VXE/VGN BitMouse（`0x373B`，`0xFF05`，64 字节报告，命令 `0x07`，依次尝试目标 1/0）。
- ATK A9 Ultra Compx 特征报告（`0x373B:1119/111A`、`0xFF04`）。
- VGN（`0x320F:5088`）与 ATK 键盘（`0x373B`）的 `0xFF1C` 键盘帧（`04 00 00 1A 06`，命令 `0x1A`，等待 2.5 秒）。

休眠无回复时保留上次读数，5 秒后再试，拔出后移除；失败不会清空已有读数。只向白名单 VID/PID 的精确集合发送电量查询帧，未知集合不写入。

**`island.power`**：随包文件 `island/power.dll`。收到事件后调用 `status()` 读取电池是否存在、供电、充电与节电状态。系统报告电量时提供 `percent`（0–100），能估算剩余放电时间时提供 `remaining_seconds`（正整数秒）。失败返回 `nil, err`。

## 单次定位

`require "island.location"` 加载 `island/location.dll`，加载本身不访问位置。只在用户使用定位功能时调用 `request()`，返回请求 `req` 或 `nil, err`。模块检查 Windows 现有权限，只在已允许时读取一个点，不订阅位置变化。仅接受卫星、Wi-Fi 和蜂窝网络来源；坐标在返回 Lua 前四舍五入到 0.1°。

- 用 `island.every` 每 250 ms 调用一次 `req:poll()`。取点由 WinRT 限时 15 秒，延迟轮询仍可读取已完成的结果。未完成时无返回值；成功返回含 `latitude` 和 `longitude` 的表，失败返回 `nil, err`。
- `err` 为 `denied`（未授权）、`unavailable`（超时或不可用）或 `closed`（请求已结束）。拿到结果即停表。放弃、关闭偏好或卸载时停表并调用 `req:cancel()`，可重复取消。

用法见[天气](../examples/weather.md)。预览只用样例，不能在加载、预览或构建视图时申请定位。

## 资源采样

`island.resources` 对应 `island/resources.dll`。`open(options?)` 创建独立采样器，`cpu`、`gpu`、`memory`、`disk` 默认全开。

- 约每秒调用一次 `:sample(details?)`。预热、关闭或不可用的计数器省略对应字段。`:close()` 释放查询，可重复调用。
- `uptime` 为含休眠的开机秒数，`boot_time` 为估算的 Unix 开机时间。占用率 0–1，频率 MHz，功率 W，容量字节，吞吐量字节/秒。
- GPU 取最忙引擎，磁盘取物理盘平均活动时间，吞吐量按性能时钟计时。GPU 或磁盘直读首次失败或连续两次读取失败时，单独切换到 PDH 并重新预热。若添加计数器失败，每 10 次采样重试缺项。CPU 功率只累计 RAPL Package，硬件功率计取最高单表读数。
- 可选 `defer_details = true` 将频率、功率和显存用量推迟到 `:sample(true)` 采集，首次展开需预热。收起后保留占用率和磁盘吞吐的差分基线。默认 `false`。

仅在展开时传 `true` 采集明细，传 `false` 或省略参数会释放明细查询，保留总览的采样基线。以下数组仅在相应资源已开启且有数据时返回：

- `cores`：按逻辑处理器组号和编号排序。每项含 `id`（如 `"0,3"`），可选 `usage`、`mhz`。实际频率不可用时可返回 `requested_mhz`（系统请求频率）。
- `cpu_top`、`memory_top`：各取前三个进程实例，含 `name` 和整机 CPU 时间占比 `usage` 或私有工作集字节数 `bytes`。同名进程不合并。CPU 差分需两次有效采样。

## 主接口与外网查询

`island.network` 对应 `island/network.dll`。`sample()` 只查本机路由。无可用路由返回 `nil`，否则返回主接口 `id`、`name`、本地 `ip`、单调秒数 `at`、累计字节 `sent` / `received` 和可选下行链路速率 `link`（bit/s）。切网用 `id` 和 `ip` 一起判断，计数可能重置。

`lookup(event)` 异步查询 Cloudflare，4 秒内读取至多 4 KiB HTTPS 响应。启动成功返回 `true`，失败返回 `nil, err`。事件载荷为 `外网 IP\n国家或地区`，查询失败为空串。

新请求替换旧请求。`lookup(nil)` 取消并回收线程。先取消旧事件订阅，避免接收已入队的旧结果。

### 滚动流量

`network.traffic(tx, rx, flush?)` 接受本次上传、下载的**增量字节**（非负整数）。同一接口和地址的连续样本才做差分。首次、重连、计数回退和离线时传 `0, 0`，正常卸载时调用 `network.traffic(0, 0, true)` 补写。

返回 `since`（累计起始 Unix 秒）、`sent` / `received`（跨重启累计）、`day_sent` / `day_received`（含当前分钟的最近 1440 分钟）及 `hours`（从早到晚 24 项，每项含 60 分钟的 `sent` / `received`）。时间窗口按本机时钟移动，停机时段不补算。

同一 Windows 用户共享 `%LOCALAPPDATA%\Island\state\network-traffic.bin`，仅记录版本、时间、时钟回拨序号和收发计数。有增量时跨分钟原子保存。时钟回拨时清除未来分钟的记录，保留累计值。`persistent = false` 表示最近一次读写失败，仍在内存中累计并重试。异常退出或卸载时仍无法写入，可能丢失尚未保存的增量。

[随包模块](index.md) · [资源和网速示例](../examples/plugins.md)
