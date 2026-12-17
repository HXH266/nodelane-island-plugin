# 打包、导入与发布

先[准备工具并复制示例](index.md)，确认 `target/dev/my-status.lua` 已存在。以下命令在 `island-plugins` 仓库根目录运行，本地打包和验签不需要登录。

## 打包

发布 ID 共 1–64 个字符，只用小写字母和数字，词间可加单个连字符，避开 `host` 和 Windows 保留名。`@version` 用三段规范十进制非负整数，`@min_host` 可指定最低宿主版本。

```powershell
$package = '.\target\my-status-0.1.0.island'
& $cli pack .\target\dev\my-status.lua --output $package
if ($LASTEXITCODE) { throw '打包失败' }
& $cli verify $package
if ($LASTEXITCODE) { throw '校验失败' }
```

`verify` 成功输出 `my-status-0.1.0.island`，不会执行插件。`pack` 不覆盖已有文件。更新时提高 `@version`，换用新文件名。

带资源或 [DLL](../modules/index.md) 时，把入口移到 `target/dev/my-status/init.lua`，改用 `pack .\target\dev\my-status`。输出文件放在打包目录之外。

首次签名自动生成 Ed25519 身份，存入 Windows 凭据管理器。使用 `--key FILE` 时提供 32 字节原始种子，私钥放在仓库和打包目录之外。

## 本地导入

从托盘退出调试实例，执行 `& $island` 无参数启动。在「插件 → 已安装 → 导入插件包」选择 `$package`，核对后确认。新装立即启用，按[上手页](index.md)第 3 步验证更新。卸载后保留设置。

开发凭据按入口绝对路径隔离，安装后按签名公钥指纹隔离。导入后可能需要重新填写凭据。

## 发布到插件源

将 `$source` 设为有发布权限的 NuShelf 根站或命名源的服务索引，例如 `https://packages.example.org/v3/index.json` 或 `https://packages.example.org/feeds/plugins/v3/index.json`。仅本机回环地址可用 HTTP。

`login` 无回显输入 API 密钥；`publish` 原样上传已签名的包并回读校验。

```powershell
& $cli login --source $source
if ($LASTEXITCODE) { throw '登录失败' }
& $cli publish $package --source $source
```

[开发指南](../index.md) · [发行插件](../examples/plugins.md)
