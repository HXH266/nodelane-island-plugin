# 划词翻译

拖选文字或双击单词，光标旁会出现「译」。能上报 Windows 选区变化的应用也支持键盘选词。点击后在原处展开，主岛保持原位。按 Esc、点击外部或改变选区即可关闭。

## 阅读和操作

- 短句上方显示原文，下方显示译文。点击右上角的「原」查看原文，点击「译」切回翻译结果。切换只改变显示内容，不会重新请求翻译。
- 长文按实际字宽换行，用滚轮或上下拖动阅读，切换后保留各自的阅读位置。
- 长文按顺序分段处理。第一段译好即可阅读，后续段落追加在末尾。处理中显示已译段数，全部结束后才可点击复制按钮。即使当前显示原文，复制的也是完整译文。
- 出错时保留已完成的段落。选区仍有效时，点击右侧的重试按钮从失败段继续。遇到限流请稍后再试。

## 选择翻译服务

在「插件 → 已安装 → 划词翻译」中选择服务和目标语言。源语言由服务识别，默认翻成简体中文，也可以改为英语。

| 服务 | 配置和限制 |
| --- | --- |
| Google 网页翻译 | 默认使用，免密钥。若提示「请求受限」（HTTP 429），可稍后再试或在设置中改选微软翻译。 |
| 微软翻译 | 免密钥。直接使用 `edge.microsoft.com` 的 Edge 翻译接口，无需配置 Azure。 |
| DeepL API | 在「DeepL API 密钥」填入自己的密钥。以 `:fx` 结尾的密钥使用 Free 端点，其他密钥使用 Pro 端点。额度和费用以服务商为准。 |

免密钥渠道使用非官方接口，可能遇到限流、接口变更或网络不可达。插件一次只向所选服务发送一段，收到成功回复后才读取下一段。失败不会自动重试、跟随重定向或把选区转发给另一家服务。

Google 只连接 `translate.googleapis.com`，参考社区公开的[网页端点](https://github.com/statickidz/php-google-translate-free/blob/master/src/GoogleTranslate.php)和[表单与响应格式](https://github.com/vitalets/google-translate-api/blob/master/src/index.ts)，使用前请了解 [Google 服务条款](https://policies.google.com/terms?hl=zh-CN)。DeepL 使用[官方认证方式](https://developers.deepl.com/docs/getting-started/auth)和[文本翻译接口](https://developers.deepl.com/api-reference/translate/request-translation)。

## 部分应用无法取词时

默认通过 Windows UI Automation 读取选区。焦点落在网页按钮或容器上时，会向上查找提供选区的文档。没有文字选区的图片和扫描件不适用。

对于能复制文字却不提供文字选区的应用，可在插件设置中打开「兼容取词（模拟复制）」。拖选或双击时需出现过 I 形文本光标。此时「译」也可能只是根据手势显示；点击后优先直接读取，必要时才尝试 `Ctrl+C`。按住修饰键或识别到常见终端时不会模拟复制。

**模拟复制会替换剪贴板，原文可能被剪贴板历史、云同步或第三方工具记录。** 只接受目标进程本次新复制的文字。续读期间若剪贴板改变，请重新选词。

## 选区与隐私

- 出现「译」时只在本机判断选区状态。**点击后**才读取原文并通过 HTTPS 的 POST 正文发送给所选服务。请勿提交敏感文字。
- 不限制选区总字数。每次通过[文本选区模块](../modules/selection.md)读取至多 4096 个 UTF-16 码元，优先沿段落和句子拆分。单次回复须符合 [JSON 解码限制](../modules/http.md)，服务端异常时将显示错误。密码框和未提供可用选区的应用可能没有入口。
- 兼容取词默认关闭，关闭时不会为取词操作剪贴板。只有点击右上角的复制按钮才会将完整译文写入剪贴板。若剪贴板正忙，译文仍可阅读，可稍后重试。
- DeepL 密钥保存在本机 Windows 凭据库，配置只存槽名。免密钥渠道不会读取它。插件不把原文、译文或密钥写入日志、预览或通知记录。偏好中的预览使用固定示例。
- 关闭、换选区、切换设置或卸载时取消未完成的工作，忽略迟到的结果。已经发给服务商的请求无法撤回。

## 调试

需使用 NodeLane Island 0.4.2 或更高版本。按[随包模块](../modules/index.md)装配 `island/selection.dll`、`island/clipboard.dll`、`island/json.dll` 和 `island/utf8.dll`。在插件仓库 `qa/host` 目录运行 `cargo test --locked --test plugin_translate` 可离线回放分段选区、响应、原文与译文切换、续译、复制、取消和卸载。用例使用合成数据与内存剪贴板，无需密钥。

手动验证在线渠道可运行 `cargo test --locked --test plugin_translate live_ -- --ignored`。只向 Google 和微软发送固定例句 `A blue kite rises.`，不读取桌面选区。

[发行插件](plugins.md) · [HTTP 与 JSON](../modules/http.md)
