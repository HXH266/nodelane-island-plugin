"""Windows offline integration checks. Never read a production task database or use a network."""
import os
import sqlite3
import sys
import time
import tempfile
import tomllib
from contextlib import closing
from pathlib import Path
from unittest.mock import patch
from qa.examples.run_lua import runtime

HERE=Path(__file__).resolve().parent
PLUGIN=HERE.parents[2]/'sdk'/'examples'/'fluxdown'
NOW=int(time.time())
def uid(n):return f'00000000-0000-4000-8000-{n:012x}'

def begin(run,sdk):
    run(f'package.path=[=[{PLUGIN.as_posix()}/?.lua;{sdk.as_posix()}/?.lua;]=]..package.path')
    run(f'now={NOW};os.time=function()return now end; a="{uid(1)}"; b="{uid(2)}"; c="{uid(3)}"')
    run((HERE/'host.lua').read_text(encoding='utf-8'))

def test(dll,sdk):
    init=(PLUGIN/'init.lua').read_text(encoding='utf-8')
    for key in ('Channels','Settings'):
        spec=tomllib.loads(init.split('=='+key+'==')[1].split('==/'+key+'==')[0])
        if key=='Channels':assert spec['transfers']['resident']=='on_demand'
    with tempfile.TemporaryDirectory(dir=HERE) as tmp,patch.dict(os.environ,{'LOCALAPPDATA':tmp}):
        folder=Path(tmp)/'FluxDown'
        folder.mkdir()
        dbpath=folder/'flux_down.db'
        with runtime(dll) as run:
            begin(run,sdk)
            run('update();update();assert(activity.state.unavailable);events.unload()')
        assert not dbpath.exists()
        with closing(sqlite3.connect(dbpath)) as db,runtime(dll) as run:
            db.executescript("""
              PRAGMA journal_mode=WAL;
              CREATE TABLE tasks(id TEXT PRIMARY KEY,status INTEGER,file_name TEXT,created_at TEXT,
                total_bytes INTEGER,downloaded_bytes INTEGER,segments_epoch INTEGER DEFAULT 1);
              CREATE TABLE task_segments(task_id TEXT,downloaded_bytes INTEGER,start_byte INTEGER,end_byte INTEGER,segment_index INTEGER);
            """)
            def add(n,status,age=0,size=10485760,done=0,name='相同名字.zip'):
                db.execute("INSERT INTO tasks VALUES(?,?,?,?,?,?,1)", (uid(n),status,name,str(NOW-age),size,done))
                db.commit()
            def setrow(n,status,count):
                db.execute("UPDATE tasks SET status=?,downloaded_bytes=? WHERE id=?",(status,count,uid(n)))
                db.commit()
            add(90,3,3600)
            add(91,4,1)
            add(1,2,done=1024)
            begin(run,sdk)
            run("""
              validate(1,true,0)
              assert(watching and contains(activity.current.expanded,"已暂停"))
              assert(contains(activity.current.expanded,"相同名字.zip"))
              local cfg=settingsPage.view({})
              assert(cfg.tabs[1].children[1].children[1].kind=="secret")
              for _,id in ipairs{"transfers","done","failed","control"} do
                local view=preview{channel=id}.view
                assert(view.compact and view.expanded)
                assert(walk(view.compact,function(v)return v.kind=="image" and v[1]=="icon.png" end))
                assert(walk(view.expanded,function(v)return v.kind=="image" and v[1]=="icon.png" end))
                if id=="transfers" then click("open",view.expanded);click("hold:",view.expanded) end
              end
              assert(opened==0 and configOpen==0 and #requests==0)
              click("open");assert(opened==1)
              events.settings{port=17800,duration=5,paused=false,names=true,speed=true}
              validate(1,false,0)
              events.settings(island.settings)
              validate(1,true,0)
              click("go:"..a)
              assert(configOpen==1 and #requests==0)
              save();info()
              ack("GET","info",200,'{"name":"FluxDown","version":"0.6.14"}')
              assert(session.last.ok)
              wrongService=true;info();assert(not session.last.ok and #requests==0);wrongService=false
            """)
            print("PASS  missing file, startup baseline, on demand, privacy, preview isolation, authorization and service guard")
            run((HERE/'segments.lua').read_text(encoding='utf-8'))
            mb=1048576
            db.executemany("INSERT INTO task_segments VALUES(?,?,?,?,?)",[
                (uid(1),3*mb,4*mb,10*mb-1,0),(uid(1),mb,0,4*mb-1,1)])
            db.commit()
            run("""
              update();validate(1,true,0)
              local canvas=bar(a)
              assert(canvas.w==432 and canvas.opts.transition=="none" and contains(activity.current.expanded,"2 段"))
              assert(activity.state.rows[1].done==4194304 and contains(activity.current.expanded,"40%"))
              assert(color_at(canvas,.06)=="#FFD082" and color_at(canvas,.22)=="#343B45")
              assert(color_at(canvas,.61)=="#FFD082" and color_at(canvas,.8)=="#343B45")
            """)
            db.execute("UPDATE task_segments SET downloaded_bytes=?-downloaded_bytes",(4*mb,))
            db.commit()
            run("""
              update();validate(1,true,0)
              local canvas=bar(a)
              assert(activity.state.rows[1].done==4194304)
              assert(color_at(canvas,.22)=="#FFD082" and color_at(canvas,.61)=="#343B45")
            """)
            db.execute("DELETE FROM task_segments")
            db.commit()
            run("update();validate(1,true,0)")
            print("PASS  paused file, out-of-order segment indices, exact locations, equal-byte redistribution and fallback")
            run("""
              click("go:"..a)
              assert(button("go:")[3].disabled and #requests==1)
              button("go:")[2]();assert(#requests==1)
              ack("GET","tasks/"..a,200,dto(a,2))
              ack("PUT","tasks/"..a.."/continue",200,'{"success":true}')
              assert(activity.state.rows[1].status==2 and activity.state.busy[a])
            """)
            setrow(1,1,0)
            run("update(); assert(not activity.state.busy[a]);validate(1,true,0)")
            db.execute('INSERT INTO task_segments VALUES(?,1048576,0,10485759,0)',(uid(1),))
            db.commit()
            run("""
              update()
              assert(activity.state.rows[1].speed==1048576 and activity.state.rows[1].eta==9)
              assert(contains(activity.current.expanded,"1 MB/s") and contains(activity.current.expanded,"9 秒"))
              assert(contains(activity.current.compact,"10%"))
              assert(not contains(activity.current.minimal,"zip"))
            """)
            add(2,1,size=0,done=500)
            add(3,5)
            add(4,0)
            db.execute("UPDATE task_segments SET end_byte=5242879 WHERE task_id=?",(uid(1),))
            db.execute("INSERT INTO task_segments VALUES(?,1048576,5242880,10485759,1)",(uid(1),))
            db.commit()
            run("""
              update();validate(4,true,0)
              local canvas=bar(a)
              assert(canvas.w==352 and color_at(canvas,0.55)=="#62D9FF")
              assert(color_at(canvas,0.37)=="#343B45" and color_at(canvas,0.75)=="#343B45")
              assert(contains(activity.current.expanded,"大小未知"))
              click("next:")
              assert(activity.state.page==2 and contains(activity.current.expanded,"准备中"))
              click("prev:");assert(activity.state.page==1)
              stale=button("hold:"..b)[2]
              click("hold:"..a)
              assert(not button("hold:"..b)[3].disabled)
              ack("GET","tasks/"..a,200,dto(a,1))
              ack("PUT","tasks/"..a.."/pause",200,'{"success":true}')
            """)
            setrow(1,2,1048576)
            run("update();assert(not activity.state.busy[a]);validate(4,true,0)")
            setrow(2,2,500)
            run("""
              stale();assert(#requests==0 and alerts[1].channel=="control")
              click("next:");click("go:"..b)
              ack("GET","tasks/"..b,200,dto(a,2))
              assert(#requests==0 and alerts[2].channel=="control")
              click("go:"..b);ack("GET","tasks/"..b,200,dto(b,2,now-1))
              assert(#requests==0 and alerts[3].channel=="control")
              click("go:"..b);ack("GET","tasks/"..b,401,'{}')
              assert(#requests==0 and alerts[4].channel=="control")
              click("go:"..b);ack("GET","tasks/"..b,200,dto(b,2))
              ack("PUT","tasks/"..b.."/continue",200,'{"success":false}')
              assert(alerts[5].channel=="control")
              click("go:"..b);update(12000)
              assert(requests[1].cancelled and alerts[6].channel=="control")
              table.remove(requests,1)
            """)
            print("PASS  exact PUT routes, stable IDs, single-task operations, same name, progress, speed, ETA, stale requests, timeouts")
            setrow(1,3,10485760)
            setrow(2,4,500)
            run("""
              update();validate(2,true,8)
              assert(activity.state.page==1 and alerts[7].channel=="done" and alerts[8].channel=="failed")
              assert(contains(alerts[7].view,"相同名字.zip"))
              alerts[8].on_click();assert(opened==2)
              update();validate(2,true,8)
              events.settings{paused=true,speed=true,names=false,duration=8,port=17800}
            """)
            add(8,3,name="private.txt")
            run("""
              update();validate(2,true,9)
              assert(alerts[9].duration==8 and not contains(alerts[9].view,"private.txt"))
              assert(alerts[9].channel=="done")
              update();validate(2,true,9)
            """)
            db.execute("DELETE FROM tasks WHERE status in (0,5)")
            db.commit()
            run("update();validate(0,false,9)")
            add(10,1,age=300,size=0,name="https://example.invalid/?private")
            run("""
              update(); validate(1,true,9)
              assert(not contains(activity.current,"example.invalid"))
              assert(walk(activity.current.expanded,function(v)return v.kind=="progress" and v[2].indeterminate end))
            """)
            setrow(10,3,1000)
            run("""
              update();validate(0,false,10)
              assert(alerts[10].channel=="done")
              update();validate(0,false,10)
            """)
            print("PASS  completion and error once, short tasks, old tasks, unknown total, removed tasks, page correction and privacy")
            add(11,1)
            run("""
              update()
              click("hold:")
              events.unload()
              assert(requests[1].cancelled and activity.closed and periodic.off and not watching)
            """)
            assert db.execute('select count(*) from tasks where status=1').fetchone()==(1,)
            print("PASS  no mutation, in-flight cancellation, unload")
if __name__=='__main__':
    test(Path(sys.argv[1]).resolve(),Path(sys.argv[2]).resolve())
