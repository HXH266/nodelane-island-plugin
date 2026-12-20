use super::*;
use crate::{inbox::Account, smtp};
use std::{env, net::TcpListener, process::Command};
use windows::{
    Win32::System::Registry::*,
    core::{GUID, Owned, s},
};

// 仅在隔离子进程内重定向 HKCU，用真实的 Windows 代理查询，不改用户的网络设置。
struct Profile(HSTRING, Owned<HKEY>);

impl Drop for Profile {
    fn drop(&mut self) {
        // SAFETY: 恢复预定义句柄后只删除本测试以随机名称新建的临时子树。
        unsafe {
            RegOverridePredefKey(HKEY_CURRENT_USER, None).ok().unwrap();
            RegDeleteTreeW(HKEY_CURRENT_USER, &self.0).ok().unwrap();
        }
    }
}

fn profile(server: &str, bypass: &str) -> Profile {
    let create = |parent, path: &HSTRING| {
        let mut key = HKEY::default();
        // SAFETY: 路径和输出槽在调用期间有效，成功后由 Owned 关闭句柄。
        unsafe {
            RegCreateKeyExW(
                parent,
                path,
                None,
                None,
                REG_OPTION_VOLATILE,
                KEY_ALL_ACCESS,
                None,
                &mut key,
                None,
            )
            .ok()
            .unwrap();
            Owned::new(key)
        }
    };
    let path = HSTRING::from(format!(r"Software\Island-Mail-{:?}", GUID::new().unwrap()));
    let root = create(HKEY_CURRENT_USER, &path);
    let profile = Profile(path, root);
    let settings = create(
        *profile.1,
        &HSTRING::from(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"),
    );
    // SAFETY: 仅写入临时子树，字符串以 NUL 结尾，映射期间根句柄由 profile 持有。
    unsafe {
        let set = |name, kind, bytes: &[u8]| {
            RegSetValueExA(*settings, name, None, kind, Some(bytes))
                .ok()
                .unwrap();
        };
        let enabled = u32::from(!bypass.is_empty());
        set(s!("ProxyEnable"), REG_DWORD, &enabled.to_le_bytes());
        set(s!("ProxyServer"), REG_SZ, format!("{server}\0").as_bytes());
        set(
            s!("ProxyOverride"),
            REG_SZ,
            format!("{bypass}\0").as_bytes(),
        );
        RegOverridePredefKey(HKEY_CURRENT_USER, Some(*profile.1))
            .ok()
            .unwrap();
    }
    profile
}

#[test]
fn mail_tunnels_before_tls_or_starttls_and_respects_windows_bypass() {
    const CHILD: &str = "ISLAND_MAIL_TEST_BYPASS";
    let Ok(bypass) = env::var(CHILD) else {
        // 空值模拟关闭系统代理但仍保留上一次填入的服务器地址。
        for rule in ["", "localhost", "*.gmail.com"] {
            let status = Command::new(env::current_exe().unwrap())
                .args(["--exact", thread::current().name().unwrap()])
                .env(CHILD, rule)
                .status()
                .unwrap();
            assert!(status.success());
        }
        return;
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let _profile = profile(&listener.local_addr().unwrap().to_string(), &bypass);
    let _runtime = Runtime::start().unwrap();
    let stop = AtomicBool::new(false);
    let budget = Budget::new(&stop);
    budget.reset(Duration::from_secs(5));
    let tunnel = |host, port| Socket::system_tunnel(host, port, &budget);
    if bypass != "localhost" {
        assert!(tunnel("imap.gmail.com", 993).unwrap().is_none());
        assert!(tunnel("smtp.gmail.com", 465).unwrap().is_none());
        return;
    }
    let inboxes = [
        ("imap.gmail.com", 993),
        ("imap.qq.com", 993),
        ("mail.example.invalid", 9993),
    ];
    let server = thread::spawn(move || {
        let accept = |target: &str| {
            let mut conn = listener.accept().unwrap().0;
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let expected = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n");
            let mut request = vec![0; expected.len()];
            conn.read_exact(&mut request).unwrap();
            assert_eq!(request, expected.as_bytes());
            conn
        };
        let hello = |mut conn: std::net::TcpStream| {
            let mut header = [0; 3];
            conn.read_exact(&mut header).unwrap();
            assert_eq!(header[..2], [22, 3]);
        };
        for (host, port) in inboxes {
            let mut imap = accept(&format!("{host}:{port}"));
            imap.write_all(b"HTTP/1.1 200 Connection established\r\nVia: proxy\r\n\r\n")
                .unwrap();
            hello(imap);
        }
        let mut smtp = accept("smtp.gmail.com:465");
        smtp.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
            .unwrap();
        // 模拟代理把问候随 CONNECT 成功响应一起交付；升级 TLS 前只允许协商。
        let mut plain = accept("smtp.example.invalid:587");
        plain
            .write_all(b"HTTP/1.1 200 OK\r\n\r\n220 ready\r\n")
            .unwrap();
        for (command, reply) in [
            ("EHLO island.local\r\n", "250 STARTTLS\r\n"),
            ("STARTTLS\r\n", "220 go ahead\r\n"),
        ] {
            let mut buf = vec![0; command.len()];
            plain.read_exact(&mut buf).unwrap();
            assert_eq!(buf, command.as_bytes());
            plain.write_all(reply.as_bytes()).unwrap();
        }
        hello(plain);
    });
    // 只验证到 ClientHello；即使代理配置失效也不向公网发起直连。
    for (host, port) in inboxes {
        let imap = tunnel(host, port).unwrap().unwrap();
        assert_eq!(imap.start_tls(host).err(), Some("tls"));
    }
    assert_eq!(
        tunnel("smtp.gmail.com", 465).err().unwrap().kind(),
        io::ErrorKind::InvalidData
    );
    let account = Account {
        host: "smtp.example.invalid".into(),
        port: 587,
        user: "user".into(),
        password: "test-only".into(),
    };
    let message = smtp::Outgoing {
        from: "a@example.org".into(),
        to: "b@example.org".into(),
        ..Default::default()
    };
    assert_eq!(
        smtp::send(
            &account,
            smtp::Mode::StartTls,
            &message,
            Duration::from_secs(5),
            &stop
        ),
        Err("tls")
    );
    server.join().unwrap();
}
