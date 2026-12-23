---@meta island.wechat

---@alias WeChatSessionKind "message"|"group"|"service"|"official"

---@class WeChatMessage
---@field id string # 含来源进程的标识：`session:<pid>:<会话键>` 或 `flash:<pid>:<序号>`。点击时原样传给 activate。
---@field kind WeChatSessionKind # 会话类别：好友与普通会话、群消息、服务号或公众号/订阅号。
---@field title string # 会话显示名称。
---@field sender? string # 群聊或聚合行中解析出的发言人或账号名称。
---@field body string # 去除状态标签与未读计数前缀后的最新消息摘要。
---@field unread integer # UIA 暴露的未读条数；未显示数字角标时为 0。
---@field muted boolean # 该会话是否带有「消息免打扰」标记。
---@field mention boolean # 该会话是否带有「有人@我」提示。
---@field foreground boolean # 采样时微信窗口是否处于系统前台。
---@field avatar? string # 会话来源头像的 PNG 字节（微信窗口处于非最小化状态时自动采集并缓存在内存）。

---@class WeChatBatch
---@field added WeChatMessage[] # 新出现未读消息的会话；控件树暂不可读时可能是 `flash:` 兜底项。
---@field updated WeChatMessage[] # 已有未读但摘要或条数继续更新的会话。
---@field removed string[] # 已读清零的会话标识，以及被真实消息替换的 `flash:` 兜底项。

local wechat = {}

---通过 Windows UI Automation 监听微信 4.x 会话列表的未读变化；同时监听任务栏闪烁作为兜底。
---点击提醒或积压条目直接调用 wechat.activate 直达会话或唤醒微信主窗口。
---控件树不可用时在进程内开启 Qt 无障碍位并在停止时恢复；1.2 秒内读不到内容时产生 `flash:` 兜底消息。
---首轮采样仅建立基线，不补发历史会话；卸载时自动停止并回收 MTA 工作线程。
---@param callback fun(batch: WeChatBatch)
---@return (fun())? cancel # 可重复调用的取消函数，取消后可重新监听。
---@return string? err # 缺少宿主接口或同一实例重复监听时返回错误信息。
function wechat.watch(callback) end

---唤醒并直达微信 4.x 目标会话（单次点击只置前一个窗口，不移动系统鼠标光标）：
---提醒只唤醒来源进程。`flash:` 只打开主窗口；普通会话优先置前已有的独立聊天窗，
---否则在主窗口的可见列表中切换会话。来源退出时不会改开其他微信。
---@param id? string # 原样传入非空 WeChatMessage.id；省略时打开当前监听的主窗口，尚未附着时启动默认微信。
---@return boolean ok # 已提交异步请求或发起手动启动时返回 true；监听未运行、来源无效或投递失败时返回 false。
function wechat.activate(id) end

return wechat
