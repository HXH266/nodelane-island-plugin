# 微信 4.x 会话未读与直达

随包文件为 `island/wechat.dll`。模块仅通过 Windows UI Automation 读取本机微信 4.x（`Weixin.exe`）公开的会话列表无障碍树，不联网、不注入代码、不读取本地聊天数据库，也不移动系统鼠标光标或发送键盘输入。微信默认只在检测到读屏软件时开放 Qt 控件树；控件树不可用时，模块会扫描 `Weixin.dll` 中固定的指令形状，核对运行中的代码与磁盘文件一致后，把表示无障碍已开启的一个字节从 `0` 写为 `1`。无法打开控件树时立即写回 `0`，监听停止或插件卸载时也会恢复为 `0`；不修改微信文件。

```lua
local wechat = require "island.wechat"

-- 横幅和积压条目都保留完整标识，包括只有“有新消息”的闪烁提醒。
local function on_click(item)
  return wechat.activate(item.id)
end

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

island.on("unload", cancel)
```

## 接口说明

- `watch(callback)` 启动独立 MTA 工作线程监听微信 4.x 主窗口（`mmui::MainWindow`），成功返回幂等的取消函数，失败返回 `nil, err`。同一插件实例同时只允许一个监听，取消后可重新启动；插件 `unload` 时自动停止并回收线程。
- 首次采样仅建立会话基线，不会将启动前已有的历史会话作为新提醒补发。微信重绘或切入无列表子页短暂返回空列表时保留基线，恢复后不重复提醒。
- `callback(batch)` 在插件线程按批接收增量变化：
  - `added`、`updated` 为消息项数组，每项包含标识 `id`（`session:<pid>:<会话键>`，会话键优先取自 `AutomationId` 的 `session_item_` 后缀）、类别 `kind`（`"message"`、`"group"`、`"service"`、`"official"`）、显示名 `title`、可选发言人或子账号 `sender`、清理计数与状态前缀后的摘要 `body`（多行消息合并为完整文本）、未读数 `unread`、免打扰标志 `muted`、提及标志 `mention`、采样时微信是否位于前台 `foreground`，以及可选会话头像 PNG 字节 `avatar`（当微信窗口非最小化时通过 `PrintWindow` 或无遮挡屏幕回退按行高自适应裁剪并缓存在内存中，后续最小化期间继续复用）。
  - `removed` 为已在微信内读掉（未读角标归零，或微信处于前台且选中该无未读会话）的 `id` 数组，插件可据此同步撤回在途横幅和积压记录。
  - 模块还通过 Shell Hook 监听微信任务栏图标闪烁（`HSHELL_FLASH`）；每次闪烁都立即读取，并在 400 毫秒、1.2 秒各补读一次，和 BrimDeck 的节奏一致。控件树暂时不可读（例如微信关闭到托盘、会话页未打开或列表已滚动）且最后一次补读仍未读到真实消息时，才增加一条兜底消息（若刚收到过真实消息则不会用兜底消息覆盖）：`id` 为 `flash:<pid>:<序号>`、`kind = "message"`、`title = "微信"`、`body = "有新消息"`；之后读到真实消息时，同一批次会在 `removed` 中撤回该兜底项并在 `added` 中加入真实会话。点击兜底项只唤醒微信主窗口。
- 点击横幅或积压条目时原样传入 `activate(item.id)`，包括 `flash:` 兜底项。双开或安装不同版本时，只在来源进程中查找窗口，托盘隐藏时尝试通过该进程的托盘图标恢复。来源退出或找不到目标时不会转交系统默认微信。不同进程的同名会话分别更新和撤回，真实消息只替换同进程的兜底提醒。关闭、超时和忽略不跳转。
- 微信窗口关闭到托盘时 Qt 不提供会话列表控件，UI Automation 无法读取消息内容，此时任务栏闪烁只会得到 `flash:` 兜底项；微信恢复到桌面（可见或最小化到任务栏均可）后，下一轮采样会读到真实会话并用它替换兜底项。这与 BrimDeck 的限制一致：若要显示真实消息内容，请不要把微信关闭到托盘。
- 微信 4.2.1 的朋友圈位于主窗口「发现」页。查找会话时遇到 `mmui::DiscoverPage` 或 `sns_list` 就停止，不展开动态列表；独立朋友圈窗口也不参与采样和任务栏闪烁提醒。仅采集 `session_list`（无 ID 时按「会话」识别）里的 `mmui::ChatSessionCell` 行，行类名缺失时按 `session_item_` 识别。
- 微信 4.2.1 的主列表和「折叠的聊天」共用 `session_list` 标识。每轮采样同时核对列表名称，跳过折叠入口及其子列表，返回时沿用主列表基线。带 `我:` / `You:` / `Me:` 或明确自发附件标记的摘要，以及前台当前会话的无角标预览刷新也会被过滤。
- 手机发出的私聊同步到电脑时可能只有正文，没有发送者前缀。普通非免打扰私聊在没有未读数时，摘要变化只更新基线；后台有同一微信进程的任务栏闪烁才提醒。当前选中的私聊允许闪烁晚于摘要最多 1.2 秒。同批已有明确来信时优先提醒该来信，避免关联到另一条手机同步。
- 群聊摘要同时缺少发言人、未读数和 @ 标记时，只更新基线，不把本人发送的同步消息当成群里来信。其他成员发言、未读和 @ 提醒仍按原设置处理。
- 「微信消息」插件在展示前跳过邀请入群、扫码入群的系统摘要，保留同群已有的提醒。带发言人的正常消息仍按设置提醒。入群提示格式参考 [Wechaty](https://github.com/wechaty/puppet-wechat/blob/09fedb147bebee1e28ac03c50debb7267af4b3d9/src/firer.ts#L44-L75)。
- `activate(id?)` 接受可选的非空 UTF-8 标识。省略 `id` 时打开当前监听的主窗口，仅在尚未附着时通过 `weixin://` 手动启动默认微信。旧版裸会话键只在当前监听实例中查找。监听未运行、来源进程无效或无法投递请求时返回 `false`；`true` 表示已提交异步请求或已发起手动启动，不保证会话切换成功。
- 定位会话时优先置前该进程内已有的独立聊天窗，否则还原并置前主窗口（保留最大化状态），按会话键找到可见列表项，以 UIA 测得的交集中心通过 `PostMessage` 异步投递单击，不移动系统鼠标。目标已滚出首屏或只有 `flash:` 兜底项时，仅唤醒主窗口。
- 工作线程对单次跨进程 UIA 连接与事务设置 1.5 秒上限，避免微信收到消息刷新控件时的瞬时超时把真实会话误判为空而落到兜底消息；会话列表元素及校验结果随缓存复用，每轮只做一次批量缓存查询。会话解析与未读差分参考 [WeChat Message Notifier](https://github.com/zddiao-max/wechat-message-notifier)（MIT），`CacheRequest` 批量采样参考 [wechat_tools](https://github.com/ByteTu/wechat_tools)。

[随包模块](index.md) · [插件开发契约](../guide/api.md)
