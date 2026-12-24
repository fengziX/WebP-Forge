//! 转换核心（对应 convert_to_webp.py 的 convert_one / _finalize / run_cmd）。
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::resume::{is_avif_file, is_webp_file, process_id, thread_ident};
use super::tools;
use super::types::*;

/// 运行中的编码子进程 pid 注册表（取消时统一终止，对应 terminate_active）。
/// 只在子进程存活期间登记；回收后立即注销，避免 pid 复用误杀。
#[derive(Default)]
pub struct ActiveRegistry {
    pids: Arc<Mutex<Vec<u32>>>,
}
use std::sync::Arc;

impl ActiveRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn register(&self, pid: u32) {
        self.pids.lock().unwrap().push(pid);
    }
    pub fn unregister(&self, pid: u32) {
        self.pids.lock().unwrap().retain(|p| *p != pid);
    }
    pub fn kill_all(&self) {
        let pids: Vec<u32> = std::mem::take(&mut *self.pids.lock().unwrap());
        for pid in pids {
            super::platform::kill_pid(pid);
        }
    }
}

pub struct RunOutcome {
    pub ok: bool,
    pub ms: f64,
    pub err: String,
}

/// 以"低于正常"优先级运行编码器子进程（Linux：nice +10，对应 BELOW_NORMAL_PRIORITY_CLASS）。
pub fn run_cmd(reg: &ActiveRegistry, program: &Path, args: &[&str], timeout_secs: u64) -> RunOutcome {
    let t0 = Instant::now();
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for (k, v) in tools::tool_env(program) {
        cmd.env(k, v);
    }
    // fork 与 exec 之间降低子进程优先级
    super::platform::spawn_tweaks(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return RunOutcome {
                ok: false,
                ms: t0.elapsed().as_secs_f64() * 1000.0,
                err: e.to_string().chars().take(160).collect(),
            }
        }
    };
    let pid = child.id();
    reg.register(pid);
    super::platform::post_spawn(pid);
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let mut timed_out = false;
    let status: Option<std::process::ExitStatus> = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if t0.elapsed().as_secs_f64() > timeout_secs as f64 {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => break None,
        }
    };
    reg.unregister(pid);
    let err_buf = reader.join().unwrap_or_default();
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    if timed_out {
        return RunOutcome {
            ok: false,
            ms,
            err: "timeout".into(),
        };
    }
    match status {
        None => RunOutcome {
            ok: false,
            ms,
            err: "wait failed".into(),
        },
        Some(st) if st.success() => RunOutcome {
            ok: true,
            ms,
            err: String::new(),
        },
        Some(st) => {
            let err = String::from_utf8_lossy(&err_buf)
                .replace('\r', " ")
                .replace('\n', " ")
                .trim()
                .chars()
                .take(180)
                .collect::<String>();
            let err = if err.is_empty() {
                format!("rc={}", st.code().unwrap_or(-1))
            } else {
                err
            };
            RunOutcome { ok: false, ms, err }
        }
    }
}

fn cleanup(paths: &[&Path]) {
    for p in paths {
        let _ = std::fs::remove_file(p);
    }
}

fn temp_base(dst: &Path) -> PathBuf {
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    dst.parent()
        .unwrap_or(Path::new("."))
        .join(format!(".{name}.{pid}.{tid}", pid = process_id(), tid = thread_ident()))
}

fn with_suffix(base: &Path, suffix: &str) -> PathBuf {
    let mut s = base.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn file_size(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn meta_args(keep_icc: bool) -> Vec<String> {
    if keep_icc {
        vec![]
    } else {
        vec!["-metadata".into(), "none".into()]
    }
}

/// 单文件压缩（对应 convert_one）。不抛异常，错误进 rec.err。
pub fn convert_one(reg: &ActiveRegistry, src: &Path, dst: &Path, a: &ConvertArgs) -> Rec {
    let mut rec = Rec::new(0, src.to_path_buf(), dst.to_path_buf());
    let ext = rec.ext.clone();
    let src_size = rec.src_bytes;
    if a.dry_run {
        rec.status = "dry-run".into();
        return rec;
    }
    if let Some(parent) = dst.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            rec.status = "error".into();
            rec.err = format!("mkdir: {e}");
            return rec;
        }
    }
    if dst.exists() && !a.overwrite {
        rec.status = "skip-exists".into();
        rec.out_bytes = file_size(dst);
        return rec;
    }
    let base = temp_base(dst);
    let meta = meta_args(a.keep_icc);
    let sharp: Vec<String> = if a.no_sharp_yuv {
        vec![]
    } else {
        vec!["-sharp_yuv".into()]
    };
    let cwebp_p = a.cwebp.clone();

    // ---------- GIF ----------
    if ext == ".gif" {
        if a.gif_mode == GifMode::Skip {
            rec.status = "skip-gif".into();
            return rec;
        }
        if a.gif_mode == GifMode::Avif {
            let avifenc = match &a.avifenc {
                Some(p) => p.clone(),
                None => {
                    rec.status = "error".into();
                    rec.err = "GIF->AVIF needs avifenc (libavif tools)".into();
                    return rec;
                }
            };
            let tmp = with_suffix(&base, ".gif.tmp.avif");
            let t0 = Instant::now();
            let res = super::avif::gif_to_avif(src, &tmp, a.avif_quality, &avifenc);
            rec.ms = t0.elapsed().as_secs_f64() * 1000.0;
            match res {
                Ok(mode) => {
                    let size = file_size(&tmp);
                    finalize(
                        &mut rec,
                        src,
                        dst,
                        src_size,
                        &tmp,
                        size,
                        &mode,
                        &[tmp.clone()],
                        a,
                    );
                }
                Err(e) => {
                    cleanup(&[tmp.as_path()]);
                    rec.status = "error".into();
                    rec.err = e.chars().take(160).collect();
                }
            }
            return rec;
        }
        let gif2webp = match &a.gif2webp {
            Some(p) => p.clone(),
            None => {
                rec.status = "skip-no-gif2webp".into();
                return rec;
            }
        };
        let tmp = with_suffix(&base, ".gif.tmp.webp");
        let mut args: Vec<String> = match a.gif_mode {
            GifMode::Lossy | GifMode::Mixed => {
                let flag = if a.gif_mode == GifMode::Lossy {
                    "-lossy"
                } else {
                    "-mixed"
                };
                vec![
                    flag.into(),
                    "-q".into(),
                    a.gif_quality.to_string(),
                    "-m".into(),
                    "4".into(),
                    "-sharp_yuv".into(),
                    "-min_size".into(),
                ]
            }
            _ => vec!["-min_size".into(), "-m".into(), "4".into()],
        };
        args.extend(meta.iter().cloned());
        args.push("-quiet".into());
        args.push(src.to_string_lossy().to_string());
        args.push("-o".into());
        args.push(tmp.to_string_lossy().to_string());
        let mode = match a.gif_mode {
            GifMode::Lossy => format!("gif-lossy-q{}", a.gif_quality),
            GifMode::Mixed => format!("gif-mixed-q{}", a.gif_quality),
            _ => "gif-lossless".to_string(),
        };
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let out = run_cmd(reg, &gif2webp, &arg_refs, 1800);
        rec.ms = out.ms;
        if !out.ok || file_size(&tmp) == 0 {
            cleanup(&[tmp.as_path()]);
            rec.status = "error".into();
            rec.err = if out.err.is_empty() {
                "gif2webp produced no output".into()
            } else {
                out.err
            };
            return rec;
        }
        let size = file_size(&tmp);
        finalize(&mut rec, src, dst, src_size, &tmp, size, &mode, &[tmp.clone()], a);
        return rec;
    }

    // ---------- BMP: 解码为临时 PNG 后走 PNG 规则 ----------
    if ext == ".bmp" {
        let tmp_png = with_suffix(&base, ".src.png");
        let tmp_out = with_suffix(&base, ".bmp.tmp.webp");
        if let Err(e) = super::bmp::bmp_to_png(src, &tmp_png) {
            cleanup(&[tmp_png.as_path(), tmp_out.as_path()]);
            rec.status = "error".into();
            rec.err = format!("bmp decode: {e}").chars().take(160).collect();
            return rec;
        }
        let mut args: Vec<String> = vec![
            "-q".into(),
            a.png_quality.to_string(),
            "-m".into(),
            a.effort.to_string(),
        ];
        args.extend(sharp.iter().cloned());
        args.extend(meta.iter().cloned());
        args.push("-quiet".into());
        args.push(tmp_png.to_string_lossy().to_string());
        args.push("-o".into());
        args.push(tmp_out.to_string_lossy().to_string());
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let out = run_cmd(reg, &cwebp_p, &arg_refs, 1800);
        let _ = std::fs::remove_file(&tmp_png);
        rec.ms = out.ms;
        if !out.ok || file_size(&tmp_out) == 0 {
            cleanup(&[tmp_out.as_path()]);
            rec.status = "error".into();
            rec.err = if out.err.is_empty() {
                "cwebp produced no output".into()
            } else {
                out.err
            };
            return rec;
        }
        let size = file_size(&tmp_out);
        let mode = format!("bmp-q{}", a.png_quality);
        finalize(&mut rec, src, dst, src_size, &tmp_out, size, &mode, &[tmp_out.clone()], a);
        return rec;
    }

    // ---------- JPG / PNG / TIFF: cwebp ----------
    let tmp_lossy = with_suffix(&base, ".lossy.tmp.webp");
    let tmp_nl = with_suffix(&base, ".nl.tmp.webp");
    let q = if ext == ".jpg" || ext == ".jpeg" {
        a.jpg_quality
    } else {
        a.png_quality
    };
    let mut args: Vec<String> = vec!["-q".into(), q.to_string(), "-m".into(), a.effort.to_string()];
    args.extend(sharp.iter().cloned());
    args.extend(meta.iter().cloned());
    args.push("-quiet".into());
    args.push(src.to_string_lossy().to_string());
    args.push("-o".into());
    args.push(tmp_lossy.to_string_lossy().to_string());
    let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = run_cmd(reg, &cwebp_p, &arg_refs, 1800);
    rec.ms = out.ms;
    if !out.ok || file_size(&tmp_lossy) == 0 {
        cleanup(&[tmp_lossy.as_path(), tmp_nl.as_path()]);
        rec.status = "error".into();
        rec.err = if out.err.is_empty() {
            "cwebp produced no output".into()
        } else {
            out.err
        };
        return rec;
    }
    let lossy_size = file_size(&tmp_lossy);
    let mut chosen_tmp = tmp_lossy.clone();
    let mut chosen_size = lossy_size;
    let mut mode = format!("lossy-q{q}");
    let mut ms_total = out.ms;

    // PNG 自适应：有损压缩率不佳时再试 near-lossless，取更小者
    if ext == ".png" && a.nl_level >= 0 && (lossy_size as f64) > a.nl_ratio * (src_size as f64) {
        let mut args_nl: Vec<String> = vec![
            "-near_lossless".into(),
            a.nl_level.to_string(),
            "-z".into(),
            "6".into(),
        ];
        args_nl.extend(meta.iter().cloned());
        args_nl.push("-quiet".into());
        args_nl.push(src.to_string_lossy().to_string());
        args_nl.push("-o".into());
        args_nl.push(tmp_nl.to_string_lossy().to_string());
        let arg_refs: Vec<&str> = args_nl.iter().map(|s| s.as_str()).collect();
        let out2 = run_cmd(reg, &cwebp_p, &arg_refs, 1800);
        ms_total += out2.ms;
        if out2.ok && tmp_nl.is_file() {
            let nl_size = file_size(&tmp_nl);
            if nl_size < chosen_size {
                chosen_tmp = tmp_nl.clone();
                chosen_size = nl_size;
                mode = format!("near-lossless-{}", a.nl_level);
            }
        }
    }
    rec.ms = ms_total;
    finalize(
        &mut rec,
        src,
        dst,
        src_size,
        &chosen_tmp,
        chosen_size,
        &mode,
        &[tmp_lossy.clone(), tmp_nl.clone()],
        a,
    );
    rec
}

/// 尺寸保护 + 原子落盘 + 头校验 + 可选删除原图（对应 _finalize）。
fn finalize(
    rec: &mut Rec,
    src: &Path,
    dst: &Path,
    src_size: u64,
    chosen_tmp: &Path,
    chosen_size: u64,
    mode: &str,
    tmps: &[PathBuf],
    a: &ConvertArgs,
) {
    let others: Vec<&Path> = tmps
        .iter()
        .filter(|p| *p != chosen_tmp)
        .map(|p| p.as_path())
        .collect();
    if chosen_size >= src_size && !a.keep_larger {
        cleanup(&[chosen_tmp]);
        cleanup(&others);
        rec.status = "skip-larger".into();
        rec.out_bytes = chosen_size;
        rec.mode = mode.to_string();
        return;
    }
    if let Err(e) = std::fs::rename(chosen_tmp, dst) {
        cleanup(&[chosen_tmp]);
        cleanup(&others);
        rec.status = "error".into();
        rec.err = format!("replace: {e}");
        return;
    }
    cleanup(&others);
    let is_avif_dst = dst
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase() == "avif")
        .unwrap_or(false);
    let valid = if is_avif_dst {
        is_avif_file(dst)
    } else {
        is_webp_file(dst)
    };
    if !valid {
        let _ = std::fs::remove_file(dst);
        rec.status = "error".into();
        rec.err = "output is not valid WEBP/AVIF".into();
        return;
    }
    rec.out_bytes = chosen_size;
    rec.mode = mode.to_string();
    if a.replace {
        if let Err(e) = std::fs::remove_file(src) {
            rec.status = "error".into();
            rec.err = format!("output ok but delete failed: {e}");
            return;
        }
    }
    rec.status = "ok".into();
}

/// 原样复制一个文件（写临时文件后原子改名，保留 mtime；对应 webp_gui.copy_one）。
pub fn copy_one(src: &Path, dst: &Path) -> Rec {
    let t0 = Instant::now();
    let mut rec = Rec::new(0, src.to_path_buf(), dst.to_path_buf());
    let fail = |rec: &mut Rec, e: std::io::Error| {
        rec.status = "error".into();
        rec.err = format!("copy failed: {e}").chars().take(160).collect();
    };
    match std::fs::metadata(src) {
        Ok(m) => rec.src_bytes = m.len(),
        Err(e) => {
            fail(&mut rec, e);
            rec.ms = t0.elapsed().as_secs_f64() * 1000.0;
            return rec;
        }
    }
    if let Err(e) = std::fs::create_dir_all(dst.parent().unwrap_or(Path::new("."))) {
        fail(&mut rec, e);
        rec.ms = t0.elapsed().as_secs_f64() * 1000.0;
        return rec;
    }
    if same_path(src, dst) {
        rec.status = "copied".into();
        rec.out_bytes = rec.src_bytes;
        rec.mode = "copy(same)".into();
        rec.ms = t0.elapsed().as_secs_f64() * 1000.0;
        return rec;
    }
    let mut s = dst.as_os_str().to_os_string();
    s.push(format!(".part.{}.{}", process_id(), thread_ident()));
    let t = PathBuf::from(s);
    match copy_file_preserving_mtime(src, &t).and_then(|()| std::fs::rename(&t, dst)) {
        Ok(()) => {
            rec.status = "copied".into();
            rec.out_bytes = file_size(dst);
            rec.mode = "copy".into();
        }
        Err(e) => {
            let _ = std::fs::remove_file(&t);
            fail(&mut rec, e);
        }
    }
    rec.ms = t0.elapsed().as_secs_f64() * 1000.0;
    rec
}

fn same_path(a: &Path, b: &Path) -> bool {
    let na = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let nb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    na == nb
}

fn copy_file_preserving_mtime(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut r = std::fs::File::open(src)?;
    let mut w = std::fs::File::create(dst)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
    }
    if let Ok(m) = std::fs::metadata(src) {
        let times = FileTimesCompat::apply(&m);
        let _ = w.set_times(times);
        #[cfg(unix)]
        {
            let _ = std::fs::set_permissions(
                dst,
                std::fs::Permissions::from_mode(m.permissions().mode()),
            );
        }
    }
    Ok(())
}

struct FileTimesCompat;
impl FileTimesCompat {
    fn apply(m: &std::fs::Metadata) -> std::fs::FileTimes {
        let times = std::fs::FileTimes::new();
        let times = match m.modified() {
            Ok(mt) => times.set_modified(mt),
            Err(_) => times,
        };
        match m.accessed() {
            Ok(at) => times.set_accessed(at),
            Err(_) => times,
        }
    }
}
