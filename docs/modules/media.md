# 媒体会话

随包文件：`island/media.dll`、`media.store/NOTICE.txt`。用 `local media = require "island.media"` 加载。

## 读取与控制

`media.current()` 返回 `IslandMediaState`，没有系统会话和可识别的本地播放时返回 `nil`，读取失败返回 `nil, err`。`position` 和 `duration` 以非负秒数表示，时长未知时为 0。

`is_local_session` 仅在本地播放器接管会话时为 `true`。SMTC 即使有 `netease_id` 或借用本地跳转，该字段仍为 `false`。本地网易云会话显示「喜欢」按钮，`can_like` 为 `false` 时置灰。

`liked` 表示网易云客户端当前的喜欢状态。仅当播放栏有唯一可用的计数爱心（如 3.1.45 版）时，`likenumber_red` 表示 `true`，`like_number` 表示 `false`，计数值不影响判断。旧版与播放键同级的 `like` 按钮可操作，但 `liked` 为 `nil`（未知）。按钮不可用或使用 SMTC 时也为 `nil`。

`cover` 是系统封面字节，可直接传给 `island.ui.image { bytes = state.cover }`。没有 `cover` 时，`cover_url` 可能提供当前曲目的 HTTPS 缩略图地址。模块只返回地址；[正在播放](../examples/plugins.md#正在播放)使用 `island.http.request_async` 异步取图，切歌、系统封面到达或卸载时取消旧请求。

`media.watch(event?)` 订阅状态变化，默认事件名 `island.media`。在回调中重新读取 `current()`。订阅的取消方法见[系统订阅](system.md)。

`playback_rate` 表示每秒推进的媒体秒数，非播放状态为 0。网易云缓冲时可以同时有 `playing = true` 和 `playback_rate = 0`，播放按钮按前者判断，进度和歌词按后者冻结。订阅后，模块根据 SMTC 时间戳和倍速校准进度，暂停时冻结，恢复时重新计时。时间轴和曲目信息可能分两次到达；切歌后时长暂为 0 时，先清除旧歌词，再等待有效时长。

播控传入生成按钮时使用的快照：

- `play(state)`、`pause(state)`、`toggle(state)`、`next(state)`、`previous(state)`、`seek(state, seconds)` 各有独立的 `can_*` 能力。仅有 `can_toggle` 时使用 `toggle`，不能据此调用 `play` 或 `pause`。
- `like(state)` 仅在 `can_like` 为真时转交一次网易云本地「喜欢」按钮的默认动作，不会触发「收藏到歌单」。成功仅表示已发送，实际状态以 `watch` 通知后重新读取的 `liked` 为准。订阅期间，若计数爱心仍为旧值或暂时消失，模块会在同曲上短暂补读，不会重发操作。平时约每 7 秒复查一次，跟随客户端内的直接操作。
- 成功返回 `true`，会话或状态变化、无会话、命令失败返回 `false, err`。
- `session_id` 仅在当前模块内有效。切换会话、曲目编号或本地播控目标变化时，须更新动作 Key。模块会核对实际会话、曲目编号（如有）、`app_id`、`title`、`artist`、`album` 和 `status`。
- `seek` 的位置相对曲目起点，范围为 `0` 到 `duration`。成功表示系统接受请求或客户端控件收到操作，实际位置由后续时间轴确认。发送前会重新核对跳转能力和时长。

## 播放器适配

优先使用 Windows 当前 SMTC 会话。只有系统没有当前会话时才尝试本地识别；系统会话恢复后会自动切回。拖动跳转取决于 `can_seek`，能显示进度并不代表能跳转。

| 播放器 | 处理方式 |
| --- | --- |
| 网易云音乐 | 从本机日志补充缺失的进度或专辑图地址；没有系统会话时也可识别播放状态并调用客户端控件。 |
| QQ 音乐 | 需在客户端设置中开启系统媒体控制（SMTC）。忽略过旧的时间戳和切歌残留进度；有时间轴但系统不允许跳转时，借用可见主窗的播放栏。 |
| 汽水音乐 | 在系统歌词模式下从 Artist 还原稳定的曲名和歌手，避免每句都识别成切歌。 |
| Spotify | 识别桌面版和商店版，按稀疏的有效时间戳推算中途接入时的位置。 |
| Apple Music | 识别桌面版和商店版，吸收整秒采样的抖动。 |

**QQ 音乐**的跳转参考 [ClearDesk 的 QQMusicSeek](https://github.com/visual-life/ClearDesk/blob/a305c01c05a41c50063f24c765b29d4674ad61c3/src/QQMusicSeek.cs) 和 [Melos 的 QQMusicProgress 等实现](https://github.com/Yourkaikai/Melos/tree/ec8e03a52a3b9ffa97dc885fe61a5b854225a3dc/src/AFMediaBar/Classes/Services/Media)（均为 MIT）。仅对正在播放或暂停的非视频会话，核实 `QQMusic.exe` 进程、唯一主窗、曲名和歌手。通过窗口事件更新 `can_seek`，最小化或隐藏到托盘时撤销本地跳转，暂停时也能检测还原。仅在拖动松手时通过 UI Automation 查找底栏同排两个时钟之间的唯一进度条，复核总时长、布局、当前会话和权限后发送一次后台点击。主窗被其他应用覆盖也可操作，不移动鼠标或切换前台。控件不存在、布局过期或探测超时则跳转失败。常规播控和时间轴始终来自 SMTC。

QQ 音乐 22.92 在暂停时点击进度条会自动续播。插件仅在此次操作后的 850 毫秒内，收到同一会话、同一曲目的新进度且确认已跳到目标附近时，通过 SMTC 请求一次暂停。播放状态以客户端回报为准，不重发点击。

**网易云音乐**的本地播控移植自 [ClearDesk v2.4.6](https://github.com/visual-life/ClearDesk/tree/v2.4.6/src)（MIT）的 `MusicAccessibility`、`NetEaseMusic` 和 `WindowPeek.PostClick`。通过 Windows 无障碍接口调用同组的上一首、播放/暂停、下一首按钮，跳转只接受附近的「播放进度调节」。发送前复核进程、曲目编号、时长、当前会话和实际命中控件。命令失败后重新检测能力，不重发命令。

本地跳转精度受进度条宽度和客户端取整影响。试听片段只显示实际片段进度。最小化、控件缺失或被客户端弹层遮挡时不发送点击；按钮能力单独判断。插件不重启客户端、不还原最小化窗口。

网易云更新播放栏爱心名称可能晚于托盘。模块只在本地日志明确记录同进程、当前曲目的播放栏喜欢操作后，才在 2 秒内读取对应托盘的爱心图标，补充计数按钮的状态。重新加载曲目即丢弃旧记录，过渡期后的新探测以播放栏为准。日志不会赋予按钮操作权限。

网易云播放事件处理参考 [netease-cloudmusic-detector](https://github.com/Coooookies/netease-cloudmusic-detector) 和 [Wisland v1.3.0](https://github.com/AsamiAkito/wisland/blob/v1.3.0/wisland/services/netease.py)。首次读取最多预读末尾 4 MiB，订阅和播控校验从已读位置跟踪追加事件。列表切歌、直接点播和重启续播以实际加载的资源为准，单独检查另一首歌的播放权限不会清空当前曲目。有 SMTC 时按曲名、歌手和可用的曲目编号匹配；无 SMTC 时还会核实日志进程与网易云主窗口的归属，缺失的曲目信息可从窗口标题补齐。默认读取 `%LOCALAPPDATA%\NetEase\CloudMusic\cloudmusic.elog`，不写回或上传日志文件。缺少日志时仍可使用原生播控。

便携版可在启动宿主前设置 `ISLAND_CLOUDMUSIC_DIR`，值为本机含 `cloudmusic.exe` 的可信绝对目录。使用该目录下的 `NetEase\CloudMusic\cloudmusic.elog`，核对进程映像路径和窗口归属。SMTC 提供的完整路径与该安装不符时不补充信息；只有应用名时可以补充同曲信息，但不向便携版转交跳转。播控和日志读取均由 `media.dll` 处理，无需另装助手。

专辑图取自已加载曲目的 `album.picUrl` 或 `album.cover`，仅接受 `p数字.music.126.net` 的图片路径。丢弃原查询参数，按 192 × 192 请求缩略图，不跟随重定向。单独补图不改变系统时间轴或跳转权限。

已使用 [InfLink-rs](https://github.com/apoint123/inflink-rs) 的客户端仍可走增强 SMTC。若系统当前应用有两条同标识的音乐会话，原生会话无法跳转时，只选择带 `NCM-{歌曲编号}` 流派标记、曲目信息和播放状态匹配且允许跳转的增强会话。切歌不同步、匹配不唯一或增强会话退出时，跟随 Windows 当前会话。

扩展播放器时，在 `libs/island-media/src/players.rs` 的 `PLAYERS` 中登记完整标识，按需配置元数据整理和校时参数。未登记的应用走通用 SMTC。应用标识和校时方式参考 [MusicEdgeX](https://github.com/leavestring/MusicEdgeX) 和 [taskbar-lyrics-displayer](https://github.com/H0308/taskbar-lyrics-displayer)。

专有规则放在 `players/` 下的对应模块。`Bridge` 从播放器的 SMTC 属性中提取编号并判断两条会话是否同曲。`Supplement` 提供本地事件和补读间隔：有系统会话时，`matched()` 一次返回同一曲目的时间轴、跳转目标、封面和歌词编号；没有系统会话时，`standalone()` 提供本地快照。仅补跳转的播放器在 `Profile.window_seek` 登记窗口绑定，不替换系统时间轴。两种跳转共用 `LocalControl`，发送前复核目标。

## 输出设备

| 调用 | 返回或效果 |
| --- | --- |
| `output()` | 默认多媒体播放设备 `{ id, volume, peak }`，不消费回环样本 |
| `output(true)` | 启动或读取 WASAPI 回环，额外返回从低音到高音的七段相对强度 `bands`，静音或不可用时省略 |
| `output(false)` | 停止回环。暂停或不再展示波形时调用 |
| `set_volume(id, level)` | 仅当设备仍为默认输出时设置系统主音量，正值解除静音，返回回读结果 |

主音量、峰值、频带读数均为 0–1。静音时音量与峰值为 0，不支持电平表时峰值为 0。失败返回 `nil, err`。回环只在本机分析混音，不保存音频。

## 同步歌词

`current()` 的可选字段 `netease_id` 是网易云本地播放资源或增强会话的十进制歌曲编号字符串。普通 SMTC 借用同曲日志补进度或封面时也可取得编号，不能将它作为播控凭据。[正在播放](../examples/plugins.md#正在播放)仅在允许联网匹配时查询歌词：优先用该编号异步获取 LRC 和 YRC，未取得歌词且曲名、歌手齐全时再使用下面的多源查询。

`lyrics(state, event)` 要求正时长和独立事件名。QQ 音乐会话优先查 QQ 音乐曲库，纯英文歌也一样；未命中再尝试其余来源。启动成功返回 `true`，失败返回 `nil, err`。`island.on(event, fn)` 收到整首 UTF-8 LRC 字符串，未命中或查询失败时收到空串。`state.is_video` 表示播放器明确标记为视频。

新查询会替换旧查询，`lyrics(nil)` 主动取消并回收线程。先取消旧事件订阅，避免消费已入队的回执。[正在播放](../examples/plugins.md)演示了切歌与歌词页的处理。

[随包模块](index.md)
