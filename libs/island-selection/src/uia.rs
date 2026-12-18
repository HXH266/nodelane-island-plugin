use crate::copy;
use windows::{
    Win32::{
        Foundation::HWND,
        Globalization::{
            U_ZERO_ERROR, UBRK_CHARACTER, UBRK_SENTENCE, UBRK_WORD, ubrk_close, ubrk_open,
            ubrk_preceding,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Threading::GetCurrentProcessId,
            Variant::VT_BOOL,
        },
        UI::{
            Accessibility::{
                CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern,
                IUIAutomationTextRange, TextPatternRangeEndpoint_End as END,
                TextPatternRangeEndpoint_Start as START, TextUnit_Character,
                UIA_IsGridPatternAvailablePropertyId, UIA_IsPasswordPropertyId,
                UIA_IsSelectionPatternAvailablePropertyId, UIA_IsTextPatternAvailablePropertyId,
                UIA_TextPatternId, UIA_WindowControlTypeId,
            },
            WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
        },
    },
    core::{BSTR, Result, s},
};

const CHUNK: usize = 4096;
const READ_LIMIT: usize = CHUNK + 64;
pub const UNAVAILABLE: &str = "unavailable";
pub type Reply = std::result::Result<(String, Option<u64>), &'static str>;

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
        // SAFETY: 同一线程成功初始化过一次，所有 UIA 引用均已释放。
        unsafe { CoUninitialize() }
    }
}

pub fn automation() -> Result<IUIAutomation2> {
    // SAFETY: 本线程已初始化 COM。限制单次跨进程调用，避免目标窗口挂起时拖住卸载。
    unsafe {
        let uia: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        uia.SetConnectionTimeout(250)?;
        uia.SetTransactionTimeout(250)?;
        Ok(uia)
    }
}

fn cleartext(element: &IUIAutomationElement) -> bool {
    // SAFETY: 在绑定的 MTA 查询真实属性，禁止用默认 false 代替缺失的密码状态。
    let password = unsafe { element.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) };
    password.is_ok_and(|v| v.vt() == VT_BOOL && bool::try_from(&v) == Ok(false))
}

enum Source {
    Text(IUIAutomationTextRange),
    // 仅在开启兼容模式且刚发生文本手势时，才允许没有 UIA 端点的候选。
    Copy,
}

enum Cursor {
    Text(IUIAutomationTextRange),
    Copy(copy::Position),
}

fn text_source(element: &IUIAutomationElement, allow_copy: bool) -> Option<Source> {
    // SAFETY: COM 代理均由当前 MTA 持有。先校验数组长度，再取唯一范围，检测时不读文本。
    unsafe {
        let Ok(ranges) = element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .and_then(|pattern| pattern.GetSelection())
        else {
            // 有的控件声明 TextPattern 但不实现 GetSelection。明确的空选区和多选区不能兜底。
            return allow_copy.then_some(Source::Copy);
        };
        if ranges.Length().ok()? != 1 {
            return None;
        }
        let range = ranges.GetElement(0).ok()?;
        if range.CompareEndpoints(START, &range, END).ok()? >= 0
            || !cleartext(&range.GetEnclosingElement().ok()?)
        {
            return None;
        }
        Some(Source::Text(range))
    }
}

fn source(
    uia: &IUIAutomation2,
    focus: &IUIAutomationElement,
    window: HWND,
    pid: u32,
    allow_copy: bool,
) -> Option<Source> {
    let mut node = focus.clone();
    // SAFETY: 网页焦点可能在按钮等子控件上，沿当前窗口的控件树查最近的文本源。
    // 有独立选区的列表、表格不能越过；限制深度，避免异常提供程序形成循环。
    unsafe {
        let walker = uia.ControlViewWalker().ok()?;
        for depth in 0..32 {
            if node.CurrentProcessId().ok()? as u32 != pid {
                return None;
            }
            let available =
                |property| bool::try_from(&node.GetCurrentPropertyValue(property).ok()?).ok();
            let text = available(UIA_IsTextPatternAvailablePropertyId)?;
            // 焦点和实际文本源都必须显式声明非密码；中间容器不能穿过密码控件。
            let protected = if depth == 0 || text {
                !cleartext(&node)
            } else {
                node.CurrentIsPassword().ok()?.as_bool()
            };
            if protected {
                return None;
            }
            if text {
                return text_source(&node, allow_copy);
            }
            if available(UIA_IsSelectionPatternAvailablePropertyId)?
                || available(UIA_IsGridPatternAvailablePropertyId)?
            {
                return None;
            }
            if node.CurrentNativeWindowHandle().ok()? == window
                || node.CurrentControlType().ok()? == UIA_WindowControlTypeId
            {
                return allow_copy.then_some(Source::Copy);
            }
            node = walker.GetParentElement(&node).ok()?;
        }
    }
    None
}

pub struct Selection {
    pub window: HWND,
    element: IUIAutomationElement,
    source: Source,
    cursor: Option<(u64, Cursor)>,
    next: Option<(u64, Cursor)>,
}

impl Selection {
    pub fn detect(uia: &IUIAutomation2, window: HWND, allow_copy: bool) -> Option<Self> {
        let mut pid = 0;
        // SAFETY: 只查询前台窗口标识和焦点，不解引用 HWND。系统写入本地进程号。
        unsafe {
            if window.is_invalid()
                || GetForegroundWindow() != window
                || GetWindowThreadProcessId(window, Some(&mut pid)) == 0
                || pid == GetCurrentProcessId()
            {
                return None;
            }
            let element = uia.GetFocusedElement().ok()?;
            if !element.CurrentHasKeyboardFocus().ok()?.as_bool() {
                return None;
            }
            let source = source(uia, &element, window, pid, allow_copy)?;
            if matches!(source, Source::Copy) && !copy::allowed(window, &element) {
                return None;
            }
            (GetForegroundWindow() == window).then_some(Self {
                window,
                element,
                source,
                cursor: None,
                next: None,
            })
        }
    }

    pub fn same(&self, uia: &IUIAutomation2, now: &Self) -> bool {
        // SAFETY: 只比较同一 MTA 的控件和两端位置。不同代理对象也可能指向同一选区。
        unsafe {
            self.window == now.window
                && uia
                    .CompareElements(&self.element, &now.element)
                    .is_ok_and(|v| v.as_bool())
                && match (&self.source, &now.source) {
                    (Source::Text(a), Source::Text(b)) => {
                        a.CompareEndpoints(START, b, START) == Ok(0)
                            && a.CompareEndpoints(END, b, END) == Ok(0)
                    }
                    (Source::Copy, Source::Copy) => true,
                    _ => false,
                }
        }
    }

    pub fn recheck(&self, uia: &IUIAutomation2) -> Option<Self> {
        Self::detect(uia, self.window, matches!(self.source, Source::Copy))
    }

    fn matches(&self, uia: &IUIAutomation2) -> Option<Source> {
        let now = self.recheck(uia)?;
        // SAFETY: 跨进程比较期间也可能切走前台。
        (self.same(uia, &now) && unsafe { GetForegroundWindow() } == self.window)
            .then_some(now.source)
    }

    pub fn read(
        &mut self,
        uia: &IUIAutomation2,
        id: u64,
        resume: Option<u64>,
        copy_fallback: bool,
        authorized: impl Fn() -> bool,
    ) -> Reply {
        let source = self.matches(uia).ok_or(UNAVAILABLE)?;
        // 未领取或超时的结果不能推进游标，下一次请求携带的游标才代表已确认的位置。
        if self
            .next
            .as_ref()
            .is_some_and(|(key, _)| Some(*key) == resume)
        {
            self.cursor = self.next.take();
        }
        let previous = match (resume, &self.cursor) {
            (None, _) => None,
            (Some(key), Some((current, range))) if key == *current => Some(range),
            _ => return Err(UNAVAILABLE),
        };
        let part = match (&source, previous) {
            (Source::Text(range), None) => read_chunk(range, None, &authorized),
            (Source::Text(range), Some(Cursor::Text(prev))) => {
                read_chunk(range, Some(prev), &authorized)
            }
            _ => None,
        };
        let (text, cursor) = part
            .map(|(text, next)| (text, next.map(Cursor::Text)))
            .or_else(|| {
                if !copy_fallback || !authorized() {
                    return None;
                }
                // 只有首段可以发起复制；已有 UIA 游标时不能拼接来自另一种取词方式的后文。
                let position = match previous {
                    None => {
                        if matches!(source, Source::Text(_)) {
                            self.matches(uia)?;
                        }
                        None
                    }
                    Some(Cursor::Copy(pos)) => Some(*pos),
                    _ => return None,
                };
                let (text, next) = copy::read(self.window, &self.element, position, &authorized)?;
                Some((text, next.map(Cursor::Copy)))
            })
            .ok_or(UNAVAILABLE)?;
        self.matches(uia).ok_or(UNAVAILABLE)?;
        self.next = cursor.map(|position| (id, position));
        Ok((text, self.next.as_ref().map(|(key, _)| *key)))
    }
}

pub fn boundary(data: &[u16]) -> Option<usize> {
    if data.len() <= CHUNK {
        return Some(data.len());
    }
    // 剪贴板可能容纳整篇长文。和 UIA 一样只向后看 64 个码元，避免 ICU 的 i32 长度溢出。
    let data = &data[..data.len().min(READ_LIMIT)];
    // 优先选后半段的段落、句子和词边界，不为很短的开头单发一次请求。
    if let Some(end) = (CHUNK / 2..=CHUNK).rev().find(|&i| match data[i - 1] {
        0x0d => data[i] != 0x0a,
        0x0a | 0x2028 | 0x2029 => true,
        _ => false,
    }) {
        return Some(end);
    }
    for kind in [UBRK_SENTENCE, UBRK_WORD, UBRK_CHARACTER] {
        let mut status = U_ZERO_ERROR;
        // SAFETY: 系统 ICU 按 UTF-16 码元定位，迭代器在输入缓冲区释放前关闭。
        let end = unsafe {
            let it = ubrk_open(kind, s!(""), data.as_ptr(), data.len() as i32, &mut status);
            if it.is_null() {
                return None;
            }
            if status.0 > 0 {
                ubrk_close(it);
                return None;
            }
            let pos = ubrk_preceding(it, CHUNK as i32 + 1);
            ubrk_close(it);
            usize::try_from(pos).ok()?
        };
        if end >= CHUNK / 2 || (kind == UBRK_CHARACTER && end > 0) {
            return Some(end);
        }
    }
    // shortcut: 单个字素大于整块时仅保证标量完整，服务允许超大单次请求时再扩块。
    Some(CHUNK - usize::from((0xd800..=0xdbff).contains(&data[CHUNK - 1])))
}

fn read_chunk(
    range: &IUIAutomationTextRange,
    previous: Option<&IUIAutomationTextRange>,
    authorized: impl Fn() -> bool,
) -> Option<(String, Option<IUIAutomationTextRange>)> {
    // SAFETY: 只移动同一 MTA 上的范围副本，检查续读端点仍在原选区内部，不改变用户选区。
    unsafe {
        let rest = if let Some(prev) = previous {
            let rest = range.Clone().ok()?;
            if prev.CompareEndpoints(END, range, START).ok()? <= 0
                || prev.CompareEndpoints(END, range, END).ok()? >= 0
            {
                return None;
            }
            rest.MoveEndpointByRange(START, prev, END).ok()?;
            if rest.CompareEndpoints(START, prev, END).ok()? != 0
                || rest.CompareEndpoints(END, range, END).ok()? != 0
            {
                return None;
            }
            rest
        } else {
            // 首段只增加 COM 引用，不要求只读控件也支持 Clone。
            range.clone()
        };
        let data = checked_text(&rest, &authorized)?;
        verify_chunk(&rest, &data, authorized)
    }
}

fn checked_text(range: &IUIAutomationTextRange, authorized: &impl Fn() -> bool) -> Option<BSTR> {
    // SAFETY: 端点比较可能跨进程，每次取词紧邻检查密码属性和本次授权。
    unsafe {
        if !cleartext(&range.GetEnclosingElement().ok()?) || !authorized() {
            return None;
        }
        range.GetText(READ_LIMIT as i32).ok()
    }
}

fn verify_chunk(
    rest: &IUIAutomationTextRange,
    data: &[u16],
    authorized: impl Fn() -> bool,
) -> Option<(String, Option<IUIAutomationTextRange>)> {
    let end = boundary(data)?;
    let part = data.get(..end)?;
    if part.is_empty() || part.contains(&0) || !authorized() {
        return None;
    }
    let text = String::from_utf16(part).ok()?;
    // GetText 已多取 64 个码元。末段没有续读位置，网页表格的文本终点也可能早于选区终点。
    if end == data.len() {
        return Some((text, None));
    }
    // SAFETY: 查找结果可能位于同一段文字的另一次出现，先比较端点再使用。
    unsafe {
        if let Ok(found) = rest.FindText(&BSTR::from_wide(part), false, false)
            && found.CompareEndpoints(START, rest, START) == Ok(0)
            && found.CompareEndpoints(END, rest, END).is_ok_and(|v| v < 0)
            && found.CompareEndpoints(END, rest, START).ok()? > 0
            && &*checked_text(&found, &authorized)? == part
        {
            return Some((text, Some(found)));
        }
    }
    Some((text, Some(locate_prefix(rest, part, authorized)?)))
}

fn locate_prefix(
    rest: &IUIAutomationTextRange,
    part: &[u16],
    authorized: impl Fn() -> bool,
) -> Option<IUIAutomationTextRange> {
    // 跨格式时 FindText 可能失配。Character 并非总是 UTF-16 码元，先试等长，再二分定位。
    let (mut low, mut high) = (1, part.len() as i32);
    let mut count = high;
    // SAFETY: 只移动副本，越过原终点的候选范围绝不取词。
    unsafe {
        let prefix = rest.Clone().ok()?;
        while low <= high && authorized() {
            prefix.MoveEndpointByRange(END, rest, START).ok()?;
            prefix
                .MoveEndpointByUnit(END, TextUnit_Character, count)
                .ok()?;
            if prefix.CompareEndpoints(START, rest, START).ok()? != 0
                || prefix.CompareEndpoints(END, rest, START).ok()? <= 0
            {
                return None;
            }
            if prefix.CompareEndpoints(END, rest, END).ok()? < 0 {
                let actual = checked_text(&prefix, &authorized)?;
                if &*actual == part {
                    return Some(prefix);
                }
                if actual.len() < part.len() {
                    low = count + 1;
                    count = (low + high) / 2;
                    continue;
                }
            }
            high = count - 1;
            count = (low + high) / 2;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_control_rejects_password_and_degenerate_selection() {
        use std::{sync::mpsc, thread};
        use windows::{
            Win32::{
                Foundation::{LPARAM, WPARAM},
                UI::{Controls::EM_SETSEL, WindowsAndMessaging::*},
            },
            core::{PCWSTR, w},
        };
        let (send, receive) = mpsc::channel();
        let ui = thread::spawn(move || {
            // SAFETY: 仅创建并驱动本线程不可见的测试控件，不改动前台或剪贴板。
            unsafe {
                let edit = |style| {
                    CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("EDIT"),
                        w!("seeker"),
                        WS_POPUP | WINDOW_STYLE(style),
                        0,
                        0,
                        240,
                        30,
                        None,
                        None,
                        None,
                        None,
                    )
                    .unwrap()
                };
                let plain = edit((ES_MULTILINE | ES_AUTOHSCROLL | ES_AUTOVSCROLL) as u32);
                let masked = edit(ES_PASSWORD as u32);
                // 模拟文档内的焦点按钮和拥有独立选区的列表，均在隐藏的 EDIT 下。
                let child = |class: PCWSTR| {
                    CreateWindowExW(
                        Default::default(),
                        class,
                        None,
                        WS_CHILD | WS_VISIBLE,
                        0,
                        0,
                        40,
                        20,
                        Some(plain),
                        None,
                        None,
                        None,
                    )
                    .unwrap()
                };
                let button = child(w!("BUTTON"));
                let list = child(w!("LISTBOX"));
                send.send([plain, masked, button, list].map(|h| h.0 as usize))
                    .unwrap();
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    if msg.message == WM_CLOSE {
                        break;
                    }
                    DispatchMessageW(&msg);
                }
                DestroyWindow(masked).unwrap();
                DestroyWindow(plain).unwrap();
            }
        });
        let [plain, masked, button, list] = receive.recv().unwrap().map(|h| HWND(h as _));
        let _apartment = Apartment::new().unwrap();
        let uia = automation().unwrap();
        // SAFETY: 只向测试线程持有的隐藏窗口发消息，界面线程在测试结束后才释放它们。
        unsafe {
            let field = uia.ElementFromHandle(plain).unwrap();
            let single_range = |element| match text_source(element, false)? {
                Source::Text(range) => Some(range),
                Source::Copy => None,
            };
            assert!(cleartext(&field));
            assert!(!cleartext(&uia.ElementFromHandle(masked).unwrap()));
            let lookup = |start, allow| {
                let node = uia.ElementFromHandle(start).unwrap();
                source(&uia, &node, plain, GetCurrentProcessId(), allow)
            };
            assert!(lookup(masked, true).is_none());
            let select = |first, last| {
                SendMessageW(plain, EM_SETSEL, Some(WPARAM(first)), Some(LPARAM(last)))
            };
            select(0, 0);
            assert!(single_range(&field).is_none());
            assert!(lookup(plain, true).is_none());
            select(1, 4);
            let Some(Source::Text(parent)) = lookup(button, false) else {
                panic!("未找到外层文字选区");
            };
            assert_eq!(parent.GetText(-1).unwrap().to_string(), "eek");
            assert!(lookup(list, true).is_none());
            assert!(source(&uia, &field, plain, 0, true).is_none());
            let snapshot = || Selection {
                window: plain,
                element: field.clone(),
                source: Source::Text(single_range(&field).unwrap()),
                cursor: None,
                next: None,
            };
            let original = snapshot();
            select(1, 4);
            assert!(original.same(&uia, &snapshot()));
            for (a, b) in [(1, 5), (2, 4), (3, 5)] {
                select(a, b);
                assert!(!original.same(&uia, &snapshot()));
            }
            for (start, expected) in [(0, "seeker"), (3, "ker"), (5, "r")] {
                select(start, 6);
                let range = single_range(&field).unwrap();
                let (word, next) = read_chunk(&range, None, || true).unwrap();
                assert_eq!(word, expected);
                assert!(next.is_none());
            }
            // 用多一个位置的 EDIT 范围模拟网页单元格：FindText 命中全部正文，但早于选区结束。
            SetWindowTextW(plain, w!("seeker ")).unwrap();
            select(0, 7);
            let cell = single_range(&field).unwrap();
            let data = BSTR::from("seeker");
            let (word, next) = verify_chunk(&cell, &data, || true).unwrap();
            assert_eq!(word, "seeker");
            assert!(next.is_none());
            assert!(verify_chunk(&cell, &data, || false).is_none());
            for bad in [&[][..], &[0], &[0xd800]] {
                assert!(verify_chunk(&cell, bad, || true).is_none());
            }
            let oversized = "a".to_owned() + &"\u{301}".repeat(CHUNK + 32);
            for text in [
                "seeker\r\n".into(),
                "x".repeat(CHUNK - 2) + "🪐",
                "x".repeat(CHUNK) + "r",
                "字".repeat(501),
                "🪐".repeat(501),
                "第一行\r\n第二行 👨‍👩‍👧‍👧".into(),
                "🪐e\u{301}".repeat(1700),
                "x".repeat(CHUNK - 1) + "🪐" + &"y".repeat(CHUNK * 2),
                "x".repeat(CHUNK - 1) + "e\u{301}" + &"z".repeat(CHUNK),
                "x".repeat(CHUNK - 1) + "👨‍👩‍👧‍👧" + &"z".repeat(CHUNK),
                "x".repeat(CHUNK - 1) + "\r\n" + &"下一行\r\n".repeat(1200),
                " ".repeat(CHUNK + 32) + "尾巴",
                oversized.clone(),
            ] {
                let framed: Vec<u16> = format!("前缀{text}后缀\0").encode_utf16().collect();
                SetWindowTextW(plain, PCWSTR(framed.as_ptr())).unwrap();
                select(2, (framed.len() - 3) as isize);
                let whole = single_range(&field).unwrap();
                assert!(read_chunk(&whole, None, || false).is_none());
                let data = whole.GetText(READ_LIMIT as i32).unwrap();
                if data.len() > CHUNK && text != oversized {
                    let part = &data[..boundary(&data).unwrap()];
                    let prefix = locate_prefix(&whole, part, || true).unwrap();
                    assert_eq!(&*checked_text(&prefix, &|| true).unwrap(), part);
                }
                let mut cursor = None;
                let mut result = String::new();
                loop {
                    let (part, next) = read_chunk(&whole, cursor.as_ref(), || true).unwrap();
                    assert!(part.encode_utf16().count() <= CHUNK);
                    if cursor.is_some() {
                        let retry = read_chunk(&whole, cursor.as_ref(), || true).unwrap();
                        assert_eq!(part, retry.0);
                    }
                    if text != oversized {
                        assert!(!part.starts_with(['\u{301}', '\n']) && !part.ends_with('\r'));
                    }
                    result.push_str(&part);
                    assert!(text.starts_with(&result) && !part.is_empty());
                    if next.is_none() {
                        break;
                    }
                    cursor = next;
                }
                assert_eq!(result, text);
                assert!(
                    whole
                        .Compare(&single_range(&field).unwrap())
                        .unwrap()
                        .as_bool()
                );
            }
            PostMessageW(Some(plain), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        ui.join().unwrap();
    }

    #[test]
    fn chunk_boundary_prefers_paragraph_sentence_word_then_grapheme() {
        let cut = |text: String| boundary(&text.encode_utf16().collect::<Vec<_>>()).unwrap();
        let start = "x".repeat(3000);
        assert_eq!(cut(start.clone() + "\r\n" + &"句子。".repeat(500)), 3002);
        assert_eq!(cut(start.clone() + "。" + &"中文".repeat(700)), 3001);
        assert_eq!(cut(start.clone() + " " + &"a".repeat(1200)), 3001);
        for grapheme in ["e\u{301}", "🪐", "👨‍👩‍👧‍👧", "\r\n"] {
            assert_eq!(cut("x".repeat(CHUNK - 1) + grapheme + "b"), CHUNK - 1);
        }
        assert_eq!(cut("a".to_owned() + &"\u{301}".repeat(5000)), CHUNK);
        let long = "a".to_owned() + &"\u{301}".repeat(CHUNK - 2);
        assert_eq!(cut(long + "\u{1d165}\u{301}"), CHUNK - 1);
    }
}
