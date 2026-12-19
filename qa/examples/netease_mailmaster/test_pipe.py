"""Pass synthetic fields over the production anonymous stdin pipe to the offline test executable."""
from pathlib import Path
import sys,time
from qa.examples.run_lua import runtime
plugin=Path(__file__).resolve().parents[3]/"sdk"/"examples"/"netease-mailmaster"
tmp=Path(sys.argv[2]).resolve()
assert tmp.parent==Path(__file__).resolve().parent and (tmp/"MailSeen"/"MailSeen.exe").is_file()
assert (tmp/"MailSeen"/"MailSeen.exe").read_bytes()==(tmp/"SeenTests.exe").read_bytes()
with runtime(sys.argv[1]) as run:
    run(f"package.path=[=[{tmp.as_posix()}/?.lua;{plugin.as_posix()}/?.lua;]=]..package.path")
    run("""
      island={after=function(ms,callback) fire=callback;return {cancel=function()end} end}
      local sync=require "mm_sync"
      sync.start("user1@qq.com",{uid=42,validity=9},{address="from@example.invalid",message_id="abc@example.invalid"},
        "test-only",function(ok,error) assert(ok,error);passed=true end)
    """)
    for _ in range(30):
        time.sleep(0.05)
        run('if not passed then fire() end')
    run("assert(passed)")
print("PASS  sealed stdin pipe, binary fields, provider route and child confirmation")
