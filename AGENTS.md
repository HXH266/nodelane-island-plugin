# 开发约束

- 提交前按任务核对 `git diff --cached --numstat` 和补丁。应净减的任务须净减相关源码，清除旧实现、调用、依赖、测试夹具和文档残留，不用无关删行抵数。
- 遵守[插件目录规范](CONTRIBUTING.md#插件目录)：一个 `@id` 对应一个 `plugins/<id>/`，入口为 `init.lua`。运行资源、商店资料、私有测试分别放 `assets/`、`store/`、`tests/`。不跨插件引用文件。
- `build.json` 声明 `release` 和 `modules`。新插件默认 `release: false`，公共脚本不按插件 ID 写分支。正式签名包放根目录 `packages/`，每个发行 ID 只留一份。
- 按[插件开发契约](docs/guide/api.md)使用公开 API，按事件更新状态，动效由宿主驱动。`libs/` 独立构建，只有 `qa/host` 可依赖宿主 crate。
- 只随包携带所需 x64 DLL。原生线程仅用 `IslandApi::post` 投递事件，卸载前停止并回收线程。改模块接口须同步 `sdk/lua/`、文档及联测。
- 发布内容有变更须[升版、重新签名并替换旧包](docs/guide/publish.md)。私钥放在仓库和打包目录之外，禁止提交密钥、凭据和构建目录。
- 按改动执行[验证](CONTRIBUTING.md#验证)，新增插件须验证加载、交互和卸载。
