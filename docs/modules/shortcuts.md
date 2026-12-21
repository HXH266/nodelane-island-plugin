# 本机快捷方式与 Shell 图标

随包文件为 `island/shortcuts.dll`。仅在插件线程调用 `local shortcuts = require "island.shortcuts"`。模块提供本机文件、文件夹和快捷方式的 Shell 图标异步提取、路径类型判断，以及用系统默认程序打开目标，供 `plugins/quick-shortcuts` 等插件使用。

## 打开目标

`shortcuts.open(target)` 通过 `ShellExecuteExW` 的 `open` 动词交给系统默认程序处理，支持 `http(s)://` 网址、文件、文件夹、`.lnk` 快捷方式和 `.exe` 程序，不显示系统错误弹窗，也不创建控制台。

- 成功返回 `true`，无法打开返回 `nil, "failed"`。
- `target` 必须是非空 UTF-8 字符串，不含 NUL 或控制字符，最长 8192 字节；参数错误直接抛出 Lua 错误。
- 只在用户点击回调中调用。调用前可由插件自行检查网址格式或目标是否存在。

## 路径类型

`shortcuts.path_kind(path)` 同步读取文件属性，返回 `"file"`、`"folder"` 或 `"missing"`。参数校验同 `open`。

## 异步提取 Shell 图标

`shortcuts.icon(path, callback)` 将路径送入模块内建的单线程 STA COM 队列，通过 `IShellItemImageFactory` 取 64×64 以内的 Shell 图标（系统为文件、文件夹、快捷方式、程序等显示的图标），编码为标准 RGBA PNG 字节。

- 成功入队返回 `true`，宿主未就绪或模块已关闭返回 `false`。
- 回调参数为 `{ path = path, kind = "file"|"folder"|"missing", icon = string?, error = string? }`：`icon` 可直接传给 `ui.image({ bytes = icon })` 或 `ui.image_source`；目标不存在时 `kind = "missing"`、`error = "missing"`；Shell 查询失败时 `error = "unavailable"`。
- 同一路径的并发请求会合并为一次查询并依次通知所有回调；待处理队列最多 128 项，超出返回 `false`。模块本身不缓存结果，由插件决定内存或磁盘缓存。
- 回调在插件线程触发，支持在回调中更新 Activity；回调里抛出的 `C++ exception` 会向上抛出并停止当前代。
- `shortcuts.close()` 清空队列并阻塞回收后台工作线程，可重复调用；插件 `unload` 时自动执行。

[随包模块](index.md) · [可运行示例](../examples/index.md)
