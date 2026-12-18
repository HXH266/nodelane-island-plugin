# 前台文本选区

随包文件为 `island/selection.dll`。模块由本代插件独占，监听不会读取原文。调用方收到令牌后可以展示入口，等用户明确点击后再调用 `read`。

```lua
local selection = require "island.selection"
local current, stop_read
local cancel = assert(selection.watch(function(token)
  current, stop_read = token, nil
end))

local function on_click(consume, failed)
  local token = current
  if not token or stop_read then return end
  local function read(cursor)
    local err
    stop_read, err = selection.read(token, function(text, reason, next_cursor)
      stop_read = nil
      if not text then return failed(reason) end
      consume(text)
      if next_cursor then read(next_cursor) end
    end, cursor)
    if not stop_read then failed(err) end
  end
  read()
end

island.on("unload", cancel)
```

- `watch(callback[, copy_fallback])` 成功返回可重复调用的取消函数，失败返回 `nil, err`。同一模块仅支持一个监听，取消后可重新监听。回调收到当前选区的字符串令牌，选区失效或失焦时收到 `nil`。同一窗口、焦点控件和两个端点的重复通知不会换令牌或重置续读位置。令牌变化时，调用方应取消上一选区的后续请求。
- `current(token[, ready])` 不读取文字。每次发送或重试前检查令牌，只有 `true` 可以继续。`false` 表示已失效；`nil` 表示正在复核焦点和端点。此时可以传入续办函数 `ready`，确认仍是同一选区后调用一次。仅保留最新续办，选区变化或取消监听即丢弃。
- `read(token, callback[, cursor])` 成功返回本次取词的取消函数，关闭入口或更改设置时调用，监听保留。过期、游标无效、未监听或已有取词请求时返回 `nil, "unavailable"`。完成时在插件线程异步回调 `callback(text, err, next_cursor)`。失败时返回 `nil, "unavailable"`，切换选区、取消或卸载会丢弃未完成回调。
- 省略游标从头读取。成功后，`next_cursor` 非空表示仍有后文，把它原样传给下次读取。读取失败、超时或取消后，令牌仍有效时可用本次输入游标重试。成功交付才消耗游标。示例按顺序同步消费每段，异步处理时应等上一段处理完再续读。
- 不限制选区总字数。每段至多 4096 个 UTF-16 码元，保留空白和换行。短选区和最后一段直接采用 UI Automation `GetText` 返回的正文，不要求控件能反查文本终点。只有存在后文时才按段落、句子、词或字素切分，单个字素超长时按 Unicode 标量切分。无法用 `FindText` 或范围副本确认续读位置时返回 `"unavailable"`。
- Windows 选区变化、鼠标捕获结束和文本拖选、双击手势都能触发检测。手势用系统阈值和 I 形光标判断，钩子不拦截输入。优先检查焦点控件，再向上查找同进程内最近的 `TextPattern`，不跨过另有选区的列表、表格。只接受单一非空文字范围。密码框、焦点或文本源密码状态不明、前台与焦点进程不匹配时不取词。
- `copy_fallback` 默认 `false`，此时不操作剪贴板。显式传 `true` 才允许在缺少可用文本接口时为鼠标手势生成候选令牌。令牌不保证有文字。只有用户明确触发 `read`，且无法直接取得首段时，才可模拟 `Ctrl+C`。这会替换剪贴板，可能进入历史或云同步，须在设置中说明。仅接收本次复制后目标进程新写入的 Unicode 文本，续读要求序列号不变，不再发按键。切换授权时取消旧监听并重新 `watch`。
- 每段取词前后复核窗口、焦点控件和可用的选区端点。原生事件仅用于唤醒，模块内正文只保留到领取、选区变化或取消。外部进程无响应或唤醒被淘汰时，1.5 秒后撤销本次读取并报告 `"unavailable"`。段间等待不计时。模块不请求网络，不落盘。调用方不得把原文写入日志或错误。

[随包模块](index.md)
