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

- `chinese`：`true` 表示中文输入模式，`false` 表示英文或直接键盘输入。微软拼音等按开关和原生位（`IME_CMODE_NATIVE`）判断；微信输入法按开关（`IMC_GETOPENSTATUS`）判断。搜狗拼音、搜狗五笔优先采用实际变化的开关或原生位。
- `caps_lock`：系统 `VK_CAPITAL` 大写锁定开关（读取前自动同步线程队列锁定态）。
- `full_shape`：全角字符（`IME_CMODE_FULLSHAPE`）状态。中文布局切到英文后仍可使用全角英数；切换宽度不主动切回中文。
- `chinese_punctuation`：中文输入时是否使用中文标点。通常读取 `IME_CMODE_SYMBOL`；微信输入法不更新该位，监听器按 IME 窗口从中文标点开始跟踪 `Ctrl + .`。单按 Shift 切到英文时显示英文标点，切回中文时恢复该窗口的标点选择；切换到其他输入法后重置。微信默认使用英文标点或插件启动前已切换过时，推断可能与实际不符。
- `controllable`、`convertible`：分别标识当前窗口是否支持切换中英模式、是否具备中文输入法转换上下文。禁止转换（`IME_CMODE_NOCONVERSION`）、没有 IME 窗口或查询超时时均为 `false`。
- `shape_available`：是否可以显示全半角。为 `false` 时，`full_shape` 不代表半角。
- `shape_controllable`：是否可以用 `toggle_shape` 切换全半角。为 `false` 时按钮应禁用，调用只返回当前状态。
- `lang`、`name`：当前键盘布局 BCP-47 短码（如 `"zh-CN"`、`"en-US"`）及输入法或键盘布局显示名。
- `source_id`：供比较的输入法配置标识。比如微信输入法和微软拼音可能共用同一中文布局，`lang` 和 `chinese` 都不变时也能用它区分。切换同一输入法的中英或全半角不会改变标识。
- `window`：当前跟踪的前台顶层窗口句柄数值。当宿主进程自身浮窗处于键盘导航状态且焦点不在内部 `Edit` 编辑框时，模块在各 VM 实例内独立回退到上一个存活的外部窗口。

输入法识别参考 [BongoCat 的 Windows 实测](https://github.com/ayangweb/BongoCat/blob/master/docs/adr/0096-windows-input-source-identity-and-icons.md)和 [WinRust 的配置校验](https://github.com/HuhDept/WinRust/blob/main/plugins/topbar/src/lang/profile.rs)。每次查询都创建并释放 TSF 管理器，只缓存显示名称。键盘配置语言与前台布局匹配时用语言、CLSID 和配置 GUID 标识输入法，否则回退到键盘布局。Windows 启用「允许我为每个应用窗口使用不同的输入法」时，同语言的会话配置可能与个别窗口不同。

`ime.watch(event?)` 启动独立 STA 监听线程，默认事件名为 `"island.ime"`，成功返回支持 `:cancel()` 的订阅句柄，失败返回 `nil, err`。前台或焦点变化、修饰键与切换键触发状态采样。同布局切换可能不通知后台进程，因此每 200 毫秒额外核对前台窗口和输入法标识，未变时不向输入法窗口发送查询消息。仅在快照变化时通过 `IslandApi::post` 投递唤醒；`unload` 或 `:cancel()` 时停止定时器、卸载钩子并回收线程。

搜狗部分版本不持续同步中英状态。监听器参考 [WinTips](https://github.com/DoYouNatureQ/WinTips/blob/main/Core/LanguageSwitch.cs)，单独松开 Shift 后每 50 毫秒复查一次。读数从未变化时，等待 350 毫秒再按手势推断；读数曾跟随切换时，连续两次观察满 2 秒仍无变化才恢复手势推断。切换焦点或输入法会取消本次推断。Shift + 空格只触发宽度检查，不算单按 Shift。

## 快捷切换与系统设置

仅在用户操作回调中调用：`ime.toggle_mode(chinese?)`、`ime.toggle_caps(enabled?)`、`ime.toggle_shape(full_shape?)`、`ime.toggle_punctuation(chinese_punctuation?)` 均返回更新后的最新快照表；`ime.open_settings()` 打开 Windows「语言和区域」（`ms-settings:regionlanguage`）系统设置页。

`ime.toggle_punctuation()` 仅在中文输入模式下生效。新版搜狗拼音、微信输入法和微软拼音直接写标点位可能只改变读数，不改变输出，因此按钮向仍有焦点的目标发送 `Ctrl + .`。请在输入法中启用这个快捷键，否则可能触发前台应用的同名快捷键。中文标点图标是空心句号 `。，`，英文标点图标是实心点 `.,`。

输入法指示插件默认仅在同一窗口内提示输入法、中英和全半角变化。切换输入法时，「输入法与中英切换提示」显示新名称，随之改变的模式和宽度不另行提醒。单独切换全角或半角时，即使没有常驻显示全半角，也可收到「全半角切换提示」。两项提醒可在「渠道与诊断」分别调整。点击岛上的切换按钮只更新状态，不重复提醒。

**搜狗拼音**：无需开启快捷键即可从搜狗状态栏右键菜单切换全半角。`ime.watch()` 在菜单关闭后读取宽度，点击状态栏的标点图标后也会更新。插件只读搜狗「快捷键 → 输入切换」中的「全半角切换」开关（`SogouPY\env.ini` 的 `Setting/ShortCutShape`）。开启时跟踪 `Shift + 空格` 并启用岛上的全半角按钮；关闭或读不到时仍显示搜狗上报的宽度。

搜狗拼音 16.11 在快捷键生效后可能仍返回旧转换码。监听器按 IME 窗口跟踪中文模式的 `Ctrl + .` 和可选的 `Shift + 空格`，搜狗同步转换码后以实际读数为准。新窗口只报 `0x1` 时按默认中文标点起步；若自定义了默认标点或插件启动前已切换过，可点搜狗状态栏的标点图标校准。带 `0x10000000` 私有位的旧版及搜狗五笔沿用转换码读写。

**微信输入法**可能沿用其他输入法的转换码，直接写全角位也不改变实际输出。输入法指示插件默认开启「灵动岛显示 → 输入法兼容」中的微信全半角兼容。请在微信输入法的快捷键设置中启用「全/半角切换」，否则点击全半角按钮可能输入普通空格。

插件调用 `ime.set_wetype_shape_hotkey(true)` 后，`ime.watch()` 从半角开始跟踪 Shift + 空格，`toggle_shape` 仅向仍有焦点的目标发送该快捷键。状态由按键推断；通过其他方式切换导致显示不符时，切回半角并关闭再开启该选项即可校准。

[随包模块](index.md) · [可运行示例](../examples/index.md)
