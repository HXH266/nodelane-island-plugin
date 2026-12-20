---@meta island.apps

---@class IslandResolvedApp
---@field source string # 查询的应用标识（AUMID）。
---@field name? string # Windows AppsFolder 返回的应用显示名称（与 AUMID 不同时提供）。
---@field icon? string # 缩放至 64x64 以内的标准 RGBA PNG 图标字节，可直接用于 `ui.image({ bytes = ... })` 或 `ui.image_source`。

---@alias IslandActivateResult "window"|"launched"|false

local apps = {}

---从通知文本中提取紧邻中英文提示词的 4–8 位验证码或一次性口令，自动排除手机号、订单号与链接参数。
---@param text string
---@return string? code
function apps.verification_code(text) end

---使用有界线性时间正则表达式匹配 UTF-8 文本（支持多行 `^`/`$`、`(a|b)`、`\d`/`\b` 等语法，免疫灾难性回溯）。
---语法错误或超长（>512 字节）时返回 `nil, err`。
---@param pattern string
---@param text string
---@param case_sensitive? boolean # 默认 false（不区分 ASCII 大小写）。
---@return boolean? matched
---@return string? err
function apps.regex_match(pattern, text, case_sensitive) end

---判断当前处于系统前台的非最小化可见窗口是否归属于指定来源应用。
---@param source string # 通知来源的 AUMID。
---@param app_name? string # 可选的 Windows 应用显示名。
---@return boolean
function apps.is_foreground(source, app_name) end

---按 AUMID 唤醒或启动来源应用：优先还原并置顶已打开的可见窗口（返回 `"window"`），
---未找到运行窗口时按已注册的 AUMID 请求系统激活应用（返回 `"launched"`），失败或非法标识返回 `false`。
---@param source string # 通知来源的 AUMID。
---@param app_name? string # 可选的 Windows 应用显示名。
---@return IslandActivateResult
function apps.activate(source, app_name) end

---打开 Windows「系统 → 通知」设置页面（`ms-settings:notifications`），供用户开启勿扰模式或关闭重复横幅。
---@return boolean
function apps.open_notification_settings() end

---在后台 STA 工作线程异步查询 `FOLDERID_AppsFolder` 中的应用显示名与高清图标，
---内存缓存命中时同步回调，否则完成后通过 `IslandApi::post` 投递回插件线程；插件卸载时自动停止并回收线程。
---@param source string # 通知来源的 AUMID。
---@param callback fun(info: IslandResolvedApp)
---@return boolean queued
function apps.resolve(source, callback) end

---停止并阻塞回收后台图标解析工作线程（可重复调用；插件 `unload` 时会自动执行）。
function apps.close() end

return apps
