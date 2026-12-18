# 可运行示例

示例在 `sdk/examples/`。先[准备开发宿主](../guide/index.md)。切换开发目录前，从托盘退出当前实例，否则新命令只会激活它。以番茄钟为例，在插件仓库根目录执行：

```powershell
New-Item -ItemType Directory -Force .\target\examples | Out-Null
Copy-Item .\sdk\examples\pomodoro.lua .\target\examples\
& $island --dev-plugins .\target\examples
```

## 桌面交互

| 文件 | 可以验证什么 |
| --- | --- |
| `my-status.lua` | 修改「显示文字」，核对桌面和预览。两者复用同一个 View 构建函数 |
| `pomodoro.lua` | 暂停、继续、完成提醒和偏好预览 |
| `tasks.lua` | 点「模拟」推进下载、构建和导出。测试批量进度、取消、失败重试和迟到回执 |
| `power_ffi.lua` | 通过 LuaJIT FFI 调用 `GetSystemPowerStatus`，区分无电池、未知和有效读数 |

`tasks.lua` 按同源同批合并 Activity。下载按总完成量计算，已完成的项目仍计入分母；总量未知或单位混合时显示项数和阶段。进度达到 100% 仍等校验成功。取消不报成功，重试撤回旧提醒。

## 随手记（开发中）

`dev/notes.lua` 需要已加入 `ui.text_editor` 的开发版宿主。按上面的方式切换监听目录：

```powershell
& $island --dev-plugins .\dev
```

- **记录**：空列表直接显示编辑框。点「＋」按默认类型新建，长按新建另一种。点正文输入，`Enter` 换行，`Ctrl+Enter`、`Tab`、`Esc` 或失焦均提交。连续记录时，点「＋」就能保存当前内容并打开下一条。
- **置顶**：点任一行的图钉即可换钉，再点取消。未置顶时顶行随页切换；置顶后只翻下方列表。横排胶囊默认显示未完成待办数，没有待办时显示便签数；置顶后改为显示首行，可在设置中隐藏。
- **修改与恢复**：点条目编辑或切换便签与待办。勾选后可原地撤勾，收起后从「已完成」恢复。清空正文不会删掉原记录。点垃圾桶删除后有 5 秒可撤销。

记录保存在本机 `%LOCALAPPDATA%\Island\state\notes.sqlite3`，使用 Windows 自带的 SQLite。已完成待办默认保留 30 天，可在设置中调整。渠道预览使用示例内容。

## 偏好页

把命令中的 `pomodoro.lua` 换成下列文件名。进入「NodeLane Island 插件与偏好 → 插件 → 已安装」选择示例。这四项只提供偏好页，使用本地模拟数据。

- **`account.lua` · AI 额度**：添加服务，模拟密钥填 `demo` 测试成功，其他值失败。把阈值调到 35% 以上再保存。试试取消草稿、删除后 5 秒内撤销。接入网络见[测试连接](../modules/http.md)，实际查询见 [AI 额度发行插件](quota.md)。
- **`bilibili.lua` · B 站动态**：首次授权自动过期，点「重新授权」即可。切换账号会取消旧请求、清空失效分组，最终只保存所选 ID。真实扫码和消息提醒见[发行插件](plugins.md#哔哩哔哩)。
- **`nodeseek.lua` · NodeSeek 规则**：点「测试规则」，交换顺序可将「包含」改判为「排除」。可批量启停筛选结果，清空搜索后再排序。网页登录、每日签到、消息提醒和新帖监控见 [NodeSeek 发行插件](nodeseek.md)。
- **`mijia.lua` · 米家设备**：开关台灯，观察亮度控件和趋势图；离线插座不可操作。「模拟统计」展示折线图和柱状图。

## 目录插件

`lua_c/` 和 `native_counter/` 需要先[编译原生示例](native.md)。不要直接监听整个 `sdk/examples/`。

[开发指南](../index.md) · [发行插件](plugins.md)
