# NodeLane Island 插件

**[开发指南](docs/index.md)** · [运行第一个插件](docs/guide/index.md) · [打包与提审](docs/guide/publish.md) · [示例](docs/examples/index.md) · [随包模块](docs/modules/index.md)

Windows 11 x64，使用宿主内置的 LuaJIT。新插件可从 [my-status.lua](sdk/examples/my-status.lua) 开始。

## 找插件

- [插件源码](plugins/)：每个插件一个目录，入口固定为 `plugins/<id>/init.lua`，如[正在播放](plugins/media/)和 [FluxDown](plugins/fluxdown/)。
- [正式安装包](packages/)：按 `<id>-<版本>.island` 查找。安装与配置见[发行插件](docs/examples/plugins.md)。
- [目录与构建规范](CONTRIBUTING.md#插件目录)：运行资源、商店资料和原生依赖归各插件维护。[教学示例](sdk/examples/)独立于插件发行。

## 查接口

- [插件开发契约](docs/guide/api.md)：哪些能力由宿主提供，哪些需要随包交付。
- 宿主 API 参考：在 `island` 仓库打开 `docs/plugin-api/index.md`，查 Header、桌面 View、偏好和原生 ABI。
- [LuaLS 配置](.luarc.json) 同时加载本仓库的[模块声明](sdk/lua/island/) 和并列 `island` 仓库的 `sdk/lua/`。

[维护仓库](CONTRIBUTING.md) · [模块源码](libs/) · [宿主联测](qa/host/tests/)
