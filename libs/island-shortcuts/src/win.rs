//! Windows 快捷打开：目标类型判断、Shell 图标提取与默认程序打开。

use crate::png::hbitmap_to_png;
use std::mem::size_of;
use windows::{
    Win32::{
        Foundation::SIZE,
        Graphics::Gdi::DeleteObject,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
        },
        UI::{
            Shell::{
                IShellItem, IShellItemImageFactory, SEE_MASK_FLAG_NO_UI,
                SHCreateItemFromParsingName, SHELLEXECUTEINFOW, SIIGBF_BIGGERSIZEOK,
                SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT, ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{Interface, PCWSTR, w},
};

const ICON_SIDE: i32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    File,
    Folder,
    Missing,
}

impl PathKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Folder => "folder",
            Self::Missing => "missing",
        }
    }
}

#[derive(Debug, Clone)]
pub struct IconResult {
    pub path: String,
    pub kind: &'static str,
    pub icon: Option<Vec<u8>>,
    pub error: Option<&'static str>,
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn path_kind(path: &str) -> PathKind {
    let wide = wide_null(path);
    // SAFETY: 传入以 NUL 结尾的 UTF-16 路径，仅查询属性。
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return PathKind::Missing;
    }
    if attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        PathKind::Folder
    } else {
        PathKind::File
    }
}

/// 用系统默认程序打开网址、文件、文件夹或快捷方式。
pub fn open(target: &str) -> Result<(), &'static str> {
    let wide = wide_null(target);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(wide.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: ShellExecuteExW 返回前同步拷贝 lpVerb 与 lpFile，已屏蔽错误弹窗。
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok(()),
        Err(_) => Err("failed"),
    }
}

/// 在工作线程的 STA COM 套间内查询 Shell 项并取其 64×64 图标 PNG。
pub fn resolve_icon(path: &str) -> IconResult {
    let kind = path_kind(path);
    if kind == PathKind::Missing {
        return IconResult {
            path: path.to_owned(),
            kind: kind.as_str(),
            icon: None,
            error: Some("missing"),
        };
    }
    let wide = wide_null(path);
    // SAFETY: 在 STA COM 线程内按路径创建 Shell 项，位图与接口句柄在本函数返回前释放。
    let icon = unsafe {
        SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None)
            .ok()
            .and_then(|item| item.cast::<IShellItemImageFactory>().ok())
            .and_then(|factory| {
                let size = SIZE {
                    cx: ICON_SIDE,
                    cy: ICON_SIDE,
                };
                factory
                    .GetImage(size, SIIGBF_BIGGERSIZEOK | SIIGBF_ICONONLY)
                    .or_else(|_| factory.GetImage(size, SIIGBF_BIGGERSIZEOK | SIIGBF_RESIZETOFIT))
                    .ok()
            })
            .and_then(|bitmap| {
                let png = hbitmap_to_png(bitmap);
                let _ = DeleteObject(bitmap.into());
                png
            })
    };
    match icon {
        Some(png) => IconResult {
            path: path.to_owned(),
            kind: kind.as_str(),
            icon: Some(png),
            error: None,
        },
        None => IconResult {
            path: path.to_owned(),
            kind: kind.as_str(),
            icon: None,
            error: Some("unavailable"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_existing_files_folders_and_missing_paths() {
        let temp = std::env::temp_dir();
        let dir = temp.to_string_lossy();
        assert_eq!(path_kind(&dir), PathKind::Folder);

        let file = temp.join("island-shortcuts-kind-test.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(path_kind(&file.to_string_lossy()), PathKind::File);
        let _ = std::fs::remove_file(&file);

        let missing = temp.join("island-shortcuts-missing-9f8e7d.bin");
        let result = resolve_icon(&missing.to_string_lossy());
        assert_eq!(result.kind, "missing");
        assert!(result.icon.is_none());
        assert_eq!(result.error, Some("missing"));
    }

    #[test]
    fn open_rejects_missing_targets_without_ui() {
        let missing = std::env::temp_dir().join("island-shortcuts-open-missing-9f8e7d.bin");
        assert!(open(&missing.to_string_lossy()).is_err());
    }
}
