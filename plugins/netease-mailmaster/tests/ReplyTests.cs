// 只在内存中测试请求、取消和 EML，不打开客户端或写邮件文件。
using System;
using System.IO;
using System.IO.MemoryMappedFiles;
using System.Text;

internal static class ReplyTests {
    static void Check(bool ok) {
        if (!ok) throw new InvalidDataException("Unexpected reply representation");
    }

    static SourceMail Message(string subject) {
        using (var data = new MemoryStream()) {
            var writer = new BinaryWriter(data);
            writer.Write(0x314d4c4e);
            foreach (string field in new[] {
                "mailmaster.exe", "<sample@example.invalid>", "from@example.invalid", "小林",
                "reply@example.invalid", "local@example.invalid", subject, "1700000000", "摘要",
                "1", "0", "<div>新的正文</div><blockquote>历史回复</blockquote>"
            }) {
                byte[] bytes = Encoding.UTF8.GetBytes(field);
                writer.Write(bytes.Length);
                writer.Write(bytes);
            }
            data.Position = 0;
            return SourceMail.Read(data);
        }
    }

    static void Main() {
        string name=@"Local\IslandReply_"+Guid.NewGuid().ToString("N");
        using (MemoryMappedFile.CreateNew(name,4)) Check(MailReply.Pending(name));
        Check(!MailReply.Pending(name));
        var message = Message("评审 📨");
        Check(MailReply.Corresponds("42+sample@example.invalid", message.Id));
        Check(!MailReply.Corresponds("42+other@example.invalid", message.Id));
        Check(!MailReply.Corresponds("42+sample@example.invalid.extra", message.Id));
        Check(!MailReply.Corresponds("write_letter_widget", message.Id));
        string eml = Encoding.ASCII.GetString(message.Render());
        Check(eml.Contains("\r\nMessage-ID: <sample@example.invalid>\r\n"));
        Check(eml.Contains("\r\nReply-To: <reply@example.invalid>\r\n"));
        Check(eml.Contains("\r\nTo: <local@example.invalid>\r\n"));
        int start = eml.IndexOf("\r\n\r\n", StringComparison.Ordinal);
        Check(start > 0);
        string body = Encoding.UTF8.GetString(Convert.FromBase64String(eml.Substring(start + 4)));
        Check(body.Contains("新的正文") && body.Contains("历史回复") && !body.Contains("<div>"));
        bool rejected = false;
        try { Message("标题\r\n下一行"); } catch (InvalidDataException) { rejected = true; }
        Check(rejected);
        Console.WriteLine("PASS  reply packet, Message-ID, Reply-To, plain-text EML and header validation");
    }
}
