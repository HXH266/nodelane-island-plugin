//! 参考 STranslate 的拖选和双击判定。钩子只产生候选手势，不吞输入、不取词。

use crate::watch::{Change, queue};
use std::cell::Cell;
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::{
            LibraryLoader::{
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW,
            },
            Threading::GetCurrentProcessId,
        },
        UI::{Input::KeyboardAndMouse::GetDoubleClickTime, WindowsAndMessaging::*},
    },
    core::{Owned, PCWSTR},
};

#[derive(Clone, Copy)]
struct Click {
    window: HWND,
    point: POINT,
    time: u32,
}

impl Click {
    fn follows(self, first: Self, time: u32, width: u32, height: u32) -> bool {
        self.window == first.window
            && self.time.wrapping_sub(first.time) <= time
            && self.point.x.abs_diff(first.point.x) <= width / 2
            && self.point.y.abs_diff(first.point.y) <= height / 2
    }
}

#[derive(Clone, Copy)]
struct Press {
    start: Click,
    drag_x: u32,
    drag_y: u32,
    text: bool,
    dragged: bool,
    double: bool,
}

impl Press {
    fn update(&mut self, point: POINT, text: bool) {
        // 拖出文字区域后光标可能变回箭头；折返也不能把拖动算成单击。
        self.text |= text;
        self.dragged |= self.start.point.x.abs_diff(point.x) >= self.drag_x
            || self.start.point.y.abs_diff(point.y) >= self.drag_y;
    }

    fn selected(self) -> bool {
        self.text && (self.dragged || self.double)
    }
}

thread_local! {
    static PRESS: Cell<Option<Press>> = const { Cell::new(None) };
    static FIRST: Cell<Option<Click>> = const { Cell::new(None) };
    static TIMER: Cell<Option<(usize, HWND)>> = const { Cell::new(None) };
}

pub fn reset() {
    FIRST.set(None);
    PRESS.set(None);
    if let Some((id, _)) = TIMER.take() {
        // SAFETY: 只取消安装线程自己的无窗口计时器。
        unsafe {
            let _ = KillTimer(None, id);
        }
    }
}

pub fn foreground(window: HWND) {
    // 在非活动窗口直接拖选时，按下会先激活目标窗口；只丢弃其他窗口的手势。
    if PRESS.get().is_some_and(|p| p.start.window != window)
        || FIRST.get().is_some_and(|c| c.window != window)
        || TIMER.get().is_some_and(|(_, w)| w != window)
    {
        reset();
    }
}

pub fn elapsed(id: usize) {
    if let Some((active, window)) = TIMER.get()
        && active == id
    {
        reset();
        // SAFETY: 切窗时丢弃尚未处理的手势。
        if unsafe { GetForegroundWindow() } == window {
            queue(Change::Gesture(window.0 as usize));
        }
    }
}

fn text_cursor() -> bool {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: 系统共享光标只比较句柄，不释放。
    unsafe { GetCursorInfo(&mut info).is_ok() && LoadCursorW(None, IDC_IBEAM) == Ok(info.hCursor) }
}

fn input(message: u32, data: &MSLLHOOKSTRUCT) {
    if data.flags & LLMHF_INJECTED != 0 {
        return;
    }
    if message == WM_LBUTTONDOWN {
        let first = FIRST.take();
        reset();
        // SAFETY: 以按下位置的真实窗口区分非激活临时岛，点击「译」不能清掉原选区。
        unsafe {
            let window = GetAncestor(WindowFromPoint(data.pt), GA_ROOT);
            let mut pid = 0;
            if GetWindowThreadProcessId(window, Some(&mut pid)) == 0 || pid == GetCurrentProcessId()
            {
                return;
            }
            queue(Change::Clear);
            let start = Click {
                window,
                point: data.pt,
                time: data.time,
            };
            let metric = |id| GetSystemMetrics(id).max(1) as u32;
            PRESS.set(Some(Press {
                start,
                drag_x: metric(SM_CXDRAG),
                drag_y: metric(SM_CYDRAG),
                text: text_cursor(),
                dragged: false,
                double: first.is_some_and(|prev| {
                    start.follows(
                        prev,
                        GetDoubleClickTime(),
                        metric(SM_CXDOUBLECLK),
                        metric(SM_CYDOUBLECLK),
                    )
                }),
            }));
        }
    } else if matches!(message, WM_MOUSEMOVE | WM_LBUTTONUP)
        && let Some(mut press) = PRESS.take()
    {
        press.update(data.pt, !press.text && text_cursor());
        if message == WM_MOUSEMOVE {
            PRESS.set(Some(press));
        } else if press.selected() {
            // SAFETY: 低级钩子早于目标处理松键。延后一轮再查选区，避免读到上一次选择。
            let timer = unsafe { SetTimer(None, 0, 40, None) };
            if timer != 0 {
                TIMER.set(Some((timer, press.start.window)));
            }
        } else if press.text {
            FIRST.set(Some(press.start));
        }
    }
}

unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: 仅 HC_ACTION 对应的回调期间 lParam 指向有效的鼠标事件。
    unsafe {
        if code == HC_ACTION as i32 {
            input(w.0 as u32, &*(l.0 as *const MSLLHOOKSTRUCT));
        }
        CallNextHookEx(None, code, w, l)
    }
}

pub fn install() -> Option<Owned<HHOOK>> {
    // SAFETY: 按回调地址定位当前影子 DLL，不额外持有模块引用，卸载前在本线程卸钩。
    unsafe {
        let mut module = HMODULE::default();
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(hook as *const u16),
            &mut module,
        )
        .ok()?;
        let handle = SetWindowsHookExW(WH_MOUSE_LL, Some(hook), Some(module.into()), 0).ok()?;
        Some(Owned::new(handle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_drag_or_nearby_double_click_only() {
        let start = Click {
            window: HWND::default(),
            point: POINT { x: -8, y: 10 },
            time: u32::MAX - 10,
        };
        let mut press = Press {
            start,
            drag_x: 4,
            drag_y: 8,
            text: false,
            dragged: false,
            double: false,
        };
        press.update(POINT { x: -4, y: 10 }, false);
        assert!(!press.selected());
        press.update(start.point, true);
        assert!(press.selected());
        let second = Click { time: 25, ..start };
        press.dragged = false;
        assert!(!press.selected());
        press.double = second.follows(start, 100, 4, 4);
        assert!(press.selected());
        assert!(!second.follows(start, 30, 4, 4));
        assert!(
            !Click {
                point: POINT { x: -5, y: 10 },
                ..second
            }
            .follows(start, 100, 4, 4)
        );
        assert!(
            !Click {
                window: HWND(1 as _),
                ..second
            }
            .follows(start, 100, 4, 4)
        );
    }

    #[test]
    fn activation_keeps_the_drag_but_switching_cancels_its_timer() {
        let window = HWND(1 as _);
        PRESS.set(Some(Press {
            start: Click {
                window,
                point: POINT::default(),
                time: 0,
            },
            drag_x: 4,
            drag_y: 4,
            text: true,
            dragged: false,
            double: false,
        }));
        foreground(window);
        let mut up = MSLLHOOKSTRUCT {
            pt: POINT { x: 10, y: 0 },
            flags: LLMHF_INJECTED,
            ..Default::default()
        };
        input(WM_LBUTTONUP, &up);
        assert!(PRESS.get().is_some() && TIMER.get().is_none());
        up.flags = 0;
        input(WM_LBUTTONUP, &up);
        let (id, target) = TIMER.get().unwrap();
        assert_eq!(target, window);
        elapsed(0);
        assert!(TIMER.get().is_some());
        foreground(HWND(2 as _));
        assert!(TIMER.get().is_none());
        elapsed(id);
        assert!(PRESS.get().is_none() && FIRST.get().is_none());
    }
}
