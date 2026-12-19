# 输入法与大小写

随包文件为 `island/ime.dll`。在插件线程调用 `local ime = require "island.ime"` 读取当前前台窗口的输入法转换模式、系统 Caps Lock 大写锁定状态及输入法显示名，并订阅实时变化或执行快捷切换。

```lua
local ime = require "island.ime"
island.on("island.ime", function()
  local s = ime.status()
  island.log.info(s.name, s.chinese, s.caps_lock)
end)
local watch = assert(ime.watch())
island.on("unload", function() watch:cancel() end)
```

## 状态读取与变化订阅

`ime.status()` 返回当前快照表：

- `chinese`：`true` 表示中文输入模式，`false` 表示英文或直接键盘输入。中文布局下，输入法须已开启且未设置 `IME_CMODE_NOCONVERSION`。微软拼音等还须启用 `IME_CMODE_NATIVE`；微信输入法的原生位可能不随中英切换变化，因此按开关状态（`IMC_GETOPENSTATUS`）判断。
- `caps_lock`：系统 `VK_CAPITAL` 大写锁定开关（读取前自动同步线程队列锁定态）。
- `full_shape`、`chinese_punctuation`：全角字符（`IME_CMODE_FULLSHAPE`）与中文标点（`IME_CMODE_SYMBOL`）状态。
- `controllable`、`convertible`：分别标识当前窗口是否支持切换中英模式，以及是否具备激活的中文输入法转换上下文（支持全半角与中英标点切换）；密码框（`IME_CMODE_NOCONVERSION`）或无 IME 窗口均为 `false`。
- `lang`、`name`：当前键盘布局 BCP-47 短码（如 `"zh-CN"`、`"en-US"`）及输入法或键盘布局显示名（由后台 STA 线程持久复用 TSF `ITfInputProcessorProfileMgr` 实例并结合 IMM32 / 系统键盘布局注册表缓存解析）。
- `window`：当前跟踪的前台顶层窗口句柄数值。当宿主进程自身浮窗处于键盘导航状态且焦点不在内部 `Edit` 编辑框时，模块在各 VM 实例内独立回退到上一个存活的外部窗口。

`ime.watch(event?)` 启动独立 STA 监听线程，默认事件名为 `"island.ime"`，成功返回支持 `:cancel()` 的订阅句柄，失败返回 `nil, err`。线程仅监听前台根窗口焦点 `WinEvent` 与 `WM_INPUT` 键盘修饰/切换键事件（过滤常规字母数字、无修饰空格/句号及按键长按连发，无空载轮询定时器），仅在快照实际变化时通过 `IslandApi::post` 投递唤醒，`unload` 或 `:cancel()` 时卸载钩子并阻塞回收线程。

## 快捷切换与系统设置

仅在用户操作回调中调用：`ime.toggle_mode(chinese?)`、`ime.toggle_caps(enabled?)`、`ime.toggle_shape(full_shape?)`、`ime.toggle_punctuation(chinese_punctuation?)` 均返回更新后的最新快照表；`ime.open_settings()` 打开 Windows「语言和区域」（`ms-settings:regionlanguage`）系统设置页。

[随包模块](index.md) · [可运行示例](../examples/index.md)
