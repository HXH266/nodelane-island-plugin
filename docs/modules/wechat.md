# 微信 4.x 会话未读与直达

随包文件为 `island/wechat.dll`。模块仅通过 Windows UI Automation 读取本机微信 4.x（`Weixin.exe`）公开的会话列表无障碍树，不联网、不注入进程、不读取本地聊天数据库，也不移动系统鼠标光标或发送键盘输入。

```lua
local wechat = require "island.wechat"

local cancel = assert(wechat.watch(function(batch)
  for _, id in ipairs(batch.removed) do
    -- 用户已在微信内阅读该会话
  end
  for _, item in ipairs(batch.added) do
    -- 新未读会话：item.id, item.kind, item.title, item.sender, item.body
  end
  for _, item in ipairs(batch.updated) do
    -- 已追踪会话收到后续未读更新
  end
end))

-- 点击提醒或积压条目时唤醒并尝试直达目标会话
local ok = wechat.activate("wxid_example")

island.on("unload", cancel)
```

## 接口说明

- `watch(callback)` 启动独立 MTA 工作线程监听微信 4.x 主窗口（`mmui::MainWindow`），成功返回幂等的取消函数，失败返回 `nil, err`。同一插件实例同时只允许一个监听，取消后可重新启动；插件 `unload` 时自动停止并回收线程。
- 首次采样仅建立会话基线，不会将启动前已有的历史会话作为新提醒补发。微信重绘或切入无列表子页短暂返回空列表时保留基线，恢复后不重复提醒。
- `callback(batch)` 在插件线程按批接收增量变化：
  - `added`、`updated` 为消息项数组，每项包含稳定会话键 `id`（优先取自 `AutomationId` 的 `session_item_` 后缀）、类别 `kind`（`"message"`、`"group"`、`"service"`、`"official"`）、显示名 `title`、可选发言人或子账号 `sender`、清理计数与状态前缀后的摘要 `body`、未读数 `unread`、免打扰标志 `muted`、提及标志 `mention`、采样时微信是否位于前台 `foreground`，以及可选会话头像 PNG 字节 `avatar`（当微信窗口非最小化时通过 `PrintWindow` 与 UIA 行坐标自动裁剪并缓存在内存中，后续最小化期间继续复用）。
  - `removed` 为已在微信内读掉（未读角标归零，或微信处于前台且选中该无未读会话）的 `id` 数组，插件可据此同步撤回在途横幅和积压记录。模块在订阅消息的 `removed` 到达及 `activate(id)` 成功后，会自动调用 `island.dismiss_alert(id)` 关闭同 ID 的提醒与待阅副本。
- 自动过滤「折叠的聊天」聚合行、带 `我:` / `You:` 或固定附件前缀的自发消息摘要，以及微信位于前台且正打开该会话时的无角标预览刷新。
- `activate(id)` 接受非空 UTF-8 会话标识，保证单次点击只置前一个窗口：若目标会话当前已作为独立聊天小窗打开，则仅还原并置前该独立聊天窗，不额外弹出主窗口；否则还原并将微信主窗口置为前台（最大化窗口保持最大化），在当前可见会话列表中按 `id` 定位目标项，优先尝试 `SelectionItemPattern`，若当前微信版本不响应则按 UIA 测得的会话行交集中心向主窗口客户区发送带超时的单击消息（不动系统鼠标光标，不弹出第二个独立窗口）直接切到该会话；目标已滚出左侧首屏列表时仅唤醒微信主窗口并返回 `true`。激活成功后会关闭同 ID 的提醒与待阅副本；微信未运行或无可用主窗口时返回 `false`。
- 工作线程对单次跨进程 UIA 连接与事务设置 300 毫秒上限，`activate` 等待上限 1.2 秒，目标进程挂起时不会拖住插件线程或阻塞卸载。会话解析与未读差分参考 [WeChat Message Notifier](https://github.com/zddiao-max/wechat-message-notifier)（MIT），`CacheRequest` 批量采样参考 [wechat_tools](https://github.com/ByteTu/wechat_tools)。

[随包模块](index.md) · [插件开发契约](../guide/api.md)
