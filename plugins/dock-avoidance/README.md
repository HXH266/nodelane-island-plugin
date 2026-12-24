# 自动避让

开发版，要求宿主 0.4.13 及以上。启用后，顶部和右侧的停靠区与脱离胶囊会让开窗口控制按钮、标签页关闭按钮和新建标签页按钮。可在插件设置中关闭脱离胶囊参与，调整间距（默认 6 DIP）和归位延迟（默认 1 秒）。停用后恢复手动位置。

`init.lua` 按屏幕、停靠边和交互状态筛选参与者，逐岛管理可打断的归位计时。`policy.lua` 先向下搜索五个自身高度，再向右换列，仍无解再尝试更低的位置。同屏胶囊之间预留 16 DIP，跨屏独立计算。窗口和标签栏识别在 [island.obstacles](../../docs/modules/obstacles.md) 中，修改软件适配或策略只需更新插件。

在插件仓库根目录装配调试目录：

```powershell
cargo build --locked -p island-obstacles
if ($LASTEXITCODE) { throw '编译失败' }
$entry = '.\target\dev\dock-avoidance'
New-Item -ItemType Directory -Force "$entry\island" | Out-Null
Copy-Item .\plugins\dock-avoidance\*.lua $entry
Copy-Item .\target\debug\island_obstacles.dll "$entry\island\obstacles.dll"
..\island\target\debug\island.exe --dev-plugins .\target\dev
```

在 `qa/host` 执行 `cargo test --locked --test plugin_dock_avoidance`。实机验证时同时启用一个常驻活动，在不同缩放的屏幕间移动窗口，检查切换前台、增删标签、悬停冻结、归位与卸载。
