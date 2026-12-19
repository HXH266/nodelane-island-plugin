"""Single-message actions with disposable databases, a stub credential store and a simulated IMAP result."""
import os
import sqlite3
import time
from contextlib import closing
from unittest.mock import patch
from qa.examples.run_lua import runtime


def test_seen(root,dll,sdk,plugin,here,fixture,deliver):
    app=root/"Netease"/"MailMaster"/"data"
    app.mkdir(parents=True)
    first,second=root/"账户 1",root/"账户 2"
    with closing(sqlite3.connect(app/"app.db")) as index, closing(fixture(first/"mail.db")) as a, \
         closing(fixture(second/"mail.db")) as b, patch.dict(os.environ,{"LOCALAPPDATA":str(root)}), runtime(dll) as run:
        index.execute("CREATE TABLE Account(DataPath TEXT,Email TEXT)")
        index.executemany("INSERT INTO Account VALUES(?,?)",[(str(first),"user1@qq.com"),(str(second),"user2@qq.com")])
        index.commit()
        for db in [a,b]:
            db.executescript("""
            ALTER TABLE Mailbox ADD COLUMN UidValid INTEGER DEFAULT 9;
            ALTER TABLE MailMeta ADD COLUMN RemoteId TEXT DEFAULT '42';
            """)
        run(f"package.path = [=[{plugin.as_posix()}/?.lua;{sdk.as_posix()}/?.lua;]=] .. package.path")
        run((here/"harness.lua").read_text(encoding="utf-8"))
        run("""
          check(0,0)
          local v=preview{channel="arrival"}.view
          v.expanded.bottom[1][2][1][2][2]()
          assert(not submitted and not setup_count and opened==0)
          assert(preview{channel="seen"}.view.expanded)
          config=mount_settings{secrets=island.secrets}
          session={set=function(self,patch) self.patch=patch end}
          function field(i) return config.view({}).tabs[1].children[1].children[i] end
          function authorize(i)
            assert(field(i).kind=="secret")
            config.actions[field(i).on_change]("test-only",session)
            assert(field(i).has_value and not session.patch.problem)
          end
          assert(not field(1).has_value and not field(2).has_value)
        """)
        for db in [a,b]:
            deliver(db)
        run("""
          periodic.fire(); check(2,1)
          local list=inbox.latest.expanded.bottom[1]
          assert(list[1][1][2][1][1]=="标为已读" and list[2][1][3][1][1]=="回复")
          local mark=list[1][1][2][2]
          mark()
          assert(setup_count==1 and not submitted and opened==0)
          authorize(1)
          assert(not field(2).has_value)
          check(2,1)
          list[2][1][2][2]()
          assert(setup_count==2 and not submitted)
          list[1][1][1][2]()
          assert(inbox.state.selected=="1:1" and not submitted)
          local detail=inbox.latest.expanded.bottom[1][2][1]
          assert(detail[3][1][1]=="标为已读")
          detail[3][2]()
          assert(submitted.account=="user1@qq.com" and submitted.uid==42 and submitted.validity==9)
          assert(inbox.state.marking=="1:1" and inbox.latest.expanded.bottom[1][2][1][3][3].disabled)
          mark()
          check(2,1)
          finish_mark(false,"登录被拒",true)
          check(2,2)
          assert(inbox.state.marking=="" and alerts[2].channel=="error")
          alerts[2].on_click()
          assert(setup_count==3 and opened==0)
          mark()
          finish_mark(true)
          check(1,3)
          assert(inbox.state.rows[1].key=="2:1" and inbox.state.selected=="")
          assert(alerts[1].dismissed and alerts[3].channel=="seen")
          periodic.fire();check(1,3)
          assert(not requested and opened==0)
        """)
        assert a.execute("SELECT Unread FROM MailMeta WHERE LocalId=1").fetchone()==(1,)
        assert b.execute("SELECT Unread FROM MailMeta WHERE LocalId=1").fetchone()==(1,)
        a.execute("UPDATE MailMeta SET Unread=0")
        a.commit()
        run("periodic.fire();check(1,3)")
        a.execute("UPDATE MailMeta SET Unread=1")
        a.commit()
        run("""
          periodic.fire();check(2,3)
          old=inbox.latest.expanded.bottom[1][1][1][2][2]
        """)
        a.execute("UPDATE MailMeta SET MessageId='replacement@example.invalid'")
        a.commit()
        run("""
          old();check(2,4)
          assert(not submitted and alerts[4].channel=="error")
          authorize(2)
          inbox.latest.expanded.bottom[1][2][1][2][2]()
          assert(submitted.account=="user2@qq.com")
          finish_mark(true);check(1,5)
          assert(inbox.state.rows[1].key=="1:1")
        """)
        print("PASS  settings, per-account authorization, duplicate local IDs, stable count, failure, stale click and re-flag")
        deliver(a)
        a.execute("UPDATE MailMeta SET RemoteId='77' WHERE LocalId=2")
        a.commit()
        run("""
          periodic.fire();check(2,6)
          local mark=alerts[6].view.expanded.bottom[1][2][1][2]
          assert(mark[1][1]=="标为已读")
          mark[2]()
          assert(submitted.uid==77 and submitted.account=="user1@qq.com")
          assert(alerts[6].view.expanded.bottom[1][2][1][2][1][1]=="处理中")
        """)
        deliver(a)
        run("""
          periodic.fire();check(3,6)
          assert(alerts[6].view.expanded.bottom[1][2][1][2][3].key=="seen:1:3")
          finish_mark(true);check(2,7)
          assert(not alerts[6].dismissed and inbox.state.rows[1].id==3)
          alerts[6].view.expanded.bottom[1][2][1][2][2]()
          finish_mark(true);check(1,8)
          assert(alerts[6].dismissed)
          inbox.latest.expanded.bottom[1][2][1][3][2]()
          finish_mark(true);check(0,9)
          assert(not inbox.latest.active and not requested and opened==0)
        """)
        deliver(a,13)
        a.execute("UPDATE MailMeta SET RemoteId=LocalId+80 WHERE LocalId>3")
        a.commit()
        run("""
          periodic.fire();check(13,10)
          for i=2,5 do inbox.latest.expanded.trailing[1][1][1][2][2]() end
          assert(inbox.state.page==5)
          inbox.latest.expanded.bottom[1][1][1][2][2]()
          assert(submitted.uid==84 and submitted.id==4)
          finish_mark(true);check(12,11)
          assert(inbox.state.page==4)
          config.actions[field(1).on_clear](nil,session)
          assert(not field(1).has_value and field(2).has_value)
          inbox.latest.expanded.bottom[1][1][1][2][2]()
          assert(setup_count==4 and not submitted)
          authorize(1)
          inbox.latest.expanded.bottom[1][1][1][2][2]()
          assert(submitted)
          events.unload()
          assert(not submitted and not next(waits))
        """)
        print("PASS  alert retarget, last unread, page 5, per-account removal, no auto-mark and cleanup")

    # Exercise the real child process and restricted stdin pipe. The unsupported address forces an
    # exit during packet validation, before any connection or authentication can be attempted.
    with runtime(dll) as run:
        run(f"package.path = [=[{plugin.as_posix()}/?.lua;{sdk.as_posix()}/?.lua;]=] .. package.path")
        run("""
          island={after=function(ms,cb) fire=cb;return {cancel=function() end} end}
          local sync=require"mm_sync"
          sync.start("test@example.invalid",{uid=42,validity=9},
            {address="sender@example.invalid",message_id="abc@example.invalid"},"test-only",
            function(ok,why) assert(not ok); invalid=why end)
        """)
        for _ in range(75):
            time.sleep(0.04)
            run("if not invalid then fire() end")
        run("""assert(invalid and invalid:find("邮件信息不完整"),tostring(invalid))""")
        print("PASS  real helper launch with invalid offline packet, error and handle cleanup")
