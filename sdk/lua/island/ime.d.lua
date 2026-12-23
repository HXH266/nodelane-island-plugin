---@meta island.ime

---@class IslandImeStatus
---@field chinese boolean # 当前是否为中文输入模式（false 为英文或直接键盘输入）。
---@field caps_lock boolean # 系统 Caps Lock 大写锁定是否开启。
---@field full_shape boolean # shape_available 时表示全角（true）或半角（false）。微信输入法、搜狗拼音可按快捷键推断。
---@field chinese_punctuation boolean # 中文输入时是否使用中文标点。微信输入法和新版搜狗拼音按窗口跟踪 Ctrl + 句号。
---@field controllable boolean # 当前目标窗口是否支持切换中英模式（密码框或未安装中文输入法时为 false）。
---@field convertible boolean # 当前窗口是否具备中文输入法转换上下文。
---@field shape_available boolean # 当前是否可以显示全半角。
---@field shape_controllable boolean # 当前是否可以用 toggle_shape 切换全半角；搜狗拼音可只读。
---@field lang string # 规范化 BCP-47 语言短码，如 "zh-CN"、"zh-TW"、"en-US"。
---@field name string # 当前输入法或键盘布局显示名称，如 "微软拼音"、"搜狗拼音"、"美式键盘"。
---@field source_id string # 输入法配置或键盘布局标识，仅供比较；同一输入法中英切换时不变。
---@field window integer # 当前跟踪的前台顶层窗口标识，用于区分同窗口按键切换与跨窗口切焦。

---@class IslandIme
---@field status fun(): IslandImeStatus # 读取当前前台输入法中英、大小写、全半角、标点与布局名称快照。
---@field watch fun(event?: string): IslandSubscription?, string? # 输入法、输入模式或大小写等状态变化时通过事件唤醒（默认 "island.ime"）。
---@field toggle_mode fun(chinese?: boolean): IslandImeStatus # 切换或设置当前目标窗口的中英输入模式，返回最新快照。
---@field toggle_caps fun(enabled?: boolean): IslandImeStatus # 切换或设置系统 Caps Lock 大写锁定，返回最新快照。
---@field toggle_shape fun(full_shape?: boolean): IslandImeStatus # 切换或设置当前目标窗口的全角 / 半角字符模式，返回最新快照。
---@field set_wetype_shape_hotkey fun(enabled: boolean) # 从半角开始跟踪并使用微信输入法的 Shift+空格。输入法指示插件默认开启，独立使用模块时需显式开启。
---@field toggle_punctuation fun(chinese_punctuation?: boolean): IslandImeStatus # 仅在中文输入时切换标点。新版搜狗拼音、微信输入法和微软拼音使用 Ctrl + 句号。
---@field open_settings fun(): boolean # 打开 Windows「语言和区域」设置页（ms-settings:regionlanguage）。
local ime = {}

return ime
