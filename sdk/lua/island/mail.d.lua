---@meta island.mail

---@alias IslandMailCategory "primary"|"social"|"promotions"|"updates"|"forums"

---@class IslandMailOptions
---@field host string # IMAP 服务器名，不含协议或端口。
---@field port? integer # 直接 TLS，默认 993。
---@field user string # 服务商要求的登录名。
---@field password string # 只在发起连接时从凭据槽取用。
---@field provider? string # 指定 categories 时必填，目前支持 "gmail"（imap.gmail.com）。
---@field categories? IslandMailCategory[] # 非空、无重复，匹配任一分类。省略或全选表示不限制分类。
---@field timeout_ms? integer # 每轮总时限，默认 10000。

---@class IslandMailMessage
---@field uid integer
---@field unread boolean # 邮箱服务器的未读标志，不含本机静默与已读状态。
---@field time integer # INTERNALDATE 的 Unix 秒，缺失或早于最近 72 小时的邮件不进入预览。
---@field sender string
---@field address string
---@field reply_to? string # Reply-To 首个地址；缺失时省略。
---@field recipient string # 单一 To 地址，群发或缺失时为空字符串。
---@field subject string
---@field body string # 纯文本预览。
---@field code? string # 本地识别的验证码，保留大小写和前导零。
---@field message_id? string # RFC Message-ID，含尖括号；缺失时省略。
---@field references? string # 空格分隔的 References，含尖括号；缺失时省略。
---@field to? string[] # To 中最多 20 个地址；缺失时省略。
---@field cc? string[] # Cc 中最多 20 个地址；缺失时省略。

---@class IslandMailSendOptions
---@field host string # SMTP 服务器名，不含协议或端口。
---@field port? integer # 1–65535，默认 465。
---@field tls? "tls"|"starttls" # 默认 "tls"（直接 TLS）；STARTTLS 常见于 587。
---@field user string # SMTP 登录名。
---@field password string # 只在发信时从凭据槽取用。
---@field timeout_ms? integer # 总时限，默认 10000。

---@class IslandMailOutgoing
---@field from string # 发件地址，仅支持纯 ASCII 邮箱地址。
---@field to string # 收件地址，逗号或分号分隔。
---@field cc? string
---@field bcc? string # 只用于 SMTP 信封，不写入邮件头。
---@field subject? string # UTF-8；非 ASCII 主题按 RFC 2047 编码。
---@field body? string # UTF-8 纯文本，最多 256 KiB。
---@field in_reply_to? string # RFC Message-ID，可带尖括号。
---@field references? string # 空格分隔的 Message-ID，可带尖括号。

---@class IslandMailSendJob
local job = {}

---收到 island.mail.ready 后取结果。未完成时无返回值；成功返回 true，失败返回 nil 和错误码。
---@return true? ok, "network"|"proxy"|"tls"|"timeout"|"auth"|"sender"|"recipient"|"rejected"|"protocol"|"unavailable"|"closed"|nil err
function job:poll() end

---取消并回收发信线程，允许重复关闭。结果取走后也应调用。
function job:close() end

---@class IslandMailInbox
---@field [integer] IslandMailMessage
---@field validity integer # UIDVALIDITY 变化后，旧 UID 全部失效。
---@field high integer # 整箱 UIDNEXT - 1；限定分类时可回查末封 UID，无法取得水位时为 0。

---@class IslandMailSession
local session = {}

---收到 island.mail.ready 后取结果。未完成时无返回值；事件可能丢失，需设兜底定时器。
---@return IslandMailInbox? inbox, "network"|"proxy"|"tls"|"timeout"|"auth"|"mailbox"|"category"|"mark_read"|"protocol"|"unavailable"|"closed"|nil err
function session:poll() end

---上一轮结果已取走后复用连接。失败后关闭并重新连接。
---@return true? started, "busy"|"closed"|nil err
function session:refresh() end

---仅同步当前快照内一封邮件的已读标志，随后用 poll 取回收件箱；过期请求只刷新。
---@param validity integer # 收件箱的 UIDVALIDITY。
---@param uid integer # 收件箱内的邮件 UID。
---@return true? started, "invalid"|"busy"|"closed"|nil err
function session:mark_read(validity, uid) end

---取消并回收线程，允许重复关闭。卸载时须调用。
function session:close() end

---@class IslandMailWatcher
local watcher = {}

---收到 island.mail.ready 后取是否有新信或连接恢复。无变化时返回 nil。
---@return boolean? changed
function watcher:poll() end

---取消并回收监听线程，允许重复关闭。卸载时须调用。
function watcher:close() end

local mail = {}

---按 Windows 系统代理规则连接，异步登录并只读同步收件箱，成功后可重复刷新。
---@param options IslandMailOptions
---@return IslandMailSession? session, "invalid"|"unavailable"|nil err
function mail.open(options) end

---启动整个 INBOX 的只读 IMAP IDLE 监听连接。推送触发 island.mail.ready，分类过滤由收信会话执行。
---不支持 IDLE 时线程自动退出，不返回错误。每 60 秒无推送时也唤醒一次以刷新收件箱。
---@param options IslandMailOptions
---@return IslandMailWatcher? watcher, "invalid"|"unavailable"|nil err
function mail.watch(options) end

---测试登录和打开收件箱；限定分类时还检查扩展能力。成功时 poll 返回含 validity、high 的空列表。
---@param options IslandMailOptions
---@return IslandMailSession? session, "invalid"|"unavailable"|nil err
function mail.test(options) end

---按 Windows 系统代理规则启动异步 SMTP 发信任务。参数或邮件内容无效时返回 nil 和 "invalid"。
---@param options IslandMailSendOptions
---@param message IslandMailOutgoing
---@return IslandMailSendJob? job, "invalid"|"unavailable"|nil err
function mail.send(options, message) end

---读写本机已读记录。省略 data 时读取，首次读取返回空串。不会修改 IMAP 标志。
---@param key string # 账号标识、服务器、端口和登录名组成的稳定键，不含授权码。
---@param data? string # 冒号分隔的 UIDVALIDITY、首次接入起点、整箱提醒水位和至多 60 个本机已读 UID。
---@return string? data, "invalid"|"unavailable"|nil err
function mail.read_state(key, data) end

return mail
