# FluxDown

`plugins/fluxdown/` 适用于 Windows x64 和 Island 0.4.9 起的宿主，按 FluxDown 0.6.14 的本机数据结构和[管理 API](https://github.com/zerx-lab/FluxDown/blob/v0.6.14/website-v2/public/openapi.json)开发。客户端更新后，数据库字段或接口可能变化。

## 安装

在 Island 插件商店搜索「FluxDown」，或[本地导入](../guide/publish.md#本地导入) `packages/fluxdown-1.0.2.island`。图标取自 FluxDown 0.6.14 的 Windows 客户端，随包提供，无需手动提取。

## 源码调试与打包

从插件仓库根目录用 PowerShell 执行。按[开发指南](../guide/index.md)设置 `$island` 和 `$cli`。

```powershell
$dir = '.\target\dev\fluxdown'
New-Item -ItemType Directory -Force "$dir\fluxdown.store" | Out-Null
Copy-Item .\plugins\fluxdown\*.lua $dir
Copy-Item .\plugins\fluxdown\assets\* "$dir\fluxdown.store"
& $island --dev-plugins .\target\dev
```

正式版宿主请跳过 `--dev-plugins`。单独构建并验签时使用 Island 0.4.9 或更新版本的 CLI，安装包输出到 `target/packages/`：

```powershell
.\scripts\pack.ps1 -Only fluxdown -Cli $cli
```

## 查看和控制下载

- 胶囊按需出现，点图标或数字展开。单任务显示文件名、进度、速度和剩余时间。多个任务每页两项。「打开」和完成、失败提醒可唤起客户端。首次加载不补发历史提醒。
- 分段按文件中的起止字节定位，从各自起点填充。亮色表示已下载，浅色表示最近有写入的分段中剩余的部分。暂停后保留各段位置。没有可用分段时显示总进度。速度和剩余时间按近期字节增量估算，可能落后于客户端。
- 插件只读访问 `%LOCALAPPDATA%\FluxDown\flux_down.db`。查看进度和接收提醒无需令牌。共享屏幕时可关闭「提醒中显示文件名」，展开列表仍显示文件名。
- 需要暂停或继续时，在 FluxDown 的「设置 → API 服务」开启管理 API，关闭局域网访问。在 Island 的插件设置中填写同一端口和访问令牌，点击「测试连接」。默认端口为 `17800`。令牌通过宿主凭据接口保存在本机，可在设置中清除。
- 每次操作只针对选中行。插件核对回环监听进程、任务 ID、创建时间和状态后，请求该任务的 `pause` 或 `continue`。非标准安装路径或客户端版本不匹配时控制可能不可用。

## 离线验证

在仓库根目录使用 Python 3.11 及以上的 x64 版本、宿主的 `lua51.dll` 和相邻宿主源码。离线测试可直接运行，无需安装 FluxDown。

```powershell
$dll = Join-Path (Split-Path $island) 'lua51.dll'
python -B -m plugins.fluxdown.tests.test_plugin $dll ..\island\sdk\lua
```

测试在临时目录构造任务库，用模拟管理 API 检查加载、预览、分段重排、未知大小、同名任务、翻页、过期操作、提醒去重和卸载取消。可在「渠道与诊断」查看下载进度预览，预览中的按钮不操作任务。
