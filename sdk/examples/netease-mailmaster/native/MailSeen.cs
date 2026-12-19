using System;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Text.RegularExpressions;
using MailKit;
using MailKit.Net.Imap;
using MailKit.Security;

// Only one inbox UID per invocation. Nothing from the request is written to disk or stdout.
internal sealed class MailSeen {
    internal string Account, Password, Id, Sender;
    internal uint Uid, Validity;
    internal const int Invalid=2, Auth=3, Missing=4, Failed=5, Network=6, Timeout=7, Unavailable=8, ReadOnly=9, Changed=10;

    static string Field(BinaryReader input, int max) {
        int length=input.ReadInt32();
        if (length < 1 || length > max) throw new InvalidDataException();
        byte[] bytes=input.ReadBytes(length);
        if (bytes.Length!=length) throw new EndOfStreamException();
        string text=new UTF8Encoding(false,true).GetString(bytes);
        if (text.Any(Char.IsControl)) throw new InvalidDataException();
        return text;
    }

    internal static MailSeen Read(Stream stream) {
        using (var input=new BinaryReader(stream)) {
            if (input.ReadUInt32()!=0x31534D4D) throw new InvalidDataException(); // MMS1
            var q=new MailSeen {
                Uid=input.ReadUInt32(), Validity=input.ReadUInt32(),
                Account=Field(input,254), Sender=Field(input,254),
                Id=Field(input,520), Password=Field(input,2560)
            };
            if (q.Uid==0 || q.Host()==null || !ValidAddress(q.Sender) || Normalize(q.Id)==null)
                throw new InvalidDataException();
            return q;
        }
    }

    static bool ValidAddress(string s) {
        return Regex.IsMatch(s,@"\A[A-Za-z0-9_.+%-]{1,64}@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\z");
    }
    internal string Host() {
        if (!ValidAddress(Account)) return null;
        switch (Account.Substring(Account.IndexOf('@')+1).ToLowerInvariant()) {
            case "qq.com": case "foxmail.com": case "vip.qq.com": return "imap.qq.com";
            case "163.com": return "imap.163.com";
            case "126.com": return "imap.126.com";
            case "yeah.net": return "imap.yeah.net";
            case "gmail.com": case "googlemail.com": return "imap.gmail.com";
            default: return null;
        }
    }
    static string Normalize(string s) {
        if (String.IsNullOrEmpty(s)) return null;
        s=s.Trim();
        if (s.StartsWith("<",StringComparison.Ordinal) && s.EndsWith(">",StringComparison.Ordinal))
            s=s.Substring(1,s.Length-2);
        return Regex.IsMatch(s,@"\A[^<>\s\p{Cc}]{1,517}\z") ? s : null;
    }

    // Fetch metadata only. Never use a sequence number, subject or the currently open item.
    internal int Apply(IMailFolder folder,CancellationToken ct) {
        folder.Open(FolderAccess.ReadWrite,ct);
        uint epoch=folder.UidValidity;
        if (epoch==0 || (Validity!=0 && Validity!=epoch)) return Changed;
        var uid=new UniqueId(epoch,Uid);
        var wanted=new [] { uid };
        for (int pass=0;pass<2;pass++) {
            var rows=folder.Fetch(wanted,MessageSummaryItems.UniqueId|MessageSummaryItems.Envelope|MessageSummaryItems.Flags,ct);
            if (folder.UidValidity!=epoch) return Changed;
            var hits=rows.Where(m=>m.UniqueId.IsValid && m.UniqueId.Id==Uid).ToArray();
            if (hits.Length!=1) return Missing;
            var row=hits[0];
            var env=row.Envelope;
            if (env==null || Normalize(Id)==null || Normalize(Id)!=Normalize(env.MessageId)
                    || env.From==null || !env.From.Mailboxes.Any(m=>String.Equals(m.Address,Sender,StringComparison.OrdinalIgnoreCase))
                    || !row.Flags.HasValue || (row.Flags.Value & MessageFlags.Deleted)!=0) return Missing;
            if ((row.Flags.Value & MessageFlags.Seen)!=0) return 0;
            if (pass!=0) return Failed;
            if (folder.Access!=FolderAccess.ReadWrite || (folder.PermanentFlags & MessageFlags.Seen)==0) return ReadOnly;
            ct.ThrowIfCancellationRequested();
            folder.AddFlags(uid,MessageFlags.Seen,true,ct);
        }
        return Failed;
    }

    internal int Run() {
        using (var timer=new CancellationTokenSource(20000))
        using (var client=new ImapClient()) {
            var ct=timer.Token;
            string host=Host();
            if (host==null) return Invalid;
            client.Timeout=12000;
            client.Connect(host,993,SecureSocketOptions.SslOnConnect,ct);
            client.AuthenticationMechanisms.Remove("XOAUTH2");
            client.AuthenticationMechanisms.Remove("OAUTHBEARER");
            try { client.Authenticate(Account,Password,ct); }
            catch (AuthenticationException) { return Auth; }
            finally { Password=null; }
            if (host=="imap.163.com" || host=="imap.126.com" || host=="imap.yeah.net")
                client.Identify(new ImapImplementation { Name="Island MailMaster", Version="1.4.1" },ct);
            int result=Apply(client.Inbox,ct);
            // Never issue CLOSE or EXPUNGE, even if other mail has been marked for deletion.
            try { client.Disconnect(true,ct); } catch { }
            return result;
        }
    }

    static int Main() {
        MailSeen request;
        try { request=Read(Console.OpenStandardInput()); } catch { return Invalid; }
        try { return request.Run(); }
        catch (OperationCanceledException) { return Timeout; }
        catch (TimeoutException) { return Timeout; }
        catch (ImapCommandException) { return Failed; }
        catch (IOException) { return Network; }
        catch (System.Net.Sockets.SocketException) { return Network; }
        catch (SslHandshakeException) { return Network; }
        catch { return Unavailable; }
    }
}
