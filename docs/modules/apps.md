# 应用图标、焦点与唤醒

随包文件为 `island/apps.dll`。仅在插件线程调用 `local apps = require "island.apps"`。模块面向 `island.notifications.watch({ all = true })` 等通用通知场景，提供应用图标异步解析、前台焦点检测、窗口唤醒与验证码识别。

## 异步解析应用名称与图标

`apps.resolve(source, callback)` 接收非空的 Windows 应用标识（AUMID），将其送入单线程 STA COM 队列查询 `FOLDERID_AppsFolder`：

- 成功入队或命中缓存返回 `true`，宿主未就绪或模块已关闭返回 `false`。
- 回调参数为 `{ source = source, name = string?, icon = string? }`：`name` 为系统返回且不同于原始 AUMID 的显示名称；`icon` 为等比缩放至 `64 × 64` 以内的标准 RGBA PNG 字节，可直接传给 `ui.image_source({ bytes = info.icon })` 或 `ui.image`。
- 模块内建最多 128 项内存缓存，未收录于 `AppsFolder` 的标识附带 120 秒负缓存冷却，避免高频消息重复查询 Shell。
- `apps.close()` 清空队列并阻塞回收后台工作线程，可重复调用；插件 `unload` 时自动执行。

## 前台判断、唤醒与系统设置

- `apps.is_foreground(source, app_name?)` 检查当前处于系统前台的非最小化、非隐藏顶层窗口是否归属于该应用。依次核对窗口 `PKEY_AppUserModel_ID`、进程包标识 `GetApplicationUserModelId` 以及可执行文件名词干（排除通用词）。
- `apps.activate(source, app_name?)` 仅在用户点击回调中调用：
  1. 按桌面 Z 序自顶向下查找匹配的可见主窗口，优先还原并置顶未最小化窗口，必要时短暂挂载输入队列移交前台焦点，成功返回 `"window"`；
  2. 未找到运行窗口时校验 AUMID 安全性（拒绝控制字符、路径越界与任意 URI 协议），依次通过 `IApplicationActivationManager` 与 `shell:AppsFolder\<AUMID>` 请求系统启动应用，成功返回 `"launched"`，否则返回 `false`。
- `apps.open_notification_settings()` 固定拉起 Windows「系统 → 通知」设置页（`ms-settings:notifications`），不接受外部参数。

## 验证码提取与正则匹配

- `apps.verification_code(text)` 同步提取紧邻中英文验证提示词（验证码、安全码、动态口令、`verification code`、`OTP`、`G-123456` 等）的 4–8 位短码，自动剥离 `G-` 前缀及分组空格与连字符，排除手机号、错误码、邮编、长订单号和链接参数。未匹配时返回 `nil`。
- `apps.regex_match(pattern, text, case_sensitive?)` 使用 Rust 字节正则匹配 UTF-8 文本，支持多行 `^`/`$`、`(a|b)`、ASCII `\d`/`\b` 等语法。默认忽略 ASCII 大小写，编译状态上限 256 KiB，缓存最近编译的 48 项。匹配返回 `true` 或 `false`，语法无效或模式超过 512 字节时返回 `nil, err`。

[随包模块](index.md) · [可运行示例](../examples/index.md)
