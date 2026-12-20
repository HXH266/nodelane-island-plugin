-- 宿主联测只监听临时插件目录；模拟本机索引，不读取邮箱大师数据或启动客户端。
local win, store = require "mm_win", require "mm_store"
local dir = assert(win.helper("MailSeen"):match("^(.*)\\helpers\\MailSeen%.exe$"))
function store.accounts() return { dir } end
function store.profiles() return { { dir = dir, email = "fixture@163.com" } } end
function store.snapshot()
  local rows = {}
  for i = 1, 4 do
    rows[i] = { id = i, time = 5 - i, subject = "未读 " .. i, sender = "小林",
      address = "lin@example.invalid", summary = "收件箱正文 " .. i }
  end
  return { rows = rows, unread = #rows, fresh = 0, last = #rows }
end
-- 点击时原信已被移走，不能继续提交已读。
function store.message() return nil end
