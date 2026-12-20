# 网易邮箱大师

`plugins/netease-mailmaster/` 适用于 Windows x64 和 Island 0.4.9 起的宿主，按网易邮箱大师 5.0.1.1012 的本机索引和界面开发。需要先在客户端登录并开启同步。客户端更新可能改变索引或窗口控件。

## 源码调试与打包

目前只收录开发版。按[开发指南](../../docs/guide/index.md)设置 0.4.9 或更高版本的 `$island` 和 `$cli`。以下 PowerShell 命令从仓库根目录执行。仅构建此插件需要 .NET Framework 4.8 x64 及其 WPF 组件。

```powershell
$dir = & .\plugins\netease-mailmaster\stage.ps1
```

[装配脚本](stage.ps1)用系统的 `csc.exe` 编译两个辅助程序，连同 Lua 和图标放在本插件的 `target/dev/netease-mailmaster/`。首次构建从 NuGet 下载[锁定的依赖](helpers/packages.json)，校验 SHA-256 后提取所需程序集和许可声明。缓存位于本插件的 `target/nuget/`，可用 `-Cache` 指定已含对应 `.nupkg` 文件的本机目录。

使用 Debug 或 `dev-tools` 宿主时，监听装配目录的上一级：

```powershell
& $island --dev-plugins (Split-Path $dir)
```

使用正式版宿主时，直接对 `$dir` 打包、验签并[本地导入](../../docs/guide/publish.md#本地导入)。仓库的通用打包脚本不会装配本插件的回复和已读同步程序。

```powershell
$package = '.\plugins\netease-mailmaster\target\netease-mailmaster-1.4.1.island'
& $cli pack $dir --output $package
if ($LASTEXITCODE) { throw '打包失败' }
& $cli verify $package
if ($LASTEXITCODE) { throw '校验失败' }
```

## 收件箱和回复

- 默认按需显示。点信封或数字展开收件箱。单封直接显示详情，多封每页三封。点主题查看发件人和正文预览，点「打开邮箱」唤起客户端。可关闭提醒中的邮件预览。
- 插件以只读方式访问本机账号索引、收件箱和正文缓存。正文延迟到达时会重试，预览去掉可识别的历史引用。引用格式或缓存不完整时请以客户端原文为准。
- 「回复」重新核对所选原信，通过短时共享内存把必要字段交给 `MailReply.exe`。辅助程序生成临时纯文本 EML，交由邮箱大师打开，匹配新窗口的 Message-ID 后调用单人回复控件并将编辑窗口置前。缺少唯一地址或匹配失败时请在客户端手动回复。插件不发送邮件。
- 回复副本不包含附件，缺少完整正文时可能只含摘要。临时文件用完后会尝试删除，异常退出时临时目录可能保留 `IslandMail-*.eml`。请在客户端核对发件账号和收件人。

## 可选的单封已读同步

查看未读和回复无需另外授权。要同步已读，请在对应邮箱服务商开启 IMAP，并在 Island 的插件设置中为该账号保存客户端授权码或应用专用密码。可在同一位置移除本机凭据。支持 QQ 邮箱、Foxmail、网易 163、126、yeah.net 和允许应用专用密码的 Gmail。

只有点击「标为已读」才会启动 `MailSeen.exe`。授权码经匿名管道传入。辅助程序通过 TLS 连接预设 IMAP 服务的 993 端口，核对收件箱、UID、可用的 UIDVALIDITY、Message-ID 和发件人。只给匹配的邮件追加 `\Seen` 标志，回读确认后更新岛内计数。客户端按自身节奏同步。若十分钟内仍未同步或插件被重载，岛内显示会重新以本机索引为准。

## 离线验证

按上面的步骤装配调试目录，跳过启动宿主。使用 Python 3.11 及以上的 x64 版本、宿主的 `lua51.dll` 和相邻宿主源码：

```powershell
$dll = Join-Path (Split-Path $island) 'lua51.dll'
python -B -m plugins.netease-mailmaster.tests.test_plugin $dll ..\island\sdk\lua
.\plugins\netease-mailmaster\tests\test-native.ps1 $dll
Push-Location .\qa\host
cargo test --locked --test plugin_netease_mailmaster
Pop-Location
```

测试使用临时 SQLite 数据库、模拟凭据和内存中的 IMAP 应答，覆盖正文延迟、嵌套引用、回复目标、EML、进程管道和单封已读。宿主联测独立验证加载、四个渠道的预览、设置页、翻页、选信、过期点击和卸载。无需连接真实邮箱或发送邮件。
