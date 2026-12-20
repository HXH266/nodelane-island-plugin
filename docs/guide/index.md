# 运行第一个插件

在 Windows 11 x64 上运行 `my-status.lua`，修改「显示文字」，看桌面和预览一起更新。以下 PowerShell 命令从 `island-plugins` 仓库根目录运行。

## 1. 准备工具

**已有二进制**：将 `$island` 和 `$cli` 设为 `island.exe` 和 `island-cli.exe` 的路径，在宿主同目录保留同版 `island-preferences.exe`、`lua51.dll` 和运行库。CLI 单独分发，受邀开发者可从[开发者平台下载](https://island-dev.nodelane.net/apps/island-cli)。

**从源码构建**：把 `island` 仓库放在 `island-plugins` 旁边。安装 Rustup（MSVC）、Visual Studio x64 C++ 工具和 Windows SDK，再运行：

```powershell
Push-Location ..\island
git submodule update --init -- third_party/luajit
cargo build --locked -p island -p island-preferences --bins
Pop-Location
$island = '..\island\target\debug\island.exe'
$cli = '..\island\target\debug\island-cli.exe'
```

用 LuaLS 打开插件仓库根目录。`.luarc.json` 已配置 LuaJIT 和两份 SDK。宿主在其他位置时，把 `../island/sdk/lua` 改为实际路径。

## 2. 复制示例

```powershell
New-Item -ItemType Directory -Force .\target\dev | Out-Null
if (!(Test-Path .\target\dev\my-status.lua)) { Copy-Item .\sdk\examples\my-status.lua .\target\dev\ }
```

**正式版**：接下来[打包并导入示例](publish.md#本地导入)，跳过源码监听。

**Debug 或 `dev-tools` 构建**：从托盘退出正在运行的 NodeLane Island，再监听入口的**父目录**：

```powershell
& $island --dev-plugins .\target\dev
```

桌面应显示「就绪」。

## 3. 验证更新

1. 打开「NodeLane Island 插件与偏好 → 插件 → 已安装 → 我的状态」。
2. 在「设置」把「显示文字」改为「忙碌」。
3. 切到「渠道与诊断」，核对「当前状态」的预览和桌面读数。

使用源码监听时，打开 `target/dev/my-status.lua`，把 `view` 中的 `local text = ...` 改为：

```lua
local text = island.ui.text("状态：" .. state.message, { key = "message" })
```

用 UTF-8 保存。宿主自动重载，桌面和预览都应显示「状态：忙碌」。两处用的是同一个 `view` 函数。

没有变化？先查看诊断。同 ID 已安装的包优先于源码，用户设置优先于 Header 默认值。

[开发指南](../index.md) · [选择 API](api.md) · [打包和导入](publish.md#本地导入)
