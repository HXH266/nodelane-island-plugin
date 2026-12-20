// 仅在用户点「回复」后启动。只操作匹配原信的回复控件，不模拟键盘输入或发送。
using System;
using System.IO;
using System.IO.Compression;
using System.IO.MemoryMappedFiles;
using System.Text;
using System.Globalization;
using System.Net;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.RegularExpressions;
using System.Threading;
using System.Windows.Automation;
using Microsoft.Win32;

internal sealed class SourceMail {
    public string Client, Id, From, Sender, ReplyTo, To, Subject, Date, Summary;
    public bool Html, Compressed;
    public byte[] Body;
    static readonly Encoding Strict = new UTF8Encoding(false, true);
    static byte[] Bytes(BinaryReader r, int max) {
        int size = r.ReadInt32();
        if (size < 0 || size > max) throw new InvalidDataException();
        byte[] bytes = r.ReadBytes(size);
        if (bytes.Length != size) throw new EndOfStreamException();
        return bytes;
    }
    static string Field(BinaryReader r) {
        string value = Strict.GetString(Bytes(r, 65536));
        if (value.IndexOfAny(new char[]{'\0','\r','\n'}) >= 0) throw new InvalidDataException();
        return value;
    }
    static bool Address(string value) {
        return value.Length <= 254 && Regex.IsMatch(value, @"\A[A-Za-z0-9_+.%\-]+@[A-Za-z0-9.\-]+\.[A-Za-z0-9-]+\z");
    }
    public static SourceMail Read(Stream input) {
        var r = new BinaryReader(input);
        if (r.ReadUInt32()!=0x314d4c4e) throw new InvalidDataException();
        var m = new SourceMail();
        m.Client=Path.GetFullPath(Field(r)); m.Id=Field(r);
        if (m.Id.StartsWith("<") && m.Id.EndsWith(">")) m.Id=m.Id.Substring(1,m.Id.Length-2);
        m.From=Field(r); m.Sender=Field(r); m.ReplyTo=Field(r); m.To=Field(r);
        m.Subject=Field(r);
        long seconds=long.Parse(Field(r),CultureInfo.InvariantCulture);
        m.Date=new DateTime(1970,1,1,0,0,0,DateTimeKind.Utc).AddSeconds(seconds)
            .ToString("ddd, dd MMM yyyy HH:mm:ss +0000",CultureInfo.InvariantCulture);
        m.Summary=Field(r);
        m.Html=Field(r)=="1"; m.Compressed=Field(r)=="1"; m.Body=Bytes(r,2097152);
        if (!Address(m.From) || !Address(m.ReplyTo) || (m.To!="" && !Address(m.To))
            || !Regex.IsMatch(m.Id,@"\A[a-zA-Z0-9.!#$%&'*+/=?^_{}|~\x60-]{1,320}@[a-zA-Z0-9_.-]{1,180}\z")
            || m.Subject.Length==0) throw new InvalidDataException();
        return m;
    }

    // 只启动已安装的邮箱大师，邮件内容不作为命令行参数。
    public bool IsClient() {
        if (!String.Equals(Path.GetFileName(Client),"mailmaster.exe",StringComparison.OrdinalIgnoreCase)
            || !File.Exists(Client)) return false;
        const string key=@"\Software\Microsoft\Windows\CurrentVersion\App Paths\mailmaster.exe";
        foreach (string root in new[]{"HKEY_LOCAL_MACHINE","HKEY_CURRENT_USER"}) {
            string v=Registry.GetValue(root+key,"",null) as string;
            if (v!=null && String.Equals(Client,v.Trim('"'),StringComparison.OrdinalIgnoreCase)) return true;
        }
        foreach (string name in new[]{"ProgramFiles(x86)","ProgramFiles","LOCALAPPDATA"}) {
            string folder=Environment.GetEnvironmentVariable(name);
            if (folder!=null && String.Equals(Client,Path.Combine(folder,@"Netease\MailMaster\Application\mailmaster.exe"),
                    StringComparison.OrdinalIgnoreCase)) return true;
        }
        return false;
    }
    static byte[] Expand(byte[] bytes) {
        if (bytes.Length<8) throw new InvalidDataException();
        bool gzip=bytes[0]==31 && bytes[1]==139;
        if (!gzip && (bytes[0]!=120 || (bytes[0]*256+bytes[1]) % 31 != 0)) throw new InvalidDataException();
        using (var src = new MemoryStream(bytes,gzip?0:2,gzip?bytes.Length:bytes.Length-6))
        using (Stream dec = gzip ? (Stream)new GZipStream(src,CompressionMode.Decompress) :
                new DeflateStream(src,CompressionMode.Decompress))
        using (var dst = new MemoryStream()) {
            byte[] chunk=new byte[8192];
            for (int size;(size=dec.Read(chunk,0,chunk.Length))>0;) {
                if (dst.Length+size>2097152) throw new InvalidDataException();
                dst.Write(chunk,0,size);
            }
            return dst.ToArray();
        }
    }
    static string Strip(string s, string pattern, string replacement) {
        return Regex.Replace(s,pattern,replacement,RegexOptions.IgnoreCase | RegexOptions.Singleline,TimeSpan.FromMilliseconds(150));
    }
    string PlainText() {
        try {
            string text=Strict.GetString(Compressed ? Expand(Body) : Body);
            if (Html) {
                text=Strip(text,@"<!--.*?(?:-->|\z)|<(head|style|script)\b[^>]*>.*?(?:</\1\s*>|\z)","");
                text=Strip(text,@"<br\s*/?>|</(?:p|div|tr|li|h[1-6])\s*>","\n");
                text=WebUtility.HtmlDecode(Strip(text,@"<[^>]*>",""));
                text=Strip(text,@"[ \t]+"," ");
                text=Strip(text,@"(?:\s*\n){3,}","\n\n");
            }
            text=text.Replace("\0","").Trim();
            if (text.Length>0) return text;
        } catch (Exception) { }
        return String.IsNullOrWhiteSpace(Summary) ? "" : "【原邮件摘要】\r\n"+Summary;
    }
    static string Header(string s) {
        var result=new StringBuilder();
        for (int pos=0;pos<s.Length;) {
            int count=Math.Min(15,s.Length-pos);
            if (Char.IsHighSurrogate(s[pos+count-1])) count--;
            if (count<1) throw new InvalidDataException();
            if (pos>0) result.Append("\r\n ");
            result.Append("=?UTF-8?B?").Append(Convert.ToBase64String(Strict.GetBytes(s.Substring(pos,count)))).Append("?=");
            pos+=count;
        }
        return result.ToString();
    }
    public byte[] Render() {
        var data=new StringBuilder();
        data.Append("From: ");
        if (Sender!="" && Sender!=From) data.Append(Header(Sender)).Append(" ");
        data.Append("<").Append(From).Append(">\r\n");
        if (ReplyTo!=From) data.Append("Reply-To: <").Append(ReplyTo).Append(">\r\n");
        if (To!="") data.Append("To: <").Append(To).Append(">\r\n");
        data.Append("Date: ").Append(Date).Append("\r\nMessage-ID: <").Append(Id).Append(">\r\n");
        data.Append("Subject: ").Append(Header(Subject)).Append("\r\nMIME-Version: 1.0\r\n");
        data.Append("Content-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n");
        string text=PlainText().Replace("\r\n","\n").Replace('\r','\n').Replace("\n","\r\n");
        data.Append(Convert.ToBase64String(Strict.GetBytes(text),Base64FormattingOptions.InsertLineBreaks)).Append("\r\n");
        return Encoding.ASCII.GetBytes(data.ToString());
    }
}

internal static class MailReply {
    delegate bool Visit(IntPtr h, IntPtr arg);
    [DllImport("user32.dll")] static extern bool EnumWindows(Visit callback, IntPtr arg);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
    [DllImport("user32.dll")] static extern bool ShowWindowAsync(IntPtr h,int how);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h,IntPtr order,int x,int y,int w,int height,uint flags);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    static void Front(IntPtr h) {
        if (IsIconic(h)) ShowWindowAsync(h,9);
        SetWindowPos(h,IntPtr.Zero,0,0,0,0,0x4003); // 异步置前，保留窗口位置和大小。
        SetForegroundWindow(h);
    }
    static List<IntPtr> Windows(string client) {
        var result=new List<IntPtr>();
        var ids=new HashSet<int>();
        foreach (var p in Process.GetProcessesByName("mailmaster")) {
            try {
                if (String.Equals(p.MainModule.FileName,client,StringComparison.OrdinalIgnoreCase)) ids.Add(p.Id);
            } catch (Exception) { } finally { p.Dispose(); }
        }
        EnumWindows(delegate(IntPtr h, IntPtr ignored) {
            int pid;
            GetWindowThreadProcessId(h,out pid);
            if (ids.Contains(pid) && IsWindowVisible(h)) result.Add(h);
            return true;
        },IntPtr.Zero);
        return result;
    }
    static string Identity(AutomationElement window) {
        return window.Current.AutomationId ?? "";
    }
    internal static bool Corresponds(string automationId, string id) {
        int sep=automationId.IndexOf('+');
        return sep>0 && Regex.IsMatch(automationId.Substring(0,sep),@"\A[0-9]+\z")
            && String.Equals(automationId.Substring(sep+1),id,StringComparison.Ordinal);
    }
    static bool ReplyTitle(string name,string original) {
        if (String.Equals(name,original,StringComparison.Ordinal)) return true;
        return String.Equals(Regex.Replace(name,@"^(?:re|回复)\s*[:：]\s*","",RegexOptions.IgnoreCase),
            Regex.Replace(original,@"^(?:re|回复)\s*[:：]\s*","",RegexOptions.IgnoreCase),StringComparison.Ordinal);
    }
    // 读完请求后只有插件持有映射。卸载或超时会关闭它，停止操作窗口并经 finally 清理 EML。
    internal static bool Pending(string name) {
        try {
            using (MemoryMappedFile.OpenExisting(name,MemoryMappedFileRights.Read)) return true;
        } catch (FileNotFoundException) { return false; }
    }
    static int Follow(SourceMail m, List<IntPtr> previous, string name) {
        var clock=Stopwatch.StartNew();
        IntPtr reading=IntPtr.Zero;
        bool invoked=false;
        while (clock.ElapsedMilliseconds<10500) {
            Thread.Sleep(125);
            if (!Pending(name)) return 3;
            foreach (var hwnd in Windows(m.Client)) {
                if (previous.Contains(hwnd)) continue;
                try {
                    AutomationElement window=AutomationElement.FromHandle(hwnd);
                    string identity=Identity(window);
                    if (invoked) {
                        if (identity=="write_letter_widget" && ReplyTitle(window.Current.Name,m.Subject)) {
                            Front(hwnd);
                            Thread.Sleep(80);
                            if (GetForegroundWindow()!=hwnd) Front(hwnd);
                            return 0;
                        }
                        continue;
                    }
                    if (!Corresponds(identity,m.Id)) continue;
                    reading=hwnd;
                    var button=window.FindFirst(TreeScope.Descendants,new PropertyCondition(
                        AutomationElement.AutomationIdProperty,identity+".top_widget.bb_reply"));
                    if (button==null || !button.Current.IsEnabled || button.Current.ControlType!=ControlType.Button)
                        continue;
                    object pattern;
                    if (!button.TryGetCurrentPattern(InvokePattern.Pattern,out pattern)) continue;
                    if (Identity(window)!=identity || !Corresponds(identity,m.Id)) continue;
                    Front(hwnd);
                    invoked=true; // 即使客户端同步关闭原窗口，也不重复触发回复。
                    ((InvokePattern)pattern).Invoke();
                    break;
                } catch (ElementNotAvailableException) { } catch (InvalidOperationException) { }
                  catch (COMException) { }
            }
        }
        return invoked ? 6 : reading!=IntPtr.Zero ? 5 : 4;
    }
    static void RemoveOurFile(string file) {
        for (int i=0;i<10;i++) {
            try { File.Delete(file); return; }
            catch (IOException) { Thread.Sleep(100); }
            catch (UnauthorizedAccessException) { Thread.Sleep(100); }
        }
    }
    static int Open(SourceMail m, string name) {
        byte[] eml=m.Render();
        var previous=Windows(m.Client);
        string path=Path.Combine(Path.GetTempPath(),"IslandMail-"+Guid.NewGuid().ToString("N")+".eml");
        bool created=false;
        try {
            using (var stream=new FileStream(path,FileMode.CreateNew,FileAccess.Write,FileShare.None,
                         4096, FileOptions.None)) {
                created=true;
                stream.Write(eml,0,eml.Length);
            }
            if (!Pending(name)) return 3;
            using (var process=Process.Start(new ProcessStartInfo(m.Client,"-- \""+path+"\"") {UseShellExecute=false})) {
                return Follow(m,previous,name);
            }
        } finally {
            if (created) RemoveOurFile(path);
        }
    }
    [MTAThread]
    public static int Main(string[] args) {
        if (args.Length!=1 || !Regex.IsMatch(args[0],@"\A[a-f0-9]{32}\z")) return 2;
        SourceMail message;
        string name=@"Local\IslandReply_"+args[0];
        try {
            using (var map=MemoryMappedFile.OpenExisting(name,MemoryMappedFileRights.Read))
            using (var stream=map.CreateViewStream(0,0,MemoryMappedFileAccess.Read)) message=SourceMail.Read(stream);
            if (!message.IsClient()) return 3;
        } catch (Exception) {return 2;}
        try {return Open(message,name);} catch (Exception) {return 3;}
    }
}
