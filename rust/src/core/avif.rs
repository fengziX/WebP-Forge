//! GIF -> 动画 AVIF（仅 CLI --gif-mode avif；对应 Pillow+libavif 路径，改用 avifenc）。
//! 规则与原版一致：q{avif_quality}、4:4:4 色度、全不透明帧转 RGB 编码更小；
//! 循环次数：avifenc 默认循环（原版 Pillow 为无限循环，差异见 README）。
use std::path::Path;

use crate::core::gif::decode_gif;
use crate::core::png::write_png;
use crate::core::resume::thread_ident;

pub fn gif_to_avif(
    src: &Path,
    tmp_out: &Path,
    quality: i32,
    avifenc: &Path,
) -> Result<String, String> {
    let gif = decode_gif(src)?;
    let need_rgba = gif
        .frames
        .iter()
        .any(|f| f.rgba.chunks_exact(4).any(|c| c[3] < 255));

    let dir = tmp_out.parent().unwrap_or(Path::new("."));
    let frame_dir = dir.join(format!(".gif-avif.{}.{}", std::process::id(), thread_ident()));
    std::fs::create_dir_all(&frame_dir).map_err(|e| e.to_string())?;

    let mut args: Vec<String> = vec![
        "-q".into(),
        quality.to_string(),
        "-y".into(),
        "444".into(),
        "-s".into(),
        "6".into(),
        "-j".into(),
        "1".into(),
        "--timescale".into(),
        "1000".into(),
    ];
    let mut frame_paths: Vec<std::path::PathBuf> = Vec::new();
    let mut durs: Vec<u32> = Vec::new();
    for (i, f) in gif.frames.iter().enumerate() {
        let path = frame_dir.join(format!("f{i:05}.png"));
        if need_rgba {
            write_png(&path, f.width, f.height, true, &f.rgba).map_err(|e| e.to_string())?;
        } else {
            // 全不透明：转 RGB 编码体积更小（与原版一致）
            let mut rgb = Vec::with_capacity(f.rgba.len() / 4 * 3);
            for chunk in f.rgba.chunks_exact(4) {
                rgb.extend_from_slice(&chunk[..3]);
            }
            write_png(&path, f.width, f.height, false, &rgb).map_err(|e| e.to_string())?;
        }
        frame_paths.push(path);
        durs.push(f.delay_ms.max(1));
    }
    // --duration 必须在每个文件名之前
    for (i, p) in frame_paths.iter().enumerate() {
        args.push("--duration".into());
        args.push(durs[i].to_string());
        args.push(p.to_string_lossy().to_string());
    }
    args.push("-o".into());
    args.push(tmp_out.to_string_lossy().to_string());

    let mut cmd = std::process::Command::new(avifenc);
    cmd.args(&args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    for (k, v) in crate::core::tools::tool_env(avifenc) {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| format!("avifenc spawn: {e}"))?;
    let _ = std::fs::remove_dir_all(&frame_dir);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr)
            .replace('\n', " ")
            .trim()
            .to_string();
        return Err(if err.is_empty() {
            "avifenc failed".into()
        } else {
            err.chars().take(160).collect()
        });
    }
    if std::fs::metadata(tmp_out).map(|m| m.len()).unwrap_or(0) == 0 {
        return Err("gif->avif produced no output".into());
    }
    let mut mode = format!("gif-avif-q{quality}");
    if need_rgba {
        mode += "-rgba";
    }
    if gif.loop_count != 0 {
        mode += "(loop->inf)";
    }
    Ok(mode)
}