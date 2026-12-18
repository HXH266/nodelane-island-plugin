//! 基于 PrintWindow(PW_RENDERFULLCONTENT) 与 UIA BoundingRectangle 的微信 4.x 会话头像零整窗拷贝裁剪与内存缓存。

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
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HDC, ReleaseDC, SelectObject,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindowVisible},
        },
    },
    core::{BOOL, link},
};

link!("user32.dll" "system" fn PrintWindow(hwnd: HWND, hdcblt: HDC, nflags: u32) -> BOOL);

const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
const MAX_CACHED_AVATARS: usize = 256;
const FAILED_RETRY_COOLDOWN: Duration = Duration::from_secs(60);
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
            // 若原本已有可用旧图且本次重截失败，保留旧图并仅更新时间戳防重试风暴。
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

    pub fn refresh_from_window(
        &mut self,
        hwnd: HWND,
        list_rect: RECT,
        rows: &[AvatarRow<'_>],
        now: Instant,
    ) {
        // SAFETY: 仅查询窗口可见与最小化状态。
        if unsafe { !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() } {
            return;
        }

        let targets: Vec<&AvatarRow<'_>> = rows
            .iter()
            .filter(|row| {
                row.rect.right > row.rect.left
                    && row.rect.bottom > row.rect.top
                    && row.rect.top >= list_rect.top
                    && row.rect.bottom <= list_rect.bottom
                    && self.needs_capture(row.key, row.clean, now)
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        self.last_preload = Some(now);

        // 直接在 CreateDIBSection 映射内存上完成全部目标小图裁剪，避免 8~33 MB 整窗堆分配与拷贝。
        with_window_dib(hwnd, |win_rect, width, height, dpi, bgra| {
            let scale = (dpi as f64 / 96.0).clamp(1.0, 4.0);
            let side = (36.0 * scale).round() as i32;
            let pad_left = (12.5 * scale).round() as i32;
            let corner = (4.2 * scale) as f32;
            if side < 16 {
                return;
            }
            for row in targets {
                let cell_x = row.rect.left - win_rect.left;
                let cell_y = row.rect.top - win_rect.top;
                let cell_h = row.rect.bottom - row.rect.top;
                let ax = cell_x + pad_left;
                let ay = cell_y + (cell_h - side + 1) / 2;
                let cropped = crop_avatar_png(
                    bgra, width, height, cell_x, cell_y, cell_h, ax, ay, side, corner,
                )
                .map(Arc::<[u8]>::from);
                self.record(row.key.to_owned(), cropped, row.clean, now);
            }
        });
    }
}

fn with_window_dib(hwnd: HWND, consume: impl FnOnce(RECT, i32, i32, u32, &[u8])) {
    let mut rect = RECT::default();
    // SAFETY: 工作线程已固定为 Per-Monitor V2 DPI 上下文，直接获取物理窗口尺寸与 DPI。
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if !(120..=8192).contains(&width) || !(120..=8192).contains(&height) {
        return;
    }
    let dpi = match unsafe { GetDpiForWindow(hwnd) } {
        0 => 96,
        d => d,
    };

    // SAFETY: GDI DC 与 DIBSection 在本函数内创建并配对释放，切片借用不逃逸出 DeleteObject。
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
            if PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT).as_bool() {
                let len = (width as usize) * (height as usize) * 4;
                let bgra = slice::from_raw_parts(bits.cast::<u8>(), len);
                consume(rect, width, height, dpi, bgra);
            }
            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
    }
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
    let mut non_zero_pixels = 0usize;
    let side_f = side as f32;
    let r = corner.clamp(2.0, side_f * 0.3);

    for y in 0..s {
        let src_row = ((ay as usize) + y) * (width as usize);
        for x in 0..s {
            let src_off = (src_row + (ax as usize) + x) * 4;
            let b = bgra[src_off];
            let g = bgra[src_off + 1];
            let red = bgra[src_off + 2];
            let a = bgra[src_off + 3];
            if (b | g | red | a) != 0 {
                non_zero_pixels += 1;
            }
            let diff = (i32::from(red) - i32::from(bg_r)).abs()
                + (i32::from(g) - i32::from(bg_g)).abs()
                + (i32::from(b) - i32::from(bg_b)).abs();
            let alpha = corner_alpha(x as f32 + 0.5, y as f32 + 0.5, side_f, r, diff);
            let dst_off = (y * s + x) * 4;
            rgba[dst_off] = red;
            rgba[dst_off + 1] = g;
            rgba[dst_off + 2] = b;
            rgba[dst_off + 3] = alpha;
        }
    }

    // 仅拒绝 DWM 未绘制的全 0 空纹理；允许纯黑或纯白头像正常入缓存。
    if non_zero_pixels < (s * s) / 8 {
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
    fn rgba_png_encoder_and_negative_cache_cooldown_behave_correctly() {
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
        assert!(!cache.needs_capture("k", true, t0 + Duration::from_secs(10)));
        assert!(cache.needs_capture("k", true, t0 + FAILED_RETRY_COOLDOWN));
    }
}
