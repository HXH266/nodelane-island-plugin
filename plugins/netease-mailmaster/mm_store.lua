-- 只用系统自带的 SQLite。每次查询都在返回前释放语句和连接，不跨刷新持锁。
local ffi = require "ffi"
local win = require "mm_win"
local reply = require "mm_reply"
local seen = require "mm_seen"
local preview = require "mm_preview"
ffi.cdef [[
  typedef struct sqlite3 sqlite3;
  typedef struct sqlite3_stmt sqlite3_stmt;
  int sqlite3_open_v2(const char *, sqlite3 **, int, const char *);
  int sqlite3_db_readonly(sqlite3 *, const char *);
  int sqlite3_close(sqlite3 *);
  int sqlite3_prepare_v2(sqlite3 *, const char *, int, sqlite3_stmt **, const char **);
  int sqlite3_stmt_readonly(sqlite3_stmt *);
  int sqlite3_bind_int64(sqlite3_stmt *, int, int64_t);
  int sqlite3_bind_text(sqlite3_stmt *, int, const char *, int, void *);
  int sqlite3_step(sqlite3_stmt *);
  const char *sqlite3_column_text(sqlite3_stmt *, int);
  const void *sqlite3_column_blob(sqlite3_stmt *, int);
  int sqlite3_column_bytes(sqlite3_stmt *, int);
  int64_t sqlite3_column_int64(sqlite3_stmt *, int);
  int sqlite3_finalize(sqlite3_stmt *);
]]
local sql = ffi.load("winsqlite3")
local M = {}
local ROW, DONE = 100, 101

local function query(path, statement, read, ...)
  local dbp, stp = ffi.new("sqlite3 *[1]"), ffi.new("sqlite3_stmt *[1]")
  local rc = sql.sqlite3_open_v2(path, dbp, 0x40001, nil) -- READONLY | PRIVATECACHE
  local db = dbp[0]
  if db == nil then return end
  local ok, result = pcall(function(...)
    if rc ~= 0 or sql.sqlite3_db_readonly(db, "main") ~= 1 then return end
    if sql.sqlite3_prepare_v2(db, statement, -1, stp, nil) ~= 0 then return end
    local st = stp[0]
    if st == nil or sql.sqlite3_stmt_readonly(st) ~= 1 then return end
    for i = 1, select("#", ...) do
      local value = select(i, ...)
      if type(value) == "string" then
        if sql.sqlite3_bind_text(st,i,value,#value,ffi.cast("void *",-1)) ~= 0 then return end
      elseif sql.sqlite3_bind_int64(st, i, value) ~= 0 then return end
    end
    return read(st)
  end, ...)
  if stp[0] ~= nil and sql.sqlite3_finalize(stp[0]) ~= 0 then ok = false end
  if sql.sqlite3_close(db) == 0 and ok then return result end
end

-- 日常刷新只取各邮箱的目录，不读取账号地址、口令或会话信息。支持迁移到其他盘符。
local function directories(st)
  local result, known = {}, {}
  while true do
    local rc = sql.sqlite3_step(st)
    if rc == DONE then return result end
    if rc ~= ROW then return end
    local ptr = sql.sqlite3_column_text(st, 0)
    local dir = ptr ~= nil and win.local_path(ffi.string(ptr, sql.sqlite3_column_bytes(st, 0)))
    if not dir then return end
    local key = dir:lower()
    if not known[key] then
      result[#result + 1], known[key] = dir, true
    end
  end
end

function M.accounts()
  local base = win.local_path(win.env("LOCALAPPDATA"))
  if not base then return end
  return query(base .. [[\Netease\MailMaster\data\app.db]],
    "SELECT DataPath FROM Account WHERE length(DataPath) > 0", directories)
end

local function column(st,i)
  local v = sql.sqlite3_column_text(st,i)
  return v ~= nil and ffi.string(v,sql.sqlite3_column_bytes(st,i)) or ""
end

-- 仅在设置或主动标记时读取账号邮箱地址，用来绑定每个账号自己的 IMAP 授权。
function M.profiles()
  local base = win.local_path(win.env("LOCALAPPDATA"))
  if not base then return end
  return query(base .. [[\Netease\MailMaster\data\app.db]],
    "SELECT DataPath, Email FROM Account WHERE length(DataPath)>0 ORDER BY Email",function(st)
      local list, known = {}, {}
      while true do
        local rc=sql.sqlite3_step(st)
        if rc==DONE then return list end
        if rc~=ROW then return end
        local dir = win.local_path(column(st,0))
        local email = reply.address(column(st,1):lower())
        if dir and email and not known[dir:lower().."\0"..email] then
          known[dir:lower().."\0"..email]=true
          list[#list+1] = {dir=dir,email=email}
        end
      end
    end)
end

-- 点击后核对登录账号、服务器编号和收件箱有效期。
function M.remote(dir,row,account)
  local base = win.local_path(win.env("LOCALAPPDATA"))
  if not base or not reply.address(account) then return end
  local matched = query(base .. [[\Netease\MailMaster\data\app.db]],
    "SELECT DataPath FROM Account WHERE Email = ?1 COLLATE NOCASE", directories, account)
  if not matched or #matched ~= 1 or matched[1]:lower() ~= dir:lower() then return end
  return query(dir .. [[\mail.db]], [[
    SELECT m.RemoteId,b.UidValid FROM MailMeta m JOIN Mailbox b ON m.Mailbox=b.Id
    WHERE m.LocalId=?1 AND m.ReceivedDate=?2 AND m.MessageId=?3 AND m.Unread=1 AND m.Deleted=0
      AND COALESCE(m.Imported,0)=0 AND (b.Type=1 OR b.Id='INBOX' COLLATE NOCASE)
  ]],function(st)
    if sql.sqlite3_step(st) ~= ROW then return end
    local uid, validity = column(st,0), tonumber(column(st,1))
    if not uid:match("^%d+$") or tonumber(uid)<1 or tonumber(uid)>4294967295 then return end
    if not validity or validity <= 0 or validity > 4294967295 then validity=nil end
    if sql.sqlite3_step(st) == DONE then return {uid=tonumber(uid), validity=validity} end
  end,row.id,row.time,row.message_id)
end

local function marked(path,ids)
  return query(path, [[
    SELECT LocalId,ReceivedDate,substr(MessageId,1,520) FROM MailMeta
    WHERE LocalId IN (SELECT value FROM json_each(?1)) AND Unread=1 AND Deleted=0
      AND Mailbox IN (SELECT Id FROM Mailbox WHERE Type=1 OR Id='INBOX' COLLATE NOCASE)
  ]],function(st)
    local result = {}
    while true do
      local rc=sql.sqlite3_step(st)
      if rc==DONE then return result end
      if rc~=ROW then return end
      local id=tonumber(sql.sqlite3_column_int64(st,0))
      result[id]={id=id,time=tonumber(sql.sqlite3_column_int64(st,1)),message_id=column(st,2)}
    end
  end,ids)
end

-- 同一读快照返回全库自增编号上界与收件箱计数，避免在两次查询之间漏掉来信。
-- 未读查询走邮箱大师的 MailMetaIndexOfMailboxANDUnread。重新标为未读、移动
-- 已有邮件、导入邮件不会触发新信横幅。收件箱计数不按日期截断。
local counts = [[
  WITH inbox AS (SELECT Id FROM Mailbox WHERE Type = 1 OR Id = 'INBOX' COLLATE NOCASE)
  SELECT (SELECT COUNT(*) FROM inbox),
         (SELECT COALESCE(MAX(LocalId), 0) FROM MailMeta),
         COUNT(*),
         COALESCE(SUM(CASE WHEN LocalId > ?1 AND COALESCE(Imported,0) = 0
                       AND ReceivedDate >= ?2 THEN 1 ELSE 0 END), 0)
    FROM MailMeta
   WHERE Mailbox IN (SELECT Id FROM inbox) AND Unread = 1 AND Deleted = 0
     AND LocalId NOT IN (SELECT value FROM json_each(?3))
]]

local function totals(st)
  local function number(i) return tonumber(sql.sqlite3_column_int64(st, i)) end
  if sql.sqlite3_step(st) ~= ROW or number(0) == 0 then return end
  local result = { last = number(1), unread = number(2), fresh = number(3) }
  if sql.sqlite3_step(st) == DONE then return result end
end

-- 向后选信时才扩展预览范围。ReplyTos 在 5.0 中可能是由 JSON 字符串组成的数组。
-- 通过 SQLite 解码，对损坏或多个 Reply-To 禁止在岛上选择收件人。
local previews = [[
  WITH recent AS (
    SELECT LocalId, ReceivedDate, Subject, Summary, Imported, MessageId,
           (COALESCE(length(InReplyTos),0)>2 OR COALESCE(length(ReferenceIds),0)>2) AS threaded,
           CASE WHEN json_valid(Froms) THEN Froms END AS origin,
           CASE WHEN COALESCE(ReplyTos, '') IN ('', '[]', 'null') THEN NULL
                WHEN json_valid(ReplyTos) THEN
                  CASE WHEN json_array_length(ReplyTos) = 1
                       THEN COALESCE(json_extract(ReplyTos, '$[0]'), '') ELSE '' END
                ELSE '' END AS reply
    FROM MailMeta
    WHERE Mailbox IN (SELECT Id FROM Mailbox WHERE Type=1 OR Id='INBOX' COLLATE NOCASE)
      AND Unread=1 AND Deleted=0
    /*filter*/ ORDER BY ReceivedDate DESC, LocalId DESC LIMIT ?1
  )
  SELECT LocalId, ReceivedDate, substr(Subject,1,320), substr(Summary,1,420),
         json_extract(origin,'$.mail'), substr(json_extract(origin,'$.name'),1,80),
         CASE WHEN reply IS NULL THEN json_extract(origin,'$.mail')
              WHEN json_valid(reply) THEN json_extract(reply,'$.mail')
              ELSE reply END, substr(MessageId,1,520), Imported, threaded
  FROM recent ORDER BY ReceivedDate DESC, LocalId DESC
]]
-- 收件时间倒序的首屏不一定包含刚同步的邮件。补查仅使用固定 SQL 和绑定参数。
local visible_previews = previews:gsub("/%*filter%*/", " AND LocalId NOT IN (SELECT value FROM json_each(?2)) ")
local fresh_preview = previews:gsub("/%*filter%*/", [[
    AND LocalId > ?2 AND LocalId <= ?3 AND ReceivedDate >= ?4 AND COALESCE(Imported,0)=0
    AND LocalId NOT IN (SELECT value FROM json_each(?5)) ]])
local single_preview = previews:gsub("/%*filter%*/", " AND LocalId = ?2 ")

local function messages(st)
  local rows = {}
  local function string_at(i)
    local ptr = sql.sqlite3_column_text(st, i)
    return ptr ~= nil and ffi.string(ptr, sql.sqlite3_column_bytes(st, i)) or ""
  end
  while true do
    local rc = sql.sqlite3_step(st)
    if rc == DONE then return rows end
    if rc ~= ROW then return end
    local from, name = reply.line(string_at(4)), reply.line(string_at(5))
    local subject = reply.line(string_at(2))
    local summary, quoted = preview.summary(string_at(3), name)
    local threaded = sql.sqlite3_column_int64(st, 9) ~= 0 or subject:lower():match("^re%s*:") or subject:match("^回复")
    rows[#rows+1] = {
      id = tonumber(sql.sqlite3_column_int64(st, 0)), time = tonumber(sql.sqlite3_column_int64(st, 1)),
      subject = subject ~= "" and subject or "（无主题）",
      summary = summary, quoted_only = quoted and summary=="",
      check_body = quoted or threaded or summary=="", summary_trimmed = quoted,
      sender = name ~= "" and name or (from ~= "" and from or "未知发件人"), address = reply.address(from),
      to = reply.address(string_at(6)), message_id = string_at(7),
      imported = sql.sqlite3_column_int64(st, 8) ~= 0,
    }
  end
end

-- 较早的索引可能没有会话头，仍可依靠正文中的引用标记。
local function read_rows(path,statement,...)
  local rows=query(path,statement,messages,...)
  if rows then return rows end
  local basic=statement:gsub("%(COALESCE%(length%(InReplyTos%)[^\n]+ AS threaded,", "0 AS threaded,")
  return query(path,basic,messages,...)
end

-- 摘要可能已经混入前几轮对话。对回复邮件优先看带原始分行的正文或 HTML 引用边界。
-- 只读取小段前缀。解析预览绝不改动下方传给客户端的原信。
local body = [[
  SELECT ContentType, CompressType, substr(CAST(OrigBody AS BLOB),1,32768)
  FROM MailContent WHERE MailId=?1 AND ContentType IN (0,1)
    AND CompressType IN (0,1) AND length(CAST(OrigBody AS BLOB))>0
  ORDER BY ContentType LIMIT 2
]]
local function excerpt(st,sender)
  local plain,quote
  while sql.sqlite3_step(st)==ROW do
    local ptr=sql.sqlite3_column_blob(st,2)
    if ptr ~= nil then
      local raw=ffi.string(ptr,sql.sqlite3_column_bytes(st,2))
      local text,found=preview.body(raw,tonumber(sql.sqlite3_column_int64(st,0)),
        sql.sqlite3_column_int64(st,1)~=0,sender)
      if found then
        quote=true
        if text and text~="" then return {text=text,quoted=true} end
      elseif not plain and text and text~="" then plain=text end
    end
  end
  if quote then return {text="",quoted=true} end
  if plain then return {text=plain} end
end

local function supplement(dir,item)
  if item and item.check_body then
    local result=query(dir .. [[\content.db]],body,function(st) return excerpt(st,item.sender) end,item.id)
    if result and (result.quoted or not item.summary_trimmed or item.summary=="") then
      item.summary = result.text
      item.quoted_only = result.text==""
    end
  end
  return item
end

function M.message(dir, id)
  local rows = read_rows(dir .. [[\mail.db]], single_preview, 1, id)
  return rows and supplement(dir, rows[1])
end

-- 仅在用户点「回复」后重取原信。不得用排序、标题或当前打开的邮件猜测。
local source_meta = [[
  WITH m AS (
    SELECT MessageId, Subject, OrigDate,
           CASE WHEN json_valid(Tos) THEN json_extract(Tos,'$[0]') END AS recipient
    FROM MailMeta WHERE LocalId=?1 AND Deleted=0
  )
  SELECT MessageId, substr(Subject,1,998), OrigDate,
         CASE WHEN json_valid(recipient) THEN json_extract(recipient,'$.mail') END FROM m
]]
local source_body = [[
  SELECT ContentType, CompressType, CAST(OrigBody AS BLOB) FROM MailContent
  WHERE MailId=?1 AND ContentType IN (0,1) AND CompressType IN (0,1)
    AND length(CAST(OrigBody AS BLOB)) BETWEEN 1 AND 2097152
  ORDER BY ContentType LIMIT 1
]]
function M.reply_source(dir, target)
  local r = M.message(dir, target.id)
  if not r or not r.address or not r.to or r.address ~= target.address or r.to ~= target.to
      or r.message_id ~= target.message_id or r.subject ~= target.subject or r.time ~= target.time
      or r.message_id == "" then return end
  local meta = query(dir .. [[\mail.db]], source_meta, function(st)
    if sql.sqlite3_step(st) ~= ROW then return end
    local function col(i)
      local v = sql.sqlite3_column_text(st,i)
      return v ~= nil and ffi.string(v,sql.sqlite3_column_bytes(st,i)) or ""
    end
    if col(0) ~= r.message_id then return end
    return {subject=reply.line(col(1)), date=tonumber(col(2)), recipient=reply.address(col(3))}
  end, r.id)
  if not meta then return end
  local content = query(dir .. [[\content.db]], source_body, function(st)
    if sql.sqlite3_step(st) ~= ROW then return end
    local v=sql.sqlite3_column_blob(st,2)
    if v==nil then return end
    return {kind=tonumber(sql.sqlite3_column_int64(st,0)), compressed=tonumber(sql.sqlite3_column_int64(st,1)),
            raw=ffi.string(v,sql.sqlite3_column_bytes(st,2))}
  end,r.id) or {}
  r.subject = meta.subject ~= "" and meta.subject or r.subject
  r.recipient = meta.recipient
  if meta.date and meta.date>100000000000 then r.time=meta.date end
  r.content = content
  return r
end

function M.snapshot(dir, last, limit)
  -- 首次只建基线。防止首次批量同步历史邮件时连续提醒。
  local path, cutoff = dir .. [[\mail.db]], (os.time() - 86400) * 1000
  local excluded = seen.exclude(dir,function(ids) return marked(path,ids) end)
  if not excluded then return end
  local row = query(path, counts, totals, last or 0, cutoff, excluded)
  if not row then return end
  if not last then row.fresh = 0 end
  limit = limit or 9
  row.rows = {}
  if row.unread > 0 then
    row.rows = read_rows(path, visible_previews, limit, excluded)
    if not row.rows then return end
  end
  for i, item in ipairs(row.rows) do
    local fresh = last and item.id > last and item.id <= row.last and item.time >= cutoff and not item.imported
    if i <= 9 or i > limit-3 or fresh then supplement(dir, item) end
    if fresh and not row.newest then
      row.newest = item
    end
  end
  if row.fresh > 0 and not row.newest then
    local extra = read_rows(path, fresh_preview, 1, last, row.last, cutoff, excluded)
    if not extra then return end
    row.newest = supplement(dir, extra[1])
    if not row.newest then row.fresh = 0 end
  end
  return row
end

return M
