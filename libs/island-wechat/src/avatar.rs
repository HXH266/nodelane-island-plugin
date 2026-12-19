//! 微信 4.x 会话头像按行高自适应裁剪（PrintWindow + 同 DIB 无遮挡屏幕回退）与内存缓存。

use crate::uia::is_window_cloaked;
use std::{
    collections::{HashMap, VecDeque},
    ffi::c_void,
    ptr, slice,
    sync::Arc,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, HDC,
            MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect, ReleaseDC, SRCCOPY, SelectObject,
        },
        UI::WindowsAndMessaging::{
            GW_HWNDPREV, GetWindow, GetWindowRect, IsIconic, IsWindowVisible,
        },
    },
    core::{BOOL, link},
};

link!("user32.dll" "system" fn PrintWindow(hwnd: HWND, hdcblt: HDC, nflags: u32) -> BOOL);

const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
const MAX_CACHED_AVATARS: usize = 256;
const FAILED_RETRY_COOLDOWN: Duration = Duration::from_secs(3);
const PRELOAD_CAPTURE_COOLDOWN: Duration = Duration::from_secs(1);

struct CachedAvatar {
    png: Option<Arc<[u8]>>,
    clean: bool,
    tried_at: Instant,
}

#[derive(Default)]
pub struct AvatarCache {
    entries: HashMap<String, CachedAvatar>,
    order: VecDeque<String>,
    last_preload: Option<Instant>,
}

pub struct AvatarRow<'a> {
    pub key: &'a str,
    pub rect: RECT,
    pub clean: bool,
}

#[derive(Clone, Copy)]
struct ResolvedTarget<'a> {
    key: &'a str,
    clean: bool,
    row_screen: RECT,
    avatar_screen: RECT,
    corner: f32,
}

enum RowCapture {
    Captured(Vec<u8>),
    InvalidAvatar,
    SurfaceUnrendered,
}

impl AvatarCache {
    pub fn get(&self, key: &str) -> Option<Arc<[u8]>> {
        self.entries.get(key).and_then(|entry| entry.png.clone())
    }

    pub fn has_candidates(&self, rows: &[AvatarRow<'_>], now: Instant, urgent: bool) -> bool {
        if !urgent
            && self
                .last_preload
                .is_some_and(|t| now.saturating_duration_since(t) < PRELOAD_CAPTURE_COOLDOWN)
        {
            return false;
        }
        rows.iter()
            .any(|row| self.needs_capture(row.key, row.clean, now))
    }

    fn needs_capture(&self, key: &str, clean: bool, now: Instant) -> bool {
        match self.entries.get(key) {
            None => true,
            Some(existing) if existing.png.is_none() => {
                now.saturating_duration_since(existing.tried_at) >= FAILED_RETRY_COOLDOWN
            }
            Some(existing) => clean && !existing.clean,
        }
    }

    fn record(&mut self, key: String, png: Option<Arc<[u8]>>, clean: bool, now: Instant) {
        if let Some(existing) = self.entries.get_mut(&key) {
            if png.is_some() {
                existing.png = png;
                existing.clean = clean;
            }
            existing.tried_at = now;
            return;
        }
        if self.order.len() >= MAX_CACHED_AVATARS
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.entries.insert(
            key,
            CachedAvatar {
                png,
                clean,
                tried_at: now,
            },
        );
    }

    /// 采集可见会话头像；若存在尚未完成首帧渲染的目标行则返回 `true` 供工作线程短延迟补采。
    pub fn refresh_from_window(
        &mut self,
        hwnd: HWND,
        win_rect: RECT,
        list_rect: RECT,
        rows: &[AvatarRow<'_>],
        now: Instant,
    ) -> bool {
        // SAFETY: 仅查询窗口可见与最小化状态。
        if unsafe { !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() } {
            return false;
        }

        let targets: Vec<ResolvedTarget<'_>> = rows
            .iter()
            .filter(|row| self.needs_capture(row.key, row.clean, now))
            .filter_map(|row| resolve_target(row, win_rect, list_rect))
            .collect();
        if targets.is_empty() {
            return false;
        }
        self.last_preload = Some(now);

        let mut had_unrendered = false;
        with_window_dib(
            hwnd,
            win_rect,
            |screen_dc, mem_dc, width, height, printed, bits| {
                let len = (width as usize) * (height as usize) * 4;
                for target in targets {
                    let mut capture = if printed {
                        // SAFETY: bits 指向当前选入 mem_dc 的 32 位 DIBSection 像素缓冲区。
                        let bgra = unsafe { slice::from_raw_parts(bits, len) };
                        crop_target(bgra, width, height, win_rect, target)
                    } else {
                        RowCapture::SurfaceUnrendered
                    };

                    // 双显卡 Optimus 等环境 PrintWindow 读空时，若该行在屏幕上无遮挡则直接拷入同一 DIB 对应偏移处补采。
                    if matches!(capture, RowCapture::SurfaceUnrendered)
                        && blt_unoccluded_row(
                            hwnd, win_rect, width, height, screen_dc, mem_dc, target,
                        )
                    {
                        let bgra = unsafe { slice::from_raw_parts(bits, len) };
                        capture = crop_target(bgra, width, height, win_rect, target);
                    }

                    match capture {
                        RowCapture::Captured(png) => {
                            self.record(
                                target.key.to_owned(),
                                Some(Arc::from(png)),
                                target.clean,
                                now,
                            );
                        }
                        RowCapture::InvalidAvatar => {
                            self.record(target.key.to_owned(), None, target.clean, now);
                        }
                        // 整窗尚未合成首帧、锁屏或被遮挡且 PrintWindow 读空时，不记单联系人负缓存。
                        RowCapture::SurfaceUnrendered => had_unrendered = true,
                    }
                }
            },
        );
        had_unrendered
    }
}

fn resolve_target<'a>(
    row: &'a AvatarRow<'a>,
    win_rect: RECT,
    list_rect: RECT,
) -> Option<ResolvedTarget<'a>> {
    let cell_w = row.rect.right - row.rect.left;
    let cell_h = row.rect.bottom - row.rect.top;
    if cell_w < 80 || !(28..=360).contains(&cell_h) {
        return None;
    }

    // 按实测物理行高自适应推算缩放比（微信 4.x 100% 下行高 64px、头像 36px、左边距 12.5px），
    // 同时兼容系统分数倍 DPI 与微信内置字号/界面缩放。
    let scale = f64::from(cell_h) / 64.0;
    let side = (36.0 * scale).round() as i32;
    let pad_left = (12.5 * scale).round() as i32;
    if side < 16 {
        return None;
    }
    let left = row.rect.left + pad_left;
    let top = row.rect.top + (cell_h - side + 1) / 2;
    let avatar_screen = RECT {
        left,
        top,
        right: left + side,
        bottom: top + side,
    };
    if avatar_screen.right >= row.rect.right {
        return None;
    }

    // 仅校验头像自身矩形是否落在视口内，预留 2px 容差吸收 125%/150%/175% DPI 下首行舍入偏差。
    let bounds = if list_rect.right > list_rect.left && list_rect.bottom > list_rect.top {
        list_rect
    } else {
        win_rect
    };
    if avatar_screen.top < bounds.top - 2
        || avatar_screen.bottom > bounds.bottom + 2
        || avatar_screen.left < bounds.left - 2
        || avatar_screen.right > bounds.right + 2
    {
        return None;
    }

    Some(ResolvedTarget {
        key: row.key,
        clean: row.clean,
        row_screen: row.rect,
        avatar_screen,
        corner: ((4.2 * scale) as f32).max(2.0),
    })
}

fn with_window_dib(
    hwnd: HWND,
    win_rect: RECT,
    consume: impl FnOnce(HDC, HDC, i32, i32, bool, *const u8),
) {
    let width = win_rect.right - win_rect.left;
    let height = win_rect.bottom - win_rect.top;
    if !(120..=8192).contains(&width) || !(120..=8192).contains(&height) {
        return;
    }

    // SAFETY: GDI DC 与 DIBSection 在本函数内创建并配对释放，裸指针仅在 DeleteObject 前读取。
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            && !dib.is_invalid()
            && !bits.is_null()
        {
            let old = SelectObject(mem_dc, dib.into());
            let printed = PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT).as_bool();
            consume(
                screen_dc,
                mem_dc,
                width,
                height,
                printed,
                bits.cast_const().cast::<u8>(),
            );
            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
    }
}

fn blt_unoccluded_row(
    hwnd: HWND,
    win_rect: RECT,
    width: i32,
    height: i32,
    screen_dc: HDC,
    mem_dc: HDC,
    target: ResolvedTarget<'_>,
) -> bool {
    // SAFETY: 只读检查显示器边界与 Z 序上层非 Cloaked 可见窗口无交集后，将该行拷入已有 mem_dc 的对应偏移处。
    unsafe {
        let hmon = MonitorFromRect(&target.avatar_screen, MONITOR_DEFAULTTONULL);
        if hmon.is_invalid() {
            return false;
        }
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        if target.avatar_screen.left < mi.rcMonitor.left
            || target.avatar_screen.top < mi.rcMonitor.top
            || target.avatar_screen.right > mi.rcMonitor.right
            || target.avatar_screen.bottom > mi.rcMonitor.bottom
        {
            return false;
        }

        let clip = RECT {
            left: target
                .row_screen
                .left
                .max(win_rect.left)
                .max(mi.rcMonitor.left),
            top: target
                .row_screen
                .top
                .max(win_rect.top)
                .max(mi.rcMonitor.top),
            right: target
                .row_screen
                .right
                .min(win_rect.left + width)
                .min(mi.rcMonitor.right),
            bottom: target
                .row_screen
                .bottom
                .min(win_rect.top + height)
                .min(mi.rcMonitor.bottom),
        };
        if clip.right <= clip.left || clip.bottom <= clip.top {
            return false;
        }

        let mut cur = hwnd;
        while let Ok(prev) = GetWindow(cur, GW_HWNDPREV) {
            if prev.is_invalid() {
                break;
            }
            cur = prev;
            if !IsWindowVisible(prev).as_bool()
                || IsIconic(prev).as_bool()
                || is_window_cloaked(prev)
            {
                continue;
            }
            let mut r = RECT::default();
            if GetWindowRect(prev, &mut r).is_ok()
                && r.left < clip.right
                && r.right > clip.left
                && r.top < clip.bottom
                && r.bottom > clip.top
            {
                return false;
            }
        }

        BitBlt(
            mem_dc,
            clip.left - win_rect.left,
            clip.top - win_rect.top,
            clip.right - clip.left,
            clip.bottom - clip.top,
            Some(screen_dc),
            clip.left,
            clip.top,
            SRCCOPY,
        )
        .is_ok()
    }
}

fn crop_target(
    bgra: &[u8],
    width: i32,
    height: i32,
    win_rect: RECT,
    target: ResolvedTarget<'_>,
) -> RowCapture {
    let cell_x = target.row_screen.left - win_rect.left;
    let cell_y = target.row_screen.top - win_rect.top;
    let cell_w = target.row_screen.right - target.row_screen.left;
    let cell_h = target.row_screen.bottom - target.row_screen.top;
    let ax = target.avatar_screen.left - win_rect.left;
    let ay = target.avatar_screen.top - win_rect.top;
    let side = target.avatar_screen.right - target.avatar_screen.left;

    if side < 16
        || ax < 0
        || ay < 0
        || ax + side > width
        || ay + side > height
        || cell_x < 0
        || cell_y < 0
    {
        return RowCapture::InvalidAvatar;
    }
    if !row_has_rendered_content(bgra, width, height, cell_x, cell_y, cell_w, cell_h) {
        return RowCapture::SurfaceUnrendered;
    }
    crop_avatar_png(
        bgra,
        width,
        height,
        cell_x,
        cell_y,
        cell_h,
        ax,
        ay,
        side,
        target.corner,
    )
    .map_or(RowCapture::InvalidAvatar, RowCapture::Captured)
}

/// 检验整条会话行（含头像与右侧标题文本区）是否存在跨像素对比度：
/// 全 `0x00000000` 空纹理、显卡读回失败的全 `0xFF000000` 死黑表面及纯背景擦除层均会被识别为未渲染。
fn row_has_rendered_content(
    bgra: &[u8],
    dib_w: i32,
    dib_h: i32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
) -> bool {
    let x0 = (rx + 4).max(0);
    let y0 = (ry + 2).max(0);
    let x1 = (rx + rw - 4).min(dib_w);
    let y1 = (ry + rh - 2).min(dib_h);
    if x1 - x0 < 24 || y1 - y0 < 10 {
        return false;
    }

    let (mut min_r, mut max_r) = (255u8, 0u8);
    let (mut min_g, mut max_g) = (255u8, 0u8);
    let (mut min_b, mut max_b) = (255u8, 0u8);
    let step_y = ((y1 - y0) / 8).max(1) as usize;

    let mut y = y0 as usize;
    while y < y1 as usize {
        let row_off = y * (dib_w as usize);
        let mut x = x0 as usize;
        while x < x1 as usize {
            let off = (row_off + x) * 4;
            let (b, g, r) = (bgra[off], bgra[off + 1], bgra[off + 2]);
            min_r = min_r.min(r);
            max_r = max_r.max(r);
            min_g = min_g.min(g);
            max_g = max_g.max(g);
            min_b = min_b.min(b);
            max_b = max_b.max(b);
            if (max_r - min_r) > 8 || (max_g - min_g) > 8 || (max_b - min_b) > 8 {
                return true;
            }
            x += 2;
        }
        y += step_y;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn crop_avatar_png(
    bgra: &[u8],
    width: i32,
    height: i32,
    cell_x: i32,
    cell_y: i32,
    cell_h: i32,
    ax: i32,
    ay: i32,
    side: i32,
    corner: f32,
) -> Option<Vec<u8>> {
    if ax < 0 || ay < 0 || ax + side > width || ay + side > height || cell_x < 0 || cell_y < 0 {
        return None;
    }

    let bg_x = (cell_x + 3).clamp(0, width - 1) as usize;
    let bg_y = (cell_y + cell_h / 2).clamp(0, height - 1) as usize;
    let bg_off = (bg_y * (width as usize) + bg_x) * 4;
    let (bg_b, bg_g, bg_r) = (bgra[bg_off], bgra[bg_off + 1], bgra[bg_off + 2]);

    let s = side as usize;
    let mut rgba = vec![0u8; s * s * 4];
    let mut distinct_from_bg = 0usize;
    let (mut min_luma, mut max_luma) = (255u16, 0u16);
    let side_f = side as f32;
    let r = corner.clamp(2.0, side_f * 0.3);
    let margin = (s / 6).max(2);

    for y in 0..s {
        let src_row = ((ay as usize) + y) * (width as usize);
        let inner_y = y >= margin && y + margin < s;
        for x in 0..s {
            let src_off = (src_row + (ax as usize) + x) * 4;
            let b = bgra[src_off];
            let g = bgra[src_off + 1];
            let red = bgra[src_off + 2];
            let diff = (i32::from(red) - i32::from(bg_r)).abs()
                + (i32::from(g) - i32::from(bg_g)).abs()
                + (i32::from(b) - i32::from(bg_b)).abs();
            if diff > 12 {
                distinct_from_bg += 1;
            }
            if inner_y && x >= margin && x + margin < s {
                let luma = (u16::from(red) + u16::from(g) + u16::from(b)) / 3;
                min_luma = min_luma.min(luma);
                max_luma = max_luma.max(luma);
            }
            let dst_off = (y * s + x) * 4;
            rgba[dst_off] = red;
            rgba[dst_off + 1] = g;
            rgba[dst_off + 2] = b;
            rgba[dst_off + 3] = corner_alpha(x as f32 + 0.5, y as f32 + 0.5, side_f, r, diff);
        }
    }

    if distinct_from_bg < (s * s) / 16 && max_luma.saturating_sub(min_luma) <= 4 {
        return None;
    }

    Some(encode_rgba_png(side as u32, side as u32, &rgba))
}

fn corner_alpha(px: f32, py: f32, side: f32, radius: f32, bg_diff: i32) -> u8 {
    let dx = if px < radius {
        radius - px
    } else if px > side - radius {
        px - (side - radius)
    } else {
        0.0
    };
    let dy = if py < radius {
        radius - py
    } else if py > side - radius {
        py - (side - radius)
    } else {
        0.0
    };
    if dx == 0.0 || dy == 0.0 {
        return 255;
    }
    let dist = (dx * dx + dy * dy).sqrt();
    if dist >= radius + 0.5 || (dist >= radius - 0.8 && bg_diff <= 24) {
        0
    } else if dist > radius - 0.5 {
        ((radius + 0.5 - dist).clamp(0.0, 1.0) * 255.0) as u8
    } else {
        255
    }
}

pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row_bytes = (width as usize) * 4;
    assert_eq!(rgba.len(), row_bytes * (height as usize));

    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for row in rgba.chunks_exact(row_bytes) {
        raw.push(0);
        raw.extend_from_slice(row);
    }

    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = if raw.is_empty() {
        vec![&[]]
    } else {
        raw.chunks(65535).collect()
    };
    for (idx, chunk) in chunks.iter().enumerate() {
        zlib.push(u8::from(idx + 1 == chunks.len()));
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(64 + zlib.len());
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&out[start..]).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc = CRC_TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_png_encoder_and_short_failure_cooldown_behave_correctly() {
        let mut pixels = vec![0u8; 40 * 40 * 4];
        for px in pixels.as_chunks_mut::<4>().0 {
            *px = [7, 193, 96, 255];
        }
        let png = encode_rgba_png(40, 40, &pixels);
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");

        let mut cache = AvatarCache::default();
        let t0 = Instant::now();
        assert!(cache.needs_capture("k", true, t0));
        cache.record("k".into(), None, true, t0);
        assert!(!cache.needs_capture("k", true, t0 + Duration::from_secs(1)));
        assert!(cache.needs_capture("k", true, t0 + FAILED_RETRY_COOLDOWN));
    }

    #[test]
    fn rejects_zero_and_dead_black_surfaces_while_accepting_fractional_dpi_pure_black_avatar() {
        let (w, h) = (300i32, 80i32);
        let win_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let list_rect = RECT {
            left: 0,
            top: 2,
            right: 280,
            bottom: 80,
        };
        let row = AvatarRow {
            key: "xiaolin",
            rect: RECT {
                left: 0,
                top: 1,
                right: 280,
                bottom: 77,
            },
            clean: true,
        };
        let target = resolve_target(&row, win_rect, list_rect)
            .expect("首行 1px 分数 DPI 舍入偏差与大字号行高均应通过视口校验");

        let zero_dib = vec![0u8; (w * h * 4) as usize];
        assert!(matches!(
            crop_target(&zero_dib, w, h, win_rect, target),
            RowCapture::SurfaceUnrendered
        ));

        let mut dead_black = vec![0u8; (w * h * 4) as usize];
        for px in dead_black.as_chunks_mut::<4>().0 {
            *px = [0, 0, 0, 255];
        }
        assert!(matches!(
            crop_target(&dead_black, w, h, win_rect, target),
            RowCapture::SurfaceUnrendered
        ));

        let mut valid_dib = vec![0u8; (w * h * 4) as usize];
        for px in valid_dib.as_chunks_mut::<4>().0 {
            *px = [234, 234, 234, 0];
        }
        for y in target.avatar_screen.top..target.avatar_screen.bottom {
            for x in target.avatar_screen.left..target.avatar_screen.right {
                let off = ((y * w + x) * 4) as usize;
                valid_dib[off..off + 4].copy_from_slice(&[0, 0, 0, 0]);
            }
        }
        assert!(matches!(
            crop_target(&valid_dib, w, h, win_rect, target),
            RowCapture::Captured(png) if png.starts_with(&[137, 80, 78, 71])
        ));
    }
}
