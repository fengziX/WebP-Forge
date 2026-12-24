//! 极简 PNG 编码器（8bit RGBA/RGB，无依赖除 flate2）。
//! 用途：BMP 临时 PNG、GIF->AVIF 的帧 PNG。
use std::io::Write;

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            if c & 1 != 0 {
                c = 0xEDB88320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}
static CRC_TABLE: [u32; 256] = crc_table();

fn crc32(buf: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in buf {
        c = CRC_TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

fn chunk(w: &mut impl Write, kind: &[u8; 4], data: &[u8]) -> std::io::Result<()> {
    let mut len = [0u8; 4];
    len.copy_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_be_bytes());
    w.write_all(&len)?;
    let mut payload = Vec::with_capacity(4 + data.len());
    payload.extend_from_slice(kind);
    payload.extend_from_slice(data);
    w.write_all(&payload)?;
    let crc = crc32(&payload);
    w.write_all(&crc.to_be_bytes())?;
    Ok(())
}

/// 写 8bit PNG。color_type: 6 = RGBA, 2 = RGB。行数据为未压缩的逐行像素（不含 filter 字节）。
pub fn write_png(path: &std::path::Path, width: u32, height: u32, rgba: bool, pixels: &[u8]) -> std::io::Result<()> {
    let channels = if rgba { 4 } else { 3 };
    assert_eq!(pixels.len(), width as usize * height as usize * channels);
    let mut out = std::fs::File::create(path)?;
    out.write_all(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])?;
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(if rgba { 6 } else { 2 }); // color type
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    chunk(&mut out, b"IHDR", &ihdr)?;

    // raw = 每行前置 filter 字节 0
    let stride = width as usize * channels;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in 0..height as usize {
        raw.push(0u8);
        raw.extend_from_slice(&pixels[row * stride..(row + 1) * stride]);
    }
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(&raw)?;
    let idat = enc.finish()?;
    chunk(&mut out, b"IDAT", &idat)?;
    chunk(&mut out, b"IEND", &[])?;
    Ok(())
}