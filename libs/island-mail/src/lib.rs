//! 邮箱原生模块。IMAP 收件箱复用一条 TLS 连接；SMTP 发信使用独立可取消任务。

mod inbox;
#[allow(dead_code, reason = "复用 Lua 5.1 绑定和宿主 ABI 校验")]
#[path = "../../lua.rs"]
mod lua;
mod message;
mod smtp;
mod state;
mod tls;
mod watch;

use inbox::{Account, CategoryFilter, Inbox, Request};
use lua::{BusyGuard, Lua, Post};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, UNIX_EPOCH},
};
use watch::Watcher;

type Reply = Result<Arc<Inbox>, &'static str>;
struct Worker {
    stop: Arc<AtomicBool>,
    requests: mpsc::Sender<Request>,
    results: mpsc::Receiver<Reply>,
    thread: JoinHandle<()>,
    busy: bool,
}

impl Worker {
    fn start(
        account: Account,
        filter: Option<CategoryFilter>,
        mut request: Request,
        timeout: Duration,
        post: Post,
        plugin: u64,
    ) -> std::io::Result<Self> {
        let (requests, rx) = mpsc::channel();
        let (tx, results) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let thread = thread::Builder::new()
            .name("island-mail".into())
            .spawn(move || {
                let budget = tls::Budget::new(&cancelled);
                let deliver = |reply| {
                    if !cancelled.load(Ordering::Relaxed) && tx.send(reply).is_ok() {
                        // 事件仅唤醒 VM；正文不进入事件队列，丢事件后仍能取回。
                        post(plugin, c"island.mail.ready".as_ptr(), std::ptr::null(), 0);
                    }
                };
                let run = || -> Result<(), &'static str> {
                    budget.reset(timeout);
                    let _runtime = tls::Runtime::start().map_err(|_| "unavailable")?;
                    let stream = tls::Socket::connect(&account.host, account.port, &budget)?;
                    let mut session = inbox::login(stream, account)?;
                    let mut last = Arc::<Inbox>::default();
                    loop {
                        let now = UNIX_EPOCH.elapsed().map_err(|_| "unavailable")?.as_secs();
                        last = Arc::new(inbox::sync(
                            &mut session,
                            &last,
                            request,
                            now as i64,
                            filter.as_ref(),
                        )?);
                        deliver(Ok(last.clone()));
                        if matches!(request, Request::Test) {
                            return Ok(());
                        }
                        let Ok(next) = rx.recv() else { return Ok(()) };
                        if cancelled.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        request = next;
                        budget.reset(timeout);
                    }
                };
                if let Err(reason) = run() {
                    deliver(Err(if budget.expired() { "timeout" } else { reason }));
                }
            })?;
        Ok(Self {
            stop,
            requests,
            results,
            thread,
            busy: true,
        })
    }

    fn close(self) {
        self.stop.store(true, Ordering::Relaxed);
        drop(self.requests);
        self.thread.thread().unpark();
        let _ = self.thread.join();
    }
}

type Slot = Option<Worker>;
const TYPE: &CStr = c"island.mail.session";
type WatchSlot = Option<Watcher>;
const TYPE_WATCH: &CStr = c"island.mail.watcher";
const _: () = assert!(align_of::<WatchSlot>() <= 8);

struct SendWorker {
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<(), &'static str>>,
    thread: JoinHandle<()>,
    done: bool,
}

impl SendWorker {
    fn start(
        account: Account,
        mode: smtp::Mode,
        message: smtp::Outgoing,
        timeout: Duration,
        post: Post,
        plugin: u64,
    ) -> std::io::Result<Self> {
        let (tx, result) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let thread = thread::Builder::new()
            .name("island-mail-send".into())
            .spawn(move || {
                let outcome = smtp::send(&account, mode, &message, timeout, &cancelled);
                if !cancelled.load(Ordering::Relaxed) && tx.send(outcome).is_ok() {
                    post(plugin, c"island.mail.ready".as_ptr(), std::ptr::null(), 0);
                }
            })?;
        Ok(Self {
            stop,
            result,
            thread,
            done: false,
        })
    }

    fn close(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
    }
}

type SendSlot = Option<SendWorker>;
const TYPE_SEND: &CStr = c"island.mail.send";
const _: () = assert!(align_of::<SendSlot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_newuserdata(l: Lua, bytes: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, index: c_int, name: *const c_char) -> *mut c_void;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn lua_getfield(l: Lua, index: c_int, key: *const c_char);
    fn lua_pushvalue(l: Lua, index: c_int);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_pushnil(l: Lua);
    fn lua_next(l: Lua, index: c_int) -> c_int;
    fn lua_rawseti(l: Lua, index: c_int, n: c_int);
    fn lua_tonumber(l: Lua, index: c_int) -> f64;
    fn lua_settop(l: Lua, index: c_int);
}

fn positive_u32(lua: Lua, index: c_int) -> lua::Argument<u32> {
    // SAFETY: 只读当前帧。端口、UID 和 UIDVALIDITY 都不能隐式转换字符串或截断小数。
    let n = unsafe { lua_tonumber(lua, index) };
    if lua.kind(index) != 3 || n.fract() != 0. || !(1.0..=u32::MAX as f64).contains(&n) {
        return Err(c"invalid");
    }
    Ok(n as u32)
}

fn account_options(lua: Lua, default_port: u32) -> Option<(Account, Duration)> {
    let field = |key| lua.field(1, key, Lua::text).ok().flatten();
    let port = lua
        .field(1, c"port", positive_u32)
        .ok()?
        .unwrap_or(default_port);
    let account = Account {
        host: field(c"host")?.to_ascii_lowercase(),
        port: port.try_into().ok()?,
        user: field(c"user")?,
        password: field(c"password")?,
    };
    let timeout = Duration::from_millis(lua.timeout(1).ok()? as u64);
    account.valid().then_some((account, timeout))
}

fn categories(lua: Lua, index: c_int) -> lua::Argument<Vec<String>> {
    if lua.kind(index) != lua::TABLE {
        return Err(c"invalid");
    }
    let mut ids = Vec::new();
    let mut last = 0;
    // SAFETY: field 将分类表置于栈顶。遍历实际键，拒绝断档或混入非数组项的配置。
    unsafe {
        lua_pushnil(lua);
        while lua_next(lua, -2) != 0 {
            if ids.len() >= inbox::MAX_CATEGORIES {
                return Err(c"invalid");
            }
            last = last.max(positive_u32(lua, -2)?);
            ids.push(lua.text(-1)?);
            lua.pop();
        }
    }
    if last as usize != ids.len() {
        return Err(c"invalid");
    }
    Ok(ids)
}

fn options(lua: Lua) -> Option<(Account, Duration, Option<CategoryFilter>)> {
    let (account, timeout) = account_options(lua, 993)?;
    let filter = match lua.field(1, c"categories", categories).ok()? {
        Some(ids) => {
            let provider = lua.field(1, c"provider", Lua::text).ok()??;
            CategoryFilter::for_account(&account.host, &provider, &ids).ok()?
        }
        None => None,
    };
    Some((account, timeout, filter))
}

fn outgoing(lua: Lua) -> Option<smtp::Outgoing> {
    let field = |key| lua.field(2, key, Lua::text).ok().flatten();
    Some(smtp::Outgoing {
        from: field(c"from")?,
        to: field(c"to").unwrap_or_default(),
        cc: field(c"cc").unwrap_or_default(),
        bcc: field(c"bcc").unwrap_or_default(),
        subject: field(c"subject").unwrap_or_default(),
        body: field(c"body").unwrap_or_default(),
        in_reply_to: field(c"in_reply_to").unwrap_or_default(),
        references: field(c"references").unwrap_or_default(),
    })
}

fn send_options(lua: Lua) -> Option<(Account, smtp::Mode, Duration)> {
    let (account, timeout) = account_options(lua, 465)?;
    let tls = lua.field(1, c"tls", Lua::text).ok()?;
    let mode = match tls.as_deref() {
        None | Some("tls") => smtp::Mode::Tls,
        Some("starttls") => smtp::Mode::StartTls,
        _ => return None,
    };
    Some((account, mode, timeout))
}

fn start(lua: Lua, request: Request) -> c_int {
    let Some((account, timeout, filter)) = options(lua) else {
        return lua.failure("invalid");
    };
    let Some((api, plugin)) = lua.host() else {
        return lua.failure("unavailable");
    };
    let Some(post) = api.post else {
        return lua.failure("unavailable");
    };
    // SAFETY: 先给本 VM 的完整 userdata 安装终结器，再启动线程。创建失败保留空槽。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_setmetatable(lua, -2);
        slot
    };
    match Worker::start(account, filter, request, timeout, post, plugin) {
        Ok(worker) => {
            // SAFETY: 槽仍在本帧栈顶，尚未对外暴露。
            unsafe { slot.write(Some(worker)) };
            1
        }
        Err(_) => lua.failure("unavailable"),
    }
}

extern "C-unwind" fn open(lua: Lua) -> c_int {
    start(lua, Request::Refresh)
}
extern "C-unwind" fn test(lua: Lua) -> c_int {
    start(lua, Request::Test)
}

extern "C-unwind" fn watch(lua: Lua) -> c_int {
    let Some((account, timeout, _)) = options(lua) else {
        return lua.failure("invalid");
    };
    let Some((api, plugin)) = lua.host() else {
        return lua.failure("unavailable");
    };
    let Some(post) = api.post else {
        return lua.failure("unavailable");
    };
    // SAFETY: 先给本 VM 的完整 userdata 安装终结器，再启动线程。创建失败保留空槽。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<WatchSlot>()).cast::<WatchSlot>();
        slot.write(None);
        luaL_newmetatable(lua, TYPE_WATCH.as_ptr());
        lua_setmetatable(lua, -2);
        slot
    };
    match Watcher::start(account, timeout, post, plugin) {
        Ok(watcher) => {
            // SAFETY: 槽仍在本帧栈顶，尚未对外暴露。
            unsafe { slot.write(Some(watcher)) };
            1
        }
        Err(_) => lua.failure("unavailable"),
    }
}

fn watch_slot(lua: Lua) -> *mut WatchSlot {
    // SAFETY: 按元表校验当前 VM 的首参，调用者仅在该帧内借用。
    unsafe { luaL_checkudata(lua, 1, TYPE_WATCH.as_ptr()).cast() }
}

extern "C-unwind" fn watch_poll(lua: Lua) -> c_int {
    // SAFETY: 只从当前帧借用槽，返回结果前结束借用。
    if let Some(watcher) = unsafe { &*watch_slot(lua) }
        && watcher.poll()
    {
        // SAFETY: 返回一个布尔值占用当前帧栈顶。
        unsafe { lua_pushboolean(lua, 1) };
        return 1;
    }
    0
}

extern "C-unwind" fn watch_close(lua: Lua) -> c_int {
    // SAFETY: 先取走再等待；显式关闭和 __gc 可以重复调用。
    if let Some(watcher) = unsafe { (*watch_slot(lua)).take() } {
        let _busy = BusyGuard::enter(lua);
        watcher.close();
    }
    0
}

extern "C-unwind" fn send(lua: Lua) -> c_int {
    let Some((account, mode, timeout)) = send_options(lua) else {
        return lua.failure("invalid");
    };
    let Some(message) = outgoing(lua) else {
        return lua.failure("invalid");
    };
    if smtp::validate(&message).is_err() {
        return lua.failure("invalid");
    }
    let Some((api, plugin)) = lua.host() else {
        return lua.failure("unavailable");
    };
    let Some(post) = api.post else {
        return lua.failure("unavailable");
    };
    // SAFETY: 先给本 VM 的完整 userdata 安装终结器，再启动线程。创建失败保留空槽。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<SendSlot>()).cast::<SendSlot>();
        slot.write(None);
        luaL_newmetatable(lua, TYPE_SEND.as_ptr());
        lua_setmetatable(lua, -2);
        slot
    };
    match SendWorker::start(account, mode, message, timeout, post, plugin) {
        Ok(worker) => {
            // SAFETY: 槽仍在本帧栈顶，尚未对外暴露。
            unsafe { slot.write(Some(worker)) };
            1
        }
        Err(_) => lua.failure("unavailable"),
    }
}

fn send_slot(lua: Lua) -> *mut SendSlot {
    // SAFETY: 按元表校验当前 VM 的首参，调用者仅在该帧内借用。
    unsafe { luaL_checkudata(lua, 1, TYPE_SEND.as_ptr()).cast() }
}

extern "C-unwind" fn send_poll(lua: Lua) -> c_int {
    // SAFETY: 只从当前帧借用槽，返回结果前结束借用。
    let Some(worker) = (unsafe { &mut *send_slot(lua) }) else {
        return lua.failure("closed");
    };
    if worker.done {
        return lua.failure("closed");
    }
    let outcome = match worker.result.try_recv() {
        Ok(outcome) => outcome,
        Err(mpsc::TryRecvError::Empty) => return 0,
        Err(mpsc::TryRecvError::Disconnected) => return lua.failure("closed"),
    };
    worker.done = true;
    match outcome {
        Ok(()) => {
            // SAFETY: 返回值占一个栈位。
            unsafe { lua_pushboolean(lua, 1) };
            1
        }
        Err(reason) => lua.failure(reason),
    }
}

extern "C-unwind" fn send_close(lua: Lua) -> c_int {
    // SAFETY: 先取走再等待；显式关闭和 __gc 可以重复调用。
    if let Some(worker) = unsafe { (*send_slot(lua)).take() } {
        let _busy = BusyGuard::enter(lua);
        worker.close();
    }
    0
}

fn slot(lua: Lua) -> *mut Slot {
    // SAFETY: 按元表校验当前 VM 的首参，调用者仅在该帧内借用。
    unsafe { luaL_checkudata(lua, 1, TYPE.as_ptr()).cast() }
}

extern "C-unwind" fn close(lua: Lua) -> c_int {
    // SAFETY: 先取走再等待；显式关闭和 __gc 可以重复调用。
    if let Some(worker) = unsafe { (*slot(lua)).take() } {
        let _busy = BusyGuard::enter(lua);
        worker.close();
    }
    0
}

extern "C-unwind" fn refresh(lua: Lua) -> c_int {
    request(lua, Request::Refresh)
}

extern "C-unwind" fn mark_read(lua: Lua) -> c_int {
    let (Ok(validity), Ok(uid)) = (positive_u32(lua, 2), positive_u32(lua, 3)) else {
        return lua.failure("invalid");
    };
    request(lua, Request::MarkRead { validity, uid })
}

fn request(lua: Lua, request: Request) -> c_int {
    // SAFETY: 仅在插件线程更新槽；同一连接最多一个未取回的结果。
    let Some(worker) = (unsafe { &mut *slot(lua) }) else {
        return lua.failure("closed");
    };
    if worker.busy {
        return lua.failure("busy");
    }
    if worker.requests.send(request).is_err() {
        return lua.failure("closed");
    }
    worker.busy = true;
    // SAFETY: 返回值占一个栈位。
    unsafe { lua_pushboolean(lua, 1) };
    1
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    // SAFETY: 只从当前帧借用槽，返回结果前结束借用。
    let Some(worker) = (unsafe { &mut *slot(lua) }) else {
        return lua.failure("closed");
    };
    let result = match worker.results.try_recv() {
        Ok(reply) => reply,
        Err(mpsc::TryRecvError::Empty) => return 0,
        Err(mpsc::TryRecvError::Disconnected) => Err("closed"),
    };
    worker.busy = false;
    let inbox = match result {
        Ok(inbox) => inbox,
        Err(reason) => return lua.failure(reason),
    };
    lua.table(2);
    lua.push_integer(inbox.validity as isize);
    lua.set(c"validity");
    lua.push_integer(inbox.high as isize);
    lua.set(c"high");
    for (i, row) in inbox.rows.iter().enumerate() {
        let message = &row.message;
        lua.table(19);
        lua.push_integer(row.uid as isize);
        lua.set(c"uid");
        lua.push_integer(row.time as isize);
        lua.set(c"time");
        for (field, value) in [
            (c"subject", &message.subject),
            (c"sender", &message.sender),
            (c"address", &message.address),
            (c"recipient", &message.recipient),
            (c"body", &message.body),
        ] {
            lua.push_bytes(value.as_bytes());
            lua.set(field);
        }
        for (field, value) in [
            (c"reply_to", &message.reply_to),
            (c"message_id", &message.message_id),
            (c"references", &message.references),
        ] {
            if !value.is_empty() {
                lua.push_bytes(value.as_bytes());
                lua.set(field);
            }
        }
        for (field, values) in [(c"to", &message.to), (c"cc", &message.cc)] {
            if !values.is_empty() {
                lua.table(values.len() as c_int);
                for (index, value) in values.iter().enumerate() {
                    lua.push_bytes(value.as_bytes());
                    // SAFETY: 表位于栈顶且索引从 1 连续。
                    unsafe { lua_rawseti(lua, -2, (index + 1) as c_int) };
                }
                lua.set(field);
            }
        }
        if let Some(code) = &message.code {
            lua.push_bytes(code.as_bytes());
            lua.set(c"code");
        }
        // SAFETY: 结果表与本行均在当前栈帧，rawseti 写完弹出本行。
        unsafe {
            lua_pushboolean(lua, row.unread.into());
            lua.set(c"unread");
            lua_rawseti(lua, -2, (i + 1) as c_int);
        }
    }
    1
}

fn register(lua: Lua, name: &CStr, methods: &[(&CStr, lua::Function)]) {
    // close 和 __gc 等待线程时都需要本代宿主的 BusyGuard，统一用 module 捕获宿主能力。
    lua.module(methods);
    // SAFETY: 仅在模块初始化时调用。元表已持有方法，清空临时栈再注册下一种句柄。
    unsafe {
        luaL_newmetatable(lua, name.as_ptr());
        lua_getfield(lua, -2, c"close".as_ptr());
        lua.set(c"__gc");
        lua_pushvalue(lua, -2);
        lua.set(c"__index");
        lua_pushboolean(lua, 0);
        lua.set(c"__metatable");
        lua_settop(lua, 0);
    }
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_mail(lua: Lua) -> c_int {
    register(
        lua,
        TYPE,
        &[
            (c"poll", poll),
            (c"refresh", refresh),
            (c"mark_read", mark_read),
            (c"close", close),
        ],
    );
    register(
        lua,
        TYPE_SEND,
        &[(c"poll", send_poll), (c"close", send_close)],
    );
    register(
        lua,
        TYPE_WATCH,
        &[(c"poll", watch_poll), (c"close", watch_close)],
    );
    lua.module(&[
        (c"open", open),
        (c"test", test),
        (c"watch", watch),
        (c"send", send),
        (c"read_state", state::read_state),
    ])
}
