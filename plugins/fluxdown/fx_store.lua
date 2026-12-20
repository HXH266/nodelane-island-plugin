-- 只读下载列表。不会读取下载地址、浏览器数据、请求头或站点凭据。
local ffi,win=require "ffi",require "fx_win"
local parts=require "fx_segments"
ffi.cdef[[
  typedef struct sqlite3 sqlite3;
  typedef struct sqlite3_stmt sqlite3_stmt;
  int sqlite3_open_v2(const char *,sqlite3 **,int,const char *);
  int sqlite3_close(sqlite3 *);
  int sqlite3_db_readonly(sqlite3 *,const char *);
  int sqlite3_prepare_v2(sqlite3 *,const char *,int,sqlite3_stmt **,const char **);
  int sqlite3_stmt_readonly(sqlite3_stmt *);
  int sqlite3_bind_text(sqlite3_stmt *,int,const char *,int,void *);
  int sqlite3_step(sqlite3_stmt *);
  const char *sqlite3_column_text(sqlite3_stmt *,int);
  int sqlite3_column_bytes(sqlite3_stmt *,int);
  int sqlite3_column_type(sqlite3_stmt *,int);
  int64_t sqlite3_column_int64(sqlite3_stmt *,int);
  int sqlite3_finalize(sqlite3_stmt *);
]]
local db=ffi.load("winsqlite3")
local M={}
local path=win.dir and win.dir..[[\flux_down.db]]
local function text(st,i)
  local v=db.sqlite3_column_text(st,i)
  return v~=nil and ffi.string(v,db.sqlite3_column_bytes(st,i)) or ""
end
local function num(st,i) return tonumber(db.sqlite3_column_int64(st,i)) end
local function run(memory,sql,read,...)
  if not memory and not path then return end
  local conn,stmt=ffi.new("sqlite3 *[1]"),ffi.new("sqlite3_stmt *[1]")
  local rc=db.sqlite3_open_v2(memory and ":memory:" or path,conn,memory and 0x40006 or 0x40001,nil)
  local h=conn[0]
  if h==nil then return end
  local ok,result=pcall(function(...)
    if rc~=0 or (not memory and db.sqlite3_db_readonly(h,"main")~=1) then return end
    if db.sqlite3_prepare_v2(h,sql,-1,stmt,nil)~=0 then return end
    local st=stmt[0]
    if st==nil or db.sqlite3_stmt_readonly(st)~=1 then return end
    for i=1,select("#",...) do
      local v=tostring((select(i,...)))
      if db.sqlite3_bind_text(st,i,v,#v,ffi.cast("void *",-1))~=0 then return end
    end
    return read(st)
  end,...)
  if stmt[0]~=nil and db.sqlite3_finalize(stmt[0])~=0 then ok=false end
  if db.sqlite3_close(h)==0 and ok then return result end
end
local function safe_name(s)
  s=s:gsub("[%z\1-\31\127]"," "):gsub("\226\128[\168-\174]",""):gsub("\226\129[\166-\169]","")
  if s:find("://",1,true) or s:lower():match("^magnet:") then return "下载任务" end
  s=s:gsub("^.*[/\\]",""):gsub("%s+"," "):gsub("^ ",""):gsub(" $","")
  return s~="" and s or "下载任务"
end
function M.valid_id(id)
  return type(id)=="string" and #id==36 and id:sub(9,9)=="-" and id:sub(14,14)=="-"
     and id:sub(19,19)=="-" and id:sub(24,24)=="-" and not id:find("[^%x%-]") and select(2,id:gsub("%-",""))==4
end

-- 监测活跃任务、上一帧仍未结束的任务和两次刷新间已完成的小文件。
local fields=[[
 SELECT t.id,t.status,t.created_at,t.total_bytes,t.downloaded_bytes,substr(t.file_name,1,360),
  t.segments_epoch,s.start_byte,s.end_byte,s.downloaded_bytes
  FROM tasks t LEFT JOIN task_segments s ON s.task_id=t.id AND t.status IN (0,1,2,5) WHERE ]]
local watch=fields..[[ t.status IN (0,1,2,5)
  OR CAST(t.created_at AS INTEGER)>=?1 OR t.id IN (SELECT value FROM json_each(?2)) ]]
local function read(st)
  local out,by_id={},{}
  while true do
    local rc=db.sqlite3_step(st)
    if rc==101 then
      for _,row in ipairs(out) do parts.finish(row) end
      return out
    end
    if rc~=100 then return end
    local id=text(st,0)
    local row=by_id[id]
    if not row and M.valid_id(id) then
      row={id=id,status=num(st,1),created=num(st,2),total=math.max(0,num(st,3)),done=math.max(0,num(st,4)),
        name=safe_name(text(st,5)),epoch=num(st,6)}
      out[#out+1],by_id[id]=row,row
    end
    if row and db.sqlite3_column_type(st,7)==1 and db.sqlite3_column_type(st,8)==1 then
      parts.add(row,num(st,7),num(st,8),num(st,9))
    end
  end
end
function M.snapshot(previous,since)
  local ids={}
  for _,row in ipairs(previous or {}) do
    if M.valid_id(row.id) then ids[#ids+1]='"'..row.id..'"' end
  end
  return run(false,watch,read,math.max(0,since),"["..table.concat(ids,",").."]")
end
function M.one(id)
  if not M.valid_id(id) then return end
  local rows=run(false,fields.."t.id=?1",read,id)
  if rows and #rows==1 then return rows[1] end
end

-- 只在独立内存库中解析本机管理 API 的 JSON。只返回单个任务的身份、状态及请求结果。
local response=[[
  SELECT json_extract(?1,'$.taskId'),json_extract(?1,'$.createdAt'),
    json_extract(?1,'$.status'),json_type(?1,'$.success'),
    json_extract(?1,'$.name'),json_extract(?1,'$.version')
    WHERE json_valid(?1) AND json_type(?1)='object'
]]
function M.response(body)
  if type(body)~="string" or #body>1048576 then return end
  return run(true,response,function(st)
    if db.sqlite3_step(st)~=100 then return end
    local result={id=text(st,0),created=tonumber(text(st,1)),status=tonumber(text(st,2)),
      success=text(st,3)=="true",name=text(st,4),version=text(st,5)}
    if db.sqlite3_step(st)==101 then return result end
  end,body)
end
return M
