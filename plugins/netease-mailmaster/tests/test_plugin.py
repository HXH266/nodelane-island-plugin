"""Windows integration tests. Both databases and every mutation live inside a fixture folder."""
from pathlib import Path
import os
import sqlite3
import sys
import tempfile
import time
import tomllib
import json
import zlib
import gzip
from contextlib import closing
from unittest.mock import patch
from qa.run_lua import runtime

HERE = Path(__file__).resolve().parent
PLUGIN = HERE.parent / "target" / "dev" / HERE.parent.name
NOW = int(time.time()) * 1000


def fixture(path):
    path.parent.mkdir(parents=True, exist_ok=True)
    con = sqlite3.connect(path)
    con.executescript("""
      CREATE TABLE Mailbox(Id TEXT PRIMARY KEY, Type INTEGER);
      INSERT INTO Mailbox VALUES('inbox',1),('sent',3),('spam',5);
      CREATE TABLE MailMeta(LocalId INTEGER PRIMARY KEY AUTOINCREMENT, ReceivedDate INTEGER,
                            Unread INTEGER, Deleted INTEGER, Mailbox TEXT, Imported INTEGER,
                            Subject TEXT DEFAULT '设计评审', Summary TEXT DEFAULT '下午三点开会',
                            Froms TEXT DEFAULT '{"mail":"from@example.invalid","name":"小林"}',
                            Tos TEXT DEFAULT '[{"mail":"recipient@example.invalid"}]', OrigDate INTEGER,
                            InReplyTos TEXT DEFAULT '', ReferenceIds TEXT DEFAULT '',
                            ReplyTos TEXT DEFAULT '', MessageId TEXT DEFAULT 'abc@sample.invalid');
      CREATE INDEX mailbox_unread ON MailMeta(Mailbox, Unread) WHERE Unread=1;
    """)
    return con


def deliver(con, count=1, box="inbox", unread=1, deleted=0, imported=0, age=0):
    con.executemany("INSERT INTO MailMeta(ReceivedDate,Unread,Deleted,Mailbox,Imported) VALUES(?,?,?,?,?)",
                    [(NOW - age, unread, deleted, box, imported)] * count)
    con.commit()


def preview_regression(root, dll, sdk):
    """Synthetic threads. The client and its launcher are both replaced by the harness."""
    app = root / "Netease" / "MailMaster" / "data"
    app.mkdir(parents=True)
    account = root / "thread"
    with closing(sqlite3.connect(app / "app.db")) as index, \
            closing(fixture(account / "mail.db")) as db, \
            closing(sqlite3.connect(account / "content.db")) as parts, \
            patch.dict(os.environ, {"LOCALAPPDATA": str(root)}), runtime(dll) as lua:
        index.execute("CREATE TABLE Account(DataPath TEXT)")
        index.execute("INSERT INTO Account VALUES (?)", (str(account),))
        index.commit()
        parts.execute("CREATE TABLE MailContent(MailId INTEGER, ContentType INTEGER, OrigBody BLOB, CompressType INTEGER)")
        lua(f"package.path = [=[{PLUGIN.as_posix()}/?.lua;{sdk.as_posix()}/?.lua;]=] .. package.path")
        lua((HERE / "harness.lua").read_text(encoding="utf-8"))
        lua(r"""
          local p=require "mm_preview"
          assert(p.summary("新消息 小林 <from@example.invalid> 于2026年5月6日周三 22:20写道： 旧信","小林")=="新消息")
          assert(p.summary("Confirmed On Tue, May 5, 2026 Alex <alex@example.invalid> wrote: old","Alex")=="Confirmed")
          assert(p.summary("我写道：今天 3 > 2，请发给 <test@example.invalid>","小林")=="我写道：今天 3 > 2，请发给 <test@example.invalid>")
          assert(p.summary("请小林 <from@example.invalid> 于2026年5月8日之前提交","小林")=="请小林 <from@example.invalid> 于2026年5月8日之前提交")
          assert(p.body("收到\r\n明天见\r\n\r\n> 上一封\r\n>> 更早",0,false,"A")=="收到 明天见")
          assert(p.body("好\n-----Original Message-----\nFrom: Person\nold",0,false,"A")=="好")
          assert(p.body("上周已发\n发件人：小明\n发送时间：昨天\n收件人：王某\n正文",0,false,"A")=="上周已发")
          assert(p.body("Ok\nOn Thu, Dec 1, 2022\nX <x@example.invalid> wrote:\n> earlier",0,false,"A")=="Ok")
          assert(p.body("<p>Hello &amp; &#x4f60;&#22909;</p><div id='divRplyFwdMsg'>Old</div>More old",1,false,"A")=="Hello & 你好")
          assert(p.body("<blockquote>Old<blockquote>Older</blockquote></blockquote><p>Bottom reply</p>",1,false,"A")=="Bottom reply")
          assert(p.body("<div>这里有 <a href='mailto:a@example.invalid'>正常联系地址</a></div>",1,false,"A")=="这里有 正常联系地址")
          local empty,quoted=p.body("> Old\n>> Older",0,false,"A")
          assert(empty=="" and quoted)
          assert(not p.body("bad compression",0,true,"A"))
        """)
        header="小林 <from@example.invalid> 于2026年5月6日周三 22:20写道："
        plain="按时到。\r\n\r\n"+header+"\r\n> 旧回复\r\n>> 更早的回复"
        body=zlib.compress(plain.encode())
        deliver(db)
        db.execute("UPDATE MailMeta SET Summary=?,InReplyTos='[1]' WHERE LocalId=1",
                   ("按时到。 "+header+" 旧回复",))
        db.commit()
        lua("""
          periodic.fire(); check(1,1)
          assert(read_preview(alerts[1].view)=="按时到。")
          assert(read_preview(inbox.latest)=="按时到。")
        """)
        parts.execute("INSERT INTO MailContent VALUES(1,0,?,1)",(body,))
        parts.commit()
        db.execute("UPDATE MailMeta SET Summary='旧回复' WHERE LocalId=1")
        db.commit()
        lua("""
          periodic.fire(); check(1,1)
          assert(read_preview(alerts[1].view)=="按时到。")
          alerts[1].view.expanded.bottom[1][2][1][3][2]()
          assert(requested.summary=="按时到。" and requested.content.compressed==1)
          assert((require "mm_inflate")(requested.content.raw):find("更早的回复",1,true))
          alerts[1].on_end("user")
        """)
        deliver(db)
        db.execute("UPDATE MailMeta SET Summary='历史引用',ReferenceIds='[1]' WHERE LocalId=2")
        db.commit()
        html='<div dir="ltr">第二封新正文</div><div class="gmail_quote gmail_quote_container"><div class="gmail_attr">'+header+'</div><blockquote>多层引用</blockquote></div>'
        parts.execute("INSERT INTO MailContent VALUES(2,1,?,1)",(gzip.compress(html.encode()),))
        parts.commit()
        lua("""
          periodic.fire(); check(2,2)
          assert(read_preview(alerts[2].view)=="第二封新正文")
          local list=inbox.latest.expanded.bottom[1]
          assert(list[1][1][1][1][1][2][1][2]=="第二封新正文")
          assert(list[2][1][1][1][1][2][1][2]=="按时到。")
          list[1][1][1][2]()
          assert(read_preview(inbox.latest)=="第二封新正文")
          assert(opened==0)
          events.unload()
        """)
    print("PASS  folded, plain, nested HTML and compressed quotes in banner, list and detail, original reply intact")


def test(root, dll, sdk):
    app = root / "Netease" / "MailMaster" / "data"
    app.mkdir(parents=True)
    one, two = root / "测试 1", root / "测试 2"
    header = (PLUGIN / "init.lua").read_text(encoding="utf-8")
    for name in ("Settings", "Channels"):
        part = header.split(f"=={name}==")[1].split(f"==/{name}==")[0]
        value = tomllib.loads(part)
        assert value
        if name == "Channels":
            assert value["inbox"]["resident"] == "on_demand"
    assert (sdk / "island" / "presentation.lua").is_file()
    with closing(sqlite3.connect(app / "app.db")) as appdb, \
            closing(fixture(one / "mail.db")) as db, closing(fixture(two / "mail.db")) as other, \
            patch.dict(os.environ, {"LOCALAPPDATA": str(root)}), runtime(dll) as lua:
        appdb.executescript("PRAGMA journal_mode=WAL; CREATE TABLE Account(DataPath TEXT);")
        appdb.executemany("INSERT INTO Account VALUES (?)", [(str(one),), (str(one) + "\\",)])
        appdb.commit()
        deliver(db, 2)
        deliver(db, 1, unread=0)
        deliver(db, 1, deleted=1)
        deliver(db, 1, box="spam")
        deliver(db, 1, box="sent")
        lua(f"package.path = [=[{PLUGIN.as_posix()}/?.lua;{sdk.as_posix()}/?.lua;]=] .. package.path")
        lua((HERE / "harness.lua").read_text(encoding="utf-8"))
        lua("""
          check(2,0)
          assert(inbox.latest.active and inbox.state.accounts == 1)
          assert(inbox.latest.compact.leading[1][2][1] == "2")
          assert(inbox.latest.compact.vertical[1][2][1] == "2")
          for _, id in ipairs { "inbox","arrival","error","seen" } do
            local view = preview { channel = id }.view
            assert(view.compact and view.expanded)
          end
          assert(preview { channel = "unknown" } == nil and opened == 0)
        """)
        print("PASS  startup, Unicode paths, WAL, folder filtering, deduplication, previews")
        deliver(db, 2)
        lua("""
          signal(); check(4,1)
          local text,title,sender = read_preview(alerts[1].view)
          assert(text=="下午三点开会" and title=="设计评审" and sender=="小林")
          assert(alerts[1].view.expanded.bottom[1][2][1][1][1]=="2 封新邮件")
          periodic.fire(); check(4,1)
        """)
        deliver(db)
        lua("""
          signal(); check(5,1)
          assert(alerts[1].view.expanded.bottom[1][2][1][1][1]=="3 封新邮件")
          alerts[1].on_click()
          alerts[1].on_end("user")
          assert(inbox.latest.compact.leading[1][1].kind == "image")
          assert(inbox.latest.compact.vertical[1][1].kind == "image")
          assert(inbox.latest.minimal.kind == "image")
          local row = inbox.latest.expanded.bottom[1][2][1]
          row[1][2]()
          assert(inbox.state.selected == inbox.state.rows[2].key)
          inbox.latest.expanded.trailing[2]()
          inbox.latest.expanded.bottom[1][2][1][1][2]()
          assert(inbox.state.selected == "" and opened == 2)
        """)
        print("PASS  filesystem signals, burst merging, envelope and count share expansion, detail and back")
        db.execute("UPDATE MailMeta SET Unread=0")
        db.commit()
        lua("""
          signal(); check(0,1)
          assert(not inbox.latest.active and inbox.latest.compact.leading[1][2][1] == "0")
          events.settings { show_zero = false, duration = 9, preview = true }
          assert(inbox.latest.compact.leading[1][2] == nil)
        """)
        db.execute("UPDATE MailMeta SET Unread=1 WHERE LocalId=1")
        db.commit()
        deliver(db, imported=1)
        deliver(db, age=172800000)
        lua("signal(); check(3,1)")
        db.execute("UPDATE MailMeta SET Unread=0 WHERE LocalId=1")
        deliver(db)
        lua("signal(); check(3,2); assert(alerts[2].duration==9)")
        db.execute("UPDATE MailMeta SET Unread=0")
        db.commit()
        lua("signal(); check(0,2); assert(alerts[2].dismissed)")
        print("PASS  read, mark unread, import, history, zero, same-total arrival, settings and dismissal")
        db.execute("BEGIN EXCLUSIVE")
        lua("""
          periodic.fire(); check(0,2)
          table.remove(calls,1).fire()
          table.remove(calls,1).fire()
          check(0,2,"unavailable")
          assert(inbox.latest.compact.leading[1][2][1] == "–")
        """)
        db.rollback()
        deliver(db)
        lua("signal(); check(1,3)")
        deliver(other, 120)
        appdb.execute("INSERT INTO Account VALUES(?)", (str(two),))
        appdb.commit()
        lua("""
          periodic.fire(); check(121,3)
          assert(inbox.latest.compact.vertical[1][2][1] == "99+")
          assert(inbox.latest.compact.leading[1][2][1] == "121")
          for i=2,4 do inbox.latest.expanded.trailing[1][1][1][2][2]() end
          assert(inbox.state.page == 4)
          inbox.latest.expanded.bottom[1][3][1][3][2]()
          assert(requested.id==inbox.state.rows[12].id and requested.recipient=="recipient@example.invalid")
          inbox.latest.expanded.trailing[1][1][1][1][2]()
          assert(inbox.state.page == 3)
          events.presentation("inbox","compact")
          assert(inbox.state.page == 1)
        """)
        other.execute("BEGIN EXCLUSIVE")
        lua("periodic.fire(); table.remove(calls,1).fire(); table.remove(calls,1).fire(); check(1,3,'partial')")
        other.rollback()
        lua("periodic.fire(); check(121,3)")
        print("PASS  exclusive write lock, recovery, new account, 99+, partial failure")
        db.execute("UPDATE MailMeta SET Unread=0")
        other.execute("UPDATE MailMeta SET Unread=0")
        other.commit()
        db.commit()
        lua("periodic.fire(); check(0,3); assert(not inbox.latest.active)")
        dst = json.dumps([json.dumps({"mail": "reply+tag@example.invalid", "name": "答复"})])
        deliver(db)
        db.execute("UPDATE MailMeta SET ReplyTos=? WHERE Unread=1", (dst,))
        db.commit()
        lua(r"""
          periodic.fire(); check(1,4)
          assert(inbox.state.rows[1].to == "reply+tag@example.invalid")
          alerts[4].view.expanded.bottom[1][2][1][3][2]()
          alerts[4].on_end("user")
          assert(requested.to=="reply+tag@example.invalid" and requested.message_id=="abc@sample.invalid")
          assert(requested.address=="from@example.invalid" and opened==2)
          assert(alerts[4].view.expanded.bottom[1][2][1][3][1][1]=="回复")
          assert(inbox.latest.expanded.center[1][3][1][2][1]==requested.address)
        """)
        deliver(other)
        other.execute("UPDATE MailMeta SET MessageId='different@sample.invalid' WHERE Unread=1")
        other.commit()
        lua(r"""
          periodic.fire(); check(2,5)
          local targets={}
          for i=1,2 do
            inbox.latest.expanded.bottom[1][i][1][3][2]()
            assert(requested.message_id==inbox.state.rows[i].message_id)
            targets[requested.to]=requested.message_id
          end
          assert(targets["from@example.invalid"]=="different@sample.invalid")
          assert(targets["reply+tag@example.invalid"]=="abc@sample.invalid" and opened==2)
          events.settings { show_zero = false, preview = false, duration = 9 }
          assert(alerts[5].dismissed)
          local reply = require "mm_reply"
          assert(not reply.address("a@example.invalid?bcc=evil@example.invalid"))
          assert(not reply.address("a@example.invalid,b@example.invalid"))
          assert(not reply.address("a@example.invalid\r\nBcc:x@example.invalid"))
        """)
        print("PASS  correct message identity, Reply-To, address validation and isolated client handoff")
        deliver(other)
        other.execute("UPDATE MailMeta SET ReplyTos=? WHERE Unread=1",
                      (json.dumps([{"mail": "a@example.invalid"}, {"mail": "b@example.invalid"}]),))
        other.commit()
        lua("""
          periodic.fire(); check(3,6)
          assert(alerts[6].view.expanded.center[1][1][1] == "收到 1 封新邮件")
          assert(not alerts[6].view.expanded.bottom)
          local invalid = 0
          for _, row in ipairs(inbox.state.rows) do if not row.to then invalid=invalid+1 end end
          assert(invalid == 2)
        """)
        print("PASS  notification privacy and ambiguous recipients")
        db.execute("UPDATE MailMeta SET Unread=0")
        other.execute("UPDATE MailMeta SET Unread=0")
        other.commit()
        db.commit()
        lua("events.settings {show_zero=true, duration=6, preview=true}; periodic.fire(); check(0,6)")
        deliver(db)
        db.execute("UPDATE MailMeta SET Summary=NULL WHERE Unread=1")
        db.commit()
        lua("""
          periodic.fire(); check(1,6)
          assert(#calls==1)
          table.remove(calls,1).fire(); check(1,6)
        """)
        db.execute("UPDATE MailMeta SET Summary='邮件内容稍后写入' WHERE Unread=1")
        db.commit()
        lua("""
          table.remove(calls,1).fire(); check(1,7)
          assert(read_preview(alerts[7].view)=="邮件内容稍后写入")
          assert(#calls==0)
          alerts[7].on_end("expired")
        """)
        deliver(db)
        last_id = db.execute("SELECT MAX(LocalId) FROM MailMeta").fetchone()[0]
        db.execute("UPDATE MailMeta SET Summary='' WHERE LocalId=?", (last_id,))
        db.commit()
        with closing(sqlite3.connect(one / "content.db")) as bodies:
            bodies.execute("CREATE TABLE MailContent(MailId INTEGER, ContentType INTEGER, OrigBody TEXT, CompressType INTEGER)")
            bodies.execute("INSERT INTO MailContent VALUES(?,1,?,0)",(last_id,"<head><style>x</style></head><p>本地 &amp; 预览</p><script>bad()</script>"))
            bodies.commit()
            lua("""
              periodic.fire(); check(2,8)
              assert(read_preview(alerts[8].view)=="本地 & 预览")
              alerts[8].on_end("expired")
            """)
        deliver(db)
        db.execute("UPDATE MailMeta SET Summary=' ' WHERE LocalId=?", (last_id+1,))
        db.commit()
        lua("""
          periodic.fire(); check(3,8)
          for i=1,6 do table.remove(calls,1).fire() end
          check(3,9)
          assert(read_preview(alerts[9].view):find("同步"))
        """)
        db.execute("UPDATE MailMeta SET Summary='迟到的预览' WHERE LocalId=?", (last_id+1,))
        db.commit()
        lua("""
          table.remove(calls,1).fire(); check(3,9)
          assert(read_preview(alerts[9].view)=="迟到的预览")
        """)
        print("PASS  late Summary, local HTML body, bounded retries and in-place update without duplicate")
        deliver(db,10,imported=1)
        deliver(db,age=60000)
        db.execute("UPDATE MailMeta SET Subject='补同步的新信', Summary='' WHERE LocalId=(SELECT MAX(LocalId) FROM MailMeta)")
        db.commit()
        lua("""
          periodic.fire(); check(14,9)
          assert(alerts[9].dismissed and #calls==1)
          alerts[9].on_end("expired")
          assert(not calls[1].off)
        """)
        db.execute("UPDATE MailMeta SET Summary='新邮件补齐' WHERE LocalId=(SELECT MAX(LocalId) FROM MailMeta)")
        db.commit()
        lua("""
          table.remove(calls,1).fire(); check(14,10)
          assert(alerts[10].view.expanded.center[1][1][1][2][1]=="补同步的新信")
          assert(read_preview(alerts[10].view)=="新邮件补齐")
          assert(#calls==0)
        """)
        print("PASS  delayed mail outside the first page survives previous banner timeout")
        appdb.execute("DELETE FROM Account")
        appdb.commit()
        lua("periodic.fire(); check(0,10,'empty'); assert(not next(waits))")
        missing = root / "missing"
        missing.mkdir()
        appdb.execute("INSERT INTO Account VALUES(?)", (str(missing),))
        appdb.commit()
        lua("periodic.fire(); check(0,10,'unavailable')")
        assert not (missing / "mail.db").exists()
        lua("""
          fail_launch = true
          inbox.latest.expanded.trailing[2]()
          assert(alerts[#alerts].channel=="error")
          events.unload()
          assert(periodic.off and inbox.finished and not next(waits) and not requested)
          assert(calls[1].off)
        """)
        print("PASS  account removal, missing database remains absent, launch error, unload")


if __name__ == "__main__":
    source = HERE.parent
    scripts = lambda folder: {p.name: p.read_bytes() for p in folder.glob("*.lua")}
    if scripts(PLUGIN) != scripts(source):
        sys.exit("Run plugins/netease-mailmaster/stage.ps1 before testing")
    assert (PLUGIN / (PLUGIN.name + ".store") / "icon.png").read_bytes() == (source / "assets/icon.png").read_bytes()
    packages = json.loads((source / "helpers/packages.json").read_text(encoding="utf-8"))
    expected = {"MailReply.exe", "MailSeen.exe", "NOTICE.txt", *(Path(p["assembly"]).name for p in packages)}
    assert {p.name for p in (PLUGIN / "helpers").iterdir()} == expected
    with tempfile.TemporaryDirectory(dir=HERE) as root:
        test(Path(root), Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
    with tempfile.TemporaryDirectory(dir=HERE) as root:
        preview_regression(Path(root), Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
    from .test_seen import test_seen
    with tempfile.TemporaryDirectory(dir=HERE) as root:
        test_seen(Path(root),Path(sys.argv[1]).resolve(),Path(sys.argv[2]).resolve(),PLUGIN,HERE,fixture,deliver)
