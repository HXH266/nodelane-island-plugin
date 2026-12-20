# 维护插件仓库

先按[开发指南](docs/guide/index.md)准备相邻宿主。根工作区只构建 `libs/`，模块使用 Lua C API，不依赖 `mlua`。只有 `qa/host` 引用宿主 crate。

## 插件目录

正式和开发中的插件都放在 [plugins/](plugins/) 下，每个目录名必须与入口的 `@id` 一致。只需创建实际使用的文件和目录：

```text
plugins/<id>/
├── init.lua              必需。唯一入口，声明 Header、设置、渠道和生命周期
├── build.json            必需。发行开关和随包原生模块
├── *.lua                 入口同级的业务模块
├── assets/               随包图片、图标及 NOTICE.txt，可按用途建子目录
├── store/                商店截图 expanded.png、screenshots.json 和可选 README.md
├── tests/                私有测试、模拟数据和夹具
└── README.md             插件专属的使用、构建与维护说明
```

小插件的 Lua 逻辑可以全部写在 `init.lua`。复杂插件按职责拆分，如 `model.lua` 管状态、`view.lua` 构建界面、`prefs.lua` 管偏好。不要跨插件引用脚本或资源。原生模块归 [libs/](libs/)，类型声明归 [sdk/lua/](sdk/lua/)，依赖宿主的测试归 `qa/host/tests/plugin_<id>.rs`。教学示例放 [sdk/examples/](sdk/examples/)，可用单文件。

新插件的 `build.json` 从以下配置开始，ID 和版本只写在 `init.lua`：

```json
{ "release": false, "modules": [] }
```

- `release` 为布尔值。`false` 仅供开发或指定 ID 单独打包，`true` 参加批量打包并在根目录 [packages/](packages/) 维护签名包。
- `modules` 只列所需的本仓库原生模块短名，如[正在播放](plugins/media/build.json)的 `["media", "json", "apps"]`。`media` 对应 `libs/island-media`，安装为 `island/media.dll`。宿主内置模块不用登记。
- 需要独立构建的插件在 `artifacts` 数组逐项列出额外运行文件，路径相对插件自己的 `target/dev/<id>/`。打包前按该插件的 `README.md` 构建。公共脚本只复制列出的文件，不执行插件脚本。
- 装配收集入口同级的 Lua、`assets/` 中的 PNG、JPEG、`NOTICE.txt` 和声明的 x64 DLL。运行时资源沿用 `<id>.store/` 相对路径，`assets/icon.png` 同时作为商店图标。`store/` 仅含展示资料，打包时由脚本另行交给 CLI。
- 开发时按[运行目录](docs/modules/index.md#装配调试目录)装配，避免直接打包整个源码目录。纯 Lua 插件可参考 [FluxDown](docs/examples/fluxdown.md)。

## 验证

在仓库根目录运行。进入 `qa/host` 后执行第二组命令，让 Cargo 读取该目录的 LuaJIT 链接配置。

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
Push-Location qa\host
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --locked
Pop-Location
```

在 `qa/host` 用 `cargo test --locked --test <目标>` 选跑：

- [`runtime`](qa/host/tests/runtime/)：设置更新、预览、交互、FFI、原生线程与随包模块。
- [`preference_examples`](qa/host/tests/preference_examples.rs)：回放四个偏好示例的页面动作。
- [`packages`](qa/host/tests/packages.rs)：校验示例 Header、发行配置与签名包一一对应、运行文件清单、Lua 和资源逐字节一致、初装、全部 Channel 预览和卸载。
- `plugin_*`、`lib_*`、`stdlib_libs`：各插件与模块的正常行为、失败与恢复。

模块内处理异常，联测覆盖相应的错误、超时和恢复路径。新增插件验证加载、交互和卸载。

## 批量打包

在仓库根目录运行[打包脚本](scripts/pack.ps1)。默认按各插件 `build.json` 筛选发行插件，CLI 使用 Windows 凭据管理器中的签名身份。

```powershell
# 全部发行插件
.\scripts\pack.ps1
# 或只打包指定插件
.\scripts\pack.ps1 -Only notes,media
```

`-Only` 仅打包指定的插件 ID，多个 ID 用逗号分隔。`-Key` 可指定仓库外的 32 字节 Ed25519 原始种子文件。`-Cli` 默认使用相邻宿主的 `target\release\island-cli.exe`。

发行内容变化时提高 `@version`。在 `plugins/<id>/assets/` 放入 `icon.png`，在 `plugins/<id>/store/` 放入实际运行宿主预览得到的 `expanded.png`。先把截图上传至 `https://island.nodelane.net/store/<id>/<version>/expanded.png`，更新同级 `screenshots.json` 的直链和替代文本，再打包。CLI 获取线上原图并签入摘要，`packages` 联测与本地原图核对。

用 `target/packages/` 中的新签名包替换 [packages/](packages/) 的旧包，每个发行 ID 只留一份。可直接导入或交给宿主 `scripts/package.ps1 -Plugins`。包与发布契约见 `island` 仓库的 `docs/design/plugin-publishing.md`。

## 文档

开发指南取本仓库 `docs/`，API 参考取宿主 `docs/plugin-api/`。两棵目录都以 `index.md` 为入口，可直接作为静态站的两个栏目。新页从同级目录页链接，文内只用相对路径引用本栏的 Markdown 和图片。源码链接放在[仓库首页](README.md)，跨仓库引用写仓库名和仓库内路径。
