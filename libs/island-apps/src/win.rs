//! Windows 应用身份（AUMID）校验、窗口焦点识别、唤醒启动与 AppsFolder 图标提取。

use crate::png::hbitmap_to_png;
use std::{collections::HashMap, ffi::c_void, mem::size_of, path::Path};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS, HWND, LPARAM, PROPERTYKEY, SIZE},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::DeleteObject,
        },
        Storage::Packaging::Appx::GetApplicationUserModelId,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance,
                CoInitializeEx, CoTaskMemFree, CoUninitialize,
                StructuredStorage::PropVariantToStringAlloc,
            },
            Threading::{
                AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            Shell::{
                AO_NONE, ApplicationActivationManager, FOLDERID_AppsFolder,
                IApplicationActivationManager, IShellItem, IShellItemImageFactory,
                KF_FLAG_DONT_VERIFY,
                PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
                SEE_MASK_FLAG_NO_UI, SHCreateItemInKnownFolder, SHELLEXECUTEINFOW,
                SIGDN_NORMALDISPLAY, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT,
                ShellExecuteExW,
            },
            WindowsAndMessaging::{
                ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GW_OWNER,
                GWL_EXSTYLE, GWL_STYLE, GetForegroundWindow, GetWindow, GetWindowLongW,
                GetWindowPlacement, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow,
                IsWindowVisible, SW_RESTORE, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
                WINDOWPLACEMENT, WS_DISABLED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            },
        },
    },
    core::{BOOL, GUID, Interface, PCWSTR, PWSTR, w},
};

const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivateOutcome {
    Window,
    Launched,
    None,
}

#[derive(Debug, Clone)]
pub struct ResolvedApp {
    pub source: String,
    pub name: Option<String>,
    pub icon: Option<Vec<u8>>,
}

pub fn validate_aumid(source: &str) -> bool {
    let trimmed = source.trim();
    if trimmed.is_empty() || trimmed.len() > 256 || trimmed != source {
        return false;
    }
    if source.starts_with(['-', '/', '\\']) || source.contains("..") || source.contains("://") {
        return false;
    }
    !source
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '|' | '<' | '>' | '*' | '?'))
}

struct EnsureCom(bool);

impl EnsureCom {
    fn enter() -> Self {
        // SAFETY: 若当前线程尚未初始化 COM 则临时进入 MTA；已处于 STA/MTA 时不会错误反初始化。
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for EnsureCom {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 仅与本次成功的 CoInitializeEx 配对。
            unsafe { CoUninitialize() };
        }
    }
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_generic_token(token: &str) -> bool {
    matches!(
        token,
        "app"
            | "apps"
            | "application"
            | "client"
            | "com"
            | "org"
            | "net"
            | "io"
            | "cn"
            | "exe"
            | "desktop"
            | "windows"
            | "microsoft"
            | "squirrel"
            | "release"
            | "main"
            | "launcher"
            | "explorer"
            | "systemsettings"
            | "applicationframehost"
            | "shellexperiencehost"
            | "searchhost"
            | "runtimebroker"
            | "svchost"
            | "dllhost"
    )
}

fn candidate_stems(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let tail = source.rsplit(['\\', '/']).next().unwrap_or(source);
    let no_exe = tail
        .strip_suffix(".exe")
        .or_else(|| tail.strip_suffix(".EXE"))
        .unwrap_or(tail);
    if source.contains(['\\', '/']) {
        let lower = no_exe.to_ascii_lowercase();
        if lower.len() >= 2 && !is_generic_token(&lower) {
            out.push(lower);
        }
        return out;
    }

    let base = no_exe.split('!').next().unwrap_or(no_exe);
    let base = base.split('_').next().unwrap_or(base);
    let whole = base.to_ascii_lowercase();
    if whole.len() >= 2 && !whole.contains('.') && !is_generic_token(&whole) {
        out.push(whole);
        return out;
    }
    // 仅取最右侧第一个非通用产品词干（及其去除 desktop 的主干），避免把厂商前缀放入候选造成同厂其他进程误匹配。
    for part in base.rsplit('.') {
        let lower = part.to_ascii_lowercase();
        if lower.len() >= 3 && !is_generic_token(&lower) {
            out.push(lower.clone());
            if let Some(stripped) = lower.strip_suffix("desktop")
                && stripped.len() >= 3
                && !is_generic_token(stripped)
            {
                out.push(stripped.to_owned());
            }
            break;
        }
    }
    out
}

pub fn matches_source(
    source: &str,
    app_name: Option<&str>,
    win_aumid: Option<&str>,
    proc_aumid: Option<&str>,
    exe_stem: Option<&str>,
) -> bool {
    if !validate_aumid(source) {
        return false;
    }
    let aumid_eq = |candidate: &str| {
        if candidate.eq_ignore_ascii_case(source) {
            return true;
        }
        if let (Some((s_pkg, _)), Some((c_pkg, _))) =
            (source.split_once('!'), candidate.split_once('!'))
        {
            return !s_pkg.is_empty() && s_pkg.eq_ignore_ascii_case(c_pkg);
        }
        false
    };

    if win_aumid.is_some_and(aumid_eq) || proc_aumid.is_some_and(aumid_eq) {
        return true;
    }

    let Some(exe) = exe_stem.map(str::trim).filter(|s| s.len() >= 2) else {
        return false;
    };
    let exe_lower = exe.to_ascii_lowercase();
    if is_generic_token(&exe_lower) {
        return false;
    }
    if candidate_stems(source)
        .iter()
        .any(|stem| stem == &exe_lower)
    {
        return true;
    }
    if let Some(name) = app_name.map(str::trim).filter(|s| s.len() >= 3)
        && name.eq_ignore_ascii_case(&exe_lower)
    {
        return true;
    }
    false
}

fn window_aumid(hwnd: HWND) -> Option<String> {
    // SAFETY: SHGetPropertyStoreForWindow 查询窗口自身属性表，返回的字符串由 CoTaskMemFree 配对释放。
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let prop = store.GetValue(&PKEY_APPUSERMODEL_ID).ok()?;
        let raw = PropVariantToStringAlloc(&prop).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast::<c_void>()));
        text.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
    }
}

fn process_identity(pid: u32) -> (Option<String>, Option<String>) {
    if pid == 0 {
        return (None, None);
    }
    // SAFETY: 仅以最小只读权限打开进程查询包身份和可执行文件名，句柄在本函数内关闭。
    unsafe {
        let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (None, None);
        };
        let mut aumid_len = 0u32;
        let _ = GetApplicationUserModelId(proc, &mut aumid_len, None);
        let aumid = if (1..=512).contains(&aumid_len) {
            let mut buf = vec![0u16; aumid_len as usize];
            if GetApplicationUserModelId(proc, &mut aumid_len, Some(PWSTR(buf.as_mut_ptr())))
                == ERROR_SUCCESS
            {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                Some(String::from_utf16_lossy(&buf[..len]))
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        } else {
            None
        };

        let mut path_buf = [0u16; 1024];
        let mut path_len = path_buf.len() as u32;
        let exe_stem = if QueryFullProcessImageNameW(
            proc,
            PROCESS_NAME_WIN32,
            PWSTR(path_buf.as_mut_ptr()),
            &mut path_len,
        )
        .is_ok()
            && path_len > 0
        {
            let full = String::from_utf16_lossy(&path_buf[..path_len as usize]);
            Path::new(&full)
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_owned)
        } else {
            None
        };
        let _ = CloseHandle(proc);
        (aumid, exe_stem)
    }
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: DWMWA_CLOAKED 读取单个 u32 标志。
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

fn is_usable_top_window(hwnd: HWND) -> bool {
    // SAFETY: 只读检查顶层窗口可见性、样式与正常尺寸，跳过工具窗、挂起窗与虚拟桌面隐藏窗。
    unsafe {
        if hwnd.is_invalid()
            || !IsWindow(Some(hwnd)).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
            || IsHungAppWindow(hwnd).as_bool()
        {
            return false;
        }
        if !GetWindow(hwnd, GW_OWNER).unwrap_or_default().is_invalid() {
            return false;
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (style & WS_DISABLED.0) != 0
            || (ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)) != 0
        {
            return false;
        }
        if is_cloaked(hwnd) {
            return false;
        }
        let mut wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(hwnd, &mut wp).is_err() {
            return false;
        }
        let width = wp.rcNormalPosition.right - wp.rcNormalPosition.left;
        let height = wp.rcNormalPosition.bottom - wp.rcNormalPosition.top;
        width >= 200 && height >= 160
    }
}

pub fn is_foreground(source: &str, app_name: Option<&str>) -> bool {
    if !validate_aumid(source) {
        return false;
    }
    let _com = EnsureCom::enter();
    // SAFETY: 读取当前前台窗口句柄并核对可见状态与进程身份。
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid()
            || !IsWindowVisible(fg).as_bool()
            || IsIconic(fg).as_bool()
            || is_cloaked(fg)
        {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        let win_id = window_aumid(fg);
        let (proc_id, exe_stem) = process_identity(pid);
        matches_source(
            source,
            app_name,
            win_id.as_deref(),
            proc_id.as_deref(),
            exe_stem.as_deref(),
        )
    }
}

struct WindowSearch<'a> {
    source: &'a str,
    app_name: Option<&'a str>,
    cache: HashMap<u32, (Option<String>, Option<String>)>,
    usable_scanned: usize,
    active_hit: Option<(HWND, u32)>,
    iconic_fallback: Option<(HWND, u32)>,
}

unsafe extern "system" fn enum_top_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam 在同步 EnumWindows 期间指向当前栈帧上的 WindowSearch。
    let search = unsafe { &mut *(lparam.0 as *mut WindowSearch<'_>) };
    if !is_usable_top_window(hwnd) {
        return BOOL(1);
    }
    search.usable_scanned += 1;
    let mut pid = 0u32;
    // SAFETY: 查询可见顶层窗口的所属进程 ID。
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid != 0 {
        let win_id = window_aumid(hwnd);
        let (proc_id, exe_stem) = search
            .cache
            .entry(pid)
            .or_insert_with(|| process_identity(pid));
        if matches_source(
            search.source,
            search.app_name,
            win_id.as_deref(),
            proc_id.as_deref(),
            exe_stem.as_deref(),
        ) {
            // SAFETY: 优先命中非最小化窗口并立即终止枚举。
            if unsafe { !IsIconic(hwnd).as_bool() } {
                search.active_hit = Some((hwnd, pid));
                return BOOL(0);
            }
            if search.iconic_fallback.is_none() {
                search.iconic_fallback = Some((hwnd, pid));
            }
        }
    }
    BOOL::from(search.usable_scanned < 256)
}

fn find_matching_window(source: &str, app_name: Option<&str>) -> Option<(HWND, u32)> {
    let mut search = WindowSearch {
        source,
        app_name,
        cache: HashMap::new(),
        usable_scanned: 0,
        active_hit: None,
        iconic_fallback: None,
    };
    // SAFETY: EnumWindows 按 Z 序自顶向下同步回调，不因隐藏 IME 窗耗尽配额。
    unsafe {
        let _ = EnumWindows(Some(enum_top_window), LPARAM((&raw mut search) as isize));
    }
    search.active_hit.or(search.iconic_fallback)
}

fn raise_window(hwnd: HWND, pid: u32) -> bool {
    // SAFETY: 移交前台激活权并在必要时短暂挂载输入线程后立即解绑。
    unsafe {
        if hwnd.is_invalid() || !IsWindow(Some(hwnd)).as_bool() || IsHungAppWindow(hwnd).as_bool() {
            return false;
        }
        let _ = AllowSetForegroundWindow(pid);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if GetForegroundWindow() == hwnd {
            return true;
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return true;
        }
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_invalid() && !IsHungAppWindow(fg).as_bool() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
        GetForegroundWindow() == hwnd
    }
}

fn launch_by_aumid(source: &str) -> bool {
    let wide = wide_null(source);
    // SAFETY: 先尝试 COM ApplicationActivationManager 按注册 AUMID 激活。
    unsafe {
        if let Ok(mgr) = CoCreateInstance::<_, IApplicationActivationManager>(
            &ApplicationActivationManager,
            None,
            CLSCTX_LOCAL_SERVER | CLSCTX_INPROC_SERVER,
        ) && let Ok(pid) =
            mgr.ActivateApplication(PCWSTR(wide.as_ptr()), PCWSTR::null(), AO_NONE)
        {
            if pid != 0 {
                let _ = AllowSetForegroundWindow(pid);
            }
            return true;
        }
    }

    // 回退到 shell:AppsFolder\<AUMID> 虚拟命名空间；不加 SEE_MASK_NOASYNC，允许 Shell 自行在后台 STA 线程分派动词，不阻塞插件 MTA 泵。
    let target = wide_null(&format!("shell:AppsFolder\\{source}"));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(target.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: ShellExecuteExW 返回前同步拷贝 lpVerb 与 lpFile 字符串，已屏蔽错误弹窗。
    unsafe { ShellExecuteExW(&mut info).is_ok() }
}

pub fn activate(source: &str, app_name: Option<&str>) -> ActivateOutcome {
    if !validate_aumid(source) {
        return ActivateOutcome::None;
    }
    let _com = EnsureCom::enter();
    // SAFETY: 允许接收前台焦点移交。
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    if let Some((hwnd, pid)) = find_matching_window(source, app_name)
        && raise_window(hwnd, pid)
    {
        return ActivateOutcome::Window;
    }
    if launch_by_aumid(source) {
        ActivateOutcome::Launched
    } else {
        ActivateOutcome::None
    }
}

pub fn open_notification_settings() -> bool {
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: w!("ms-settings:notifications"),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: 固定打开系统通知设置 URI，不接收外部参数。
    unsafe { ShellExecuteExW(&mut info).is_ok() }
}

pub fn resolve_shell_app(source: &str) -> ResolvedApp {
    if !validate_aumid(source) {
        return ResolvedApp {
            source: source.to_owned(),
            name: None,
            icon: None,
        };
    }
    let wide = wide_null(source);
    // SAFETY: 在工作线程已初始化的 STA COM 套间内查询 FOLDERID_AppsFolder 项并立即释放位图与字符串内存。
    unsafe {
        let Ok(item) = SHCreateItemInKnownFolder::<_, IShellItem>(
            &FOLDERID_AppsFolder,
            KF_FLAG_DONT_VERIFY,
            PCWSTR(wide.as_ptr()),
        ) else {
            return ResolvedApp {
                source: source.to_owned(),
                name: None,
                icon: None,
            };
        };

        let name = item
            .GetDisplayName(SIGDN_NORMALDISPLAY)
            .ok()
            .and_then(|raw| {
                let text = raw.to_string().ok();
                CoTaskMemFree(Some(raw.0.cast::<c_void>()));
                text.map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(source))
            });

        let icon = item
            .cast::<IShellItemImageFactory>()
            .ok()
            .and_then(|factory| {
                let size = SIZE { cx: 64, cy: 64 };
                factory
                    .GetImage(size, SIIGBF_BIGGERSIZEOK | SIIGBF_ICONONLY)
                    .or_else(|_| factory.GetImage(size, SIIGBF_RESIZETOFIT))
                    .ok()
            })
            .and_then(|bitmap| {
                let png = hbitmap_to_png(bitmap);
                let _ = DeleteObject(bitmap.into());
                png
            });

        ResolvedApp {
            source: source.to_owned(),
            name,
            icon,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_safe_aumids_and_rejects_injections() {
        assert!(validate_aumid("MSEdge"));
        assert!(validate_aumid(
            "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"
        ));
        assert!(validate_aumid("com.squirrel.Teams.Teams"));
        assert!(validate_aumid(
            r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe"
        ));

        assert!(!validate_aumid(""));
        assert!(!validate_aumid(" MSEdge "));
        assert!(!validate_aumid("-flag"));
        assert!(!validate_aumid("/cmd"));
        assert!(!validate_aumid(r"\\server\share\app.exe"));
        assert!(!validate_aumid("Microsoft.*"));
        assert!(!validate_aumid("../evil"));
        assert!(!validate_aumid("https://example.com"));
        assert!(!validate_aumid("ms-settings://bad"));
        assert!(!validate_aumid("bad\nline"));
    }

    #[test]
    fn matches_uwp_squirrel_knownfolder_and_win32_sources_accurately() {
        // UWP 同包族不同入口匹配
        assert!(matches_source(
            "Microsoft.Todos_8wekyb3d8bbwe!App",
            Some("Microsoft To Do"),
            None,
            Some("Microsoft.Todos_8wekyb3d8bbwe!Main"),
            Some("Todo"),
        ));
        // 窗口级 PKEY_AppUserModel_ID 精确匹配
        assert!(matches_source(
            "com.squirrel.slack.slack",
            Some("Slack"),
            Some("com.squirrel.slack.slack"),
            None,
            Some("slack"),
        ));
        // KnownFolder GUID + 可执行文件名匹配
        assert!(matches_source(
            r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe",
            Some("记事本"),
            None,
            None,
            Some("notepad"),
        ));
        // Desktop 后缀桌面客户端匹配
        assert!(matches_source(
            "Telegram.TelegramDesktop",
            Some("Telegram Desktop"),
            None,
            None,
            Some("Telegram"),
        ));
        // 通用词不能误匹配无关进程
        assert!(!matches_source(
            "Microsoft.Todos_8wekyb3d8bbwe!App",
            Some("Microsoft To Do"),
            None,
            None,
            Some("explorer"),
        ));
        assert!(!matches_source(
            "com.example.Launcher",
            Some("Launcher"),
            None,
            None,
            Some("explorer"),
        ));
        assert!(!matches_source(
            "Explorer.FileTransfer",
            Some("文件传输"),
            None,
            None,
            Some("explorer"),
        ));
        assert!(!matches_source(
            "JetBrains.Rider",
            Some("Rider"),
            None,
            None,
            Some("jetbrains"),
        ));
    }
}
