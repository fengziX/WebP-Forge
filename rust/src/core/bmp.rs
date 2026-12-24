//! 极简 BMP 解码（BI_RGB 24/32bit + 8bit 调色板；其余报错走原版 "bmp decode" 错误路径）。
//! 输出 RGBA8，交给 PNG 编码器转临时 PNG 后走 cwebp PNG 规则（对应 Pillow 解码 BMP）。
use std::path::Path;

pub fn bmp_to_rgba(src: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let data = std::fs::read(src).map_err(|e| e.to_string())?;
    if data.len() < 54 || &data[0..2] != b"BM" {
        return Err("not a BMP file".into());
    }
    let u16le = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]) as usize;
    let i32le = |o: usize| i32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let u32le = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let pixel_offset = u32le(10) as usize;
    let dib_size = u32le(14) as usize;
    if dib_size < 12 {
        return Err("bad DIB header".into());
    }
    let width = i32le(18);
    let height = i32le(22);
    let bpp = u16le(28);
    let compression = u32le(30);
    if width <= 0 || height == 0 {
        return Err("bad dimensions".into());
    }
    let (w, h, top_down) = if height > 0 {
        (width as u32, height as u32, false)
    } else {
        (width as u32, (-height) as u32, true)
    };
    let h = h as usize;
    let w = w as usize;
    // 调色板（仅 8bit 需要）
    let mut palette: Vec<[u8; 4]> = Vec::new();
    if bpp == 8 {
        let entries = u32le(46) as usize;
        let count = if entries == 0 { 256 } else { entries };
        for i in 0..count {
            let o = 14 + dib_size + i * 4;
            if o + 4 > data.len() {
                break;
            }
            palette.push([data[o + 2], data[o + 1], data[o], 255]);
        }
    }
    let row_stride = (w * bpp + 31) / 32 * 4;
    let mut rgba = vec![0u8; w * h * 4];
    for row in 0..h {
        let src_row = if top_down { row } else { h - 1 - row };
        let base = pixel_offset + src_row * row_stride;
        if base + row_stride > data.len() {
            return Err("truncated pixel data".into());
        }
        for x in 0..w {
            let px = base + x * (bpp / 8);
            let (r, g, b, a) = match bpp {
                24 => {
                    if px + 3 > data.len() {
                        return Err("truncated pixel".into());
                    }
                    (data[px + 2], data[px + 1], data[px], 255)
                }
                32 => {
                    if px + 4 > data.len() {
                        return Err("truncated pixel".into());
                    }
                    (data[px + 2], data[px + 1], data[px], data[px + 3])
                }
                8 => {
                    if px + 1 > data.len() {
                        return Err("truncated pixel".into());
                    }
                    let idx = data[px] as usize;
                    match palette.get(idx) {
                        Some(c) => (c[0], c[1], c[2], c[3]),
                        None => (0, 0, 0, 255),
                    }
                }
                other => return Err(format!("unsupported BMP bpp: {other}")),
            };
            let _ = compression; // BI_RGB only（RLE 等走错误路径）
            if compression != 0 {
                return Err(format!("unsupported BMP compression: {compression}"));
            }
            let o = (row * w + x) * 4;
            rgba[o] = r;
            rgba[o + 1] = g;
            rgba[o + 2] = b;
            rgba[o + 3] = a;
        }
    }
    Ok((w as u32, h as u32, rgba))
}

pub fn bmp_to_png(src: &Path, tmp_png: &Path) -> Result<(), String> {
    let (w, h, rgba) = bmp_to_rgba(src)?;
    super::png::write_png(tmp_png, w, h, true, &rgba).map_err(|e| e.to_string())
}