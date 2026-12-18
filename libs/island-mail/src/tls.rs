//! 由 Windows 完成 DNS、证书和主机名验证。连接、收发都能在卸载时取消。
use schannel::{
    schannel_cred::{Direction, Protocol, SchannelCred},
    tls_stream::{Builder, TlsStream},
};
use std::{
    cell::Cell,
    io::{self, Read, Write},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Networking::{EndpointPair, HostName, Sockets::StreamSocket},
    Storage::Streams::{DataReader, DataWriter, InputStreamOptions},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::{HSTRING, Interface},
};
use windows_future::{AsyncStatus, IAsyncInfo};

pub struct Runtime;

impl Runtime {
    pub fn start() -> windows::core::Result<Self> {
        // SAFETY: 仅在新建的收信线程初始化，所有 WinRT 对象先于本守卫析构。
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: 在初始化成功的同一线程成对释放。
        unsafe { RoUninitialize() }
    }
}

pub struct Budget<'a> {
    stop: &'a AtomicBool,
    deadline: Cell<Instant>,
    remaining: Cell<usize>,
}

impl<'a> Budget<'a> {
    pub fn new(stop: &'a AtomicBool) -> Self {
        Self {
            stop,
            deadline: Cell::new(Instant::now()),
            remaining: Cell::new(0),
        }
    }

    pub fn reset(&self, timeout: Duration) {
        self.deadline.set(Instant::now() + timeout);
        // 即使对端忽略分段 FETCH 或不停发未请求的响应，也要限制整轮读取。
        self.remaining.set(2 * 1024 * 1024);
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline.get()
    }

    fn wait(&self, operation: &impl Interface) -> io::Result<()> {
        // 不注册 Completed：系统异步回调可能在宿主卸载 DLL 之后才执行。
        let info = operation.cast::<IAsyncInfo>()?;
        loop {
            if self.stop.load(Ordering::Relaxed) || self.expired() {
                let _ = info.Cancel();
                return Err(io::ErrorKind::TimedOut.into());
            }
            if info.Status()? != AsyncStatus::Started {
                return Ok(());
            }
            thread::park_timeout(Duration::from_millis(10));
        }
    }
}

pub struct Socket<'a> {
    socket: StreamSocket,
    input: DataReader,
    output: DataWriter,
    budget: &'a Budget<'a>,
}

impl<'a> Socket<'a> {
    pub fn connect(
        host: &str,
        port: u16,
        budget: &'a Budget<'a>,
    ) -> Result<TlsStream<Self>, &'static str> {
        // WinRT 内置 TLS 有时读不到紧跟握手的 QQ 邮箱问候。保留可取消的 TCP，
        // 由 Schannel 保管握手后多读的密文；证书和主机名验证成功后才交给协议层。
        let socket = Self::connect_plain(host, port, budget)?;
        socket.start_tls(host)
    }

    pub fn connect_plain(
        host: &str,
        port: u16,
        budget: &'a Budget<'a>,
    ) -> Result<Self, &'static str> {
        Self::tcp(host, port, budget).map_err(|_| "network")
    }

    pub fn start_tls(self, host: &str) -> Result<TlsStream<Self>, &'static str> {
        let cred = SchannelCred::builder()
            .enabled_protocols(&[Protocol::Tls12, Protocol::Tls13])
            .acquire(Direction::Outbound)
            .map_err(|_| "tls")?;
        Builder::new()
            .domain(host)
            .connect(cred, self)
            .map_err(|_| "tls")
    }

    fn tcp(host: &str, port: u16, budget: &'a Budget<'a>) -> io::Result<Self> {
        let socket = StreamSocket::new()?;
        // WinRT 的 ConnectAsync(HostName, port) 在多网卡机器上按主机名列表顺序挑本地地址，
        // 可能选到没有默认路由的网卡；显式用路由决定的源地址建立 EndpointPair。
        let connect = match local_address(host, port) {
            Ok(local) => {
                let pair = EndpointPair::CreateEndpointPair(
                    &HostName::CreateHostName(&HSTRING::from(local.to_string()))?,
                    &HSTRING::from("0"),
                    &HostName::CreateHostName(&HSTRING::from(host))?,
                    &HSTRING::from(port.to_string()),
                )?;
                socket.ConnectWithEndpointPairAsync(&pair)?
            }
            Err(_) => socket.ConnectAsync(
                &HostName::CreateHostName(&HSTRING::from(host))?,
                &HSTRING::from(port.to_string()),
            )?,
        };
        budget.wait(&connect)?;
        connect.GetResults()?;
        let input = DataReader::CreateDataReader(&socket.InputStream()?)?;
        input.SetInputStreamOptions(InputStreamOptions::Partial)?;
        let output = DataWriter::CreateDataWriter(&socket.OutputStream()?)?;
        Ok(Self {
            socket,
            input,
            output,
            budget,
        })
    }
}

/// 取系统路由表在连接 `host:port` 时会使用的本地地址（UDP connect 只做路由选择，不发包）。
fn local_address(host: &str, port: u16) -> io::Result<std::net::IpAddr> {
    use std::net::{ToSocketAddrs, UdpSocket};

    let addrs: Vec<_> = (host, port).to_socket_addrs()?.collect();
    let remote = addrs
        .iter()
        .find(|addr| addr.is_ipv4())
        .or_else(|| addrs.first())
        .copied()
        .ok_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "host has no address"))?;
    let probe = UdpSocket::bind(if remote.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })?;
    probe.connect(remote)?;
    Ok(probe.local_addr()?.ip())
}

impl Read for Socket<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.budget.remaining.get();
        if left == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let load = self.input.LoadAsync(left.min(buf.len()) as u32)?;
        self.budget.wait(&load)?;
        let n = load.GetResults()? as usize;
        self.input.ReadBytes(&mut buf[..n])?;
        self.budget.remaining.set(left - n);
        Ok(n)
    }
}

impl Write for Socket<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.WriteBytes(buf)?;
        let store = self.output.StoreAsync()?;
        self.budget.wait(&store)?;
        Ok(store.GetResults()? as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Socket<'_> {
    fn drop(&mut self) {
        let _ = self.socket.Close();
    }
}

#[test]
#[ignore = "手动验证 QQ 邮箱的 TLS 首包和连续收发，不登录、不读取邮件"]
fn qq_greeting_and_capability() {
    let _runtime = Runtime::start().unwrap();
    let stop = AtomicBool::new(false);
    let budget = Budget::new(&stop);
    budget.reset(Duration::from_secs(15));
    let socket = Socket::connect("imap.qq.com", 993, &budget).unwrap();
    let mut client = imap::Client::new(socket);
    assert!(client.read_greeting().unwrap().starts_with(b"* OK "));
    assert!(client.capabilities().unwrap().has_str("IMAP4rev1"));
}
