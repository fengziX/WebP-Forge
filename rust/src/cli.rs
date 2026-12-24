//! 命令行版（对应 convert_to_webp.py）：与 GUI 同源核心。
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::core::convert::{self, ActiveRegistry};
use crate::core::scan;
use crate::core::tools;
use crate::core::types::*;

const USAGE: &str = "\
用法: webp-forge convert --src 源目录 (--out 镜像目录 | --replace) [选项]

选项:
  --src PATH          源目录（递归扫描，必需）
  --out PATH          输出镜像目录（保留原图）
  --replace           就地转换：校验成功且更小后删除原文件（与 --out 互斥）
  --workers N         并行数（默认 CPU 线程-2）
  --jpg-quality N     JPG 质量（默认 82）
  --png-quality N     PNG 质量（默认 85）
  --effort N          cwebp -m（0..6，默认 6）
  --no-sharp-yuv      关闭 sharp_yuv
  --nl-level N        near-lossless 级别（0..100，-1 关闭自适应）
  --nl-ratio F        有损输出 > 原PNG 该比例时触发近无损对比（默认 0.30）
  --gif-mode MODE     lossless|mixed|lossy|avif|skip（默认 lossless）
  --gif-quality N     mixed/lossy 时使用（默认 82）
  --avif-quality N    avif 模式使用（默认 60，固定 4:4:4）
  --keep-icc          保留 ICC 色彩配置
  --keep-larger       允许输出比原文件更大
  --overwrite         输出已存在时也重新转换
  --dry-run           只演练不写文件
  --limit N           只处理前 N 个
  --log PATH          CSV 日志路径
  --cwebp PATH        指定 cwebp
  --gif2webp PATH     指定 gif2webp
";

struct CliArgs {
    a: ConvertArgs,
    src: PathBuf,
    out: Option<PathBuf>,
    log: Option<PathBuf>,
    limit: usize,
    workers: usize,
}

/// 把 --name=value 展开成 --name value 两元素，统一处理。
fn expand_eq(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        if let Some(v) = a.strip_prefix("--") {
            if let Some((name, val)) = v.split_once('=') {
                out.push(format!("--{name}"));
                out.push(val.to_string());
                continue;
            }
        }
        out.push(a.clone());
    }
    out
}

fn parse(raw: &[String]) -> Result<CliArgs, String> {
    let args = expand_eq(raw);
    let mut src: Option<String> = None;
    let mut out: Option<String> = None;
    let mut replace = false;
    let mut workers = default_workers();
    let mut jpg_quality = 82i32;
    let mut png_quality = 85i32;
    let mut effort = 6i32;
    let mut no_sharp_yuv = false;
    let mut nl_level = 60i32;
    let mut nl_ratio = 0.30f64;
    let mut gif_mode = GifMode::Lossless;
    let mut gif_quality = 82i32;
    let mut avif_quality = 60i32;
    let mut keep_icc = false;
    let mut keep_larger = false;
    let mut overwrite = false;
    let mut dry_run = false;
    let mut limit = 0usize;
    let mut log: Option<String> = None;
    let mut cwebp: Option<String> = None;
    let mut gif2webp: Option<String> = None;

    let mut i = 0usize;
    macro_rules! val {
        ($n:expr) => {
            args.get(i).cloned().ok_or_else(|| format!("{} 缺少参数值", $n))?
        };
    }
    while i < args.len() {
        let arg = args[i].clone();
        match arg.as_str() {
            "--src" => {
                i += 1;
                src = Some(val!("--src"));
            }
            "--out" => {
                i += 1;
                out = Some(val!("--out"));
            }
            "--replace" => replace = true,
            "--workers" => {
                i += 1;
                workers = val!("--workers").parse().map_err(|_| "--workers 需为整数".to_string())?
            }
            "--jpg-quality" => {
                i += 1;
                jpg_quality = val!("--jpg-quality").parse().map_err(|_| "整数")?
            }
            "--png-quality" => {
                i += 1;
                png_quality = val!("--png-quality").parse().map_err(|_| "整数")?
            }
            "--effort" => {
                i += 1;
                effort = val!("--effort").parse().map_err(|_| "整数")?
            }
            "--no-sharp-yuv" => no_sharp_yuv = true,
            "--nl-level" => {
                i += 1;
                nl_level = val!("--nl-level").parse().map_err(|_| "整数")?
            }
            "--nl-ratio" => {
                i += 1;
                nl_ratio = val!("--nl-ratio").parse().map_err(|_| "浮点")?
            }
            "--gif-mode" => {
                i += 1;
                let v = val!("--gif-mode");
                gif_mode = GifMode::parse(&v)
                    .ok_or_else(|| format!("--gif-mode 无效: {v}（lossless|mixed|lossy|avif|skip）"))?
            }
            "--gif-quality" => {
                i += 1;
                gif_quality = val!("--gif-quality").parse().map_err(|_| "整数")?
            }
            "--avif-quality" => {
                i += 1;
                avif_quality = val!("--avif-quality").parse().map_err(|_| "整数")?
            }
            "--keep-icc" => keep_icc = true,
            "--keep-larger" => keep_larger = true,
            "--overwrite" => overwrite = true,
            "--dry-run" => dry_run = true,
            "--limit" => {
                i += 1;
                limit = val!("--limit").parse().map_err(|_| "整数")?
            }
            "--log" => {
                i += 1;
                log = Some(val!("--log"))
            }
            "--cwebp" => {
                i += 1;
                cwebp = Some(val!("--cwebp"))
            }
            "--gif2webp" => {
                i += 1;
                gif2webp = Some(val!("--gif2webp"))
            }
            other => return Err(format!("未知参数: {other}\n{USAGE}")),
        }
        i += 1;
    }
    let src = src.ok_or_else(|| format!("--src 必需\n{USAGE}"))?;
    if out.is_some() && replace {
        return Err("--out 与 --replace 互斥\n".into());
    }
    if out.is_none() && !replace {
        return Err("需要 --out 或 --replace 之一\n".into());
    }
    let (cwebp_path, gif2webp_path, avifenc_path) = tools::discover_tools_with(
        cwebp.map(PathBuf::from),
        gif2webp.map(PathBuf::from),
    );
    let cwebp_path = cwebp_path.ok_or_else(|| {
        "找不到 cwebp：请用 --cwebp 指定路径，或放到可执行文件同目录的 tools/cwebp".to_string()
    })?;
    Ok(CliArgs {
        src: PathBuf::from(src),
        out: out.map(PathBuf::from),
        log: log.map(PathBuf::from),
        limit,
        workers: workers.max(1),
        a: ConvertArgs {
            cwebp: cwebp_path,
            gif2webp: gif2webp_path,
            avifenc: avifenc_path,
            dry_run,
            overwrite,
            keep_icc,
            no_sharp_yuv,
            jpg_quality,
            png_quality,
            effort,
            nl_level,
            nl_ratio,
            gif_mode,
            gif_quality,
            avif_quality,
            keep_larger,
            replace,
        },
    })
}

pub fn run(raw: &[String]) -> i32 {
    let cli = match parse(raw) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let a = &cli.a;
    let src_root = std::fs::canonicalize(&cli.src).unwrap_or_else(|_| cli.src.clone());
    if !src_root.is_dir() {
        eprintln!("源目录不存在: {}", src_root.display());
        return 2;
    }
    let out_root = cli.out.clone().unwrap_or_else(|| src_root.clone());
    let log_path = cli.log.clone().unwrap_or_else(|| {
        if cli.out.is_some() {
            out_root.join("convert_log.csv")
        } else {
            std::env::current_dir()
                .unwrap_or_default()
                .join("convert_log.csv")
        }
    });
    if a.dry_run {
        println!("[dry-run] 不写任何文件");
    }
    let gif_note = match a.gif_mode {
        GifMode::Lossy | GifMode::Mixed => format!("(q={})", a.gif_quality),
        GifMode::Avif => format!("(q={}, 4:4:4)", a.avif_quality),
        _ => String::new(),
    };
    println!("cwebp   : {}", a.cwebp.display());
    println!(
        "gif2webp: {}",
        a.gif2webp
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "（未找到，GIF 将被跳过）".into())
    );
    println!("源目录  : {}", src_root.display());
    println!(
        "输出方式: {}",
        if a.replace {
            "就地替换(删除原图)".to_string()
        } else {
            format!("镜像到 {}", out_root.display())
        }
    );
    println!(
        "参数    : JPG q={} / PNG q={} / method={} / sharp_yuv={} / PNG自适应近无损={} / GIF={}{} / workers={}",
        a.jpg_quality,
        a.png_quality,
        a.effort,
        if a.no_sharp_yuv { "关" } else { "开" },
        if a.nl_level < 0 {
            "关".to_string()
        } else {
            format!("开(>{:.0}%时 nl={})", a.nl_ratio * 100.0, a.nl_level)
        },
        a.gif_mode.name(),
        gif_note,
        cli.workers,
    );

    let t_scan = Instant::now();
    let (tasks, skipped_webp, total_src_bytes) =
        scan::cli_scan(&src_root, cli.out.as_deref(), a.replace, a.gif_mode, cli.limit);
    let total = tasks.len();
    println!(
        "扫描完成: 待转换 {total} 张 ({:.1} MB)；跳过已有webp {skipped_webp}；用时 {:.1}s",
        total_src_bytes as f64 / 1048576.0,
        t_scan.elapsed().as_secs_f64()
    );
    if total == 0 {
        return 0;
    }

    // CSV 日志（append + BOM 头，对应 utf-8-sig）
    let mut log_file: Option<Arc<Mutex<std::fs::File>>> = None;
    if !a.dry_run {
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let need_header = match std::fs::metadata(&log_path) {
            Ok(m) => m.len() == 0,
            Err(_) => true,
        };
        match std::fs::OpenOptions::new().create(true).append(true).open(&log_path) {
            Ok(mut f) => {
                if need_header {
                    let _ = f.write_all(&[0xEF, 0xBB, 0xBF]);
                    let _ = f.write_all(b"idx,status,mode,src,dst,src_bytes,out_bytes,ratio,ms,err\n");
                }
                log_file = Some(Arc::new(Mutex::new(f)));
            }
            Err(e) => eprintln!("无法打开日志文件 {}: {e}", log_path.display()),
        }
    }
    let writes = Arc::new(AtomicUsize::new(0));

    let t0 = Instant::now();
    let done = Arc::new(AtomicUsize::new(0));
    let stats: Arc<Mutex<Vec<(String, usize)>>> = Arc::new(Mutex::new(vec![]));
    let modes: Arc<Mutex<BTreeMap<String, usize>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let reg = ActiveRegistry::new();
    let queue = Arc::new(Mutex::new(VecDeque::from(tasks)));
    let progress: Arc<Mutex<(u64, u64)>> = Arc::new(Mutex::new((0, 0)));

    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for _ in 0..cli.workers.max(1) {
            let queue = queue.clone();
            let done = done.clone();
            let stats = stats.clone();
            let modes = modes.clone();
            let progress = progress.clone();
            let writes = writes.clone();
            let log_file = log_file.clone();
            let reg_ref = &reg;
            let a: &ConvertArgs = a;
            handles.push(s.spawn(move || {
                loop {
                    let task = queue.lock().unwrap().pop_front();
                    let Some((idx, src, dst)) = task else { break };
                    let mut rec = convert::convert_one(reg_ref, &src, &dst, a);
                    rec.idx = idx;
                    {
                        let mut st = stats.lock().unwrap();
                        match st.iter_mut().find(|(k, _)| *k == rec.status) {
                            Some(e) => e.1 += 1,
                            None => st.push((rec.status.clone(), 1)),
                        }
                    }
                    if rec.status == "ok" {
                        modes
                            .lock()
                            .unwrap()
                            .entry(rec.mode.clone())
                            .and_modify(|v| *v += 1)
                            .or_insert(1);
                        let mut p = progress.lock().unwrap();
                        p.0 += rec.out_bytes;
                        p.1 += rec.src_bytes;
                    }
                    if let Some(f) = &log_file {
                        let mut g = f.lock().unwrap();
                        let ratio = if rec.src_bytes > 0 && rec.out_bytes > 0 {
                            format!("{:.4}", rec.out_bytes as f64 / rec.src_bytes as f64)
                        } else {
                            String::new()
                        };
                        let row = format!(
                            "{},{},{},{},{},{},{},{},{},{}\n",
                            idx,
                            rec.status,
                            csv_esc(&rec.mode),
                            csv_esc(&src.to_string_lossy()),
                            csv_esc(&dst.to_string_lossy()),
                            rec.src_bytes,
                            rec.out_bytes,
                            ratio,
                            rec.ms,
                            csv_esc(&rec.err)
                        );
                        let _ = g.write_all(row.as_bytes());
                        let n = writes.fetch_add(1, Ordering::SeqCst) + 1;
                        if n % 20 == 0 {
                            let _ = g.flush();
                        }
                    }
                    let d = done.fetch_add(1, Ordering::SeqCst) + 1;
                    if d % 25 == 0 || d == total {
                        let el = t0.elapsed().as_secs_f64();
                        let rate = d as f64 / el.max(0.001);
                        let eta = (total - d) as f64 / rate.max(1e-9);
                        let st = stats.lock().unwrap();
                        let ok = st.iter().find(|(k, _)| k == "ok").map(|e| e.1).unwrap_or(0);
                        let err = st.iter().find(|(k, _)| k == "error").map(|e| e.1).unwrap_or(0);
                        println!(
                            "  {d}/{total}  {rate:.2} 张/s  已用 {el:.0}s  预计剩余 {eta:.0}s  ok={ok} err={err}"
                        );
                    }
                }
            }));
        }
        for h in handles {
            let _ = h.join();
        }
    });
    if let Some(f) = &log_file {
        let _ = f.lock().unwrap().flush();
    }

    let el = t0.elapsed().as_secs_f64();
    println!("\n=== 完成 ===");
    let st = stats.lock().unwrap().clone();
    println!("状态统计: {st:?}");
    let m = modes.lock().unwrap();
    if !m.is_empty() {
        println!("编码模式: {m:?}");
    }
    let (out_bytes, ok_src_bytes) = progress.lock().unwrap().clone();
    if a.dry_run {
        println!(
            "dry-run 扫描 {total} 张 / {:.1} MB，用时 {el:.1}s",
            total_src_bytes as f64 / 1048576.0
        );
    } else {
        let saved = if ok_src_bytes > 0 {
            100.0 * (1.0 - out_bytes as f64 / ok_src_bytes as f64)
        } else {
            0.0
        };
        println!(
            "成功 {} 张：输入 {:.1} MB -> 输出 {:.1} MB（体积 {:.1}% 节省）",
            st.iter().find(|(k, _)| k == "ok").map(|e| e.1).unwrap_or(0),
            ok_src_bytes as f64 / 1048576.0,
            out_bytes as f64 / 1048576.0,
            saved
        );
        println!(
            "耗时 {el:.1}s（{:.2} 张/s）；日志: {}",
            total as f64 / el.max(0.001),
            log_path.display()
        );
    }
    0
}

fn csv_esc(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}
