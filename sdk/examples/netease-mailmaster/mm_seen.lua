-- 已读必须先由服务器确认。仅在等待邮箱大师同步时暂存原信标识，不持久化。
local M, confirmed = {}, {}
local function matches(mark,row)
  return mark and row and mark.time==row.time and mark.message_id==row.message_id
    and mark.expires>os.time()
end

function M.record(dir,row)
  local box = confirmed[dir] or {}
  box[row.id] = {time=row.time,message_id=row.message_id,expires=os.time()+600}
  confirmed[dir] = box
end

function M.hidden(dir,row)
  return confirmed[dir] and matches(confirmed[dir][row.id],row)
end

-- 原信已读、移出或本地编号被复用后就丢弃标记，之后重新设为未读仍能看见。
function M.exclude(dir,lookup)
  local box=confirmed[dir]
  if not box then return "[]" end
  local ids={}
  for id in pairs(box) do ids[#ids+1]=string.format("%.0f",id) end
  local current=lookup("["..table.concat(ids,",").."]")
  if not current then return end
  local excluded={}
  for id,mark in pairs(box) do
    if matches(mark,current[id]) then excluded[#excluded+1]=string.format("%.0f",id)
    else box[id]=nil end
  end
  if not next(box) then confirmed[dir]=nil end
  return "["..table.concat(excluded,",").."]"
end
return M
