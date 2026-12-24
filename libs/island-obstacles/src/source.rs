use super::intersection;
use windows::Win32::{Foundation::*, Graphics::Dwm::*, UI::WindowsAndMessaging::*};

fn shell_class(class: &[u16]) -> bool {
    [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "MultitaskingViewFrame",
    ]
    .iter()
    .any(|name| class.iter().copied().eq(name.encode_utf16()))
}

fn visible_top_level(style: WINDOW_STYLE) -> bool {
    style.contains(WS_VISIBLE) && (style & (WS_MINIMIZE | WS_CHILD)).0 == 0
}

pub(super) fn external_window(hwnd: HWND) -> Option<(u32, WINDOWINFO)> {
    visible_window(hwnd).filter(|(pid, _)| *pid != std::process::id())
}

fn visible_window(hwnd: HWND) -> Option<(u32, WINDOWINFO)> {
    let mut info = WINDOWINFO {
        cbSize: size_of::<WINDOWINFO>() as u32,
        ..Default::default()
    };
    let mut pid = 0;
    let mut class = [0; 256];
    let mut cloaked = 0u32;
    // SAFETY: USER32、DWM 只写入指定长度的栈缓冲区；激活后已销毁的窗口直接忽略。
    unsafe {
        if hwnd.is_invalid()
            || GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0
            || pid == 0
            || GetWindowInfo(hwnd, &mut info).is_err()
            || !visible_top_level(info.dwStyle)
            || GetAncestor(hwnd, GA_ROOT) != hwnd
            || hwnd == GetDesktopWindow()
            || hwnd == GetShellWindow()
        {
            return None;
        }
        let len = GetClassNameW(hwnd, &mut class) as usize;
        if len == 0
            || shell_class(&class[..len])
            || DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            )
            .is_err()
            || cloaked != 0
        {
            return None;
        }
    }
    Some((pid, info))
}

// DWM 给出整组标题栏按钮相对于窗口（含不可见边框）的边界，不能按按钮数等分。
fn caption(window: RECT, local: RECT) -> Option<RECT> {
    // 部分自绘标题栏只报告右侧锚点和高度。仅对紧贴右上角的零宽矩形，
    // 用标题栏高度估算一个关闭按钮的范围；保留原生按钮组的精确边界。
    let mut local = local;
    if local.left == local.right {
        let height = local.bottom.checked_sub(local.top)?;
        let width = window.right.checked_sub(window.left)?;
        let inset = width.checked_sub(local.right)?;
        if height <= 0 || !(0..=height).contains(&inset) || !(0..=height).contains(&local.top) {
            return None;
        }
        local.left = local.right.checked_sub(height.checked_mul(2)?)?;
        local.right = width;
        local.bottom = local.bottom.checked_add(height / 2)?;
    }
    let r = RECT {
        left: window.left.checked_add(local.left)?,
        top: window.top.checked_add(local.top)?,
        right: window.left.checked_add(local.right)?,
        bottom: window.top.checked_add(local.bottom)?,
    };
    (intersection(window, r) == Some(r)).then_some(r)
}
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Source {
    pub hwnd: usize,
    pub pid: u32,
    pub window: RECT,
}

impl Source {
    pub fn lookup(handle: usize) -> Option<Self> {
        let (pid, info) = external_window(HWND(handle as *mut _))?;
        if info.dwExStyle.contains(WS_EX_LAYERED | WS_EX_TRANSPARENT) {
            return None;
        }
        Some(Self {
            hwnd: handle,
            pid,
            window: info.rcWindow,
        })
    }

    pub fn caption(self) -> Option<RECT> {
        let mut local = RECT::default();
        // SAFETY: DWM 只写入调用方的 RECT；窗口已销毁时丢弃结果。
        unsafe {
            DwmGetWindowAttribute(
                HWND(self.hwnd as *mut _),
                DWMWA_CAPTION_BUTTON_BOUNDS,
                (&raw mut local).cast(),
                size_of::<RECT>() as u32,
            )
            .ok()?;
        }
        caption(self.window, local)
    }
}
