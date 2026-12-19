-- 仅用于岛内预览。保留行分界直至识别完回复头和引用块，最后才压成单行。
local reply, win = require "mm_reply", require "mm_win"
local inflate = require "mm_inflate"
local M = {}

local function trim(s) return (s:gsub("^%s+", ""):gsub("%s+$", "")) end
local function clean(s)
  s=reply.line(s)
  if #s > 420 then
    local n=421
    while s:byte(n)>=128 and s:byte(n)<192 do n=n-1 end
    s=s:sub(1,n-1).."…"
  end
  if not win.wide(s) then return "" end
  return s
end

local entities={nbsp=" ",amp="&",lt="<",gt=">",quot='"',apos="'",ensp=" ",emsp=" ",zwj="",zwnj=""}
local function entity(key)
  if entities[key] then return entities[key] end
  local n=tonumber(key:match("^#(%d+)$") or "") or tonumber(key:match("^#[xX](%x+)$") or "",16)
  if not n or n>0x10ffff or n>=0xd800 and n<=0xdfff then return nil end
  if n==160 then return " " end
  if n<128 then return string.char(n) end
  local tail=string.char(128+n%64)
  n=math.floor(n/64)
  if n<32 then return string.char(192+n)..tail end
  tail=string.char(128+n%64)..tail
  n=math.floor(n/64)
  if n<16 then return string.char(224+n)..tail end
  return string.char(240+math.floor(n/64),128+n%64)..tail
end

local blocks={div=true,br=true,p=true,tr=true,li=true,hr=true,section=true,blockquote=true}
local ignore={style=true,script=true,head=true}
local function html_text(source)
  local chunks,prev,skip,depth,quoted={},1,nil,0,false
  -- 引用、脚本、样式块保留嵌套深度。普通链接只使用标签中可见的文字。
  source=source:gsub("<!%-%-.-%-%->"," ")
  for first,raw,after in source:gmatch("()(<[/!%a][^<>]*>)()") do
    local tag=raw:lower()
    local closing,name=tag:match("^<(/?)([%w:]+)")
    if skip then
      if name==skip then
        if closing=="/" then depth=depth-1
        elseif not tag:match("/%s*>$") then depth=depth+1 end
        if depth==0 then skip=nil end
      end
    else
      chunks[#chunks+1]=source:sub(prev,first-1)
      if blocks[name] then chunks[#chunks+1]="\n" end
      if closing=="" then
        if tag:find("divrplyfwdmsg",1,true) or tag:find("replyforwardmsg",1,true)
            or tag:find("appendonsend",1,true) then
          quoted=true; prev=#source+1; break
        end
        local container=name=="div" or name=="section" or name=="span" or name=="table"
        local quote=name=="blockquote" or container and
          (tag:find("gmail_quote",1,true) or tag:find("gmail_attr",1,true)
          or tag:find("moz-cite-prefix",1,true) or tag:find("yahoo_quoted",1,true)
          or tag:find("mail_quote",1,true) or tag:find("qqmail_quote",1,true))
        if quote then quoted=true end
        if (quote or ignore[name]) and not tag:match("/%s*>$") then skip,depth=name,1 end
      end
    end
    prev=after
  end
  if not skip then chunks[#chunks+1]=source:sub(prev):gsub("<[^<>]*$","") end
  return (table.concat(chunks):gsub("&([#%w]+);",entity)),quoted
end

local function before_sender(prefix,sender,flat)
  prefix=trim(prefix)
  local start=prefix:find("<[^<>%s]*@[^<>%s]+>%s*$")
  if start then prefix=trim(prefix:sub(1,start-1)) end
  if sender and sender~="" and prefix:sub(-#sender)==sender then
    return trim(prefix:sub(1,-#sender-1))
  end
  if not flat then return "" end
  if start then
    -- 单行摘要已把署名并入正文。优先使用独立行的原文，摘要仅作同步期间的后备。
    return trim(prefix:gsub("%S+$",""))
  end
  return prefix
end

local function attribution(line,sender,flat)
  local lower=line:lower():gsub("：",":")
  local p=lower:find("%-%-%-+%s*original message%s*%-%-")
    or lower:find("%-%-%-+%s*原始邮件%s*%-%-")
    or lower:find("%-%-%-+%s*原邮件%s*%-%-")
    or lower:find("%-%-%-+%s*forwarded message%s*%-%-")
  if p then
    local marker=line:find("%-%-%-+")
    return trim(line:sub(1,marker-1))
  end
  local on=line:lower():find("%f[%a]on%s+")
  if on then
    local tail=line:sub(on):lower()
    if (tail:find("%d%d%d%d") or tail:find("@",1,true) or tail:find("%d%d?:%d%d"))
        and (tail:find("wrote%s*:") or tail:find("wrote%s*：")) then
      return trim(line:sub(1,on-1))
    end
  end
  local date=line:find("于%s*%d%d%d%d年%d%d?月") or line:find("在%s*%d%d%d%d年%d%d?月")
        or line:find("于%s*%d%d%d%d[%-%/]%d%d?[%-%/]%d")
  if date then
    local prior,tail=line:sub(1,date-1),line:sub(date)
    if tail:find("写道%s*:") or tail:find("写道%s*：")
        or (prior:find("<[^<>%s]+@[^<>%s]+>%s*$") and tail:find("%d%d?:%d%d%s*$")) then
      return before_sender(prior,sender,flat)
    end
  end
  if line:find("<[^<>%s]+@[^<>%s]+>%s*写道") then
    return before_sender(line:match("^(.-)%s*写道"),sender,flat)
  end
  local start=lower:find("发件人%s*:") or lower:find("%f[%a]from%s*:")
  if start then
    local rest=lower:sub(start)
    if rest:find("发送时间%s*:") or rest:find("收件人%s*:") or rest:find("sent%s*:")
        or rest:find("date%s*:") and rest:find("to%s*:") then
      local found=line:find("发件人") or line:lower():find("%f[%a]from%s*")
      return trim(line:sub(1,found-1))
    end
  end
end

local function extract(source,sender,flat)
  source=source:gsub("\194\160"," "):gsub("\226\128\139",""):gsub("\r\n?","\n")
  local result,quoted={},false
  local lines={}
  for line in source:gmatch("[^\n]+") do
    line=trim(line)
    if line~="" then lines[#lines+1]=line end
  end
  for i,line in ipairs(lines) do
    if line:match("^>[^=]") or line==">" or line:match("^＞") then
      quoted=true
    else
      local prefix=attribution(line,sender,flat)
      if not prefix and (line:lower():match("^on%s") or line:match("^发件人") or line:lower():match("^from%s*:")
          or line:find("<[^<>%s]+@[^<>%s]+>%s*$")) then
        -- 常见邮件客户端把署名和日期折成两至三行。
        local folded=table.concat(lines," ",i,math.min(#lines,i+2))
        if attribution(folded,sender,false)=="" then prefix="" end
      end
      if prefix then
        result[#result+1]=prefix
        quoted=true
        break
      end
      result[#result+1]=line
    end
  end
  return clean(table.concat(result," ")),quoted
end

function M.summary(source,sender)
  local lower=source:lower()
  if lower:find("<blockquote",1,true) or lower:find("<div[^>]*gmail_quote") then
    return M.body(source,1,false,sender)
  end
  return extract(source,sender,not source:find("[\r\n]"))
end

function M.body(raw,kind,compressed,sender)
  if compressed then raw=inflate(raw) end
  if not raw or raw=="" then return nil end
  local htmlQuote=false
  if kind==1 then raw,htmlQuote=html_text(raw) end
  local text,quoted=extract(raw,sender,false)
  return text,quoted or htmlQuote
end

return M
