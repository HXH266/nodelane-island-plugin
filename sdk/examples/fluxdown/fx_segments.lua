-- 每个分段按文件内的真实字节位置绘制。内部统一使用左闭右开区间。
local M={}
local min,max,floor,ceil=math.min,math.max,math.floor,math.ceil

function M.add(row,start,last,downloaded)
  if row.total<=0 or start<0 or last<start or start>=row.total then return end
  local stop=min(row.total,last+1) -- FluxDown 的 end_byte 包含末字节
  local part={lo=start,hi=stop,edge=min(stop,start+max(0,downloaded))}
  row.parts=row.parts or {}
  row.parts[#row.parts+1]=part
end

function M.finish(row)
  local parts=row.parts
  if not parts then return end
  table.sort(parts,function(a,b) return a.lo<b.lo or (a.lo==b.lo and a.hi<b.hi) end)
  local frontier,covered,complete,extent=0,0,true,0
  for _,part in ipairs(parts) do
    if part.lo~=extent then complete=false end
    extent=max(extent,part.hi)
    -- 文件动态拆段时，不要把相互覆盖的字节重复计入已下载量。
    covered=covered+max(0,part.edge-max(part.lo,frontier))
    frontier=max(frontier,part.edge)
  end
  if covered==0 and row.done>0 then row.parts=nil;return end
  if complete and extent==row.total and #parts>1 then row.done=covered
  else row.done=max(row.done,covered) end
end

-- 索引只有分段进度，浅色表示这个位置近期确实写入过数据，不推测连接数。
function M.mark_motion(row,old,ms)
  if row.status~=1 or not row.parts or not old or old.status~=1 or not old.parts
      or row.epoch~=old.epoch or row.total~=old.total then return end
  local by_start={}
  for _,p in ipairs(old.parts) do by_start[p.lo]=p end
  for _,p in ipairs(row.parts) do
    local prev=by_start[p.lo]
    if prev and p.edge<p.hi and p.edge>=prev.edge then
      p.moved=p.edge>prev.edge and ms or prev.moved
      if p.moved and ms-p.moved<2500 then p.moving=true end
    end
  end
end

function M.changed(a,b)
  if a==b then return false end
  if not a or not b or #a~=#b then return true end
  for i,x in ipairs(a) do
    local y=b[i]
    if x.lo~=y.lo or x.hi~=y.hi or x.edge~=y.edge or x.moving~=y.moving then return true end
  end
  return false
end

-- 把各段在每一列中实际覆盖的宽度加起来，极小的分段共用一列。
-- 返回值为各列的已完成占比、近期写入区域和分隔线，均按零起点坐标索引。
function M.project(row,width)
  local filled,active,split={},{},{}
  local scale=width/row.total
  local frontier=0
  for _,p in ipairs(row.parts) do
    local start,edge,stop=p.lo*scale,p.edge*scale,p.hi*scale
    local left=max(start,frontier)
    if edge>left then
      for x=floor(left),min(width,ceil(edge))-1 do
        local coverage=min(edge,x+1)-max(left,x)
        filled[x]=min(1,(filled[x] or 0)+coverage)
      end
    end
    frontier=max(frontier,edge)
    if p.moving then
      for x=floor(edge),min(width,ceil(stop))-1 do active[x]=true end
    end
    if stop-start>=5 and p.hi<row.total then split[floor(stop)]=true end
  end
  return filled,active,split
end

function M.bar(ui,row,width,height,color)
  local filled,active,split=M.project(row,width)
  local function alpha(x)
    if split[x] then return 0 end
    local v=filled[x] or 0
    if active[x] then v=v+(1-v)*0.4 end
    return floor(255*v+0.5)
  end
  return ui.canvas(width,height,function(g)
    local radius=height/2
    g:rect(0,0,width,height,{color="#343B45",corner=radius})
    local left,level=0,alpha(0)
    for x=1,width do
      local next_level=x==width and -1 or alpha(x)
      if next_level~=level then
        if level>0 then
          local ink=level==255 and color or color..string.format("%02X",level)
          if left==0 or x==width then
            g:clip(left,0,x-left,height,function(clip)
              clip:rect(0,0,width,height,{color=ink,corner=radius})
            end)
          else
            g:rect(left,0,x-left,height,{color=ink})
          end
        end
        left,level=x,next_level
      end
    end
  end,{key="bar:"..row.id,transition="none",frame={w="fill",h=height}})
end
return M
