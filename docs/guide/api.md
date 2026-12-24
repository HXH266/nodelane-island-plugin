# 选择 API

宿主支持单个 `.lua` 文件或插件目录下的 `init.lua`。本仓库的实际插件统一使用 `plugins/<id>/init.lua`，教学示例可用单文件。首个块注释写 Header，必填 `@id`、`@name`、`@version` 和 `@api 1`。

## 谁提供接口

| 要做什么 | 入口 |
| --- | --- |
| 发布内容、监听事件、读写设置 | 宿主全局表 `island` |
| 组合桌面内容 | `island.ui` 或 `require "island.presentation"` |
| 从岛上打开本插件设置 | 在控件操作或提醒的 `on_click` 回调中调用 `island.open_settings()`（`@min_host 0.4.2`） |
| 编辑偏好 | `island.prefs` 或 `require "island.forms"` |
| 接收指定应用的新系统通知 | `island.notifications.watch`（`0.4.1` 起）；`0.4.2` 增加 `item.avatar`、`item.has_inline_image`，具体来源可用 `default_enabled`、`activation_keys` 和 `activation_origins` 声明默认接收、分类标记和原通知点击入口 |
| 发起 HTTP 请求 | `require "island.http"`（`@min_host 0.4.2`），见[测试连接](../modules/http.md) |
| 运行进程、读系统状态 | 插件[随包携带的模块](../modules/index.md) |
| 从工作线程投递事件 | [原生桥接](../examples/native.md) `IslandApi`，ABI 2 |

宿主内置 LuaJIT 2.1、`island.presentation`、`island.forms` 和 `island.http`。表单子模块和自动生成的动作名是内部实现。

参数与边界条件见《NodeLane Island 插件 API》（宿主仓库 `docs/plugin-api/index.md`）。用目标构建对应的 `sdk/lua` 做补全，不必把它复制进插件包。

## 发布内容

- 持续状态用 `island.activity`，用 `act:set` 浅合并状态，`:finish()` 结束。
- 宿主 `0.4.13` 起，岛上控件、提醒 `on_click` 或快捷命令的同步回调可用 `island.expand(act)` 展开本插件正在发布的活动。先 `act:set` 切到目标内容，再请求展开，见[天气预警](../examples/weather.md#多地气象预警)。
- [划词翻译](../examples/translate.md)等需要在指针附近显示的临时内容用 `island.transient`（宿主 0.2.0 起）。沿用 Activity 渠道和预览，同时提供 Compact 和 Expanded。在 `on_expand` 中处理点击，`:update()` 就地更新，`:dismiss()` 撤回。
- 一次提醒用 `island.alert`，同时提供 Compact 和 Expanded 内容。用 `:update()` 更新，`:dismiss()` 撤回。`@min_host 0.4.2` 起可传 `on_click` 响应整条点击，见 [QQ 消息](../examples/qq.md)。
- 在 `==Channels==` 声明常驻策略 `resident` 和打扰等级 `level`。省略时 Activity 使用 `default`，Alert 使用 `alert`。
- 事件更新状态，`view` 只构建视图。同一对象和操作保持 Key，切换目标时换 Key。动效交给宿主。
- 宿主 `0.4.4` 起，`ui.pager` 可用 `on_change(page, key)` 接收用户翻页后的页码和页根 Key。首次展开和刷新不通知。见[正在播放](../examples/plugins.md#正在播放)。
- 宿主 `0.4.7` 起，`ui.pager` 可用 `initial_page` 指定首显页，页码从 1 开始。按页根 Key 找到对应页码即可恢复位置，无需重排；命中 `open_from` 时优先直达。见 [AI 额度](../examples/quota.md#切换与刷新)。
- 宿主 `0.4.9` 起，`ui.canvas` 可用 `on_hover(x, y)` 接收指针在可见画布内的归一化坐标（`0..1`），移出、翻页或收起时回传 `nil, nil`。见[股票与期货](../examples/stocks.md)。
- `island.preview(fn)` 复用同一构建函数。请求从入队起限时 300 ms，可能早于偏好页挂载。不要发请求或执行动作，未实现的渠道返回 `nil`。

## 编辑偏好

在 `==Settings==` 为每个持久化键声明 `type`、`label` 和 `default`。读 `island.settings`，不要自行改写 `config.toml`。

简单设置交给宿主管理，停用时也能配置。运行期页面用 `local f = require "island.forms"`，通过 `island.preferences { mount = f.page { tabs = ... } }` 注册。可对照[偏好示例](../examples/index.md)选择：

| 需求 | 接口 |
| --- | --- |
| 稍后保存 | `f.form`、`f.wizard` 编辑 `custom` 表；`f.entities`、`f.rules` 编辑 `custom` 数组 |
| 实时操作 | `f.bind`、`f.devices` 将修改交给 `on_change` |
| 自定义页面 | 手写 `mount(ctx)`。`session:set` 只刷新页面，`ctx.config.commit` 才提交草稿 |
| 授权和凭据 | `f.authorization` 处理授权流程。静态项用 `secret_ref`，草稿用 `f.secret`。设置只存槽引用 |

凭据明文不得进入页面、日志、错误或预览。异步操作要能取消，见[测试连接](../modules/http.md)。

监听 `island.on("settings", fn)` 可在当前代应用设置；否则变更会重载插件。`unload` 时取消订阅、计时器与请求，停止并回收自建线程。

[开发指南](../index.md) · [可运行示例](../examples/index.md)
