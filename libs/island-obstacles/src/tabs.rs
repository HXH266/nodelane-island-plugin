//! 单步读取窗口顶部的容器和标签栏；不进入网页文档，不按窗口标题或进程匹配。
use super::adapters::*;
use super::{Mailbox, Source, intersection};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        Arc, Mutex, Weak,
        mpsc::{Receiver, SyncSender},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{
            Com::*,
            Threading::{CreateEventW, INFINITE, SetEvent},
        },
        UI::Accessibility::*,
    },
    core::{AgileReference, Interface, Ref, Result, implement, interface},
};

use std::mem::ManuallyDrop;
use windows::Win32::System::Variant::VARIANT;
// SAFETY: 与 IUIAutomationPropertyChangedEventHandler 的 IID 和 ABI 一致。windows 0.62.2
// 生成的回调会析构按值传入的 [in] VARIANT，导致 UIA 再次释放边界 SAFEARRAY。
// ManuallyDrop 只去除析构，内存布局不变，参数仍由 UIA 持有。
#[interface("40cd37d4-c756-4b0c-8c6f-bddfeeb13b50")]
unsafe trait BorrowedPropertyHandler: windows::core::IUnknown {
    fn changed(
        &self,
        sender: Ref<IUIAutomationElement>,
        id: UIA_PROPERTY_ID,
        value: ManuallyDrop<VARIANT>,
    ) -> Result<()>;
}

#[implement(
    IUIAutomationStructureChangedEventHandler,
    BorrowedPropertyHandler,
    Agile = false
)]
struct Changed(Weak<SyncSender<()>>);

impl Changed {
    fn wake(&self) -> Result<()> {
        if let Some(tx) = self.0.upgrade() {
            let _ = tx.try_send(());
        }
        Ok(())
    }
}

impl IUIAutomationStructureChangedEventHandler_Impl for Changed_Impl {
    fn HandleStructureChangedEvent(
        &self,
        _: Ref<IUIAutomationElement>,
        _: StructureChangeType,
        _: *const SAFEARRAY,
    ) -> Result<()> {
        self.wake()
    }
}

impl BorrowedPropertyHandler_Impl for Changed_Impl {
    // SAFETY: UIA 在调用期间借出参数，通知只投递信号，不访问或保存参数。
    unsafe fn changed(
        &self,
        _: Ref<IUIAutomationElement>,
        _: UIA_PROPERTY_ID,
        _: ManuallyDrop<VARIANT>,
    ) -> Result<()> {
        self.wake()
    }
}

struct Scan<'a> {
    walker: &'a IUIAutomationTreeWalker,
    cache: &'a IUIAutomationCacheRequest,
    band: RECT,
    remaining: usize,
    deadline: Instant,
    strip: Option<IUIAutomationElement>,
    buttons: Vec<RECT>,
}

impl Scan<'_> {
    fn children(
        &mut self,
        parent: &IUIAutomationElement,
        depth: u8,
        tab: Option<RECT>,
    ) -> Option<RECT> {
        if depth == 0 {
            return None;
        }
        let mut previous: Option<IUIAutomationElement> = None;
        let mut row = DocumentRow::default();
        let mut direct = None;
        // SAFETY: 逐个读取当前 MTA 的元素；只读标签内或窗口首行按钮的标识和名称。
        unsafe {
            while self.remaining > 0 && Instant::now() < self.deadline {
                self.remaining -= 1;
                let next = if let Some(prev) = &previous {
                    self.walker
                        .GetNextSiblingElementBuildCache(prev, self.cache)
                } else {
                    self.walker
                        .GetFirstChildElementBuildCache(parent, self.cache)
                };
                let Ok(node) = next else {
                    break;
                };
                let node = &*previous.insert(node);
                let (Ok(kind), Ok(bounds)) =
                    (node.CachedControlType(), node.CachedBoundingRectangle())
                else {
                    continue;
                };
                if node.CachedIsOffscreen().is_ok_and(|v| v.as_bool())
                    || (bounds != RECT::default() && intersection(self.band, bounds).is_none())
                {
                    continue;
                }
                if kind == UIA_TabItemControlTypeId && intersection(self.band, bounds).is_some() {
                    self.children(node, depth - 1, Some(bounds));
                } else if kind == UIA_ButtonControlTypeId {
                    direct = Some(bounds);
                    // 新建标签页按钮可能在标签栏外，不能要求它有 TabItem 祖先或出现在标签栏之后。
                    let height = bounds.bottom.saturating_sub(bounds.top);
                    if intersection(self.band, bounds) == Some(bounds)
                        && (tab.is_some() || bounds.top.saturating_sub(self.band.top) <= height)
                        && (node
                            .CurrentAutomationId()
                            .is_ok_and(|id| tab_button(tab, bounds, &id.to_string()))
                            || node
                                .CurrentName()
                                .is_ok_and(|name| tab_button(tab, bounds, &name.to_string())))
                    {
                        self.buttons.push(bounds);
                    }
                } else if container(kind) {
                    if kind == UIA_TabControlTypeId {
                        self.strip.get_or_insert_with(|| node.clone());
                    }
                    let child = self.children(node, depth - 1, tab);
                    if tab.is_none() && kind == UIA_GroupControlTypeId {
                        row.group(self.band, bounds, child);
                    }
                }
            }
        }
        if row.collect(&mut self.buttons) {
            self.strip.get_or_insert_with(|| parent.clone());
        }
        direct
    }
}

// 标签栏常在增删动画开始时就发完通知。等静默后读最终坐标；连续变更时先采样，
// 返回 true 表示刚消费的通知仍需一次收尾，避免停在动画中途。
pub(super) fn settle_tabs(rx: &Receiver<()>, quiet: Duration, current: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + 2 * quiet;
    while rx.recv_timeout(quiet).is_ok() && current() {
        if Instant::now() >= deadline {
            return true;
        }
    }
    false
}

// UIA 退订后仍可能有在途回调。只把标准 COM 代理交给 MTA，关闭私有 STA 并等待
// 它退出后，迟到的回调和最终 Release 都不能再进入即将卸载的 DLL。
fn with_handler(
    wake: Weak<SyncSender<()>>,
    run: impl FnOnce(IUIAutomationStructureChangedEventHandler) -> Result<()>,
) -> Result<()> {
    struct Exit<'a>(&'a OwnedHandle);
    impl Drop for Exit<'_> {
        fn drop(&mut self) {
            // SAFETY: 事件由外层持有至作用域内线程全部退出。
            unsafe {
                let _ = SetEvent(HANDLE(self.0.as_raw_handle()));
            }
        }
    }
    // SAFETY: 新建未命名手动复位事件，仅 OwnedHandle 持有关闭权。
    let exit = unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None)?.0) };
    let (send, recv) = std::sync::mpsc::sync_channel(1);
    std::thread::scope(|scope| {
        let event = &exit;
        std::thread::Builder::new()
            .name("Island UIA callbacks".into())
            .spawn_scoped(scope, move || {
                // SAFETY: 此线程独占 STA，标准封送将调用交由 COM 等待泵派发。
                unsafe {
                    if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
                        return;
                    }
                    let handler: IUIAutomationStructureChangedEventHandler = Changed(wake).into();
                    if send.send(AgileReference::new(&handler)).is_ok() {
                        let flags = COWAIT_DISPATCH_CALLS | COWAIT_DISPATCH_WINDOW_MESSAGES;
                        let _ = CoWaitForMultipleHandles(
                            flags.0 as u32,
                            INFINITE,
                            &[HANDLE(event.as_raw_handle())],
                        );
                    }
                    let _ = CoDisconnectObject(&handler, None);
                    drop(handler);
                    CoUninitialize();
                }
            })
            .map_err(|_| windows::core::Error::from(E_FAIL))?;
        let _exit = Exit(&exit);
        let proxy = recv
            .recv()
            .map_err(|_| windows::core::Error::from(E_FAIL))??;
        run(proxy.resolve()?)
    })
}

pub(super) fn watch(
    mailbox: Arc<Mutex<Mailbox>>,
    wake: Weak<SyncSender<()>>,
    rx: Receiver<()>,
    notify: impl Fn() -> bool,
) -> Result<()> {
    with_handler(wake, |structure| {
        scan_windows(mailbox, rx, notify, structure)
    })
}

fn scan_windows(
    mailbox: Arc<Mutex<Mailbox>>,
    rx: Receiver<()>,
    notify: impl Fn() -> bool,
    structure: IUIAutomationStructureChangedEventHandler,
) -> Result<()> {
    // SAFETY: 订阅与释放均在此 MTA 内完成；回调只唤醒容量为一的通道。
    unsafe {
        let uia: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        uia.SetConnectionTimeout(300)?;
        uia.SetTransactionTimeout(200)?;
        let walker = uia.RawViewWalker()?;
        let cache = uia.CreateCacheRequest()?;
        for id in [
            UIA_ControlTypePropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_IsOffscreenPropertyId,
        ] {
            cache.AddProperty(id)?;
        }
        let property: IUIAutomationPropertyChangedEventHandler = structure.cast()?;
        let remove = |strip: &IUIAutomationElement| {
            let _ = uia.RemoveStructureChangedEventHandler(strip, &structure);
            let _ = uia.RemovePropertyChangedEventHandler(strip, &property);
        };
        let mut subscribed: Vec<((usize, u32), IUIAutomationElement)> = Vec::new();
        let state = || mailbox.lock().unwrap_or_else(|e| e.into_inner());
        let mut scanned = None;
        let mut pending = false;
        while pending || rx.recv().is_ok() {
            // 只有窗口请求才换代。同代只复核已订阅的标签栏，切窗或停用时打断等待。
            let current = || scanned == Some(state().generation);
            let busy = current() && settle_tabs(&rx, Duration::from_millis(230), current);
            if !current() {
                // 窗口移动期间合并一小批事件，停用时通道断开可立即退出。
                let deadline = Instant::now() + Duration::from_millis(100);
                while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                    if rx.recv_timeout(remaining).is_err() {
                        break;
                    }
                }
            }
            let (generation, sources) = {
                let state = state();
                (state.generation, state.sources.clone())
            };
            let tabs_only = scanned.replace(generation) == Some(generation);
            subscribed.retain(|(owner, strip)| {
                if sources.iter().any(|s| (s.hwnd, s.pid) == *owner) {
                    return true;
                }
                remove(strip);
                false
            });
            for source in sources {
                let owner = (source.hwnd, source.pid);
                let slot = subscribed.iter().position(|(s, _)| *s == owner);
                if tabs_only && slot.is_none() {
                    continue;
                }
                if state().generation != generation {
                    break;
                }
                if Source::lookup(source.hwnd) != Some(source) {
                    continue;
                }
                let hwnd = HWND(source.hwnd as *mut _);
                let mut band = source.window;
                band.bottom = band.bottom.min(band.top.saturating_add(256));
                let mut scan = Scan {
                    walker: &walker,
                    cache: &cache,
                    band,
                    remaining: 384,
                    deadline: Instant::now() + Duration::from_millis(500),
                    strip: None,
                    buttons: Vec::new(),
                };
                let Ok(root) = uia.ElementFromHandle(hwnd) else {
                    continue;
                };
                scan.children(&root, 12, None);
                // 可能只扫到标签栏外的「新建标签页」。扫描中断时不能据此撤销旧订阅和快照。
                if (scan.buttons.is_empty() || (slot.is_some() && scan.strip.is_none()))
                    && (scan.remaining == 0 || Instant::now() >= scan.deadline)
                {
                    continue;
                }
                if state().generation != generation {
                    continue;
                }
                let same = slot
                    .map(|i| &subscribed[i].1)
                    .zip(scan.strip.as_ref())
                    .is_some_and(|(a, b)| uia.CompareElements(a, b).is_ok_and(|v| v.as_bool()));
                if !same {
                    if let Some(i) = slot {
                        remove(&subscribed.swap_remove(i).1);
                    }
                    if let Some(strip) = scan.strip {
                        let changes = uia.AddStructureChangedEventHandler(
                            &strip,
                            TreeScope_Subtree,
                            None,
                            &structure,
                        );
                        // 部分标签栏增删时不报结构变化，后台新增甚至只报启用变化。
                        // 文档分组的父节点可能覆盖整个窗口，额外两项只订阅真实标签栏。
                        let fields = [
                            UIA_BoundingRectanglePropertyId,
                            UIA_IsOffscreenPropertyId,
                            UIA_SelectionItemIsSelectedPropertyId,
                            UIA_IsEnabledPropertyId,
                        ];
                        let tab = strip
                            .CachedControlType()
                            .is_ok_and(|k| k == UIA_TabControlTypeId);
                        let properties = uia.AddPropertyChangedEventHandlerNativeArray(
                            &strip,
                            TreeScope_Subtree,
                            None,
                            &property,
                            if tab { &fields } else { &fields[..2] },
                        );
                        if changes.is_ok() || properties.is_ok() {
                            subscribed.push((owner, strip));
                        }
                    }
                }
                if Source::lookup(source.hwnd) == Some(source) {
                    state().publish(generation, source, scan.buttons, &notify);
                }
            }
            // 容量一的通道可能把标签通知并入窗口请求。换代后统一复核一次，
            // 也覆盖首次扫描到订阅之间的空档；同代换了元素身份也不重复触发。
            pending = !subscribed.is_empty() && (!tabs_only || busy);
        }
        for (_, strip) in subscribed {
            remove(&strip);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_uia_proxy_cannot_call_the_observer_after_shutdown() -> Result<()> {
        // SAFETY: 测试独占此 MTA 初始化，代理在退出 COM 前释放。
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let tx = Arc::new(tx);
            let mut stale = None;
            with_handler(Arc::downgrade(&tx), |handler| {
                let property: IUIAutomationPropertyChangedEventHandler = handler.cast()?;
                property.HandlePropertyChangedEvent(
                    None,
                    UIA_IsEnabledPropertyId,
                    &VARIANT::default(),
                )?;
                rx.recv_timeout(Duration::from_secs(2)).unwrap();
                stale = Some(property);
                Ok(())
            })?;
            assert!(
                stale
                    .unwrap()
                    .HandlePropertyChangedEvent(None, UIA_IsEnabledPropertyId, &VARIANT::default())
                    .is_err()
            );
            CoUninitialize();
        }
        Ok(())
    }
}
