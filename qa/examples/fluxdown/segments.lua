local seg,model=require "fx_segments",require "fx_model"
local function row(total,list,status)
  local r={total=total,done=0,status=status or 1,id="test",created=1,epoch=1}
  for _,p in ipairs(list) do seg.add(r,unpack(p)) end
  seg.finish(r)
  return r
end
local function projected(r,width)
  local fill=seg.project(r,width)
  local sum=0
  for x=0,width-1 do
    local v=fill[x] or 0
    assert(v>=0 and v<=1)
    sum=sum+v
  end
  assert(math.abs(sum-width*r.done/r.total)<0.00001, "projected area")
end
local large=row(8000000000,{{3000000000,7999999999,2000000000},{0,2999999999,500000000}})
assert(large.done==2500000000)
projected(large,432)
local invalid=row(100,{{-1,5,2},{120,200,2},{10,5,10},{0,9,20},{10,49,-1},{50,150,75}})
assert(#invalid.parts==3 and invalid.done==60)
projected(invalid,352)
local overlaps=row(100,{{0,70,70},{50,99,40}})
assert(overlaps.done==90)
projected(overlaps,432)
local many={}
for i=0,2999 do many[#many+1]={i*2,i*2+1,1} end
local small=row(6000,many)
projected(small,352)
local f,_,gaps=seg.project(small,100)
assert(math.abs(f[30]-.5)<0.000001 and next(gaps)==nil)
local track=model.track()
local function advance(ms,n,phase)
  local r=row(100,{{0,59,n},{60,99,5}},phase)
  track({r},ms,1)
  local seen,active,split=seg.project(r,100)
  assert(split[60] and not active[85] and not active[4])
  return active[30],r
end
assert(not advance(10,10))
local active,r=advance(1010,20)
assert(active)
assert(advance(2010,20))
assert(not advance(4010,20))
assert(not advance(5010,21,2))
assert(not row(0,{{0,2,3}}).parts)
assert(not row(100,{}).parts)
local previewbar=bar("sample",preview{channel="transfers"}.view.expanded)
assert(#previewbar.ink>5)
print("PASS  variable spans, inclusive ends, overlaps, 8 GB, subpixel coverage, moving spans and preview")
