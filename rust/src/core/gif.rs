//! 极简 GIF 解码器（LZW + GCE 时长/透明 + NETSCAPE 循环 + 交错 + disposal 合成）。
//! 仅用于 CLI `--gif-mode avif` 的帧提取（原版该路径用 Pillow；此处自实现避免重依赖）。
use std::path::Path;

pub struct GifFrame {
    pub width: u32,
    pub height: u32,
    pub delay_ms: u32,
    pub rgba: Vec<u8>, // width*height*4
}

pub struct Gif {
    #[allow(dead_code)]
    pub width: u32,
    #[allow(dead_code)]
    pub height: u32,
    pub loop_count: u32, // 0 = 无限
    pub frames: Vec<GifFrame>,
}

pub fn decode_gif(path: &Path) -> Result<Gif, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    if data.len() < 13 || (&data[0..6] != b"GIF87a" && &data[0..6] != b"GIF89a") {
        return Err("not a GIF file".into());
    }
    let mut p = 6usize;
    let rd_u16 = |p: usize| -> u16 {
        u16::from_le_bytes([data[p], data[p + 1]])
    };
    let width = rd_u16(p) as u32;
    let height = rd_u16(p + 2) as u32;
    let packed = data[p + 4];
    p += 7;
    let mut global_palette: Vec<[u8; 3]> = Vec::new();
    if packed & 0x80 != 0 {
        let n = 1usize << ((packed & 0x07) + 1);
        for i in 0..n {
            let o = p + i * 3;
            if o + 3 > data.len() {
                return Err("truncated global palette".into());
            }
            global_palette.push([data[o], data[o + 1], data[o + 2]]);
        }
        p += n * 3;
    }
    if width == 0 || height == 0 {
        return Err("bad dimensions".into());
    }
    let mut loop_count = 0u32;
    let mut frames: Vec<GifFrame> = Vec::new();
    let mut canvas = vec![0u8; width as usize * height as usize * 4];
    for i in 0..(canvas.len() / 4) {
        canvas[i * 4 + 3] = 0;
    }
    let mut prev_canvas: Option<Vec<u8>> = None;
    // 当前帧的 GCE 状态
    let mut cur_delay_ms = 0u32;
    let mut cur_transparent: Option<u8> = None;
    let mut cur_disposal = 0u8;

    while p < data.len() {
        let marker = data[p];
        match marker {
            0x3B => break, // trailer
            0x21 => {
                let label = data[p + 1];
                p += 2;
                if label == 0xF9 {
                    // Graphic Control Extension
                    let size = data[p] as usize;
                    if size >= 4 {
                        let flags = data[p + 1];
                        cur_disposal = (flags >> 2) & 0x07;
                        if flags & 0x01 != 0 {
                            cur_transparent = Some(data[p + 4]);
                        }
                        cur_delay_ms = u16::from_le_bytes([data[p + 2], data[p + 3]]) as u32 * 10;
                    }
                    p += size + 2; // size 字节 + 数据 + 终止符
                    // GCE 无子块
                } else if label == 0xFF {
                    // 应用扩展
                    let id_size = data[p] as usize;
                    let id = data[p + 1..p + 1 + id_size].to_vec();
                    p += 1 + id_size;
                    if id == b"NETSCAPE2.0" && p + 4 <= data.len() && data[p] == 3 && data[p + 1] == 1 {
                        loop_count = u16::from_le_bytes([data[p + 2], data[p + 3]]) as u32;
                    }
                    skip_subblocks(&data, &mut p)?;
                } else {
                    // 注释 / 纯文本 / 其他：跳子块
                    skip_subblocks(&data, &mut p)?;
                }
            }
            0x2C => {
                let left = rd_u16(p + 1) as usize;
                let top = rd_u16(p + 3) as usize;
                let fw = rd_u16(p + 5) as usize;
                let fh = rd_u16(p + 7) as usize;
                let ipacked = data[p + 9];
                p += 10;
                let mut palette = global_palette.clone();
                if ipacked & 0x80 != 0 {
                    let n = 1usize << ((ipacked & 0x07) + 1);
                    palette = Vec::with_capacity(n);
                    for i in 0..n {
                        let o = p + i * 3;
                        if o + 3 > data.len() {
                            return Err("truncated local palette".into());
                        }
                        palette.push([data[o], data[o + 1], data[o + 2]]);
                    }
                    p += n * 3;
                }
                let lzw_min = data[p] as usize;
                p += 1;
                let mut compressed: Vec<u8> = Vec::new();
                while p < data.len() && data[p] != 0 {
                    let n = data[p] as usize;
                    p += 1;
                    if p + n > data.len() {
                        return Err("truncated image data".into());
                    }
                    compressed.extend_from_slice(&data[p..p + n]);
                    p += n;
                }
                if p < data.len() {
                    p += 1;
                }
                let indices = lzw_decode(&compressed, lzw_min, fw * fh)?;
                if left + fw > width as usize || top + fh > height as usize {
                    return Err("frame out of canvas".into());
                }
                // disposal 3：先恢复上一帧画布
                if cur_disposal == 3 {
                    if let Some(prev) = prev_canvas.clone() {
                        canvas = prev;
                    }
                }
                prev_canvas = Some(canvas.clone());
                // 行序（交错）
                let row_order: Vec<usize> = if ipacked & 0x40 != 0 {
                    let mut v = Vec::with_capacity(fw * fh);
                    for (start, step) in [(0usize, 8usize), (4, 8), (2, 4), (1, 2)] {
                        let mut y = start;
                        while y < fh {
                            v.push(y);
                            y += step;
                        }
                    }
                    v
                } else {
                    (0..fh).collect()
                };
                for iy in row_order {
                    for x in 0..fw {
                        let idx = *indices
                            .get(iy * fw + x)
                            .ok_or("lzw output too short")?;
                        let o = ((top + iy) * width as usize + (left + x)) * 4;
                        let color = palette.get(idx as usize).copied().unwrap_or([0, 0, 0]);
                        if cur_transparent == Some(idx) {
                            canvas[o + 3] = 0;
                        } else {
                            canvas[o] = color[0];
                            canvas[o + 1] = color[1];
                            canvas[o + 2] = color[2];
                            canvas[o + 3] = 255;
                        }
                    }
                }
                // disposal 2：帧后恢复背景（透明）
                if cur_disposal == 2 {
                    for y in top..(top + fh) {
                        for x in left..(left + fw) {
                            canvas[((y) * width as usize + x) * 4 + 3] = 0;
                        }
                    }
                }
                frames.push(GifFrame {
                    width,
                    height,
                    delay_ms: cur_delay_ms,
                    rgba: canvas.clone(),
                });
                cur_delay_ms = 0;
                cur_transparent = None;
                cur_disposal = 0;
            }
            _ => return Err(format!("unknown GIF block: {marker:#02x}")),
        }
    }
    if frames.is_empty() {
        return Err("gif has no frames".into());
    }
    Ok(Gif {
        width,
        height,
        loop_count,
        frames,
    })
}

fn skip_subblocks(data: &[u8], p: &mut usize) -> Result<(), String> {
    while *p < data.len() && data[*p] != 0 {
        let n = data[*p] as usize;
        *p += 1 + n;
    }
    if *p < data.len() {
        *p += 1; // 终止符
    }
    Ok(())
}

/// 标准 GIF LZW 解码（LSB first）。
fn lzw_decode(compressed: &[u8], min_code_size: usize, pixel_count: usize) -> Result<Vec<u8>, String> {
    if !(2..=8).contains(&min_code_size) {
        return Err("bad LZW min code size".into());
    }
    let clear_code = 1usize << min_code_size;
    let eoi_code = clear_code + 1;
    let mut code_size = min_code_size + 1;
    let mut dict: Vec<Vec<u8>> = Vec::with_capacity(clear_code + 2);
    for i in 0..clear_code {
        dict.push(vec![i as u8]);
    }
    dict.push(Vec::new()); // clear
    dict.push(Vec::new()); // eoi
    let mut out: Vec<u8> = Vec::with_capacity(pixel_count);
    let mut bit_pos = 0usize;
    let mut prev: Option<Vec<u8>> = None;
    loop {
        if bit_pos + code_size > compressed.len() * 8 {
            break;
        }
        let mut code = 0usize;
        let mut ok = true;
        for i in 0..code_size {
            let byte_idx = (bit_pos + i) / 8;
            if byte_idx >= compressed.len() {
                ok = false;
                break;
            }
            let bit_idx = (bit_pos + i) % 8;
            if compressed[byte_idx] & (1 << bit_idx) != 0 {
                code |= 1 << i;
            }
        }
        if !ok {
            break;
        }
        bit_pos += code_size;
        if code == clear_code {
            dict.clear();
            for i in 0..clear_code {
                dict.push(vec![i as u8]);
            }
            dict.push(Vec::new());
            dict.push(Vec::new());
            code_size = min_code_size + 1;
            prev = None;
            continue;
        }
        if code == eoi_code {
            break;
        }
        let entry: Vec<u8> = if code < dict.len() && !dict[code].is_empty() {
            dict[code].clone()
        } else if let Some(p) = prev.clone() {
            // KwKwK：prev + prev 首字节
            let mut v = p;
            v.push(v[0]);
            v
        } else {
            return Err("bad LZW code".into());
        };
        out.extend_from_slice(&entry);
        // 标准 LZW：新字典项 = prev + 当前 entry 首字节（clear 后首码不追加）
        if let Some(p) = prev.as_ref() {
            let mut ne = p.clone();
            ne.push(entry[0]);
            dict.push(ne);
        }
        if dict.len() == (1 << code_size) && code_size < 12 {
            code_size += 1;
        }
        prev = Some(entry);
        if out.len() >= pixel_count {
            break;
        }
    }
    Ok(out)
}