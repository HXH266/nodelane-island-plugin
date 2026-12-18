//! 仅在明确启用且用户点击后模拟复制。只读本次目标进程新写入的 Unicode 文本。

use crate::uia;
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HGLOBAL, HWND},
    System::{
        DataExchange::{
            CloseClipboard, GetClipboardData, GetClipboardOwner, GetClipboardSequenceNumber,
            OpenClipboard,
        },
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
    UI::{Accessibility::IUIAutomationElement, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

fn terminal(class: &str) -> bool {
    let name = class.to_ascii_lowercase();
    [
        "console", "cascadia", "terminal", "mintty", "putty", "conemu", "xterm", "wezterm",
    ]
    .iter()
    .any(|part| name.contains(part))
}

pub fn allowed(window: HWND, focus: &IUIAutomationElement) -> bool {
    // SAFETY: 终端中的 Ctrl+C 可能中断进程；检查顶层窗口和内嵌控件。
    unsafe {
        let mut name = [0; 256];
        let len = GetClassNameW(window, &mut name);
        len > 0
            && !terminal(&String::from_utf16_lossy(&name[..len as usize]))
            && focus
                .CurrentClassName()
                .is_ok_and(|class| !terminal(&class.to_string()))
    }
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                ..Default::default()
            },
        },
    }
}

fn send(window: HWND, focus: &IUIAutomationElement, authorized: &impl Fn() -> bool) -> Option<u32> {
    let keys = [
        key(VK_CONTROL, false),
        key(VK_C, false),
        key(VK_C, true),
        key(VK_CONTROL, true),
    ];
    // SAFETY: 不释放用户按着的修饰键，也不组合出其他快捷键。整批投递，部分成功时补发抬键。
    unsafe {
        if !allowed(window, focus)
            || [
                VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_C, VK_LBUTTON, VK_RBUTTON,
            ]
            .iter()
            .any(|vk| GetAsyncKeyState(vk.0.into()) < 0)
        {
            return None;
        }
        let old = GetClipboardSequenceNumber();
        if old == 0 || GetForegroundWindow() != window || !authorized() {
            return None;
        }
        let size = size_of::<INPUT>() as i32;
        match SendInput(&keys, size) {
            4 => Some(old),
            n => {
                if n > 0 {
                    SendInput(&keys[if n == 2 { 2 } else { 3 }..], size);
                }
                None
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct Position {
    sequence: u32,
    offset: usize,
    end: usize,
}

fn chunk(
    data: &[u16],
    sequence: u32,
    previous: Option<Position>,
) -> Option<(String, Option<Position>)> {
    // 续读只保存序列号和位置，不缓存整份原文，也不重复发 Ctrl+C。
    let (offset, end) = match previous {
        Some(pos) if sequence == pos.sequence && data.get(pos.end) == Some(&0) => {
            (pos.offset, pos.end)
        }
        Some(_) => return None,
        None => (0, data.iter().position(|&u| u == 0)?),
    };
    let rest = data.get(offset..end)?;
    let len = uia::boundary(rest)?;
    let text = String::from_utf16(rest.get(..len)?).ok()?;
    if text.is_empty() || text.contains('\0') {
        return None;
    }
    let offset = offset + len;
    Some((
        text,
        (offset < end).then_some(Position {
            sequence,
            offset,
            end,
        }),
    ))
}

fn owner_matches(window: HWND) -> bool {
    let mut target = 0;
    let mut owner = 0;
    // SAFETY: 调用方已打开剪贴板。序列号增加也可能来自别的软件，必须核对写入进程。
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut target)) != 0
            && GetClipboardOwner()
                .is_ok_and(|hwnd| GetWindowThreadProcessId(hwnd, Some(&mut owner)) != 0)
            && owner == target
    }
}

pub fn read(
    window: HWND,
    focus: &IUIAutomationElement,
    previous: Option<Position>,
    authorized: &impl Fn() -> bool,
) -> Option<(String, Option<Position>)> {
    let old = match previous {
        Some(pos) => pos.sequence,
        None => send(window, focus, authorized)?,
    };
    let deadline = Instant::now() + Duration::from_millis(500);
    // SAFETY: 剪贴板的句柄归系统所有。打开后再次核对序列号，所有退出路径均解锁并关闭。
    unsafe {
        let ready = |seq| {
            seq != 0
                && if previous.is_some() {
                    seq == old
                } else {
                    seq != old
                }
        };
        loop {
            if !authorized() || GetForegroundWindow() != window || Instant::now() >= deadline {
                return None;
            }
            let current = GetClipboardSequenceNumber();
            if previous.is_some() && current != old {
                return None;
            }
            if ready(current) && OpenClipboard(None).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let result = (|| {
            let seq = GetClipboardSequenceNumber();
            if !ready(seq)
                || !owner_matches(window)
                || GetForegroundWindow() != window
                || !authorized()
            {
                return None;
            }
            let data = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0.into()).ok()?.0);
            let bytes = GlobalSize(data);
            if bytes < 2 || bytes > isize::MAX as usize || GetClipboardSequenceNumber() != seq {
                return None;
            }
            let ptr = GlobalLock(data).cast::<u16>();
            if ptr.is_null() {
                return None;
            }
            let part = chunk(std::slice::from_raw_parts(ptr, bytes / 2), seq, previous);
            let _ = GlobalUnlock(data);
            part
        })();
        let _ = CloseClipboard();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_text_keeps_boundaries_and_never_continues_from_a_new_copy() {
        let text = "文".repeat(4095) + "🪐\n尾";
        let data: Vec<_> = text.encode_utf16().chain([0]).collect();
        let (first, pos) = chunk(&data, 5, None).unwrap();
        assert!(pos.is_some() && chunk(&data, 6, pos).is_none());
        assert!(chunk(&data[..100], 5, pos).is_none());
        let (last, end) = chunk(&data, 5, pos).unwrap();
        assert!(end.is_none());
        assert_eq!(first + &last, text);
        for bad in [&[][..], &[0], &[1], &[0xd800, 0]] {
            assert!(chunk(bad, 5, None).is_none());
        }
        assert!(terminal("CASCADIA_HOSTING_WINDOW_CLASS") && terminal("ConsoleWindowClass"));
        assert!(!terminal("Chrome_WidgetWin_1"));
    }
}
