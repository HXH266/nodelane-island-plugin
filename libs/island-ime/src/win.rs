//! Windows 前台焦点识别、IMM32 / TSF 输入法状态读取、切换与名称缓存。

use std::{collections::HashMap, mem::size_of, sync::Mutex};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        Globalization::LCIDToLocaleName,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Registry::{
                HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
                RegQueryValueExW,
            },
            Threading::GetCurrentProcessId,
        },
        UI::{
            Input::{
                Ime::{ImmGetDefaultIMEWnd, ImmGetDescriptionW},
                KeyboardAndMouse::{
                    GetKeyState, GetKeyboardLayout, GetKeyboardLayoutList, HKL, INPUT, INPUT_0,
                    INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
                    VK_CAPITAL,
                },
            },
            Shell::{
                SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHLoadIndirectString,
                ShellExecuteExW,
            },
            TextServices::{
                CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD,
                ITfInputProcessorProfileMgr, ITfInputProcessorProfiles, TF_INPUTPROCESSORPROFILE,
                TF_PROFILETYPE_INPUTPROCESSOR,
            },
            WindowsAndMessaging::{
                GA_ROOT, GUITHREADINFO, GetAncestor, GetClassNameW, GetForegroundWindow,
                GetGUIThreadInfo, GetWindowThreadProcessId, IsWindow, MSG, PM_NOREMOVE,
                PeekMessageW, PostMessageW, SMTO_ABORTIFHUNG, SMTO_BLOCK, SW_SHOWNORMAL,
                SendMessageTimeoutW, WM_APP, WM_IME_CONTROL, WM_INPUTLANGCHANGEREQUEST,
                WM_KEYFIRST, WM_KEYLAST,
            },
        },
    },
    core::{Interface, PCWSTR, PWSTR, w},
};

const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_SETCONVERSIONMODE: usize = 0x0002;
const IMC_GETOPENSTATUS: usize = 0x0005;
const IMC_SETOPENSTATUS: usize = 0x0006;

pub const WM_ENSURE_ZH: u32 = WM_APP + 2;
pub const IME_CMODE_NATIVE: u32 = 0x0001;
pub const IME_CMODE_FULLSHAPE: u32 = 0x0008;
pub const IME_CMODE_NOCONVERSION: u32 = 0x0100;
pub const IME_CMODE_SYMBOL: u32 = 0x0400;

const LANG_CHINESE: u16 = 0x04;
const LANG_ENGLISH: u16 = 0x09;
const CLSID_WETYPE: u128 = 0x86598fb9_66a2_463e_b9c2_aeb906d477ad;
type TsfKey = (u128, u128, u16);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub chinese: bool,
    pub caps_lock: bool,
    pub full_shape: bool,
    pub chinese_punctuation: bool,
    pub controllable: bool,
    pub convertible: bool,
    pub lang: String,
    pub name: String,
    pub window: usize,
}

#[derive(Default)]
pub struct Tracker {
    /// 最近一次非本进程（灵动岛自身）的 `(focus_hwnd, root_hwnd)`。
    last_external: (usize, usize),
    /// 当前活跃后台监听窗口句柄，供异步布局切换请求跟进对账。
    pub sink_hwnd: usize,
    /// 手动切换写入的乐观基线，供后台监听线程同步 `Notifier::last`。
    pub manual_baseline: Option<Snapshot>,
    /// STA 监听线程维护的活跃 TSF 输入法，供插件线程免 COM 读取。
    active_tsf: Option<TsfKey>,
    tsf_cache: HashMap<TsfKey, String>,
    layout_cache: HashMap<usize, String>,
}

pub type SharedState = Mutex<Tracker>;

/// 由 STA 监听线程持久复用的 TSF COM 客户端，避免重复 `CoCreateInstance`。
pub struct TsfClient {
    profiles: ITfInputProcessorProfiles,
    mgr: ITfInputProcessorProfileMgr,
}

impl TsfClient {
    pub fn new_in_sta() -> Option<Self> {
        unsafe {
            let profiles: ITfInputProcessorProfiles =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)
                    .ok()?;
            let mgr: ITfInputProcessorProfileMgr = profiles.cast().ok()?;
            Some(Self { profiles, mgr })
        }
    }

    pub fn resolve_active(&self, tracker: &mut Tracker, lang_id: u16) -> Option<String> {
        let mut p = TF_INPUTPROCESSORPROFILE::default();
        unsafe {
            self.mgr
                .GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut p)
                .ok()?;
        }
        if p.dwProfileType != TF_PROFILETYPE_INPUTPROCESSOR || p.langid != lang_id {
            return None;
        }
        let key = (p.clsid.to_u128(), p.guidProfile.to_u128(), p.langid);
        tracker.active_tsf = Some(key);
        if let Some(hit) = tracker.tsf_cache.get(&key) {
            return Some(hit.clone());
        }
        let bstr = unsafe {
            self.profiles
                .GetLanguageProfileDescription(&p.clsid, p.langid, &p.guidProfile)
                .ok()?
        };
        let raw = bstr.to_string();
        let name = (!raw.trim().is_empty()).then(|| normalize_ime_name(&raw, lang_id))?;
        if tracker.tsf_cache.len() >= 32 {
            tracker.tsf_cache.clear();
        }
        tracker.tsf_cache.insert(key, name.clone());
        Some(name)
    }
}

pub fn is_chinese_lang(lang_id: u16) -> bool {
    (lang_id & 0x03FF) == LANG_CHINESE
}

pub fn is_english_lang(lang_id: u16) -> bool {
    (lang_id & 0x03FF) == LANG_ENGLISH
}

fn decode_flags(
    lang_id: u16,
    ime_present: bool,
    ime_open: bool,
    conv: u32,
    has_zh_layout: bool,
    clsid: Option<u128>,
) -> (bool, bool, bool, bool, bool) {
    let allowed = ime_present && (conv & IME_CMODE_NOCONVERSION) == 0;
    let zh_layout = is_chinese_lang(lang_id);
    let convertible = zh_layout && allowed;
    let controllable = if zh_layout {
        allowed
    } else {
        allowed && has_zh_layout
    };
    if !allowed || !ime_open {
        return (false, false, false, controllable, convertible);
    }
    (
        // 微信输入法只翻转开关，原生位可能固定为 0 或 1；微软拼音等仍须检查原生位。
        zh_layout && (clsid == Some(CLSID_WETYPE) || conv & IME_CMODE_NATIVE != 0),
        (conv & IME_CMODE_FULLSHAPE) != 0,
        (conv & IME_CMODE_SYMBOL) != 0,
        controllable,
        convertible,
    )
}

fn compute_toggled_mode(
    open: bool,
    conv: u32,
    want_chinese: bool,
    clsid: Option<u128>,
) -> (bool, Option<u32>) {
    // 微信输入法只写开关，保留窗口当前的转换码。
    if clsid == Some(CLSID_WETYPE) {
        return (want_chinese, None);
    }
    let clean = conv & !IME_CMODE_NOCONVERSION;
    if want_chinese {
        (true, Some(clean | IME_CMODE_NATIVE))
    } else {
        (open, Some(clean & !IME_CMODE_NATIVE))
    }
}

pub fn compute_toggled_bit(conv: u32, bit: u32, target: Option<bool>) -> u32 {
    match target {
        Some(true) => conv | bit,
        Some(false) => conv & !bit,
        None => conv ^ bit,
    }
}

pub fn lang_tag(lang_id: u16) -> String {
    let mut buf = [0u16; 85];
    let len = unsafe { LCIDToLocaleName(u32::from(lang_id), Some(&mut buf), 0) };
    if len > 1 {
        return String::from_utf16_lossy(&buf[..(len as usize - 1)]);
    }
    if is_chinese_lang(lang_id) {
        "zh-CN"
    } else {
        "en-US"
    }
    .into()
}

pub fn normalize_ime_name(raw: &str, lang_id: u16) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return fallback_name(lang_id).into();
    }
    match s.to_ascii_lowercase().as_str() {
        "microsoft pinyin" => "微软拼音".into(),
        "microsoft wubi" => "微软五笔".into(),
        "microsoft bopomofo" => "微软注音".into(),
        "microsoft changjie" | "microsoft cangjie" => "微软仓颉".into(),
        "microsoft quick" => "微软速成".into(),
        "us" | "united states-english" | "english (united states)" | "美国英语" => {
            "美式键盘".into()
        }
        "united kingdom" | "english (united kingdom)" | "英国英语" => "英式键盘".into(),
        _ => s.into(),
    }
}

fn fallback_name(lang_id: u16) -> &'static str {
    match lang_id {
        0x0404 | 0x0C04 | 0x1404 => "繁体中文输入法",
        0x0809 => "英式键盘",
        0x0411 => "日语输入法",
        0x0412 => "韩语输入法",
        _ if is_chinese_lang(lang_id) => "中文输入法",
        _ if is_english_lang(lang_id) => "美式键盘",
        _ => "系统键盘",
    }
}

fn is_edit_control(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut buf = [0u16; 16];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    len == 4
        && buf[..4]
            .iter()
            .zip("Edit".encode_utf16())
            .all(|(&a, b)| (a as u8).eq_ignore_ascii_case(&(b as u8)))
}

fn root_of(hwnd: HWND) -> HWND {
    if hwnd.is_invalid() {
        return HWND::default();
    }
    let r = unsafe { GetAncestor(hwnd, GA_ROOT) };
    if r.is_invalid() { hwnd } else { r }
}

fn resolve_target(shared: &SharedState) -> (HWND, HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let _ = GetGUIThreadInfo(0, &mut gui);
        let focus = if !gui.hwndFocus.is_invalid() {
            gui.hwndFocus
        } else if !gui.hwndActive.is_invalid() {
            gui.hwndActive
        } else {
            fg
        };
        let root = if !fg.is_invalid() { fg } else { root_of(focus) };

        let mut pid = 0u32;
        if !root.is_invalid() {
            GetWindowThreadProcessId(root, Some(&mut pid));
        }
        let mut tracker = shared.lock().unwrap();
        if pid == GetCurrentProcessId() {
            if !is_edit_control(focus) {
                let (pf, pr) = (
                    HWND(tracker.last_external.0 as *mut _),
                    HWND(tracker.last_external.1 as *mut _),
                );
                if !pf.is_invalid() && IsWindow(Some(pf)).as_bool() {
                    return (pf, root_of(pf));
                }
                if !pr.is_invalid() && IsWindow(Some(pr)).as_bool() {
                    return (pr, pr);
                }
            }
        } else if !root.is_invalid() && IsWindow(Some(root)).as_bool() {
            let valid_focus = if !focus.is_invalid() && IsWindow(Some(focus)).as_bool() {
                focus
            } else {
                root
            };
            tracker.last_external = (valid_focus.0 as usize, root.0 as usize);
        }
        (focus, root)
    }
}

pub fn caps_lock_on() -> bool {
    // SAFETY: 非移除式 PeekMessageW 触发 win32k 同步当前线程队列的 QF_UPDATEKEYSTATE。
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_KEYFIRST, WM_KEYLAST, PM_NOREMOVE);
        (GetKeyState(i32::from(VK_CAPITAL.0)) & 1) != 0
    }
}

fn ime_ctrl(ime_wnd: HWND, cmd: usize, data: usize) -> Option<usize> {
    if ime_wnd.is_invalid() {
        return None;
    }
    let mut out = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(cmd),
            LPARAM(data as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            50,
            Some(&mut out),
        )
    };
    (ok.0 != 0).then_some(out)
}

pub fn query_window_ime(target: HWND) -> (HKL, Option<(HWND, bool, u32)>) {
    let tid = if target.is_invalid() {
        0
    } else {
        unsafe { GetWindowThreadProcessId(target, None) }
    };
    let hkl = unsafe { GetKeyboardLayout(tid) };
    if target.is_invalid() {
        return (hkl, None);
    }
    let ime_wnd = unsafe { ImmGetDefaultIMEWnd(target) };
    if ime_wnd.is_invalid() {
        return (hkl, None);
    }
    match (
        ime_ctrl(ime_wnd, IMC_GETOPENSTATUS, 0),
        ime_ctrl(ime_wnd, IMC_GETCONVERSIONMODE, 0),
    ) {
        (Some(o), Some(c)) => (hkl, Some((ime_wnd, o != 0, c as u32))),
        (Some(o), None) => (
            hkl,
            Some((ime_wnd, o != 0, if o != 0 { IME_CMODE_NATIVE } else { 0 })),
        ),
        _ => (hkl, None),
    }
}

fn find_chinese_hkl() -> Option<HKL> {
    unsafe {
        let n = GetKeyboardLayoutList(None);
        if n <= 0 {
            return None;
        }
        let mut list = vec![HKL::default(); n as usize];
        let got = GetKeyboardLayoutList(Some(&mut list));
        list.truncate(got.max(0) as usize);
        list.into_iter()
            .find(|h| is_chinese_lang((h.0 as usize & 0xFFFF) as u16))
    }
}

pub fn klid_for_hkl(hkl_val: usize, lang_id: u16) -> Option<u32> {
    let hi = ((hkl_val >> 16) & 0xFFFF) as u16;
    if (hi & 0xF000) == 0xE000 {
        Some((hkl_val & 0xFFFF_FFFF) as u32)
    } else if (hi & 0xF000) == 0xF000 {
        None
    } else {
        Some(u32::from(if hi != 0 { hi } else { lang_id }))
    }
}

fn read_reg_str(key: HKEY, name: PCWSTR) -> Option<String> {
    let mut bytes = [0u8; 512];
    let mut size = bytes.len() as u32;
    unsafe {
        if RegQueryValueExW(
            key,
            name,
            None,
            None,
            Some(bytes.as_mut_ptr()),
            Some(&mut size),
        )
        .is_err()
            || size < 2
        {
            return None;
        }
        let u16s = std::slice::from_raw_parts(bytes.as_ptr().cast::<u16>(), (size as usize) / 2);
        let end = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
        let s = String::from_utf16_lossy(&u16s[..end]);
        (!s.trim().is_empty()).then_some(s)
    }
}

fn open_subkey_with<T>(parent: HKEY, subkey: &str, f: impl FnOnce(HKEY) -> Option<T>) -> Option<T> {
    let wide: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    unsafe {
        if RegOpenKeyExW(parent, PCWSTR(wide.as_ptr()), Some(0), KEY_READ, &mut key).is_err() {
            return None;
        }
        let out = f(key);
        let _ = RegCloseKey(key);
        out
    }
}

fn read_layout_key_display(key: HKEY) -> Option<String> {
    read_reg_str(key, w!("Layout Display Name"))
        .and_then(|res| {
            let wide: Vec<u16> = res.encode_utf16().chain(std::iter::once(0)).collect();
            let mut out = [0u16; 128];
            unsafe { SHLoadIndirectString(PCWSTR(wide.as_ptr()), &mut out, None).ok()? };
            let end = out.iter().position(|&c| c == 0).unwrap_or(out.len());
            let s = String::from_utf16_lossy(&out[..end]);
            (!s.trim().is_empty()).then_some(s)
        })
        .or_else(|| read_reg_str(key, w!("Layout Text")))
}

fn resolve_layout_name(tracker: &mut Tracker, hkl: HKL, lang_id: u16) -> String {
    let raw_hkl = hkl.0 as usize;
    if let Some(cached) = tracker.layout_cache.get(&raw_hkl) {
        return cached.clone();
    }
    let found = (|| -> Option<String> {
        unsafe {
            let len = ImmGetDescriptionW(hkl, None);
            if (1..=128).contains(&len) {
                let mut buf = vec![0u16; (len + 1) as usize];
                let got = ImmGetDescriptionW(hkl, Some(&mut buf));
                if got > 0 {
                    let s = String::from_utf16_lossy(&buf[..got as usize]);
                    if !s.trim().is_empty() {
                        return Some(normalize_ime_name(&s, lang_id));
                    }
                }
            }
            let base = r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts";
            if let Some(klid) = klid_for_hkl(raw_hkl, lang_id) {
                return open_subkey_with(
                    HKEY_LOCAL_MACHINE,
                    &format!(r"{base}\{klid:08X}"),
                    read_layout_key_display,
                )
                .map(|n| normalize_ime_name(&n, lang_id));
            }
            let target_id = ((raw_hkl >> 16) & 0x0FFF) as u16;
            let suffix = format!("{lang_id:04X}");
            open_subkey_with(HKEY_LOCAL_MACHINE, base, |root| {
                let mut idx = 0u32;
                let mut sub = [0u16; 32];
                loop {
                    let mut len = sub.len() as u32;
                    if RegEnumKeyExW(
                        root,
                        idx,
                        Some(PWSTR(sub.as_mut_ptr())),
                        &mut len,
                        None,
                        None,
                        None,
                        None,
                    )
                    .is_err()
                    {
                        return None;
                    }
                    idx += 1;
                    let name = String::from_utf16_lossy(&sub[..len as usize]);
                    if name.len() == 8
                        && name[4..].eq_ignore_ascii_case(&suffix)
                        && let Some(hit) = open_subkey_with(root, &name, |child| {
                            let id = read_reg_str(child, w!("Layout Id"))
                                .and_then(|v| u16::from_str_radix(v.trim(), 16).ok());
                            (id == Some(target_id)).then(|| read_layout_key_display(child))?
                        })
                    {
                        return Some(normalize_ime_name(&hit, lang_id));
                    }
                }
            })
        }
    })()
    .unwrap_or_else(|| fallback_name(lang_id).into());

    if tracker.layout_cache.len() >= 32 {
        tracker.layout_cache.clear();
    }
    tracker.layout_cache.insert(raw_hkl, found.clone());
    found
}

fn resolve_name(tracker: &mut Tracker, tsf: Option<&TsfClient>, hkl: HKL, lang_id: u16) -> String {
    if !is_english_lang(lang_id) {
        if let Some(client) = tsf
            && let Some(name) = client.resolve_active(tracker, lang_id)
        {
            return name;
        }
        if let Some(key) = tracker.active_tsf
            && key.2 == lang_id
            && let Some(name) = tracker.tsf_cache.get(&key)
        {
            return name.clone();
        }
        let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        if com_ok {
            let one_shot = TsfClient::new_in_sta().and_then(|c| c.resolve_active(tracker, lang_id));
            unsafe { CoUninitialize() };
            if let Some(name) = one_shot {
                return name;
            }
        }
    }
    resolve_layout_name(tracker, hkl, lang_id)
}

fn resolve_profile(
    shared: &SharedState,
    tsf: Option<&TsfClient>,
    hkl: HKL,
    lang_id: u16,
) -> (String, Option<u128>) {
    let mut tracker = shared.lock().unwrap();
    let name = resolve_name(&mut tracker, tsf, hkl, lang_id);
    let clsid = tracker
        .active_tsf
        .filter(|key| key.2 == lang_id)
        .map(|key| key.0);
    (name, clsid)
}

/// 在不持有 `SharedState` 锁的状态下执行跨进程 Win32 采样，随后短锁解析缓存名称。
fn sample_unlocked(
    shared: &SharedState,
    tsf: Option<&TsfClient>,
    target: HWND,
    root: HWND,
) -> Snapshot {
    let caps_lock = caps_lock_on();
    let (hkl, ime_info) = query_window_ime(target);
    let low = (hkl.0 as usize & 0xFFFF) as u16;
    let lang_id = if low == 0 { 0x0409 } else { low };
    let (ime_present, ime_open, conv) =
        ime_info.map_or((false, false, 0), |(_, o, c)| (true, o, c));
    let has_zh = is_chinese_lang(lang_id) || find_chinese_hkl().is_some();
    let (name, clsid) = resolve_profile(shared, tsf, hkl, lang_id);
    let (chinese, full_shape, chinese_punctuation, controllable, convertible) =
        decode_flags(lang_id, ime_present, ime_open, conv, has_zh, clsid);

    Snapshot {
        chinese,
        caps_lock,
        full_shape,
        chinese_punctuation,
        controllable,
        convertible,
        lang: lang_tag(lang_id),
        name,
        window: root.0 as usize,
    }
}

pub fn sample_with(shared: &SharedState, tsf: Option<&TsfClient>) -> Snapshot {
    let (target, root) = resolve_target(shared);
    sample_unlocked(shared, tsf, target, root)
}

/// 后台监听线程在异步 `WM_INPUTLANGCHANGEREQUEST` 落盘后补开中文输入模式。
pub fn ensure_window_chinese(target: HWND) {
    if target.is_invalid() || !unsafe { IsWindow(Some(target)).as_bool() } {
        return;
    }
    if let (hkl, Some((ime_wnd, open, conv))) = query_window_ime(target)
        && is_chinese_lang((hkl.0 as usize & 0xFFFF) as u16)
        && (conv & IME_CMODE_NOCONVERSION) == 0
    {
        if !open {
            let _ = ime_ctrl(ime_wnd, IMC_SETOPENSTATUS, 1);
        }
        let base = ime_ctrl(ime_wnd, IMC_GETCONVERSIONMODE, 0).map_or(conv, |c| c as u32);
        if (base & IME_CMODE_NATIVE) == 0 {
            let _ = ime_ctrl(
                ime_wnd,
                IMC_SETCONVERSIONMODE,
                (base | IME_CMODE_NATIVE) as usize,
            );
        }
    }
}

fn record_manual(shared: &SharedState, snap: &Snapshot) {
    shared.lock().unwrap().manual_baseline = Some(snap.clone());
}

pub fn toggle_mode(shared: &SharedState, desired: Option<bool>) -> Snapshot {
    let (target, root) = resolve_target(shared);
    let snap = toggle_mode_unlocked(shared, target, root, desired);
    record_manual(shared, &snap);
    snap
}

fn toggle_mode_unlocked(
    shared: &SharedState,
    target: HWND,
    root: HWND,
    desired: Option<bool>,
) -> Snapshot {
    let (hkl, ime_info) = query_window_ime(target);
    let lang_id = (hkl.0 as usize & 0xFFFF) as u16;
    if is_chinese_lang(lang_id) {
        if let Some((ime_wnd, open, conv)) = ime_info
            && (conv & IME_CMODE_NOCONVERSION) == 0
        {
            let (_, clsid) = resolve_profile(shared, None, hkl, lang_id);
            let current = decode_flags(lang_id, true, open, conv, true, clsid).0;
            let want = desired.unwrap_or(!current);
            let (next_open, next_conv) = compute_toggled_mode(open, conv, want, clsid);
            if next_open != open {
                let _ = ime_ctrl(ime_wnd, IMC_SETOPENSTATUS, usize::from(next_open));
            }
            let Some(next_conv) = next_conv else {
                return sample_unlocked(shared, None, target, root);
            };
            let _ = ime_ctrl(ime_wnd, IMC_SETCONVERSIONMODE, next_conv as usize);
            if !want
                && ime_ctrl(ime_wnd, IMC_GETCONVERSIONMODE, 0)
                    .is_some_and(|c| (c as u32 & IME_CMODE_NATIVE) != 0)
            {
                let _ = ime_ctrl(ime_wnd, IMC_SETOPENSTATUS, 0);
            }
        }
        sample_unlocked(shared, None, target, root)
    } else if desired != Some(false)
        && ime_info.is_some_and(|(_, _, c)| (c & IME_CMODE_NOCONVERSION) == 0)
        && let Some(zh_hkl) = find_chinese_hkl()
    {
        let dest = if !target.is_invalid() { target } else { root };
        let posted = !dest.is_invalid()
            && unsafe {
                PostMessageW(
                    Some(dest),
                    WM_INPUTLANGCHANGEREQUEST,
                    WPARAM(0),
                    LPARAM(zh_hkl.0 as isize),
                )
                .is_ok()
            };
        let mut snap = sample_unlocked(shared, None, target, root);
        if posted {
            let zh_lang = (zh_hkl.0 as usize & 0xFFFF) as u16;
            let (sink, zh_name) = {
                let mut tracker = shared.lock().unwrap();
                let n = resolve_name(&mut tracker, None, zh_hkl, zh_lang);
                (tracker.sink_hwnd, n)
            };
            snap.chinese = true;
            snap.convertible = true;
            snap.lang = lang_tag(zh_lang);
            snap.name = zh_name;
            if sink != 0 {
                // 通知后台 STA 监听线程 35ms 后补开中文转换位并对账真实窗口状态。
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(sink as *mut _)),
                        WM_ENSURE_ZH,
                        WPARAM(dest.0 as usize),
                        LPARAM(0),
                    );
                }
            }
        }
        snap
    } else {
        sample_unlocked(shared, None, target, root)
    }
}

pub fn toggle_conv_bit(shared: &SharedState, bit: u32, desired: Option<bool>) -> Snapshot {
    let (target, root) = resolve_target(shared);
    let snap = toggle_conv_bit_unlocked(shared, target, root, bit, desired);
    record_manual(shared, &snap);
    snap
}

fn toggle_conv_bit_unlocked(
    shared: &SharedState,
    target: HWND,
    root: HWND,
    bit: u32,
    desired: Option<bool>,
) -> Snapshot {
    if let (hkl, Some((ime_wnd, open, conv))) = query_window_ime(target)
        && is_chinese_lang((hkl.0 as usize & 0xFFFF) as u16)
        && (conv & IME_CMODE_NOCONVERSION) == 0
    {
        if !open && desired != Some(false) {
            let _ = ime_ctrl(ime_wnd, IMC_SETOPENSTATUS, 1);
        }
        let base = ime_ctrl(ime_wnd, IMC_GETCONVERSIONMODE, 0).map_or(conv, |c| c as u32);
        let _ = ime_ctrl(
            ime_wnd,
            IMC_SETCONVERSIONMODE,
            compute_toggled_bit(base, bit, desired) as usize,
        );
    }
    sample_unlocked(shared, None, target, root)
}

pub fn toggle_caps(shared: &SharedState, desired: Option<bool>) -> Snapshot {
    let current = caps_lock_on();
    let want = desired.unwrap_or(!current);
    let mut sent = false;
    if want != current {
        let inputs = [0, 1].map(|up| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_CAPITAL,
                    wScan: 0,
                    dwFlags: if up == 0 {
                        KEYBD_EVENT_FLAGS(0)
                    } else {
                        KEYEVENTF_KEYUP
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) == 2 };
    }
    let mut snap = sample_with(shared, None);
    if sent {
        snap.caps_lock = want;
    }
    record_manual(shared, &snap);
    snap
}

pub fn open_language_settings() -> bool {
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: w!("ms-settings:regionlanguage"),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info).is_ok() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WINDOW_STYLE,
    };

    #[test]
    fn wetype_follows_open_even_when_native_bit_is_stuck() {
        // Paseo 实测开关 1 → 0 → 1，转换码始终为 0x8；其他窗口也可能残留原生位。
        let wetype = Some(CLSID_WETYPE);
        for conv in [IME_CMODE_FULLSHAPE, IME_CMODE_NATIVE] {
            for open in [true, false, true] {
                assert_eq!(decode_flags(0x0804, true, open, conv, true, wetype).0, open);
                assert_eq!(
                    compute_toggled_mode(open, conv, !open, wetype),
                    (!open, None)
                );
            }
        }
        assert!(!decode_flags(0x0804, true, true, IME_CMODE_FULLSHAPE, true, None).0);
        assert_eq!(
            decode_flags(0x0804, true, true, IME_CMODE_NOCONVERSION, true, wetype),
            (false, false, false, false, false)
        );
    }

    #[test]
    fn decode_flags_separates_mode_and_conversion_and_respects_noconversion() {
        assert_eq!(
            decode_flags(
                0x0804,
                true,
                true,
                IME_CMODE_NATIVE | IME_CMODE_SYMBOL,
                true,
                None
            ),
            (true, false, true, true, true)
        );
        assert_eq!(
            decode_flags(
                0x0804,
                true,
                true,
                IME_CMODE_NATIVE | IME_CMODE_NOCONVERSION,
                true,
                None
            ),
            (false, false, false, false, false)
        );
        assert_eq!(
            decode_flags(0x0804, false, false, 0, true, None),
            (false, false, false, false, false)
        );
        assert_eq!(
            decode_flags(0x0409, true, false, 0, true, None),
            (false, false, false, true, false)
        );
        assert_eq!(
            decode_flags(0x0409, true, false, 0, false, None),
            (false, false, false, false, false)
        );
    }

    #[test]
    fn klid_and_helpers_handle_standard_imm32_and_substituted_layouts() {
        assert_eq!(klid_for_hkl(0x0409_0409, 0x0409), Some(0x0000_0409));
        assert_eq!(klid_for_hkl(0xE020_0804, 0x0804), Some(0xE020_0804));
        assert_eq!(klid_for_hkl(0xF001_0409, 0x0409), None);
        assert_eq!(normalize_ime_name("Microsoft Pinyin", 0x0804), "微软拼音");
        assert_eq!(normalize_ime_name("US", 0x0409), "美式键盘");
        assert_eq!(lang_tag(0x0804), "zh-CN");
        assert_eq!(lang_tag(0x0409), "en-US");
    }

    #[test]
    fn edit_window_ime_roundtrip() {
        let edit = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                32,
                16,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let shared = SharedState::default();
        let s = sample_unlocked(&shared, None, edit, edit);
        assert!(!s.name.is_empty() && !s.lang.is_empty());
        if s.convertible {
            assert!(toggle_mode_unlocked(&shared, edit, edit, Some(true)).chinese);
            assert!(
                toggle_conv_bit_unlocked(&shared, edit, edit, IME_CMODE_FULLSHAPE, Some(true))
                    .full_shape
            );
            assert!(!toggle_mode_unlocked(&shared, edit, edit, Some(false)).chinese);
        }
        unsafe {
            let _ = DestroyWindow(edit);
        }
    }
}
