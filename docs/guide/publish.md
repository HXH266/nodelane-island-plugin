# 打包、导入与发布

**官方源只读，用 `submit` 提审。** 在 `island-plugins` 根目录用同一 PowerShell 会话执行，失败即停。试用示例见[本地导入](#本地导入)。

## 1. 确认目标

替换 ID、版本和 [CLI 路径](https://island-dev.nodelane.net/apps/island-cli)（`--help` 须含 `submit`）。首次使用：7 天内通过邀请设密，在[账户与令牌](https://island-dev.nodelane.net/account)创建 **Publish and read** 令牌。

```powershell
$ErrorActionPreference = 'Stop'
$cli = "$HOME\Downloads\island-cli.exe"
$id = 'notes'
$version = '0.2.3'
$store = ".\plugins\$id\store"
$pkg = ".\packages\$id-$version.island"
# 首次执行 & $cli login，按提示输入令牌
& $cli status | Select-String -SimpleMatch " $id "
if ($LASTEXITCODE) { throw '查询失败' }
```

- **停止**：该 ID 有待审核或待确认上架版本，或目标版本已上架。
- **首发**：选未占用的 ID（1–64 字符，`^[a-z0-9]+(-[a-z0-9]+)*$`，排除 `host`、`island-cli`、Windows 保留名）。正式发行时设 `build.json` 的 `release` 为 `true`。
- **更新**：沿用原账号、ID 和最新上架版签名。更新、退回重提都须升版。
- **核对**：`plugins/<id>/init.lua` 的 `@id`、`@version` 对应 `$id`、`$version`（三段非负整数）。
- **分类**：`@tags` 必须至少包含一个商店分类标签，清单见 `island` 仓库的 `docs/design/plugin-publishing.md`。

## 2. 打包前托管截图

插件目录需有 `assets/icon.png` 和宿主预览 `store/expanded.png`。同账号、同图、同图注的 `island-dev.nodelane.net/screenshots/` 清单可复用。否则（含旧官网直链）替换图注后上传，静态 PNG ≤ 8 MiB，上传即公开。

```powershell
& $cli screenshot "$store\expanded.png" "展开视图" --output "$store\screenshots.new.json"
if ($LASTEXITCODE) { throw '截图托管失败' }
Move-Item "$store\screenshots.new.json" "$store\screenshots.json" -Force
```

## 3. 打包与联测

按插件 README 构建额外产物。只打目标 ID，脚本自动装配、签名、验签。私钥留在仓库外。

```powershell
.\scripts\pack.ps1 -Only $id -Cli $cli
```

核对输出 `target/packages/<id>-<版本>.island`，移至 `$pkg`，只移除该 ID 的旧包。每个发行 ID 保留一份。

```powershell
Push-Location .\qa\host
try { cargo test --locked --test packages } finally { Pop-Location }
if ($LASTEXITCODE) { throw '联测失败' }
```

## 4. 提交审核

通过[网页](https://island-dev.nodelane.net/publish)或 CLI 提交**联测通过的原包**，二选一。可同时附源码 ZIP（合计 ≤ 64 MiB），仅投稿人和审核员可登录下载，只有原包上架。

附源码时，用 `& $cli submit $pkg --source-zip .\target\source.zip` **替换**下方首行（CLI `0.4.9-portal.2` 起）。ZIP 放在插件目录外，含对应源码、依赖清单和构建说明，不含私钥或令牌。

```powershell
& $cli submit $pkg
if ($LASTEXITCODE) { throw '提审未确认，先查 status' }
& $cli status | Select-String -SimpleMatch " $id $version "
```

报告 **ID、版本、提交号、状态**。待审核：等另一人审核；已退回：修复后升版；待确认上架：失败由审核员重试，勿重提。仅 **已上架** 表示发布完成。

## 本地导入

[准备示例](index.md)后无需登录。已有 `.island` 可直接导入。

```powershell
& $cli pack .\target\dev\my-status.lua --output .\target\my-status.island
if ($LASTEXITCODE) { throw '打包失败' }
& $cli verify .\target\my-status.island
```

退出调试实例，运行 `& $island`，在「插件 → 已安装 → 导入插件包」选择验签通过的文件。开发与安装凭据隔离。

**仅自管源**：`& $cli login --source $source` 输入该源 API 密钥，再用 `& $cli publish $pkg --source $source`。`$source` 为 NuGet V3 服务索引。
