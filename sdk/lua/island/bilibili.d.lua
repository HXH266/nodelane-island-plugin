---@meta island.bilibili

---@alias IslandBilibiliCategory "at"|"whisper"|"reply"|"like"|"sys_msg"

---@class IslandBilibiliProfile
---@field face? string # 原始头像地址，使用前校验图床域名。
---@field vip? 0|1 # 当前大会员状态，未知则省略。

---@class IslandBilibiliCard: IslandBilibiliProfile
---@field mid string
---@field author? string

---@class IslandBilibiliSender: IslandBilibiliProfile
---@field mid? string # 发送者或点赞者 UID。

---@class IslandBilibiliMessage: IslandBilibiliSender
---@field id string # 稳定的通知标识，序列号不转浮点数。
---@field author string # 发送者或系统通知标题。
---@field time string # Unix 秒、毫秒或站内时间字符串。
---@field text string # 正文或非文字消息的类型。
---@field quote string # 被回复的原文，没有时为空。
---@field likers? IslandBilibiliSender[] # 点赞通知按接口顺序返回最多三位点赞者。
---@field seq? string # 私信序列号。
---@field target? string # 可用的站内跳转地址。

---@class IslandBilibiliChat
---@field mid string
---@field seq string # 对端会话最新序列号。
---@field time integer # 最新消息时间，缺失为 0。
---@field unread integer # 仅在启动时用于取回历史消息，最多 100。
---@field target string # 私信会话地址。
---@field account? { author?: string, face?: string } # 系统会话专属资料；存在时不按普通用户查名片。

---@class IslandBilibiliReply: IslandBilibiliProfile
---@field code integer # API 状态。非零时没有其他字段。
---@field key? string # 二维码轮询键。
---@field qr? string # 与轮询键匹配的扫码地址。
---@field status? integer # 扫码状态，区别于 API 状态。
---@field session? string # 登录成功时的 SESSDATA；不得展示、记入日志或写进配置。
---@field uid? string
---@field name? string
---@field level? integer # 登录账号等级（0–6）。
---@field exp? integer # 当前累计经验。
---@field next_exp? integer # 下一等级所需累计经验，满级或门槛无效时省略。
---@field at? integer
---@field whisper? integer # 已关注与未关注的未读私信之和。
---@field reply? integer
---@field like? integer
---@field sys_msg? integer
---@field signed? 0|1 # 主站每日登录：1 已完成，0 未完成，状态未知时省略。须与 1 显式比较。
---@field login_date? string # 经验流水中最近一次登录奖励的北京时间日期（YYYY-MM-DD）。
---@field items? IslandBilibiliMessage[]|IslandBilibiliChat[]|IslandBilibiliCard[] # 指定 source 时返回。
---@field last? string # 私信响应过滤前的最大序列号。

local bili = {}

---仅提取已知字段，不联网。解析失败时错误文本不含响应内容。
---@param body string
---@param source? IslandBilibiliCategory|"messages"|"cards" # whisper 为会话，messages 为会话内私信，cards 为用户名片。
---@return IslandBilibiliReply? reply, string? err
function bili.decode(body, source) end

---@return string jpeg # 随包提供的哔哩哔哩默认空头像。
function bili.noface() end

---用默认浏览器打开消息目标，省略目标时打开分类。"home" 只打开哔哩哔哩首页。
---@overload fun(category: "home"): 1?, string?
---@param category IslandBilibiliCategory
---@param target? string # decode 返回的站内目标，打开前重新校验。
---@return 1? ok, string? err
function bili.open(category, target) end

---读写按账号隔离的 Windows 当前用户加密存档。
---@param uid string # 已登录账号的数字 UID。
---@param data? string # 省略为读取；写入 1 字节至 4 MiB 并原子替换。
---@return string? bytes # 文件不存在或写入成功返回空串。
---@return string? err
function bili.archive(uid, data) end

return bili
