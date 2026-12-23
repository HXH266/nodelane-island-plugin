//! Windows 前台焦点识别、IMM32 / TSF 输入法状态读取、切换与名称缓存。

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::OsStringExt,
    sync::Mutex,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        Globalization::LCIDToLocaleName,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            Registry::{
                HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
                RegQueryValueExW,
            },
            Threading::GetCurrentProcessId,
            WindowsProgramming::GetPrivateProfileIntW,
        },
        UI::{
            Input::{
                Ime::{ImmGetDefaultIMEWnd, ImmGetDescriptionW},
                KeyboardAndMouse::{
                    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, GetKeyboardLayoutList, HKL,
                    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
                    SendInput, VIRTUAL_KEY, VK_CAPITAL, VK_CONTROL, VK_LWIN, VK_MENU,
                    VK_OEM_PERIOD, VK_RWIN, VK_SHIFT, VK_SPACE,
                },
            },
            Shell::{
                FOLDERID_LocalAppDataLow, KF_FLAG_DONT_VERIFY, SEE_MASK_FLAG_NO_UI,
                SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHGetKnownFolderPath, SHLoadIndirectString,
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
    core::{GUID, HSTRING, PCWSTR, PWSTR, w},
};

const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_SETCONVERSIONMODE: usize = 0x0002;
const IMC_GETOPENSTATUS: usize = 0x0005;
const IMC_SETOPENSTATUS: usize = 0x0006;

pub const WM_ENSURE_ZH: u32 = WM_APP + 2;
pub const WM_RECHECK: u32 = WM_APP + 3;
pub const SHORTCUT_INPUT: u32 = 0x494d_4553;
pub const IME_CMODE_NATIVE: u32 = 0x0001;
pub const IME_CMODE_FULLSHAPE: u32 = 0x0008;
pub const IME_CMODE_NOCONVERSION: u32 = 0x0100;
pub const IME_CMODE_SYMBOL: u32 = 0x0400;

const LANG_CHINESE: u16 = 0x04;
const LANG_ENGLISH: u16 = 0x09;
const CLSID_MS_PINYIN: u128 = 0x81d4e9c9_1d3b_41bc_9e6c_4b40bf79e35e;
const CLSID_WETYPE: u128 = 0x86598fb9_66a2_463e_b9c2_aeb906d477ad;
const CLSID_SOGOU_PINYIN: u128 = 0xe7ea138e_69f8_11d7_a6ea_00065b844310;
const CLSID_SOGOU_WUBI: u128 = 0xe7ea138f_69f8_11d7_a6ea_00065b844310;
const SOGOU_PRIVATE: u32 = 0x1000_0000;

/// 同一中文布局可挂多个输入法，同一输入法也可有多个语言配置。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct InputSource {
    layout: usize,
    tip: Option<(u128, u128)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub chinese: bool,
    pub caps_lock: bool,
    pub full_shape: bool,
    pub chinese_punctuation: bool,
    pub controllable: bool,
    pub convertible: bool,
    pub shape_available: bool,
    pub shape_controllable: bool,
    pub sogou_shortcuts: bool,
    pub source: InputSource,
    pub ime_window: usize,
    pub lang: String,
    pub name: String,
    pub window: usize,
}

impl Snapshot {
    fn conversion_bit(&self, bit: u32) -> Option<bool> {
        match bit {
            IME_CMODE_FULLSHAPE if self.shape_controllable => Some(self.full_shape),
            IME_CMODE_SYMBOL if self.chinese => Some(self.chinese_punctuation),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Tracker {
    /// 最近一次非本进程（灵动岛自身）的 `(focus_hwnd, root_hwnd)`。
    last_external: (usize, usize),
    /// 当前活跃后台监听窗口句柄，供异步布局切换请求跟进对账。
    pub sink_hwnd: usize,
    /// 手动切换写入的乐观基线，供后台监听线程同步 `Notifier::last`。
    pub manual_baseline: Option<Snapshot>,
    /// shortcut: 微信按快捷键从半角推断，待输入法同步实际宽度时改为直接读取。
    pub wetype_shape: Option<bool>,
    /// shortcut: 微信默认中文标点，按 IME 窗口跟踪 Ctrl+.，待输入法同步标点位时改为直接读取。
    wetype_english_punct: HashSet<usize>,
    pub sogou: Option<SogouMode>,
    // 同一 IME 窗口的编辑框共用转换状态，不能随中英手势的焦点基准一起丢弃。
    sogou_conversions: HashMap<usize, SogouConversion>,
    names: HashMap<InputSource, String>,
}

pub type SharedState = Mutex<Tracker>;

struct SogouConversion {
    source: InputSource,
    reported: u32,
    effective: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SogouMode {
    ime: usize,
    source: InputSource,
    open: bool,
    native: bool,
    use_open: bool,
    chinese: bool,
    silent_windows_left: u8,
}

impl SogouMode {
    // WinTips：已见过真实切换时让慢窗口有时间应答，否则只等一次手势宽限期。
    pub fn shift_delay(self) -> Duration {
        Duration::from_millis(if self.silent_windows_left > 0 {
            2000
        } else {
            350
        })
    }
}

impl Tracker {
    pub fn recheck(&self) {
        if self.sink_hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.sink_hwnd as *mut _)),
                    WM_RECHECK,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    pub fn conversion_key(&mut self, snap: &mut Snapshot, bit: u32, last: Option<&Snapshot>) {
        if snap.sogou_shortcuts {
            let Some(current) = snap.conversion_bit(bit) else {
                return;
            };
            let Some(state) = self
                .sogou_conversions
                .get_mut(&snap.ime_window)
                .filter(|s| s.source == snap.source)
            else {
                return;
            };
            // RawInput 出队时输入法可能已同步。以按键前的值确定目标，不能再翻转已更新的值。
            let before = last
                .filter(|s| s.ime_window == snap.ime_window && s.source == snap.source)
                .and_then(|s| s.conversion_bit(bit))
                .unwrap_or(current);
            state.effective = compute_toggled_bit(state.effective, bit, !before);
            snap.full_shape = state.effective & IME_CMODE_FULLSHAPE != 0;
            snap.chinese_punctuation = snap.chinese && state.effective & IME_CMODE_SYMBOL != 0;
        } else {
            self.wetype_key(snap.source, snap.ime_window, bit);
        }
    }

    fn wetype_key(&mut self, source: InputSource, ime: usize, bit: u32) {
        if source.clsid() != Some(CLSID_WETYPE) {
            return;
        }
        match bit {
            IME_CMODE_FULLSHAPE => {
                if let Some(full) = &mut self.wetype_shape {
                    *full = !*full;
                }
            }
            // 英文模式下按 Ctrl+. 也会改变下次切回中文时使用的标点。
            IME_CMODE_SYMBOL if !self.wetype_english_punct.remove(&ime) => {
                self.wetype_english_punct
                    .retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
                self.wetype_english_punct.insert(ime);
            }
            _ => {}
        }
    }

    pub fn sogou_status_click(&mut self, ime: usize) {
        if let Some(state) = self.sogou_conversions.get_mut(&ime) {
            // 初始 0x1 和点选英文标点后的 0x1 相同，此时也要采信状态栏写回的值。
            state.effective = state.reported;
        }
    }

    fn conversion(&mut self, ime: usize, source: InputSource, conv: u32) -> Option<u32> {
        // 仅搜狗拼音的新转换协议用快捷键；旧版和五笔仍按原始转换码读写。
        if source.clsid() != Some(CLSID_SOGOU_PINYIN) || conv & SOGOU_PRIVATE != 0 {
            self.sogou_conversions.remove(&ime);
            return None;
        }
        if let Some(state) = self.sogou_conversions.get_mut(&ime)
            && state.source == source
        {
            // 切中英或菜单操作会同步实际状态；相同的旧读数不能冲掉快捷键推断。
            if state.reported != conv {
                state.reported = conv;
                state.effective = conv;
            }
            return Some(state.effective);
        }
        self.sogou_conversions
            .retain(|&h, _| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
        // shortcut: 搜狗拼音 16.11 新窗口常只报 0x1，按默认中文标点起步，待同步后改读实值。
        let effective = if conv == IME_CMODE_NATIVE {
            conv | IME_CMODE_SYMBOL
        } else {
            conv
        };
        self.sogou_conversions.insert(
            ime,
            SogouConversion {
                source,
                reported: conv,
                effective,
            },
        );
        Some(effective)
    }

    pub fn settle_shift(&mut self, start: SogouMode) -> Option<bool> {
        let mode = self.sogou.as_mut().filter(|mode| **mode == start)?;
        // 读数曾跟随切换时，先容忍两次无变化（例如未启用 Shift 切换），再恢复推断。
        if mode.silent_windows_left > 0 {
            mode.silent_windows_left -= 1;
            return None;
        }
        mode.chinese = !mode.chinese;
        Some(mode.chinese)
    }

    // 搜狗不同版本分别同步开关或原生位。只在同一输入上下文学习，真实变化优先于手势推断。
    fn mode(&mut self, ime: HWND, source: InputSource, open: bool, conv: u32) -> (bool, bool) {
        // 切出微信再切回会重置标点；单按 Shift 或切换焦点不会。
        if source.clsid() != Some(CLSID_WETYPE) {
            self.wetype_english_punct.remove(&(ime.0 as usize));
        }
        let native = conv & IME_CMODE_NATIVE != 0;
        let Some(CLSID_SOGOU_PINYIN | CLSID_SOGOU_WUBI) = source.clsid() else {
            self.sogou = None;
            let use_open = source.clsid() == Some(CLSID_WETYPE);
            return (open && (use_open || native), use_open);
        };
        let ime = ime.0 as usize;
        let mut mode = SogouMode {
            ime,
            source,
            open,
            native,
            // 旧版搜狗携带 0x10000000 私有位，以原生位区分中英文。
            use_open: conv & SOGOU_PRIVATE == 0,
            chinese: false,
            silent_windows_left: 0,
        };
        if let Some(prev) = self.sogou.filter(|s| s.ime == ime && s.source == source) {
            if prev.open == open && prev.native == native {
                return (prev.chinese, prev.use_open);
            }
            // 只有一种读数变化时以它为准；两者同步时沿用已识别的切换方式。
            mode.use_open = prev.open != open && (prev.native == native || prev.use_open);
            mode.silent_windows_left = 2;
        }
        mode.chinese = open && (mode.use_open || native);
        self.sogou = Some(mode);
        (mode.chinese, mode.use_open)
    }
}

pub struct Apartment(bool);

impl Apartment {
    pub fn enter() -> Self {
        // 宿主线程可能已经在 MTA 中，仍可查询 TSF；只配对释放本次成功的初始化。
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

impl InputSource {
    fn current(target: HWND) -> Self {
        if target.is_invalid() {
            return Self::default();
        }
        let tid = unsafe { GetWindowThreadProcessId(target, None) };
        if tid == 0 {
            return Self::default();
        }
        Self::for_layout(unsafe { GetKeyboardLayout(tid) })
    }

    fn for_layout(hkl: HKL) -> Self {
        let layout = hkl.0 as usize;
        let lang = layout as u16;
        let tip = if lang == 0 {
            None
        } else {
            Self::active_tip(lang)
        };
        Self { layout, tip }
    }

    fn active_tip(lang: u16) -> Option<(u128, u128)> {
        // Win+空格切换时，长期持有的 TSF 管理器可能始终返回旧输入法。每次读完即释放。
        let mgr: ITfInputProcessorProfileMgr = unsafe {
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER).ok()?
        };
        let mut p = TF_INPUTPROCESSORPROFILE::default();
        unsafe {
            mgr.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut p)
                .ok()?;
        }
        // 会话输入法与前台布局可能不一致，不能对其他语言的窗口套用它的切换策略。
        (p.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR
            && p.langid == lang
            && p.catid == GUID_TFCAT_TIP_KEYBOARD)
            .then(|| (p.clsid.to_u128(), p.guidProfile.to_u128()))
    }

    fn clsid(self) -> Option<u128> {
        self.tip.map(|(clsid, _)| clsid)
    }

    pub fn id(self) -> String {
        match self.tip {
            Some((clsid, profile)) => {
                format!("{:04x}:{clsid:032x}:{profile:032x}", self.layout as u16)
            }
            None => format!("{:08x}", self.layout as u32),
        }
    }

    fn tip_name(self) -> Option<String> {
        let (clsid, profile) = self.tip?;
        let lang = self.layout as u16;
        let bstr = unsafe {
            let profiles: ITfInputProcessorProfiles =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)
                    .ok()?;
            profiles
                .GetLanguageProfileDescription(
                    &GUID::from_u128(clsid),
                    lang,
                    &GUID::from_u128(profile),
                )
                .ok()?
        };
        let raw = bstr.to_string();
        (!raw.trim().is_empty()).then(|| normalize_ime_name(&raw, lang))
    }

    fn name(self, shared: &SharedState) -> String {
        if let Some(name) = shared.lock().unwrap().names.get(&self) {
            return name.clone();
        }
        // 只缓存名称，当前激活项不能按语言或布局缓存。查询失败的临时名称也不入缓存。
        let name = match self.tip {
            Some(_) => self.tip_name(),
            None => resolve_layout_name(self.layout),
        };
        let Some(name) = name else {
            return fallback_name(self.layout as u16).into();
        };
        let mut tracker = shared.lock().unwrap();
        if tracker.names.len() >= 32 {
            tracker.names.clear();
        }
        tracker.names.insert(self, name.clone());
        name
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
    conv: u32,
    has_zh_layout: bool,
    chinese: bool,
) -> (bool, bool, bool, bool, bool) {
    let allowed = ime_present && (conv & IME_CMODE_NOCONVERSION) == 0;
    let zh_layout = is_chinese_lang(lang_id);
    let convertible = zh_layout && allowed;
    (
        convertible && chinese,
        // 中文布局切到英文时仍可输入全角英数，宽度独立于中英开关。
        convertible && conv & IME_CMODE_FULLSHAPE != 0,
        convertible && chinese && conv & IME_CMODE_SYMBOL != 0,
        allowed && (zh_layout || has_zh_layout),
        convertible,
    )
}

fn compute_toggled_mode(
    open: bool,
    conv: u32,
    want_chinese: bool,
    use_open: bool,
    clsid: Option<u128>,
) -> (bool, Option<u32>) {
    if use_open {
        return (want_chinese, None);
    }
    if want_chinese {
        (true, Some(conv | IME_CMODE_NATIVE))
    } else {
        // 微软拼音会把 0x400/0x408 异步改回中文。英文态须同时清掉中文标点位，保留宽度。
        let mut english = conv & !IME_CMODE_NATIVE;
        if clsid == Some(CLSID_MS_PINYIN) {
            english &= !IME_CMODE_SYMBOL;
        }
        (open, Some(english))
    }
}

fn compute_toggled_bit(conv: u32, bit: u32, target: bool) -> u32 {
    if target { conv | bit } else { conv & !bit }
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
            let next = (valid_focus.0 as usize, root.0 as usize);
            // 同一线程中的多个编辑框可能共用默认 IME 窗口，推断值不能串到新焦点。
            if tracker.last_external != next {
                tracker.sogou = None;
                tracker.last_external = next;
            }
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

fn query_window_ime(target: HWND) -> Option<(HWND, bool, u32)> {
    if target.is_invalid() {
        return None;
    }
    let ime_wnd = unsafe { ImmGetDefaultIMEWnd(target) };
    if ime_wnd.is_invalid() {
        return None;
    }
    // 读不到转换码就无法排除密码框，也不能凭空拼出一个转换码再写回。
    let open = ime_ctrl(ime_wnd, IMC_GETOPENSTATUS, 0)? != 0;
    let conv = ime_ctrl(ime_wnd, IMC_GETCONVERSIONMODE, 0)? as u32;
    Some((ime_wnd, open, conv))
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

fn resolve_layout_name(raw_hkl: usize) -> Option<String> {
    let hkl = HKL(raw_hkl as *mut _);
    let lang_id = raw_hkl as u16;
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
}

fn sogou_shape_hotkey() -> bool {
    // ImmGetHotKey 不反映搜狗自己的开关。只读这个选项，缺失或关闭时仍能跟踪菜单切换。
    unsafe {
        let Ok(dir) = SHGetKnownFolderPath(&FOLDERID_LocalAppDataLow, KF_FLAG_DONT_VERIFY, None)
        else {
            return false;
        };
        let mut path = OsString::from_wide(dir.as_wide());
        CoTaskMemFree(Some(dir.0.cast()));
        path.push(r"\SogouPY\env.ini");
        GetPrivateProfileIntW(w!("Setting"), w!("ShortCutShape"), 0, &HSTRING::from(path)) == 1
    }
}

/// 在不持有 `SharedState` 锁的状态下执行跨进程 Win32 采样，随后短锁解析缓存名称。
fn sample_unlocked(shared: &SharedState, target: HWND, root: HWND) -> Snapshot {
    let source = InputSource::current(target);
    let caps_lock = caps_lock_on();
    let ime_info = query_window_ime(target);
    let low = source.layout as u16;
    let lang_id = if low == 0 { 0x0409 } else { low };
    let (ime, open, conv) = ime_info.unwrap_or_default();
    let ime_window = ime.0 as usize;
    let has_zh = is_chinese_lang(lang_id) || find_chinese_hkl().is_some();
    let name = source.name(shared);
    let mut tracker = shared.lock().unwrap();
    // 消息超时时保留上次可用的搜狗基准，等待下一次采样；本次仍禁止操作。
    let mode = ime_info.is_some() && tracker.mode(ime, source, open, conv).0;
    let sogou = if ime_info.is_some() && conv & IME_CMODE_NOCONVERSION == 0 {
        tracker.conversion(ime_window, source, conv)
    } else {
        None
    };
    let (chinese, mut full_shape, mut chinese_punctuation, controllable, convertible) =
        decode_flags(
            lang_id,
            ime_info.is_some(),
            sogou.unwrap_or(conv),
            has_zh,
            mode,
        );
    let mut shape_available = convertible;
    if source.clsid() == Some(CLSID_WETYPE) {
        // 微信可能沿用上一个输入法的宽度和标点位，直接写回也不改变实际字符。
        chinese_punctuation = chinese && !tracker.wetype_english_punct.contains(&ime_window);
        shape_available = convertible && tracker.wetype_shape.is_some();
        full_shape = convertible && tracker.wetype_shape == Some(true);
    }
    if !is_chinese_lang(lang_id)
        || conv & IME_CMODE_NOCONVERSION != 0
        || tracker.sogou.is_some_and(|s| s.source != source)
    {
        tracker.sogou = None;
    }
    drop(tracker);

    Snapshot {
        chinese,
        caps_lock,
        full_shape,
        chinese_punctuation,
        controllable,
        convertible,
        shape_available,
        shape_controllable: shape_available && (sogou.is_none() || sogou_shape_hotkey()),
        sogou_shortcuts: sogou.is_some(),
        source,
        ime_window,
        lang: lang_tag(lang_id),
        name,
        window: root.0 as usize,
    }
}

pub fn sample(shared: &SharedState) -> Snapshot {
    let (target, root) = resolve_target(shared);
    sample_unlocked(shared, target, root)
}

pub fn source_changed(shared: &SharedState, last: &Snapshot) -> bool {
    let (target, root) = resolve_target(shared);
    root.0 as usize != last.window || InputSource::current(target) != last.source
}

/// 后台监听线程在异步 `WM_INPUTLANGCHANGEREQUEST` 落盘后补开中文输入模式。
pub fn ensure_window_chinese(shared: &SharedState, target: HWND) {
    if target.is_invalid() || resolve_target(shared).0 != target {
        return;
    }
    let source = InputSource::current(target);
    if is_chinese_lang(source.layout as u16)
        && let Some((ime_wnd, open, conv)) = query_window_ime(target)
        && (conv & IME_CMODE_NOCONVERSION) == 0
    {
        set_mode(shared, ime_wnd, source, open, conv, Some(true));
    }
}

fn record_manual(shared: &SharedState, snap: &Snapshot) {
    let mut tracker = shared.lock().unwrap();
    tracker.manual_baseline = Some(snap.clone());
    // 部分 TSF 输入法异步应用按钮切换，不能把即时回读当作最终值。
    tracker.recheck();
}

pub fn toggle_mode(shared: &SharedState, desired: Option<bool>) -> Snapshot {
    let (target, root) = resolve_target(shared);
    let snap = toggle_mode_unlocked(shared, target, root, desired);
    record_manual(shared, &snap);
    snap
}

fn set_mode(
    shared: &SharedState,
    ime: HWND,
    source: InputSource,
    open: bool,
    conv: u32,
    desired: Option<bool>,
) {
    let (current, use_open) = shared.lock().unwrap().mode(ime, source, open, conv);
    let want = desired.unwrap_or(!current);
    if current == want {
        return;
    }
    let (next_open, next_conv) = compute_toggled_mode(open, conv, want, use_open, source.clsid());
    // 搜狗静默期间的推断可能与原始值相反。即便目标值已在缓存里也要通知输入法。
    if (use_open || next_open != open)
        && ime_ctrl(ime, IMC_SETOPENSTATUS, usize::from(next_open)) != Some(0)
    {
        return;
    }
    if let Some(next_conv) = next_conv {
        if ime_ctrl(ime, IMC_SETCONVERSIONMODE, next_conv as usize) != Some(0) {
            return;
        }
        if !want
            && ime_ctrl(ime, IMC_GETCONVERSIONMODE, 0)
                .is_some_and(|c| (c as u32 & IME_CMODE_NATIVE) != 0)
        {
            let _ = ime_ctrl(ime, IMC_SETOPENSTATUS, 0);
        }
    }
    if let Some(mode) = &mut shared.lock().unwrap().sogou
        && mode.ime == ime.0 as usize
        && mode.source == source
        && mode.chinese != (mode.open && (mode.use_open || mode.native))
    {
        mode.chinese = want;
    }
}

fn toggle_mode_unlocked(
    shared: &SharedState,
    target: HWND,
    root: HWND,
    desired: Option<bool>,
) -> Snapshot {
    let ime_info = query_window_ime(target);
    let source = InputSource::current(target);
    if is_chinese_lang(source.layout as u16) {
        if let Some((ime_wnd, open, conv)) = ime_info
            && (conv & IME_CMODE_NOCONVERSION) == 0
        {
            set_mode(shared, ime_wnd, source, open, conv, desired);
        }
        sample_unlocked(shared, target, root)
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
        let mut snap = sample_unlocked(shared, target, root);
        if posted {
            let sink = shared.lock().unwrap().sink_hwnd;
            snap.chinese = true;
            snap.source = InputSource::for_layout(zh_hkl);
            snap.lang = lang_tag(snap.source.layout as u16);
            snap.name = snap.source.name(shared);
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
        sample_unlocked(shared, target, root)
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
    let mut snap = sample_unlocked(shared, target, root);
    // 英文下 Ctrl+. 可能交给前台应用；不为切标点擅自开启中文。
    let Some(current) = snap.conversion_bit(bit) else {
        return snap;
    };
    if desired == Some(current) {
        return snap;
    }
    // 搜狗和微信直接写转换码可能只改变回读值，微软拼音的标点也一样。
    let hotkey = snap.sogou_shortcuts || snap.source.clsid() == Some(CLSID_WETYPE);
    let shortcut = match bit {
        IME_CMODE_FULLSHAPE if hotkey => Some((VK_SHIFT, VK_SPACE)),
        IME_CMODE_SYMBOL if hotkey || snap.source.clsid() == Some(CLSID_MS_PINYIN) => {
            Some((VK_CONTROL, VK_OEM_PERIOD))
        }
        _ => None,
    };
    if let Some((modifier, key)) = shortcut {
        if InputSource::current(target) == snap.source && send_shortcut(target, root, modifier, key)
        {
            shared.lock().unwrap().conversion_key(&mut snap, bit, None);
            // 快捷键异步生效，监听线程稍后再用真实读数对账。
            if bit == IME_CMODE_FULLSHAPE {
                snap.full_shape = !current;
            } else {
                snap.chinese_punctuation = !current;
            }
        }
        return snap;
    }
    let ime_wnd = HWND(snap.ime_window as *mut _);
    if let Some(base) = ime_ctrl(ime_wnd, IMC_GETCONVERSIONMODE, 0).map(|c| c as u32)
        && base & IME_CMODE_NOCONVERSION == 0
    {
        let next = compute_toggled_bit(base, bit, !current);
        if next != base {
            let _ = ime_ctrl(ime_wnd, IMC_SETCONVERSIONMODE, next as usize);
        }
    }
    sample_unlocked(shared, target, root)
}

fn key_input(key: VIRTUAL_KEY, up: bool, tag: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                dwExtraInfo: tag as usize,
                ..Default::default()
            },
        },
    }
}

fn send_shortcut(target: HWND, root: HWND, modifier: VIRTUAL_KEY, key: VIRTUAL_KEY) -> bool {
    // 全局按键不能发给已失焦的窗口，也不能和用户按住的快捷键组合。
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetGUIThreadInfo(0, &mut gui).is_err()
            || gui.hwndFocus != target
            || GetForegroundWindow() != root
            || [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN, key]
                .iter()
                .any(|k| GetAsyncKeyState(i32::from(k.0)) < 0)
        {
            return false;
        }
        let inputs = [
            key_input(modifier, false, SHORTCUT_INPUT),
            key_input(key, false, SHORTCUT_INPUT),
            key_input(key, true, SHORTCUT_INPUT),
            key_input(modifier, true, SHORTCUT_INPUT),
        ];
        let size = size_of::<INPUT>() as i32;
        match SendInput(&inputs, size) {
            4 => true,
            0 => false,
            n => {
                // 若只送达部分按键，补发对应抬起，避免修饰键卡住。
                SendInput(&inputs[if n == 2 { 2 } else { 3 }..], size);
                false
            }
        }
    }
}

pub fn toggle_caps(shared: &SharedState, desired: Option<bool>) -> Snapshot {
    let current = caps_lock_on();
    let want = desired.unwrap_or(!current);
    let inputs = [false, true].map(|up| key_input(VK_CAPITAL, up, 0));
    let sent = want != current && unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) == 2 };
    let mut snap = sample(shared);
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
        CreateWindowExW, DestroyWindow, GetDesktopWindow, WINDOW_EX_STYLE, WINDOW_STYLE,
    };

    fn tip(clsid: u128) -> InputSource {
        InputSource {
            layout: 0x0804_0804,
            tip: Some((clsid, 1)),
        }
    }

    #[test]
    fn switching_profile_on_same_layout_discards_the_previous_inference() {
        let mut tracker = Tracker::default();
        let ime = HWND::default();
        let first = tip(CLSID_SOGOU_PINYIN);
        let other = InputSource {
            tip: Some((CLSID_SOGOU_PINYIN, 2)),
            ..first
        };
        assert_ne!(first.id(), other.id());
        assert_ne!(tip(CLSID_MS_PINYIN).id(), tip(CLSID_WETYPE).id());
        assert!(tracker.mode(ime, first, true, 1).0);
        let start = tracker.sogou.unwrap();
        assert_eq!(tracker.settle_shift(start), Some(false));
        assert!(tracker.mode(ime, other, true, 1).0);
        assert_eq!(tracker.settle_shift(start), None);
    }

    #[test]
    fn wetype_follows_open_even_when_native_bit_is_stuck() {
        // Paseo 实测开关 1 → 0 → 1，转换码始终为 0x8；其他窗口也可能残留原生位。
        let mut tracker = Tracker::default();
        let ime = HWND::default();
        for conv in [IME_CMODE_FULLSHAPE, IME_CMODE_NATIVE] {
            for open in [true, false, true] {
                let (zh, use_open) = tracker.mode(ime, tip(CLSID_WETYPE), open, conv);
                assert_eq!(zh, open);
                assert_eq!(
                    compute_toggled_mode(open, conv, !open, use_open, Some(CLSID_WETYPE)),
                    (!open, None)
                );
            }
        }
        assert!(
            !tracker
                .mode(ime, InputSource::default(), true, IME_CMODE_FULLSHAPE)
                .0
        );
        tracker.wetype_key(tip(CLSID_WETYPE), 1, IME_CMODE_FULLSHAPE);
        assert_eq!(tracker.wetype_shape, None);
        tracker.wetype_shape = Some(false);
        tracker.wetype_key(tip(CLSID_WETYPE), 1, IME_CMODE_FULLSHAPE);
        assert_eq!(tracker.wetype_shape, Some(true));
        tracker.wetype_key(tip(CLSID_SOGOU_PINYIN), 1, IME_CMODE_FULLSHAPE);
        assert_eq!(tracker.wetype_shape, Some(true));
    }

    #[test]
    fn wetype_punctuation_survives_shift_but_not_an_input_source_switch() {
        let mut tracker = Tracker::default();
        let wx = tip(CLSID_WETYPE);
        let ime = HWND(1 as _);
        tracker.wetype_key(wx, 1, IME_CMODE_SYMBOL);
        tracker.mode(ime, wx, false, 0x401);
        tracker.mode(ime, wx, true, 0x401);
        assert!(tracker.wetype_english_punct.contains(&1));
        assert!(!tracker.wetype_english_punct.contains(&2));
        tracker.wetype_key(wx, 1, IME_CMODE_SYMBOL);
        assert!(tracker.wetype_english_punct.is_empty());
        tracker.wetype_key(wx, 1, IME_CMODE_SYMBOL);
        tracker.mode(ime, tip(CLSID_MS_PINYIN), true, 1);
        assert!(tracker.wetype_english_punct.is_empty());
    }

    #[test]
    fn microsoft_pinyin_english_clears_symbol_but_keeps_width() {
        for width in [0, IME_CMODE_FULLSHAPE] {
            assert_eq!(
                compute_toggled_mode(true, 0x401 | width, false, false, Some(CLSID_MS_PINYIN)),
                (true, Some(width))
            );
        }
    }

    #[test]
    fn sogou_follows_the_changing_signal_and_preserves_private_bits() {
        let mut t = Tracker::default();
        let ime = HWND::default();
        for id in [tip(CLSID_SOGOU_PINYIN), tip(CLSID_SOGOU_WUBI)] {
            assert_eq!(t.mode(ime, id, true, 8), (true, true));
            let start = t.sogou.unwrap();
            assert_eq!(t.mode(ime, id, false, 8), (false, true));
            assert_eq!(t.settle_shift(start), None);
            assert_eq!(t.mode(ime, id, true, 0x401), (true, true));
            assert_eq!(t.mode(ime, id, true, 0x408), (false, false));
            assert_eq!(t.mode(ime, id, true, 0x409), (true, false));
            assert_eq!(
                compute_toggled_mode(true, 0x409, false, false, id.clsid()),
                (true, Some(0x408))
            );
        }
        let id = tip(CLSID_SOGOU_PINYIN);
        assert_eq!(t.mode(ime, id, true, 0x1000_0008), (false, false));
        assert_eq!(t.mode(ime, id, true, 0x1000_0409), (true, false));
        assert_eq!(
            compute_toggled_mode(true, 0x1000_0409, false, false, id.clsid()),
            (true, Some(0x1000_0408))
        );
        assert_eq!(
            compute_toggled_bit(0x1000_0401, IME_CMODE_FULLSHAPE, true),
            0x1000_0409
        );
        assert_eq!(
            compute_toggled_bit(0x1000_0409, IME_CMODE_FULLSHAPE, false),
            0x1000_0401
        );
    }

    #[test]
    fn sogou_shortcuts_follow_output_until_the_ime_reports_a_change() {
        let mut t = Tracker::default();
        let source = tip(CLSID_SOGOU_PINYIN);
        let mut snap = Snapshot {
            chinese: true,
            caps_lock: false,
            full_shape: false,
            chinese_punctuation: true,
            controllable: true,
            convertible: true,
            shape_available: true,
            shape_controllable: false,
            sogou_shortcuts: true,
            source,
            ime_window: 1,
            lang: "zh-CN".into(),
            name: "搜狗拼音".into(),
            window: 2,
        };
        // 16.11 新窗口初始值和点选英文标点后的值同为 0x1，实际输出分别是「，。」和「,.」。
        assert_eq!(t.conversion(1, source, 1), Some(0x401));
        t.sogou_status_click(1);
        assert_eq!(t.conversion(1, source, 1), Some(1));
        snap.chinese_punctuation = false;
        t.conversion_key(&mut snap, IME_CMODE_FULLSHAPE, None);
        assert!(!snap.full_shape);
        t.conversion_key(&mut snap, IME_CMODE_SYMBOL, None);
        assert_eq!(t.conversion(1, source, 1), Some(0x401));
        snap.shape_controllable = true;
        t.conversion_key(&mut snap, IME_CMODE_FULLSHAPE, None);
        assert_eq!(t.conversion(1, source, 1), Some(0x409));

        // 右键菜单写回真实宽度。标点位先于 RawInput 变化时，不应再翻转第二次。
        assert_eq!(t.conversion(1, source, 0x409), Some(0x409));
        snap.full_shape = true;
        let last = snap.clone();
        assert_eq!(t.conversion(1, source, 9), Some(9));
        snap.chinese_punctuation = false;
        t.conversion_key(&mut snap, IME_CMODE_SYMBOL, Some(&last));
        assert_eq!(t.conversion(1, source, 9), Some(9));
        snap.chinese = false;
        t.conversion_key(&mut snap, IME_CMODE_SYMBOL, None);
        assert_eq!(t.conversion(1, source, 9), Some(9));
        assert_eq!(t.conversion(1, source, 8), Some(8));
        assert_eq!(t.conversion(1, source, 0x409), Some(0x409));
    }

    #[test]
    fn sogou_inference_is_scoped_to_the_ime_window_and_profile() {
        let mut t = Tracker::default();
        let source = tip(CLSID_SOGOU_PINYIN);
        let ime = unsafe { GetDesktopWindow() }.0 as usize;
        assert_eq!(t.conversion(ime, source, 1), Some(0x401));
        t.sogou_status_click(ime);
        assert_eq!(t.conversion(1, source, 1), Some(0x401));
        assert_eq!(t.conversion(ime, source, 1), Some(1));
        assert_eq!(t.conversion(1, source, 0x1000_0001), None);
        assert_eq!(t.conversion(1, tip(CLSID_SOGOU_WUBI), 1), None);
        assert_eq!(t.conversion(1, tip(CLSID_WETYPE), 1), None);
        assert_eq!(t.conversion(1, source, 1), Some(0x401));
    }

    #[test]
    fn sogou_solo_shift_only_fills_in_silent_readings() {
        let mut t = Tracker::default();
        let ime = HWND::default();
        let id = tip(CLSID_SOGOU_PINYIN);
        assert!(t.mode(ime, id, true, 1).0);
        assert_eq!(t.sogou.unwrap().shift_delay(), Duration::from_millis(350));
        assert_eq!(t.settle_shift(t.sogou.unwrap()), Some(false));
        assert!(!t.mode(ime, id, true, 9).0);
        assert!(!t.mode(ime, id, false, 9).0);
        assert!(t.mode(ime, id, true, 9).0);
        for _ in 0..2 {
            assert_eq!(t.sogou.unwrap().shift_delay(), Duration::from_secs(2));
            assert_eq!(t.settle_shift(t.sogou.unwrap()), None);
        }
        assert_eq!(t.sogou.unwrap().shift_delay(), Duration::from_millis(350));
        assert_eq!(t.settle_shift(t.sogou.unwrap()), Some(false));
        let start = t.sogou.unwrap();
        assert!(t.mode(ime, tip(CLSID_WETYPE), true, 9).0);
        assert_eq!(t.settle_shift(start), None);
    }

    #[test]
    fn decode_flags_separates_mode_and_conversion_and_respects_noconversion() {
        assert_eq!(
            decode_flags(0x0804, true, 0x1000_0408, true, false),
            (false, true, false, true, true)
        );
        assert_eq!(
            decode_flags(
                0x0804,
                true,
                IME_CMODE_NATIVE | IME_CMODE_SYMBOL,
                true,
                true
            ),
            (true, false, true, true, true)
        );
        assert_eq!(
            decode_flags(
                0x0804,
                true,
                IME_CMODE_NATIVE | IME_CMODE_FULLSHAPE | IME_CMODE_NOCONVERSION,
                true,
                true
            ),
            (false, false, false, false, false)
        );
        assert_eq!(
            decode_flags(0x0804, false, 0, true, false),
            (false, false, false, false, false)
        );
        assert_eq!(
            decode_flags(0x0409, true, 0, true, false),
            (false, false, false, true, false)
        );
        assert_eq!(
            decode_flags(0x0409, true, 0, false, false),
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
        let _com = Apartment::enter();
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
        let s = sample_unlocked(&shared, edit, edit);
        assert!(!s.name.is_empty() && !s.lang.is_empty());
        if s.convertible {
            let zh = toggle_mode_unlocked(&shared, edit, edit, Some(true));
            assert!(zh.chinese);
            // 测试框不在前台，依赖快捷键的搜狗不能向当前用户窗口发键。
            let direct = zh.shape_controllable && !zh.sogou_shortcuts;
            let full =
                toggle_conv_bit_unlocked(&shared, edit, edit, IME_CMODE_FULLSHAPE, Some(true));
            assert_eq!(full.full_shape, direct || zh.full_shape);
            assert!(full.chinese);
            let en = toggle_mode_unlocked(&shared, edit, edit, Some(false));
            assert!(!en.chinese);
            let half =
                toggle_conv_bit_unlocked(&shared, edit, edit, IME_CMODE_FULLSHAPE, Some(false));
            assert_eq!(half.full_shape, !direct && en.full_shape);
            assert!(!half.chinese);
            let en_full =
                toggle_conv_bit_unlocked(&shared, edit, edit, IME_CMODE_FULLSHAPE, Some(true));
            assert_eq!(en_full.full_shape, direct || en.full_shape);
            assert!(!en_full.chinese);
        }
        unsafe {
            let _ = DestroyWindow(edit);
        }
    }
}
