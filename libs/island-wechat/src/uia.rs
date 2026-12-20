//! 微信 4.x（Weixin.exe / Qt mmui）纯 UIA 窗口发现、批量会话采样与无焦点直达。

use crate::{
    avatar::{AvatarCache, AvatarRow},
    detector::{Batch, SessionDetector},
    gate::Gate,
    parser::{ParsedSession, parse_session, session_key_from_element},
};
use std::{
    collections::HashMap,
    ffi::c_void,
    ptr,
    sync::{Arc, atomic::AtomicBool},
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::ScreenToClient,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            SystemInformation::GetLocalTime,
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
            Variant::{VARIANT, VT_BOOL},
        },
        UI::{
            Accessibility::{
                AccessibleObjectFromWindow, CUIAutomation8, IAccessible, IUIAutomation2,
                IUIAutomationCacheRequest, IUIAutomationCondition, IUIAutomationElement,
                IUIAutomationElementArray, IUIAutomationScrollItemPattern,
                IUIAutomationSelectionItemPattern, TreeScope_Children, TreeScope_Descendants,
                UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId,
                UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_ListControlTypeId,
                UIA_ListItemControlTypeId, UIA_NamePropertyId, UIA_ScrollItemPatternId,
                UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId,
            },
            Shell::ShellExecuteW,
            WindowsAndMessaging::{
                AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GetClassNameW,
                GetClientRect, GetForegroundWindow, GetWindowPlacement, GetWindowRect,
                GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow,
                IsWindowVisible, IsZoomed, OBJID_CLIENT, PostMessageW, SW_RESTORE, SW_SHOW,
                SW_SHOWMAXIMIZED, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow, WINDOWPLACEMENT,
                WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
            },
        },
    },
    core::{BOOL, BSTR, Interface, Owned, PWSTR, Result, Type, w},
};

const WINDOW_SEARCH_COOLDOWN: Duration = Duration::from_secs(2);
const WEIXIN_EXE: &str = "weixin.exe";

pub struct Apartment;

impl Apartment {
    pub fn new() -> Result<Self> {
        // SAFETY: 仅在模块新建且不拥有窗口的工作线程上进入 MTA。
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: 同一线程成功初始化过一次，所有 UIA 引用均在此前释放。
        unsafe { CoUninitialize() }
    }
}

pub struct UiaContext {
    pub uia: IUIAutomation2,
    row_cache: IUIAutomationCacheRequest,
    list_cond: IUIAutomationCondition,
    item_cond: IUIAutomationCondition,
}

impl UiaContext {
    pub fn new() -> Result<Self> {
        // SAFETY: 本线程已初始化 COM MTA。限制单次跨进程超时，防止目标窗口无响应拖住卸载。
        unsafe {
            let uia: IUIAutomation2 =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            // 微信收到消息刷新 Qt 控件时短暂繁忙；放宽到 1.5 秒避免瞬时超时把真实会话误判为空而落到兜底消息。
            uia.SetConnectionTimeout(1500)?;
            uia.SetTransactionTimeout(1500)?;

            let row_cache = uia.CreateCacheRequest()?;
            row_cache.AddProperty(UIA_NamePropertyId)?;
            row_cache.AddProperty(UIA_AutomationIdPropertyId)?;
            row_cache.AddProperty(UIA_ClassNamePropertyId)?;
            row_cache.AddProperty(UIA_ControlTypePropertyId)?;
            row_cache.AddProperty(UIA_SelectionItemIsSelectedPropertyId)?;
            row_cache.AddProperty(UIA_BoundingRectanglePropertyId)?;

            let list_cond = uia.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_ListControlTypeId.0),
            )?;
            let item_cond = uia.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_ListItemControlTypeId.0),
            )?;

            Ok(Self {
                uia,
                row_cache,
                list_cond,
                item_cond,
            })
        }
    }
}

#[derive(Clone, Copy)]
pub enum TargetFilter {
    Weixin,
    #[cfg(test)]
    Window(HWND),
}

pub struct Monitor {
    filter: TargetFilter,
    detector: SessionDetector,
    avatars: AvatarCache,
    main_window: Option<HWND>,
    main_pid: u32,
    session_list: Option<IUIAutomationElement>,
    session_list_strong: bool,
    last_search: Option<Instant>,
    poked_accessibility: Option<HWND>,
    gate: Gate,
    stop: Option<Arc<AtomicBool>>,
}

impl Monitor {
    pub fn new(filter: TargetFilter) -> Self {
        Self {
            filter,
            detector: SessionDetector::new(),
            avatars: AvatarCache::default(),
            main_window: None,
            main_pid: 0,
            session_list: None,
            session_list_strong: false,
            last_search: None,
            poked_accessibility: None,
            gate: Gate::default(),
            stop: None,
        }
    }

    pub fn set_stop(&mut self, stop: Arc<AtomicBool>) {
        self.gate.set_stop(stop.clone());
        self.stop = Some(stop);
    }

    pub fn attached_pid(&self) -> u32 {
        self.main_pid
    }

    pub fn is_attached(&self) -> bool {
        self.main_window.is_some()
    }

    pub fn in_front(&self) -> bool {
        self.main_window
            .is_some_and(|hwnd| self.is_target_foreground(hwnd))
    }

    pub fn poll(&mut self, ctx: &UiaContext, now: Instant) -> (Batch, bool) {
        // 允许附着关闭到系统托盘的主窗口，以便提前挂载进程级 SHOW/NAMECHANGE 钩子并保持会话检测。
        let Some(hwnd) = self.ensure_main_window(ctx, now, true) else {
            return (Batch::default(), false);
        };
        // SAFETY: 仅查询窗口挂起标记，不解引用句柄。
        if unsafe { IsHungAppWindow(hwnd).as_bool() } {
            self.session_list = None;
            return (Batch::default(), false);
        }

        let rect_before = current_window_rect(hwnd);
        let Some((list, sessions, rects)) = self.read_sessions(ctx, hwnd) else {
            return (Batch::default(), false);
        };
        let rect_after = current_window_rect(hwnd);

        let is_foreground = self.is_target_foreground(hwnd);
        let mut batch = self
            .detector
            .update(&sessions, now, local_clock_minutes(), is_foreground);

        let mut need_retry = false;
        let window_drawable =
            unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
        if window_drawable
            && let Some(win_rect) = rect_after
            && rect_before == Some(win_rect)
        {
            let urgent = batch
                .added
                .iter()
                .chain(batch.updated.iter())
                .any(|item| self.avatars.get(&item.id).is_none());
            let rows: Vec<AvatarRow<'_>> = sessions
                .iter()
                .zip(rects.iter())
                .map(|(s, &rect)| AvatarRow {
                    key: &s.key,
                    rect,
                    // 免打扰或刚触发未读的红点行可能无数字计数，不能误标为 clean 固化红点角标。
                    clean: s.unread_count() == 0 && !s.mention && !self.detector.is_active(&s.key),
                })
                .collect();
            if self.avatars.has_candidates(&rows, now, urgent) {
                let list_rect = unsafe { list.CurrentBoundingRectangle() }.unwrap_or_default();
                need_retry = self
                    .avatars
                    .refresh_from_window(hwnd, win_rect, list_rect, &rows, now);
            }
        }

        for item in batch.added.iter_mut().chain(batch.updated.iter_mut()) {
            item.avatar = self.avatars.get(&item.id);
        }
        (batch, need_retry)
    }

    pub fn activate_with(
        &mut self,
        ctx: &UiaContext,
        session_key: &str,
        protocol_launched: bool,
    ) -> bool {
        let now = Instant::now();
        let Some(hwnd) = self.ensure_main_window(ctx, now, false) else {
            return false;
        };
        if self.main_pid != 0 {
            // SAFETY: 将当前进程持有的前台激活权授予微信进程，便于目标窗口直接置前。
            let _ = unsafe { AllowSetForegroundWindow(self.main_pid) };
        }
        if !session_key.is_empty()
            && let Some(chat_hwnd) = self.find_open_standalone_session(ctx, hwnd, session_key)
            && wake_window(chat_hwnd)
        {
            // 目标会话已作为独立小窗存在时，仅置前该独立聊天窗，不再同时唤醒主窗口。
            self.detector.clear_active(session_key);
            return true;
        }
        let was_restored = unsafe { !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() };
        let mut woken = if !was_restored {
            true
        } else if protocol_launched {
            // weixin:// 让微信自己恢复主窗口和会话页；直接 ShowWindow 托盘隐藏的 Qt 窗口只会得到未构建控件的残留窗口。
            wait_window_ready(hwnd, Duration::from_millis(1500))
        } else {
            false
        };
        if !woken {
            woken = wake_window(hwnd);
        }
        if !woken {
            self.reset_window();
            return false;
        }
        if !session_key.is_empty() {
            let _ = self.try_select_visible_session(
                ctx,
                hwnd,
                session_key,
                was_restored || protocol_launched,
            );
            self.detector.clear_active(session_key);
        }
        true
    }

    fn reset_window(&mut self) {
        self.main_window = None;
        self.main_pid = 0;
        self.session_list = None;
        self.session_list_strong = false;
    }

    fn set_session_list(&mut self, list: IUIAutomationElement, strict: bool) {
        self.session_list_strong = is_session_list(&list, strict);
        self.session_list = Some(list);
    }

    fn session_pair(
        &mut self,
        ctx: &UiaContext,
        hwnd: HWND,
        strict: bool,
    ) -> Option<(IUIAutomationElement, Vec<IUIAutomationElement>)> {
        if let Some(list) = self.session_list.clone() {
            if let Some(items) = fetch_cached_items(ctx, &list) {
                let items = session_items(items, strict, self.session_list_strong);
                if !items.is_empty() {
                    return Some((list, items));
                }
            }
            self.session_list = None;
            self.session_list_strong = false;
        }
        // SAFETY: 本线程为 MTA，跨进程调用受 UIA 连接与事务超时保护。
        let root = unsafe { ctx.uia.ElementFromHandle(hwnd) }.ok()?;
        let (list, items) = find_best_session_list(ctx, &root, strict)?;
        self.set_session_list(list.clone(), strict);
        Some((list, items))
    }

    fn is_target_foreground(&self, main_hwnd: HWND) -> bool {
        // SAFETY: 仅比较前台窗口句柄或缓存的微信进程号，不发起 OpenProcess 系统调用。
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() {
            return false;
        }
        if fg == main_hwnd {
            return true;
        }
        match self.filter {
            TargetFilter::Weixin => {
                let mut fg_pid = 0;
                unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)) };
                fg_pid != 0 && fg_pid == self.main_pid
            }
            #[cfg(test)]
            TargetFilter::Window(target) => fg == target,
        }
    }

    fn ensure_main_window(
        &mut self,
        ctx: &UiaContext,
        now: Instant,
        respect_cooldown: bool,
    ) -> Option<HWND> {
        if let Some(hwnd) = self.main_window {
            // SAFETY: 校验缓存窗口句柄是否仍然存活。
            if unsafe { IsWindow(Some(hwnd)).as_bool() } {
                return Some(hwnd);
            }
            self.reset_window();
        }

        if respect_cooldown
            && self
                .last_search
                .is_some_and(|t| now.saturating_duration_since(t) < WINDOW_SEARCH_COOLDOWN)
        {
            return None;
        }
        self.last_search = Some(now);

        match self.filter {
            #[cfg(test)]
            TargetFilter::Window(hwnd) => {
                if unsafe { IsWindow(Some(hwnd)).as_bool() } {
                    let mut pid = 0;
                    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                    self.main_window = Some(hwnd);
                    self.main_pid = pid;
                    return Some(hwnd);
                }
                None
            }
            TargetFilter::Weixin => {
                let (hwnd, pid, list) = discover_weixin_main_window(ctx)?;
                self.main_window = Some(hwnd);
                self.main_pid = pid;
                self.session_list_strong = list
                    .as_ref()
                    .is_some_and(|element| is_session_list(element, true));
                self.session_list = list;
                Some(hwnd)
            }
        }
    }

    fn read_sessions(
        &mut self,
        ctx: &UiaContext,
        hwnd: HWND,
    ) -> Option<(IUIAutomationElement, Vec<ParsedSession>, Vec<RECT>)> {
        let strict = matches!(self.filter, TargetFilter::Weixin);
        if let Some(list) = self.session_list.clone() {
            if let Some(items) = fetch_cached_items(ctx, &list) {
                let items = session_items(items, strict, self.session_list_strong);
                if !items.is_empty() {
                    let (sessions, rects) = parse_cached_items(&items);
                    return Some((list, sessions, rects));
                }
            }
            self.session_list = None;
            self.session_list_strong = false;
        }

        if self.poked_accessibility != Some(hwnd) {
            poke_qt_accessibility(hwnd);
            self.poked_accessibility = Some(hwnd);
        }
        // SAFETY: 本线程为 MTA，超时受 SetConnectionTimeout 保护。
        let root = unsafe { ctx.uia.ElementFromHandle(hwnd) }.ok()?;
        if let Some((list, items)) = find_best_session_list(ctx, &root, strict) {
            self.set_session_list(list.clone(), strict);
            let (sessions, rects) = parse_cached_items(&items);
            return Some((list, sessions, rects));
        }
        let pid = self.main_pid;
        if !tree_open(ctx, hwnd) && self.gate.open(pid, &|| tree_open(ctx, hwnd)) {
            let root = unsafe { ctx.uia.ElementFromHandle(hwnd) }.ok()?;
            let (list, items) = find_best_session_list(ctx, &root, strict)?;
            self.set_session_list(list.clone(), strict);
            let (sessions, rects) = parse_cached_items(&items);
            return Some((list, sessions, rects));
        }
        drop(root);
        None
    }

    fn find_open_standalone_session(
        &mut self,
        ctx: &UiaContext,
        hwnd: HWND,
        target_key: &str,
    ) -> Option<HWND> {
        let qt_only = matches!(self.filter, TargetFilter::Weixin);
        if let Some(existing) = find_peer_window_by_title(self.main_pid, hwnd, target_key, qt_only)
        {
            return Some(existing);
        }
        let strict = matches!(self.filter, TargetFilter::Weixin);
        let (_, items) = self.session_pair(ctx, hwnd, strict)?;
        for item in items {
            let name = bstr(unsafe { item.CachedName() });
            let auto_id = bstr(unsafe { item.CachedAutomationId() });
            let auto_opt = (!auto_id.is_empty()).then_some(auto_id.as_str());
            if session_key_from_element(&name, auto_opt).as_deref() != Some(target_key) {
                continue;
            }
            if let Some(parsed) = parse_session(&name, 0, auto_opt)
                && !parsed.title.is_empty()
                && parsed.title != target_key
            {
                return find_peer_window_by_title(self.main_pid, hwnd, &parsed.title, qt_only);
            }
            break;
        }
        None
    }

    fn try_select_visible_session(
        &mut self,
        ctx: &UiaContext,
        hwnd: HWND,
        target_key: &str,
        wait_for_restore: bool,
    ) -> bool {
        let strict = matches!(self.filter, TargetFilter::Weixin);
        let deadline = Instant::now()
            + if wait_for_restore {
                Duration::from_millis(2000)
            } else {
                Duration::ZERO
            };
        loop {
            // SAFETY: 只查询目标窗口的可见与最小化状态；最小化窗口收不到行点击。
            let drawable = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
            if drawable && let Some((list, items)) = self.session_pair(ctx, hwnd, strict) {
                let list_rect = unsafe { list.CurrentBoundingRectangle() }.unwrap_or_default();
                for item in items {
                    let name = bstr(unsafe { item.CachedName() });
                    let auto_id = bstr(unsafe { item.CachedAutomationId() });
                    let Some(key) = session_key_from_element(
                        &name,
                        (!auto_id.is_empty()).then_some(auto_id.as_str()),
                    ) else {
                        continue;
                    };
                    if key != target_key {
                        continue;
                    }
                    // 微信 4.x 不响应 SelectionItem 模式，直接向目标行中心投递异步点击消息；合成控件测试保留模式路径。
                    if !strict && select_element_via_pattern(&item) {
                        return true;
                    }
                    let item_rect = unsafe { item.CachedBoundingRectangle() }.unwrap_or_default();
                    if click_session_cell_client(hwnd, list_rect, item_rect) {
                        return true;
                    }
                    break;
                }
            }
            if Instant::now() >= deadline {
                return false;
            }
            sleep(Duration::from_millis(60));
        }
    }
}

fn wait_window_ready(hwnd: HWND, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        // SAFETY: 仅查询窗口可见与最小化状态。
        if unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() } {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        sleep(Duration::from_millis(40));
    }
}

/// 通过微信自己注册的 `weixin://` 协议恢复/置前主窗口；不直接改写托盘隐藏窗口的显示状态。
pub fn open_weixin_uri() -> bool {
    // SAFETY: 固定常量地址与操作名均为 NUL 结尾的静态宽字符串。
    let result =
        unsafe { ShellExecuteW(None, w!("open"), w!("weixin://"), None, None, SW_SHOWNORMAL) };
    result.0 as isize > 32
}

fn select_element_via_pattern(element: &IUIAutomationElement) -> bool {
    // SAFETY: 所有 Pattern 调用均在绑定了跨进程超时的 MTA 内执行，不调用「双击」DefaultAction 以免弹出第二个独立窗。
    unsafe {
        if let Ok(scroll) =
            element.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId)
        {
            let _ = scroll.ScrollIntoView();
        }
        if let Ok(sel) = element
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        {
            if sel.CurrentIsSelected().is_ok_and(|v| v.as_bool()) {
                return true;
            }
            if sel.Select().is_ok() && sel.CurrentIsSelected().is_ok_and(|v| v.as_bool()) {
                return true;
            }
        }
    }
    false
}

fn click_session_cell_client(hwnd: HWND, list_rect: RECT, item_rect: RECT) -> bool {
    // 将点击严格钳制在 session_list 与目标行交集中心，不动系统物理鼠标光标，也不触发任何列表外的控件。
    let left = item_rect.left.max(list_rect.left);
    let right = item_rect.right.min(list_rect.right);
    let top = item_rect.top.max(list_rect.top);
    let bottom = item_rect.bottom.min(list_rect.bottom);
    if right - left < 8 || bottom - top < 8 {
        return false;
    }
    let mut pt = POINT {
        x: left + (right - left) / 2,
        y: top + (bottom - top) / 2,
    };
    // SAFETY: 工作线程已启用 Per-Monitor-V2 DPI 感知，与 UIA 物理屏幕坐标一致；
    // 以 PostMessage 异步投递客户区点击消息，不像 SendMessage 那样阻塞自身或目标窗口。
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        if !ScreenToClient(hwnd, &mut pt).as_bool() {
            return false;
        }
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_err()
            || pt.x < 0
            || pt.y < 0
            || pt.x >= client.right
            || pt.y >= client.bottom
        {
            return false;
        }
        let (Ok(x), Ok(y)) = (u16::try_from(pt.x), u16::try_from(pt.y)) else {
            return false;
        };
        let lparam = LPARAM(((usize::from(y) << 16) | usize::from(x)) as isize);
        let post =
            |msg: u32, wparam: usize| PostMessageW(Some(hwnd), msg, WPARAM(wparam), lparam).is_ok();
        post(WM_MOUSEMOVE, 0) && post(WM_LBUTTONDOWN, 1) && post(WM_LBUTTONUP, 0)
    }
}

fn wake_window(hwnd: HWND) -> bool {
    // SAFETY: 激活前先确认窗口句柄存活。不向已最大化且非最小化窗口发 SW_RESTORE；
    // 不挂接目标/前台线程输入队列，避免目标繁忙时拖住或冻结其输入队列。
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let mut target_pid = 0;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut target_pid));
        if target_pid != 0 {
            let _ = AllowSetForegroundWindow(target_pid);
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else if !IsWindowVisible(hwnd).as_bool() {
            let cmd = if IsZoomed(hwnd).as_bool() {
                SW_SHOWMAXIMIZED
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(hwnd, cmd);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        IsWindow(Some(hwnd)).as_bool()
    }
}

fn list_peer_windows(pid: u32, main_hwnd: HWND, qt_only: bool) -> Vec<HWND> {
    if pid == 0 {
        return Vec::new();
    }
    struct PeerScan {
        pid: u32,
        main_hwnd: HWND,
        qt_only: bool,
        windows: Vec<HWND>,
    }

    unsafe extern "system" fn enum_peer(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 指向当前栈帧上的 PeerScan，仅收集同进程非主窗的可见或最小化顶层窗口。
        let scan = unsafe { &mut *(lparam.0 as *mut PeerScan) };
        if hwnd == scan.main_hwnd {
            return BOOL(1);
        }
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
                return BOOL(1);
            }
        }
        if scan.qt_only && !window_looks_like_qt_or_mmui(hwnd) {
            return BOOL(1);
        }
        let mut win_pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut win_pid)) };
        if win_pid == scan.pid && !is_window_cloaked(hwnd) {
            scan.windows.push(hwnd);
        }
        BOOL(1)
    }

    let mut scan = PeerScan {
        pid,
        main_hwnd,
        qt_only,
        windows: Vec::new(),
    };
    let _ = unsafe { EnumWindows(Some(enum_peer), LPARAM((&raw mut scan) as isize)) };
    scan.windows
}

fn find_peer_window_by_title(
    pid: u32,
    main_hwnd: HWND,
    expected_title: &str,
    qt_only: bool,
) -> Option<HWND> {
    list_peer_windows(pid, main_hwnd, qt_only)
        .into_iter()
        .find(|&h| window_title(h) == expected_title)
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: 读取窗口标题至固定栈缓冲区。
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn tree_open(ctx: &UiaContext, hwnd: HWND) -> bool {
    // SAFETY: 只读取顶层窗口控件的类名，受 UIA 超时保护。
    unsafe {
        let Ok(root) = ctx.uia.ElementFromHandle(hwnd) else {
            return false;
        };
        bstr(root.CurrentClassName()).starts_with("mmui::")
    }
}

fn poke_qt_accessibility(hwnd: HWND) {
    let mut obj: *mut c_void = ptr::null_mut();
    // SAFETY: 标准 MSAA OBJID_CLIENT 查询，用于触发 Qt 无障碍桥暴露 mmui 控件树，立即释放接口。
    unsafe {
        if !IsHungAppWindow(hwnd).as_bool()
            && AccessibleObjectFromWindow(hwnd, OBJID_CLIENT.0 as u32, &IAccessible::IID, &mut obj)
                .is_ok()
            && !obj.is_null()
        {
            let _ = IAccessible::from_abi(obj);
        }
    }
}

fn fetch_cached_items(
    ctx: &UiaContext,
    list: &IUIAutomationElement,
) -> Option<Vec<IUIAutomationElement>> {
    // SAFETY: 微信 4.x 会话项为 mmui::XTableView 的直接子元素，仅查 TreeScope_Children 防止空列表退化全树扫描。
    unsafe {
        let array = list
            .FindAllBuildCache(TreeScope_Children, &ctx.item_cond, &ctx.row_cache)
            .ok()?;
        collect_elements(&array)
    }
}

fn collect_elements(array: &IUIAutomationElementArray) -> Option<Vec<IUIAutomationElement>> {
    // SAFETY: 先读取数组长度并限制上限，再逐项复制同一 MTA 内的元素引用。
    unsafe {
        let len = array.Length().ok()?.clamp(0, 200);
        let mut out = Vec::with_capacity(len as usize);
        for i in 0..len {
            if let Ok(el) = array.GetElement(i) {
                out.push(el);
            }
        }
        Some(out)
    }
}

fn chat_session_cell(class: &str, auto_id: &str) -> bool {
    class == "mmui::ChatSessionCell" || auto_id.starts_with("session_item_")
}

fn session_items(
    items: Vec<IUIAutomationElement>,
    strict: bool,
    strong: bool,
) -> Vec<IUIAutomationElement> {
    if !strict {
        return items;
    }
    let cells: Vec<IUIAutomationElement> = items
        .iter()
        .filter(|item| {
            let class = bstr(unsafe { item.CachedClassName() });
            let auto_id = bstr(unsafe { item.CachedAutomationId() });
            chat_session_cell(&class, &auto_id)
        })
        .cloned()
        .collect();
    if !cells.is_empty() {
        cells
    } else if strong {
        // 明确的会话列表控件在缓存属性偶发缺失时保留原条目，避免误把真实会话列表过滤空。
        items
    } else {
        Vec::new()
    }
}

fn is_session_list(list: &IUIAutomationElement, strict: bool) -> bool {
    let auto_id = bstr(unsafe { list.CurrentAutomationId() });
    let name = bstr(unsafe { list.CurrentName() });
    let class = bstr(unsafe { list.CurrentClassName() });
    auto_id == "session_list" || name == "会话" || (!strict && class == "mmui::XTableView")
}

fn find_best_session_list(
    ctx: &UiaContext,
    root: &IUIAutomationElement,
    strict: bool,
) -> Option<(IUIAutomationElement, Vec<IUIAutomationElement>)> {
    // SAFETY: 在主窗口树下检索 List 控件，跳过右侧聊天正文气泡列表。
    let lists = unsafe { root.FindAll(TreeScope_Descendants, &ctx.list_cond) }.ok()?;
    let list_elements = collect_elements(&lists)?;

    let mut best: Option<(i32, IUIAutomationElement, Vec<IUIAutomationElement>)> = None;
    for list in list_elements {
        let list_auto_id = bstr(unsafe { list.CurrentAutomationId() });
        let list_class = bstr(unsafe { list.CurrentClassName() });
        if list_auto_id == "chat_message_list" || list_class == "mmui::RecyclerListView" {
            continue;
        }
        let list_name = bstr(unsafe { list.CurrentName() });
        let named_session = list_auto_id == "session_list"
            || list_name == "会话"
            || (!strict && list_class == "mmui::XTableView");

        let Some(items) = fetch_cached_items(ctx, &list) else {
            continue;
        };
        let items = session_items(items, strict, named_session);
        if items.is_empty() {
            continue;
        }

        if list_auto_id == "session_list" {
            return Some((list, items));
        }

        let mut multiline_or_cell = 0_i32;
        for item in &items {
            let name = bstr(unsafe { item.CachedName() });
            let class = bstr(unsafe { item.CachedClassName() });
            let auto_id = bstr(unsafe { item.CachedAutomationId() });
            if name.contains('\n') || chat_session_cell(&class, &auto_id) {
                multiline_or_cell += 1;
            }
        }
        if multiline_or_cell == 0 && !named_session {
            continue;
        }
        let score =
            (if named_session { 500 } else { 0 }) + multiline_or_cell * 10 + (items.len() as i32);
        if best
            .as_ref()
            .is_none_or(|(best_score, _, _)| score > *best_score)
        {
            best = Some((score, list, items));
        }
    }

    best.map(|(_, list, items)| (list, items))
}

fn parse_cached_items(items: &[IUIAutomationElement]) -> (Vec<ParsedSession>, Vec<RECT>) {
    let mut sessions = Vec::with_capacity(items.len());
    let mut rects = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let name = bstr(unsafe { item.CachedName() });
        if name.is_empty() {
            continue;
        }
        let auto_id = bstr(unsafe { item.CachedAutomationId() });
        let Some(mut parsed) = parse_session(
            &name,
            idx,
            (!auto_id.is_empty()).then_some(auto_id.as_str()),
        ) else {
            continue;
        };
        parsed.is_selected = cached_is_selected(item);
        let rect = unsafe { item.CachedBoundingRectangle() }.unwrap_or_default();
        sessions.push(parsed);
        rects.push(rect);
    }
    (sessions, rects)
}

fn current_window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: 读取当前窗口物理屏幕矩形，用于检测 UIA 采样期间窗口是否被拖动或缩放。
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
}

fn cached_is_selected(item: &IUIAutomationElement) -> bool {
    // SAFETY: 读取预先通过 CacheRequest 拉回本地的布尔属性。
    unsafe { item.GetCachedPropertyValue(UIA_SelectionItemIsSelectedPropertyId) }
        .ok()
        .is_some_and(|v| v.vt() == VT_BOOL && bool::try_from(&v) == Ok(true))
}

pub fn window_looks_like_qt_or_mmui(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    // SAFETY: 栈上读取类名，零堆分配匹配 Qt / mmui 前缀或子串，同时排除隐藏托盘消息窗与悬浮工具浮层。
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let slice = &buf[..len as usize];
    if contains_ascii_ignore_case_u16(slice, b"trayicon")
        || contains_ascii_ignore_case_u16(slice, b"messagewindow")
        || contains_ascii_ignore_case_u16(slice, b"toolsavebits")
    {
        return false;
    }
    contains_ascii_ignore_case_u16(slice, b"qt") || contains_ascii_ignore_case_u16(slice, b"mmui")
}

fn contains_ascii_ignore_case_u16(haystack: &[u16], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|win| {
        win.iter()
            .zip(needle.iter())
            .all(|(&c, &n)| u8::try_from(c).is_ok_and(|b| b.eq_ignore_ascii_case(&n)))
    })
}

fn discover_weixin_main_window(
    ctx: &UiaContext,
) -> Option<(HWND, u32, Option<IUIAutomationElement>)> {
    struct ScanContext {
        pids: HashMap<u32, bool>,
        candidates: Vec<(HWND, u32)>,
    }

    unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 指向当前栈帧上的 ScanContext。先过滤类名，最后才调用 OpenProcess。
        let scan = unsafe { &mut *(lparam.0 as *mut ScanContext) };
        if !window_looks_like_qt_or_mmui(hwnd) {
            return BOOL(1);
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != 0
            && *scan
                .pids
                .entry(pid)
                .or_insert_with(|| is_weixin_process(pid))
        {
            scan.candidates.push((hwnd, pid));
        }
        BOOL(1)
    }

    let mut scan = ScanContext {
        pids: HashMap::new(),
        candidates: Vec::new(),
    };
    // SAFETY: 同步枚举顶层窗口。
    let _ = unsafe { EnumWindows(Some(enum_window), LPARAM((&raw mut scan) as isize)) };

    type FallbackCandidate = ((bool, bool, bool), HWND, u32, Option<IUIAutomationElement>);
    let mut fallback: Option<FallbackCandidate> = None;
    let mut main_fallback: Option<(HWND, u32, Option<IUIAutomationElement>)> = None;
    let mut consider_fallback =
        |rank: (bool, bool, bool), hwnd: HWND, pid: u32, list: Option<IUIAutomationElement>| {
            if fallback.as_ref().is_none_or(|(best, ..)| rank > *best) {
                fallback = Some((rank, hwnd, pid, list));
            }
        };
    for (hwnd, pid) in scan.candidates {
        if is_window_cloaked(hwnd) || unsafe { IsHungAppWindow(hwnd).as_bool() } {
            continue;
        }
        let visible_or_iconic =
            unsafe { IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() };
        let large_shell = normal_window_size(hwnd).is_some_and(|(w, h)| w >= 500 && h >= 350);

        if visible_or_iconic || large_shell {
            poke_qt_accessibility(hwnd);
            if let Ok(root) = unsafe { ctx.uia.ElementFromHandle(hwnd) } {
                let uia_class = bstr(unsafe { root.CurrentClassName() });
                let title = window_title(hwnd);
                if title.contains("朋友圈") || title.eq_ignore_ascii_case("Moments") {
                    continue;
                }
                let list = find_best_session_list(ctx, &root, true).map(|(l, _)| l);
                if uia_class == "mmui::MainWindow" {
                    if list.is_some() {
                        return Some((hwnd, pid, list));
                    }
                    if main_fallback.is_none() {
                        main_fallback = Some((hwnd, pid, list));
                    }
                    continue;
                }
                let non_main_mmui = uia_class.starts_with("mmui::");
                if !non_main_mmui && (large_shell || list.is_some()) {
                    consider_fallback(
                        (list.is_some(), visible_or_iconic, large_shell),
                        hwnd,
                        pid,
                        list,
                    );
                }
            } else if large_shell {
                consider_fallback((false, visible_or_iconic, true), hwnd, pid, None);
            }
        }
    }
    if let Some(main) = main_fallback {
        return Some(main);
    }
    fallback.map(|(_, hwnd, pid, list)| (hwnd, pid, list))
}

pub(crate) fn is_weixin_process(pid: u32) -> bool {
    // SAFETY: 以最低查询权限打开进程句柄，Owned 在离开作用域时关闭句柄。
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let handle = Owned::new(handle);
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        if QueryFullProcessImageNameW(
            *handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_err()
            || len == 0
        {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/'])
            .next()
            .is_some_and(|file| file.eq_ignore_ascii_case(WEIXIN_EXE))
    }
}

pub(crate) fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: 读取 DWM 4 字节整数属性。
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

fn normal_window_size(hwnd: HWND) -> Option<(i32, i32)> {
    let mut wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: 读取还原态尺寸，最小化到任务栏时仍能得到主窗真实宽高。
    if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_ok() {
        let r = wp.rcNormalPosition;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    (w > 0 && h > 0).then_some((w, h))
}

fn local_clock_minutes() -> Option<u16> {
    // SAFETY: GetLocalTime 只向本地栈结构写入系统当前时间。
    let st = unsafe { GetLocalTime() };
    (st.wHour < 24 && st.wMinute < 60).then_some(st.wHour * 60 + st.wMinute)
}

fn bstr(res: Result<BSTR>) -> String {
    res.map(|b| b.to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_chat_session_cells_are_accepted_for_weixin_lists() {
        assert!(chat_session_cell("mmui::ChatSessionCell", ""));
        assert!(chat_session_cell("", "session_item_wxid_demo"));
        assert!(!chat_session_cell("mmui::SnsFeedCell", "sns_post_1"));
        assert!(!chat_session_cell("mmui::XTableView", ""));
    }
    use super::*;
    use std::{sync::mpsc, thread};
    use windows::{
        Win32::{
            Foundation::{LRESULT, WPARAM},
            UI::{
                HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
                WindowsAndMessaging::*,
            },
        },
        core::w,
    };

    fn encode_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn test_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    #[test]
    fn uia_monitor_batches_session_updates_and_selects_row_via_pattern() {
        let (tx, rx) = mpsc::channel();
        let ui_thread = thread::spawn(move || {
            // SAFETY: 仅在本测试线程内创建屏幕外的无焦点窗口和标准 LISTBOX 控件。
            unsafe {
                let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let class_name = w!("IslandWechatTestShell");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(test_wnd_proc),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
                let shell = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class_name,
                    w!("SyntheticWeixinShell"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    -3000,
                    -3000,
                    640,
                    480,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let list = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("LISTBOX"),
                    w!("会话"),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(LBS_NOTIFY as u32),
                    0,
                    0,
                    280,
                    460,
                    Some(shell),
                    None,
                    None,
                    None,
                )
                .unwrap();

                let row0 = encode_wide("小林\n[1条]\n早安\n10:40");
                let row1 = encode_wide("周末骑行群\n[2条] [有人@我] 阿远: 八点集合\n10:41");
                SendMessageW(
                    list,
                    LB_ADDSTRING,
                    Some(WPARAM(0)),
                    Some(LPARAM(row0.as_ptr() as isize)),
                );
                SendMessageW(
                    list,
                    LB_ADDSTRING,
                    Some(WPARAM(0)),
                    Some(LPARAM(row1.as_ptr() as isize)),
                );

                tx.send((shell.0 as usize, list.0 as usize)).unwrap();

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    if msg.message == WM_CLOSE {
                        break;
                    }
                    DispatchMessageW(&msg);
                }
                DestroyWindow(list).unwrap();
                DestroyWindow(shell).unwrap();
            }
        });

        let (shell_raw, list_raw) = rx.recv().unwrap();
        let shell = HWND(shell_raw as _);
        let list = HWND(list_raw as _);

        let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let _apt = Apartment::new().unwrap();
        let ctx = UiaContext::new().unwrap();
        let mut monitor = Monitor::new(TargetFilter::Window(shell));
        let t0 = Instant::now();

        assert!(monitor.poll(&ctx, t0).0.is_empty());

        let updated = encode_wide("小林\n[2条]\n明天一起去骑车吗？\n10:42");
        unsafe {
            SendMessageW(list, LB_DELETESTRING, Some(WPARAM(0)), Some(LPARAM(0)));
            SendMessageW(
                list,
                LB_INSERTSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(updated.as_ptr() as isize)),
            );
        }
        let (b1, _) = monitor.poll(&ctx, t0 + Duration::from_secs(1));
        assert_eq!(b1.added.len(), 1);
        assert_eq!(b1.added[0].id, "小林");
        assert_eq!(b1.added[0].body, "明天一起去骑车吗？");
        assert_eq!(b1.added[0].unread, 2);

        let standalone = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("IslandWechatTestShell"),
                w!("小林"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_MINIMIZE,
                -3000,
                -3000,
                420,
                360,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        unsafe {
            let _ = ShowWindow(shell, SW_MINIMIZE);
        }
        assert!(unsafe { IsIconic(shell).as_bool() });
        assert!(unsafe { IsIconic(standalone).as_bool() });
        // 独立聊天窗存在时，仅唤醒目标独立聊天窗，主窗口保持最小化不双开。
        assert!(monitor.activate_with(&ctx, "小林", false));
        assert!(unsafe { IsIconic(shell).as_bool() });
        assert!(unsafe { !IsIconic(standalone).as_bool() });
        unsafe {
            DestroyWindow(standalone).unwrap();
        }

        // 无独立聊天窗时，原地选中列表项并仅唤醒主窗口。
        assert!(monitor.activate_with(&ctx, "周末骑行群", false));
        assert!(unsafe { !IsIconic(shell).as_bool() });
        let selected =
            unsafe { SendMessageW(list, LB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert_eq!(selected.0, 1);

        assert!(monitor.activate_with(&ctx, "已滚出首屏的联系人", false));

        unsafe {
            PostMessageW(Some(shell), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        ui_thread.join().unwrap();
    }
}
