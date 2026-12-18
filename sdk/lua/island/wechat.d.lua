---@meta island.wechat

---@alias WeChatSessionKind "message"|"group"|"service"|"official"

---@class WeChatMessage
---@field id string # 稳定会话标识（优先取自 UIA AutomationId 的 session_item_ 后缀）。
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
---@field added WeChatMessage[] # 新出现未读消息的会话。
---@field updated WeChatMessage[] # 已有未读但摘要或条数继续更新的会话。
---@field removed string[] # 已在微信内阅读、未读状态清零的会话标识。

local wechat = {}

---通过 Windows UI Automation 监听微信 4.x 会话列表的未读变化。
---首轮采样仅建立基线，不补发历史会话；卸载时自动停止并回收 MTA 工作线程。
---@param callback fun(batch: WeChatBatch)
---@return (fun())? cancel # 可重复调用的取消函数，取消后可重新监听。
---@return string? err # 缺少宿主接口或同一实例重复监听时返回错误信息。
function wechat.watch(callback) end

---唤醒并直达微信 4.x 目标会话（单次点击只置前一个窗口，不移动系统鼠标光标）：
---若目标会话已作为独立聊天小窗打开，则仅还原并置前该独立聊天窗；
---否则还原并置前微信主窗口，若目标会话在左侧首屏可见列表中，则通过 UIA 选中或基于 UIA 行坐标发送无光标客户区点击直接切到该会话；若已滚出首屏则仅唤醒主窗口。
---@param id string # `WeChatMessage.id` 非空会话标识。
---@return boolean ok # 成功置前目标独立聊天窗或微信主窗口时返回 true，微信未运行或无主窗口时返回 false。
function wechat.activate(id) end

return wechat
