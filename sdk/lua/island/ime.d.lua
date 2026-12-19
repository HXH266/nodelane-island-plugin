---@meta island.ime

---@class IslandImeStatus
---@field chinese boolean # 当前是否为中文输入模式（false 为英文或直接键盘输入）。
---@field caps_lock boolean # 系统 Caps Lock 大写锁定是否开启。
---@field full_shape boolean # 全角字符模式是否开启（false 为半角）。
---@field chinese_punctuation boolean # 中文标点模式是否开启（false 为英文标点）。
---@field controllable boolean # 当前目标窗口是否支持切换中英模式（密码框或未安装中文输入法时为 false）。
---@field convertible boolean # 当前目标窗口是否处于可切换全半角与中英标点的中文输入法上下文。
---@field lang string # 规范化 BCP-47 语言短码，如 "zh-CN"、"zh-TW"、"en-US"。
---@field name string # 当前输入法或键盘布局显示名称，如 "微软拼音"、"搜狗拼音"、"美式键盘"。
---@field window integer # 当前跟踪的前台顶层窗口标识，用于区分同窗口按键切换与跨窗口切焦。

---@class IslandIme
---@field status fun(): IslandImeStatus # 读取当前前台输入法中英、大小写、全半角、标点与布局名称快照。
---@field watch fun(event?: string): IslandSubscription?, string? # 监听输入法与大小写状态变化并通过事件唤醒（默认 "island.ime"）。
---@field toggle_mode fun(chinese?: boolean): IslandImeStatus # 切换或设置当前目标窗口的中英输入模式，返回最新快照。
---@field toggle_caps fun(enabled?: boolean): IslandImeStatus # 切换或设置系统 Caps Lock 大写锁定，返回最新快照。
---@field toggle_shape fun(full_shape?: boolean): IslandImeStatus # 切换或设置当前目标窗口的全角 / 半角字符模式，返回最新快照。
---@field toggle_punctuation fun(chinese_punctuation?: boolean): IslandImeStatus # 切换或设置当前目标窗口的中文 / 英文标点模式，返回最新快照。
---@field open_settings fun(): boolean # 打开 Windows「语言和区域」设置页（ms-settings:regionlanguage）。
local ime = {}

return ime
