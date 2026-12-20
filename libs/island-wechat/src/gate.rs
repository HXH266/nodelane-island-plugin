//! 为运行中的微信 4.x 开启 Qt 无障碍字节，供 UI Automation 在后台读取会话列表。
//! 只在内存中写入单个标志字节，写前核对磁盘与进程内的指令形状，失败时写回并在退出时恢复。
use std::{
    ffi::c_void,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        Diagnostics::{
            Debug::{ReadProcessMemory, WriteProcessMemory},
            ToolHelp::{
                CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW,
                TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
            },
        },
        Threading::{OpenProcess, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE},
    },
};

const SHAPE_LENGTH: usize = 18;
const COMPARE_AT: usize = 9;
const MAX_SITES: usize = 4;
const NEAR: u32 = 0x20000;
const EXECUTABLE: u32 = 0x2000_0000;
const WRITABLE: u32 = 0x8000_0000;
const BLOCK: usize = 1 << 20;
const OVERLAP: usize = 32;
const OPEN_WAIT: Duration = Duration::from_secs(3);
const RETRY_AFTER: Duration = Duration::from_secs(30);
const CORE: &[u8] = b"qt.accessibility.core";
const HEAD: [u8; 5] = [0x48, 0x85, 0xC9, 0x0F, 0x84];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Site {
    check: u32,
    flag: u32,
}

#[derive(Clone)]
struct Section {
    rva: u32,
    virtual_size: u32,
    raw_size: u32,
    raw_at: u32,
    flags: u32,
}

impl Section {
    fn holds_rva(&self, rva: u32) -> bool {
        rva >= self.rva && rva - self.rva < self.virtual_size.max(self.raw_size)
    }
}

struct Scanned {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    sites: Vec<Site>,
}

struct Written {
    pid: u32,
    path: PathBuf,
    check: u32,
    flag: u32,
}

#[derive(Default)]
pub(crate) struct Gate {
    written: Vec<Written>,
    scanned: Option<Scanned>,
    last_failed: Option<(u32, Instant)>,
    stop: Option<Arc<AtomicBool>>,
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.restore();
    }
}

impl Gate {
    pub fn set_stop(&mut self, stop: Arc<AtomicBool>) {
        self.stop = Some(stop);
    }

    fn cancelled(&self) -> bool {
        self.stop
            .as_ref()
            .is_some_and(|stop| stop.load(Ordering::Relaxed))
    }

    /// 确保目标是 `mmui::` 控件树；需要时在 Weixin.dll 中打开 Qt 无障碍位。
    pub fn open(&mut self, pid: u32, tree_open: &dyn Fn() -> bool) -> bool {
        if pid == 0 || self.cancelled() {
            return false;
        }
        if tree_open() {
            return true;
        }
        if self
            .last_failed
            .is_some_and(|(failed, at)| failed == pid && at.elapsed() < RETRY_AFTER)
        {
            return false;
        }
        let Some((base, path)) = module(pid) else {
            self.last_failed = Some((pid, Instant::now()));
            return false;
        };
        let sites = self.sites(&path);
        if sites.is_empty() || self.cancelled() {
            self.last_failed = Some((pid, Instant::now()));
            return false;
        }
        let Ok(process) = open(pid) else {
            self.last_failed = Some((pid, Instant::now()));
            return false;
        };
        for site in sites {
            if self.cancelled() {
                return false;
            }
            if !matches(&process, base, site) || flag(&process, base, site) != Some(0) {
                continue;
            }
            if !write(&process, base, site, 1) {
                continue;
            }
            let wait = Instant::now();
            while wait.elapsed() < OPEN_WAIT {
                if tree_open() {
                    self.written.retain(|item| item.pid != pid);
                    self.written.push(Written {
                        pid,
                        path: path.clone(),
                        check: site.check,
                        flag: site.flag,
                    });
                    self.last_failed = None;
                    return true;
                }
                if self.cancelled() {
                    write(&process, base, site, 0);
                    return false;
                }
                thread::sleep(Duration::from_millis(150));
            }
            write(&process, base, site, 0);
        }
        self.last_failed = Some((pid, Instant::now()));
        false
    }

    pub fn restore(&mut self) {
        let written = std::mem::take(&mut self.written);
        for item in written {
            restore_one(&item);
        }
    }

    fn sites(&mut self, path: &Path) -> Vec<Site> {
        let Ok(meta) = fs::metadata(path) else {
            return Vec::new();
        };
        let len = meta.len();
        let modified = meta.modified().ok();
        if let Some(scanned) = &self.scanned
            && scanned.path == path
            && scanned.len == len
            && scanned.modified == modified
        {
            return scanned.sites.clone();
        }
        let stop = self.stop.clone();
        let sites = fs::File::open(path)
            .ok()
            .and_then(|mut file| scan(&mut file, len, stop.as_deref()))
            .unwrap_or_default();
        if self.cancelled() {
            return Vec::new();
        }
        self.scanned = Some(Scanned {
            path: path.to_path_buf(),
            len,
            modified,
            sites: sites.clone(),
        });
        sites
    }
}

fn restore_one(item: &Written) {
    let Some((base, path)) = module(item.pid) else {
        return;
    };
    if !path
        .to_string_lossy()
        .eq_ignore_ascii_case(&item.path.to_string_lossy())
    {
        return;
    }
    let Ok(process) = open(item.pid) else {
        return;
    };
    let site = Site {
        check: item.check,
        flag: item.flag,
    };
    if matches(&process, base, site) && flag(&process, base, site) == Some(1) {
        write(&process, base, site, 0);
    }
}

struct Process(HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: 句柄由本对象独占，只在析构时关闭一次。
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(pid: u32) -> windows::core::Result<Process> {
    // SAFETY: 仅以读写虚拟内存所需的最小权限打开目标进程。
    let handle = unsafe {
        OpenProcess(
            PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE,
            false,
            pid,
        )
    }?;
    Ok(Process(handle))
}

fn module(pid: u32) -> Option<(usize, PathBuf)> {
    // SAFETY: 快照句柄在枚举结束后关闭，MODULEENTRY32W 的 dwSize 已填写。
    unsafe {
        let snapshot =
            CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid).ok()?;
        let guard = Process(snapshot);
        let mut entry = MODULEENTRY32W {
            dwSize: size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        if Module32FirstW(guard.0, &mut entry).is_ok() {
            loop {
                let name = wide(&entry.szModule);
                if name.eq_ignore_ascii_case("Weixin.dll") {
                    let path = wide(&entry.szExePath);
                    if !path.is_empty() {
                        return Some((entry.modBaseAddr as usize, PathBuf::from(path)));
                    }
                }
                if Module32NextW(guard.0, &mut entry).is_err() {
                    break;
                }
            }
        }
    }
    None
}

fn wide(chars: &[u16]) -> String {
    let len = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..len])
}

fn matches(process: &Process, base: usize, site: Site) -> bool {
    let mut code = [0u8; SHAPE_LENGTH];
    // SAFETY: 目标地址由已核对模块基址和 RVA 组成，缓冲区长度与读取长度一致。
    let read = unsafe {
        ReadProcessMemory(
            process.0,
            (base + site.check as usize) as *const c_void,
            code.as_mut_ptr().cast(),
            code.len(),
            None,
        )
        .is_ok()
    };
    read && shape(&code).is_some_and(|target| {
        let flag = site.check as i64 + target;
        flag == site.flag as i64
    })
}

fn flag(process: &Process, base: usize, site: Site) -> Option<u8> {
    let mut value = 0u8;
    // SAFETY: 单个字节的读写缓冲区在调用期间有效。
    unsafe {
        ReadProcessMemory(
            process.0,
            (base + site.flag as usize) as *const c_void,
            (&mut value as *mut u8).cast(),
            1,
            None,
        )
        .ok()?
    };
    Some(value)
}

fn write(process: &Process, base: usize, site: Site, value: u8) -> bool {
    let byte = [value];
    // SAFETY: 只写已核对形状的单个标志字节，缓冲区长度与写入长度一致。
    unsafe {
        WriteProcessMemory(
            process.0,
            (base + site.flag as usize) as *const c_void,
            byte.as_ptr().cast(),
            1,
            None,
        )
        .is_ok()
    }
}

fn shape(code: &[u8]) -> Option<i64> {
    if code.len() < SHAPE_LENGTH
        || !code.starts_with(&HEAD)
        || code[9] != 0x80
        || code[10] != 0x3D
        || code[15] != 0
        || code[16] != 0x0F
        || code[17] != 0x84
    {
        return None;
    }
    let disp = i32::from_le_bytes(code[11..15].try_into().ok()?);
    Some(COMPARE_AT as i64 + 7 + disp as i64)
}

fn sections(head: &[u8]) -> Option<Vec<Section>> {
    if head.len() < 0x40 || &head[..2] != b"MZ" {
        return None;
    }
    let pe = i32::from_le_bytes(head[0x3C..0x40].try_into().ok()?) as usize;
    if pe.checked_add(24)?.checked_add(2)? > head.len() || &head[pe..pe + 4] != b"PE\0\0" {
        return None;
    }
    let count = u16::from_le_bytes(head[pe + 6..pe + 8].try_into().ok()?) as usize;
    let optional = u16::from_le_bytes(head[pe + 20..pe + 22].try_into().ok()?) as usize;
    let magic = u16::from_le_bytes(head[pe + 24..pe + 26].try_into().ok()?);
    if magic != 0x20B {
        return None;
    }
    let table = pe + 24 + optional;
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let start = table.checked_add(index.checked_mul(40)?)?;
        let row = head.get(start..start + 40)?;
        let virtual_size = u32::from_le_bytes(row[8..12].try_into().ok()?);
        let rva = u32::from_le_bytes(row[12..16].try_into().ok()?);
        let raw_size = u32::from_le_bytes(row[16..20].try_into().ok()?);
        let raw_at = u32::from_le_bytes(row[20..24].try_into().ok()?);
        let flags = u32::from_le_bytes(row[36..40].try_into().ok()?);
        if raw_size > 0 {
            out.push(Section {
                rva,
                virtual_size,
                raw_size,
                raw_at,
                flags,
            });
        }
    }
    Some(out)
}

fn scan(file: &mut File, len: u64, stop: Option<&AtomicBool>) -> Option<Vec<Site>> {
    let mut head = [0u8; 4096];
    let read = read_full(file, &mut head)?;
    let sections = sections(&head[..read])?;
    if sections.is_empty() {
        return None;
    }
    let mut text = None;
    for section in sections
        .iter()
        .filter(|section| section.flags & EXECUTABLE == 0)
    {
        scan_blocks(file, len, section, stop, |block, at| {
            if text.is_none()
                && let Some(found) = block.windows(CORE.len()).position(|part| part == CORE)
            {
                let offset = at as i64 + found as i64 - section.raw_at as i64;
                let rva = section.rva as i64 + offset;
                if (0..=u32::MAX as i64).contains(&rva) {
                    text = Some(rva as u32);
                }
            }
        });
    }
    if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
        return None;
    }
    let mut shapes = Vec::new();
    let mut uses = Vec::new();
    for section in sections
        .iter()
        .filter(|section| section.flags & EXECUTABLE != 0)
    {
        scan_blocks(file, len, section, stop, |block, at| {
            let limit = block.len().min(BLOCK);
            let mut index = 0usize;
            while index < limit {
                let byte = block[index];
                if byte != 0x48 && byte != 0x8D {
                    index += 1;
                    continue;
                }
                let rva = section.rva as i64 + (at as i64 + index as i64 - section.raw_at as i64);
                if rva < 0 || rva > u32::MAX as i64 {
                    index += 1;
                    continue;
                }
                let rva = rva as u32;
                if byte == 0x48 {
                    if let Some(target) = shape(&block[index..]) {
                        let flag = rva as i64 + target;
                        if flag > 0
                            && flag <= u32::MAX as i64
                            && sections
                                .iter()
                                .any(|s| s.flags & WRITABLE != 0 && s.holds_rva(flag as u32))
                        {
                            shapes.push(Site {
                                check: rva,
                                flag: flag as u32,
                            });
                        }
                    }
                } else if let Some(wanted) = text
                    && index + 6 <= block.len()
                    && (block[index + 1] & 0xC7) == 0x05
                {
                    let disp = i32::from_le_bytes(block[index + 2..index + 6].try_into().unwrap());
                    let target = rva as i64 + 6 + disp as i64;
                    if target >= 0 && target == wanted as i64 {
                        uses.push(rva);
                    }
                }
                index += 1;
            }
        });
    }
    if shapes.is_empty() || stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
        return None;
    }
    let distance = |site: &Site| -> u32 {
        uses.iter()
            .map(|use_rva| use_rva.abs_diff(site.check))
            .min()
            .unwrap_or(u32::MAX)
    };
    let mut seen = Vec::new();
    let mut ordered = Vec::new();
    for site in shapes {
        if !seen.contains(&site.flag) {
            seen.push(site.flag);
            ordered.push(site);
        }
    }
    ordered.sort_by_key(distance);
    let near: Vec<Site> = ordered
        .iter()
        .copied()
        .filter(|site| distance(site) <= NEAR)
        .collect();
    let mut result = if near.is_empty() { ordered } else { near };
    result.truncate(MAX_SITES);
    (!result.is_empty()).then_some(result)
}

fn read_full(file: &mut File, mut buffer: &mut [u8]) -> Option<usize> {
    let mut total = 0;
    while !buffer.is_empty() {
        let read = file.read(buffer).ok()?;
        if read == 0 {
            break;
        }
        total += read;
        buffer = &mut buffer[read..];
    }
    Some(total)
}

fn scan_blocks(
    file: &mut File,
    len: u64,
    section: &Section,
    stop: Option<&AtomicBool>,
    mut action: impl FnMut(&[u8], u64),
) {
    let end = section
        .raw_at
        .checked_add(section.raw_size)
        .map(|v| (v as u64).min(len))
        .unwrap_or(len);
    let mut buffer = vec![0u8; BLOCK + OVERLAP];
    let mut at = section.raw_at as u64;
    while at < end {
        if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            return;
        }
        let want = buffer.len().min((end - at) as usize);
        if file.seek(SeekFrom::Start(at)).is_err() {
            return;
        }
        let Some(read) = read_full(file, &mut buffer[..want]) else {
            return;
        };
        if read == 0 {
            return;
        }
        action(&buffer[..read], at);
        at += BLOCK as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_extracts_the_flag_offset() {
        let mut code = [0u8; SHAPE_LENGTH];
        code[..5].copy_from_slice(&HEAD);
        code[9] = 0x80;
        code[10] = 0x3D;
        code[11..15].copy_from_slice(&(-23i32).to_le_bytes());
        code[15] = 0;
        code[16] = 0x0F;
        code[17] = 0x84;
        assert_eq!(shape(&code), Some(-7));
        code[9] = 0;
        assert_eq!(shape(&code), None);
    }
}
