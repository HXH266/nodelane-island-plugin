-- 只解出本地 zlib/gzip 的前 16 KiB，避免把整封大邮件分配到常驻插件。
-- 输入由数据库限定为 32 KiB。所有失败均回退到已清理的摘要。
local ffi, bit = require "ffi", require "bit"
local band, rshift = bit.band, bit.rshift
local LIMIT = 16384

local function stream_start(s)
  local a,b=s:byte(1,2)
  if a==31 and b==139 then
    local method,flags=s:byte(3,4)
    assert(method==8 and flags<32)
    local i=11
    if band(flags,4)~=0 then i=i+2+s:byte(i)+256*s:byte(i+1) end
    if band(flags,8)~=0 then i=assert(s:find("\0",i,true))+1 end
    if band(flags,16)~=0 then i=assert(s:find("\0",i,true))+1 end
    return i+(band(flags,2)~=0 and 2 or 0)
  end
  assert(a%16==8 and a<128 and (a*256+b)%31==0 and band(b,32)==0)
  return 3
end

-- 每个码长的首个规范前缀码、数量和按码长排序的符号。
local function tree(lengths,n)
  local first,count,offset,order={},{},{},{}
  for i=1,15 do count[i]=0 end
  for i=0,n-1 do
    local len=lengths[i]
    if len>0 then count[len]=count[len]+1 end
  end
  local code,base=0,0
  for len=1,15 do
    first[len],offset[len]=code,base
    code=code+count[len]
    assert(code<=2^len)
    code,base=code*2,base+count[len]
  end
  local nextIndex={}
  for i=0,n-1 do
    local len=lengths[i]
    if len>0 then
      local j=nextIndex[len] or offset[len]
      order[j],nextIndex[len]=i,j+1
    end
  end
  return {first=first,count=count,offset=offset,order=order}
end

local fixedLit,fixedDist
do
  local lengths={}
  for i=0,287 do lengths[i]=i<144 and 8 or i<256 and 9 or i<280 and 7 or 8 end
  fixedLit=tree(lengths,288)
  for i=0,31 do lengths[i]=5 end
  fixedDist=tree(lengths,32)
end
local sequence={16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15}
local bases={3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258}

local function inflate(s)
  local pos,buf,left=stream_start(s),0,0
  local function bits(n)
    while left<n do
      buf=buf+assert(s:byte(pos))*2^left
      pos,left=pos+1,left+8
    end
    local result=band(buf,2^n-1)
    buf,left=rshift(buf,n),left-n
    return result
  end
  local function symbol(t)
    local code=0
    for i=1,15 do
      code=code*2+bits(1)
      local slot=code-t.first[i]
      if slot>=0 and slot<t.count[i] then return t.order[t.offset[i]+slot] end
    end
    error("invalid code")
  end
  local function dynamic()
    local nl,nd,nc=bits(5)+257,bits(5)+1,bits(4)+4
    assert(nl<=286)
    local sizes,lit,dist={},{},{}
    for i=1,19 do sizes[sequence[i]]=i<=nc and bits(3) or 0 end
    local t=tree(sizes,19)
    local k,prev=0,nil
    while k<nl+nd do
      local c=symbol(t)
      local value,run=c,1
      if c==16 then value,run=assert(prev),3+bits(2)
      elseif c==17 then value,run=0,3+bits(3)
      elseif c==18 then value,run=0,11+bits(7) end
      assert(k+run<=nl+nd)
      for i=k,k+run-1 do
        if i<nl then lit[i]=value else dist[i-nl]=value end
      end
      prev,k=value,k+run
    end
    assert(lit[256]>0)
    return tree(lit,nl),tree(dist,nd)
  end
  local out=ffi.new("uint8_t[?]",LIMIT)
  local n=0
  for block=1,128 do
    local last,kind=bits(1),bits(2)
    if kind==0 then
      buf,left=0,0
      local size=bits(16)
      assert(size+bits(16)==65535)
      size=math.min(size,LIMIT-n)
      assert(pos+size-1<=#s)
      ffi.copy(out+n,s:sub(pos,pos+size-1),size)
      n,pos=n+size,pos+size
    else
      assert(kind<=2)
      local lit,dist=fixedLit,fixedDist
      if kind==2 then lit,dist=dynamic() end
      while n<LIMIT do
        local c=symbol(lit)
        if c==256 then break
        elseif c<256 then out[n]=c; n=n+1
        else
          local length=assert(bases[c-256])
          if c>=265 and c<285 then length=length+bits(math.floor((c-261)/4)) end
          local d=symbol(dist)
          assert(d<30)
          local distance=d+1
          if d>3 then
            local extra=math.floor(d/2)-1
            distance=(2+d%2)*2^extra+1+bits(extra)
          end
          assert(distance<=n)
          for i=n,math.min(n+length,LIMIT)-1 do out[i]=out[i-distance] end
          n=math.min(LIMIT,n+length)
        end
      end
    end
    if last==1 or n>=LIMIT then return ffi.string(out,n) end
  end
end

return function(s)
  local ok,value=pcall(inflate,s)
  if ok then return value end
end
