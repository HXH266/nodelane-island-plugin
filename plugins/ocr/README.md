# 截图识别

适用于 Windows x64、NodeLane Island 0.4.10 及以上版本。使用本机 PP-OCRv6 识别图片、扫描件和无法选中的文字。

在插件商店安装「截图识别」，或双击 `ocr-0.1.5.island` 确认安装。

1. 在插件设置中选择模型，点「下载模型」。也可以展开岛上的截图识别图标，点下载按钮。已有完整模型时可直接使用。
2. 在「快捷键」中给「截图识别 → 框选识别并复制」分配组合键。该命令直接进入框选；宿主自带的「展开或收起」只控制主岛。也可单击主岛图标开始框选。
3. 进入框选时冻结屏幕，拖动选择文字区域。松开后直接识别冻结画面中的选区并复制，按 `Ctrl+V` 粘贴。`Esc` 或右键取消。取消、识别失败或没有文字时保留原剪贴板。
4. 主岛显示加载模型、定位文字和逐行识别进度。展开可查看已处理行数或取消识别。「识别结果」通知显示复制的行数和字数、未识别到文字或失败原因，不显示原文。

## 模型

| 规格 | 检测与识别合计 | 适用场景 |
| --- | ---: | --- |
| Tiny（默认） | 6.3 MB | 日常短文本，启动快 |
| Small | 31.2 MB | 大小与识别效果折中 |
| Medium | 138.7 MB | 优先识别效果 |

模型来自 [RapidAI/RapidOCR v3.10.0](https://www.modelscope.cn/models/RapidAI/RapidOCR/files?Revision=v3.10.0)，默认目录为 `%LOCALAPPDATA%\Island\ocr\models`，沿用原型的文件名。设置中可以改用其他本机绝对路径。启动和切换规格只检查本地文件，点击下载才联网。

下载时设置页和主岛显示当前阶段、已准备的字节数和总进度。可以取消或重试；已通过大小与 SHA-256 校验的文件会复用。切换规格、目录或卸载会终止当前任务。正常框选不保存截图和识别文本文件，结果通过本次任务独占的共享内存传回。

框选时仅在内存中保留原图和暗色底图（单屏 4K 合计约 63 MiB），松开或取消后释放。多屏按虚拟桌面的外接矩形计算，宽高各不超过 32768 像素，总计不超过 6400 万像素。

要释放空间，在插件设置中选中规格，点「删除模型」。只删除当前模型目录下该规格的检测和识别文件，也可清理未下载完整的模型。其他规格和文件不受影响。需要再次使用时点「下载模型」。

## 构建和验证

按[开发指南](../../docs/guide/index.md)准备相邻宿主、Rust MSVC、Visual Studio C++ x64 工具和 Windows SDK。在仓库根目录运行：

```powershell
$dir = & .\plugins\ocr\stage.ps1
.\scripts\pack.ps1 -Only ocr -Cli ..\island\target\debug\island-cli.exe
```

装配脚本首次下载并校验 Microsoft ONNX Runtime 1.32.0 x64，缓存于 `plugins/ocr/target/`。调试时用 `--dev-plugins (Split-Path $dir)`；本地签名包输出到 `target/packages/ocr-0.1.5.island`。运行时无需 Python。

```powershell
# 在 x64 开发者 PowerShell 中验证冻结、跨屏裁剪和局部重绘，使用隔离桌面和合成图。
cl /nologo /std:c++20 /utf-8 /EHsc /DUNICODE /D_UNICODE .\plugins\ocr\tests\capture.cpp `
    /Fo:plugins\ocr\target\test_capture.obj /Fe:plugins\ocr\target\test_capture.exe user32.lib gdi32.lib ole32.lib windowscodecs.lib
.\plugins\ocr\target\test_capture.exe

# 下载或校验默认模型；后续识别可离线运行。
& "$dir\helpers\ocr_helper.exe" --ensure-models --size tiny
& "$dir\helpers\ocr_helper.exe" --image .\plugins\ocr\tests\dark.png --size tiny --out .\target\out.txt --status .\target\status.json

Push-Location qa\host
cargo test --locked --test plugin_ocr
# 可选：在隔离目录实测 Tiny 下载、损坏缓存修复、进度事件、深色截图识别和按规格删除。
cargo test --locked --test plugin_ocr -- --ignored
Pop-Location
```
