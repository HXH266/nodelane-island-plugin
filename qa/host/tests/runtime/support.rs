#[path = "../common/files.rs"]
mod files;
pub use files::Files as Fixture;
use island_core::activity::HostCommand;
use island_script::{PluginHost, PluginRouter, PreferenceDraft, discover};
use std::{
    fs,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    sync::mpsc,
    time::Duration,
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::Threading::{CreateEventW, SetEvent, WaitForSingleObject},
};

pub(super) struct Gate(OwnedHandle);

impl Gate {
    pub(super) fn new() -> Self {
        // SAFETY: CreateEventW returns a new owned, unnamed auto-reset event.
        Self(unsafe {
            OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None).unwrap().0)
        })
    }

    pub(super) fn raw(&self) -> usize {
        self.0.as_raw_handle() as usize
    }

    pub(super) fn open(&self) {
        // SAFETY: The fixture keeps this event alive until both sides are done.
        unsafe { SetEvent(HANDLE(self.0.as_raw_handle())) }.unwrap();
    }

    pub(super) fn wait(&self) {
        // SAFETY: This event remains owned by self for the entire bounded wait.
        let result = unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), 5000) };
        assert_eq!(result, WAIT_OBJECT_0);
    }
}

impl Fixture {
    pub fn new() -> Self {
        // LuaJIT 的 dofile 和 io.open 使用窄字符路径，特殊路径由影子目录联测覆盖。
        Self::with_plugins("Island runtime")
    }

    pub fn install_with_http(&self, id: &str, mock: Option<&str>) {
        let mut entry = fs::read_to_string(format!("../../plugins/{id}/init.lua")).unwrap();
        if let Some(mock) = mock {
            // 保留入口首部的声明，首次 require 前替换宿主的 HTTP 加载器。
            let start = entry.find("]]").unwrap() + 2;
            let preload = format!("\npackage.preload['island.http'] = function()\n{mock}\nend\n");
            entry.insert_str(start, &preload);
        }
        fs::write(self.dir.join(format!("plugins/{id}.lua")), entry).unwrap();
    }

    pub fn install_modules(&self, dll: &Path, names: &[&str]) {
        let lib = self.dir.join("plugins/island");
        fs::create_dir(&lib).unwrap();
        for name in names {
            let file = format!("{name}.dll");
            fs::copy(dll.join(format!("island_{file}")), lib.join(file)).unwrap();
        }
    }

    pub fn start(&self) -> PluginHost {
        // SAFETY: The temporary directory contains only the test scripts and trusted SDK modules.
        unsafe { PluginHost::open(&self.dir) }.unwrap()
    }

    pub fn start_with_drafts(&self) -> (PluginHost, mpsc::Receiver<PreferenceDraft>) {
        let mut plugins = discover(&self.dir).unwrap().plugins;
        assert_eq!(plugins.len(), 1);
        let spec = plugins.pop().unwrap();
        let defaults = spec.settings.clone();
        let (tx, rx) = mpsc::channel();
        let mut router = PluginRouter::default();
        // 仅截获草稿并返回合并后的设置，不写入用户配置或系统凭据。
        router.set_draft_writer(move |draft| {
            let mut settings = defaults.clone();
            settings.extend(draft.settings.clone());
            tx.send(draft).unwrap();
            Ok(settings)
        });
        let mut host = PluginHost::with_router(router).unwrap();
        // SAFETY: 临时目录只包含本仓库的脚本及受信任的测试模块。
        unsafe { host.load(spec, None) }.unwrap();
        (host, rx)
    }
}

pub fn next(host: &PluginHost) -> HostCommand {
    host.recv_timeout(Duration::from_secs(5))
        .expect("expected plugin output within five seconds")
}
