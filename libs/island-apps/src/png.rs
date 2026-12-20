//! 将 Windows Shell 返回的 HBITMAP 提取并缩放到 64x64 以内，编码为标准 RGBA PNG 字节。

use std::{ffi::c_void, mem::size_of};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    GetDC, GetDIBits, GetObjectW, HBITMAP, ReleaseDC,
};

const MAX_ICON_SIDE: u32 = 64;

pub fn hbitmap_to_png(bitmap: HBITMAP) -> Option<Vec<u8>> {
    if bitmap.is_invalid() {
        return None;
    }
    let mut bm = BITMAP::default();
    // SAFETY: 仅读取调用方刚从 Shell 取得的位图头尺寸，不修改位图句柄。
    let got = unsafe {
        GetObjectW(
            bitmap.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut bm).cast::<c_void>()),
        )
    };
    if got == 0 || !(1..=1024).contains(&bm.bmWidth) || !(1..=1024).contains(&bm.bmHeight) {
        return None;
    }
    let width = bm.bmWidth as u32;
    let height = bm.bmHeight as u32;
    let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bm.bmWidth,
            // 负高度请求自顶向下的 32bpp BGRA 扫描线，避免上下翻转。
            biHeight: -bm.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    // SAFETY: GDI DC 在本作用域内配对释放，bgra 容量严格等于 width * height * 4。
    let lines = unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(Some(screen));
        if mem.is_invalid() {
            let _ = ReleaseDC(None, screen);
            return None;
        }
        let copied = GetDIBits(
            mem,
            bitmap,
            0,
            height,
            Some(bgra.as_mut_ptr().cast::<c_void>()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(None, screen);
        copied
    };
    if lines == 0 {
        return None;
    }

    let rgba = bgra_to_straight_rgba(&bgra)?;
    let (out_w, out_h, out_rgba) = downscale_if_needed(width, height, rgba, MAX_ICON_SIDE);
    Some(encode_rgba_png(out_w, out_h, &out_rgba))
}

pub fn bgra_to_straight_rgba(bgra: &[u8]) -> Option<Vec<u8>> {
    let (pixels, rem) = bgra.as_chunks::<4>();
    if pixels.is_empty() || !rem.is_empty() {
        return None;
    }
    let has_alpha = pixels.iter().any(|px| px[3] != 0);
    let has_color = pixels
        .iter()
        .any(|px| px[0] != 0 || px[1] != 0 || px[2] != 0);
    if !has_alpha && !has_color {
        return None;
    }

    let mut rgba = Vec::with_capacity(bgra.len());
    for &[b, g, r, raw_a] in pixels {
        let a = if has_alpha { raw_a } else { 255 };
        if a == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some(rgba)
}

fn downscale_if_needed(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    max_side: u32,
) -> (u32, u32, Vec<u8>) {
    let longest = width.max(height);
    if longest <= max_side {
        return (width, height, rgba);
    }
    let dst_w = ((width * max_side + longest / 2) / longest).max(1);
    let dst_h = ((height * max_side + longest / 2) / longest).max(1);
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    for dy in 0..dst_h {
        let y0 = (dy * height) / dst_h;
        let y1 = (((dy + 1) * height).div_ceil(dst_h))
            .min(height)
            .max(y0 + 1);
        for dx in 0..dst_w {
            let x0 = (dx * width) / dst_w;
            let x1 = (((dx + 1) * width).div_ceil(dst_w)).min(width).max(x0 + 1);
            let (mut r_acc, mut g_acc, mut b_acc, mut a_acc, mut count) =
                (0u64, 0u64, 0u64, 0u64, 0u64);
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let idx = ((sy * width + sx) as usize) * 4;
                    let a = u64::from(rgba[idx + 3]);
                    r_acc += u64::from(rgba[idx]) * a;
                    g_acc += u64::from(rgba[idx + 1]) * a;
                    b_acc += u64::from(rgba[idx + 2]) * a;
                    a_acc += a;
                    count += 1;
                }
            }
            let out_idx = ((dy * dst_w + dx) as usize) * 4;
            if a_acc > 0 && count > 0 {
                out[out_idx] = ((r_acc + a_acc / 2) / a_acc).min(255) as u8;
                out[out_idx + 1] = ((g_acc + a_acc / 2) / a_acc).min(255) as u8;
                out[out_idx + 2] = ((b_acc + a_acc / 2) / a_acc).min(255) as u8;
                out[out_idx + 3] = ((a_acc + count / 2) / count).min(255) as u8;
            }
        }
    }
    (dst_w, dst_h, out)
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
    fn converts_bgra_variants_downscales_and_writes_valid_png() {
        // 全零透明位图视为无效空图标
        assert!(bgra_to_straight_rgba(&[0; 16]).is_none());

        // 传统无 Alpha 通道 GDI 位图（Alpha 全 0 但 RGB 非 0）应补全不透明度
        let legacy = bgra_to_straight_rgba(&[200, 100, 50, 0]).unwrap();
        assert_eq!(legacy, [50, 100, 200, 255]);

        // 带 Alpha 通道位图保持原始 RGB，不对深色抗锯齿边缘误做反预乘拉亮
        let alpha_px = bgra_to_straight_rgba(&[10, 64, 128, 128]).unwrap();
        assert_eq!(alpha_px, [128, 64, 10, 128]);

        let big = vec![255u8; 128 * 128 * 4];
        let (w, h, scaled) = downscale_if_needed(128, 128, big, 64);
        assert_eq!((w, h), (64, 64));
        let png = encode_rgba_png(w, h, &scaled);
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }
}
