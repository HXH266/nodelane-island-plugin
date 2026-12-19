using System;
using System.IO;
using System.Text;
using System.Threading;
using System.Collections.Generic;
using MailKit.Net.Imap;
using MailKit.Security;

// A strictly in-memory IMAP peer. No socket, login or account data.
internal sealed class SeenTests : Stream {
    readonly Queue<byte> replies=new Queue<byte>();
    readonly StringBuilder pending=new StringBuilder();
    readonly string mode;
    int writes,reads;
    public SeenTests(string test) {
        mode=test;
        Line("* PREAUTH [CAPABILITY IMAP4rev1] ready");
    }
    void Line(string line) { foreach(byte b in Encoding.ASCII.GetBytes(line+"\r\n")) replies.Enqueue(b); }
    void Command(string line) {
        int space=line.IndexOf(' ');
        string tag=line.Substring(0,space);
        string cmd=line.Substring(space+1);
        if (cmd.StartsWith("LIST ")) Line("* LIST (\\HasNoChildren) \"/\" \"INBOX\"");
        else if (cmd=="SELECT INBOX" || cmd=="SELECT \"INBOX\"") {
            Line("* 512 EXISTS");
            Line("* 0 RECENT");
            Line("* FLAGS (\\Seen \\Flagged \\Deleted)");
            Line("* OK [UIDVALIDITY 9] epoch");
            Line("* OK [UIDNEXT 700] next");
            Line("* OK [PERMANENTFLAGS (\\Seen \\Flagged \\Deleted)] flags");
            Line(tag+(mode=="readonly"?" OK [READ-ONLY]":" OK [READ-WRITE]")+" selected");
            return;
        } else if (cmd.StartsWith("UID FETCH 42 ") && cmd.Contains("ENVELOPE") && cmd.Contains("FLAGS") && !cmd.Contains("BODY")) {
            reads++;
            var id=mode=="other"?"other":"abc";
            string flags="\\Flagged";
            if (mode=="deleted") flags+=" \\Deleted";
            if (mode=="already" || (writes>0 && mode!="ignored")) flags+=" \\Seen";
            var sender=mode=="sender"?"wrong":"from";
            var env="(NIL \"topic\" ((NIL NIL \""+sender+"\" \"example.invalid\")) NIL NIL NIL NIL NIL NIL \"<"+id+"@example.invalid>\")";
            if (mode!="gone") Line("* 3 FETCH (UID 42 FLAGS ("+flags+") ENVELOPE "+env+")");
        } else if (cmd=="UID STORE 42 +FLAGS.SILENT (\\Seen)") {
            writes++;
            if (mode=="refused") { Line(tag+" NO denied"); return; }
        } else if (cmd=="LOGOUT") Line("* BYE done");
        else if (cmd=="CAPABILITY") Line("* CAPABILITY IMAP4rev1");
        else throw new Exception("Unexpected IMAP command "+cmd);
        Line(tag+" OK completed");
    }
    public override int Read(byte[] b,int offset,int count) {
        int n=Math.Min(count,replies.Count);
        for (int i=0;i<n;i++) b[offset+i]=replies.Dequeue();
        return n;
    }
    public override void Write(byte[] b,int offset,int count) {
        pending.Append(Encoding.ASCII.GetString(b,offset,count));
        int end;
        while ((end=pending.ToString().IndexOf("\r\n",StringComparison.Ordinal))>=0) {
            var line=pending.ToString(0,end);
            pending.Remove(0,end+2);
            Command(line);
        }
    }
    public override bool CanRead {get{return true;}}
    public override bool CanWrite {get{return true;}}
    public override bool CanSeek {get{return false;}}
    public override void Flush(){}
    public override long Length {get{throw new NotSupportedException();}}
    public override long Position {get{throw new NotSupportedException();}set{throw new NotSupportedException();}}
    public override long Seek(long p,SeekOrigin s){throw new NotSupportedException();}
    public override void SetLength(long len){throw new NotSupportedException();}
    static void Run(string mode,int expected,int stores,int fetches) {
        using (var client=new ImapClient()) {
            var peer=new SeenTests(mode);
            client.Connect(peer,"localhost",143,SecureSocketOptions.None);
            var q=new MailSeen { Uid=42,Validity=mode=="changed"?8u:(mode=="unknown"?0u:9u),
                  Id="abc@example.invalid",Sender="from@example.invalid" };
            int result;
            try { result=q.Apply(client.Inbox,CancellationToken.None); }
            catch(ImapCommandException) { if(mode!="refused")throw; result=MailSeen.Failed; }
            if(result!=expected || peer.writes!=stores || peer.reads!=fetches)
                throw new Exception(mode+" got "+result+" / writes "+peer.writes+" / reads "+peer.reads);
        }
    }
    public static int Main() {
        try {
            if (Path.GetFileNameWithoutExtension(typeof(SeenTests).Assembly.Location)=="MailSeen") {
                var data=MailSeen.Read(Console.OpenStandardInput());
                return data.Host()=="imap.qq.com" && data.Uid==42 && data.Validity==9 &&
                    data.Sender=="from@example.invalid" && data.Id=="abc@example.invalid" &&
                    data.Password=="test-only" ? 0 : 2;
            }
            Run("normal",0,1,2);
            Run("unknown",0,1,2);
            Run("already",0,0,1);
            foreach(string mode in new[]{"other","sender","deleted","gone"}) Run(mode,MailSeen.Missing,0,1);
            Run("changed",MailSeen.Changed,0,0);
            Run("readonly",MailSeen.ReadOnly,0,1);
            Run("refused",MailSeen.Failed,1,1);
            Run("ignored",MailSeen.Failed,1,2);
            Console.WriteLine("PASS  11 offline IMAP transcripts, UID safeguards, single additive Seen flag, server verification");
            return 0;
        } catch(Exception e) { Console.WriteLine(e);return 1; }
    }
}
