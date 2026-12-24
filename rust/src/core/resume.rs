//! 续传核对 / 残留临时文件清理（对应 webp_gui.prefilter_resume / cleanup_stale_temps / _TEMP_RE）。
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::types::{CompressTask, CopyTask, norm_key};

/// 隐藏临时文件名模式（对应 _TEMP_RE）：
///   .{base}.{pid}.{tid}.{lossy|nl|gif|bmp}.tmp.{webp|avif}
///   .{base}.{pid}.{tid}.src.png
///   {base}.part.{pid}.{tid}
pub fn is_temp_name(name: &str) -> bool {
    let n = name;
    // pattern C: *.part.<digits>.<digits>
    if let Some(pos) = n.find(".part.") {
        let rest = &n[pos + 6..];
        let mut parts = rest.split('.');
        if let (Some(a), Some(b)) = (parts.next(), parts.next()) {
            if parts.next().is_none()
                && !a.is_empty()
                && !b.is_empty()
                && a.chars().all(|c| c.is_ascii_digit())
                && b.chars().all(|c| c.is_ascii_digit())
            {
                return true;
            }
        }
    }
    if !n.starts_with('.') {
        return false;
    }
    let suffixes: &[&str] = &[
        ".lossy.tmp.webp",
        ".lossy.tmp.avif",
        ".nl.tmp.webp",
        ".nl.tmp.avif",
        ".gif.tmp.webp",
        ".gif.tmp.avif",
        ".bmp.tmp.webp",
        ".bmp.tmp.avif",
        ".src.png",
    ];
    for suf in suffixes {
        if let Some(mid) = n.strip_suffix(suf) {
            // mid 必须以 .{digits}.{digits} 结尾，且再往前（.{base}）非空
            let mut it = mid.rsplit('.');
            let (Some(b), Some(a)) = (it.next(), it.next()) else {
                continue;
            };
            if !a.is_empty()
                && !b.is_empty()
                && a.chars().all(|c| c.is_ascii_digit())
                && b.chars().all(|c| c.is_ascii_digit())
            {
                let base = &mid[..mid.len() - a.len() - b.len() - 1];
                if base.starts_with('.') && base.len() > 1 {
                    return true;
                }
            }
        }
    }
    false
}

pub fn cleanup_stale_temps(dirs: &std::collections::HashSet<PathBuf>) -> usize {
    let mut removed = 0usize;
    for d in dirs {
        let rd = match std::fs::read_dir(d) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if !is_temp_name(&name) {
                continue;
            }
            let path = ent.path();
            if path.is_file() && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

#[derive(Default)]
pub struct PrefilterStats {
    pub done_comp: usize,
    pub done_copy: usize,
    pub prev_skip: usize,
    pub checked: usize,
    pub total: usize,
}

pub fn is_webp_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 12];
    match f.read_exact(&mut head) {
        Ok(_) => {}
        Err(_) => return false,
    }
    &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP"
}

pub fn is_avif_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 64];
    let n = match f.read(&mut head) {
        Ok(n) => n,
        Err(_) => return false,
    };
    if n < 12 || &head[4..8] != b"ftyp" {
        return false;
    }
    let s = String::from_utf8_lossy(&head[0..32.min(n)]);
    s.contains("avif") || s.contains("avis")
}

fn mtime_of(p: &Path) -> Option<f64> {
    let m = std::fs::metadata(p).ok()?;
    let mt = m.modified().ok()?;
    let d = mt.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(d.as_secs_f64())
}

#[derive(PartialEq, Clone, Copy)]
enum St {
    Todo,
    DoneComp,
    DoneCopy,
    PrevSkip,
}

/// 并行 stat 核对（对应 prefilter_resume）。返回 (剩余压缩任务, 剩余复制任务, 统计)。
pub fn prefilter_resume(
    tasks: Vec<CompressTask>,
    copies: Vec<CopyTask>,
    prev_skips: &HashMap<String, (u64, f64)>,
    progress_cb: &(dyn Fn(usize, usize) + Sync),
) -> (Vec<CompressTask>, Vec<CopyTask>, PrefilterStats) {
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(4, 16))
        .unwrap_or(4);
    let mut stats = PrefilterStats {
        total: tasks.len() + copies.len(),
        ..Default::default()
    };
    let ntasks = tasks.len();
    let ncopy = copies.len();
    if ntasks + ncopy == 0 {
        return (tasks, copies, stats);
    }
    let _ = threads; // 分块粒度已含并行度（chunk=128，Python 版同）
    let chunk = 128usize;
    let total = stats.total;
    let counter = Arc::new(AtomicUsize::new(0));
    let last_cb = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));
    let tasks_ref: &Vec<CompressTask> = &tasks;
    let copies_ref: &Vec<CopyTask> = &copies;

    let (task_status, copy_status) = std::thread::scope(|s| {
        let mut handles: Vec<std::thread::ScopedJoinHandle<Vec<(usize, St)>>> = Vec::new();
        for start in (0..ntasks).step_by(chunk) {
            let end = (start + chunk).min(ntasks);
            let counter_c = counter.clone();
            let last_cb_c = last_cb.clone();
            handles.push(s.spawn(move || {
                let mut out = Vec::with_capacity(end - start);
                for i in start..end {
                    let t = &tasks_ref[i];
                    let st = match std::fs::metadata(&t.dst) {
                        Err(_) => {
                            // 目标不存在：查上次"未变小"记录
                            let mut st = St::Todo;
                            if let Some(rec) =
                                prev_skips.get(&norm_key(&t.dst.to_string_lossy()))
                            {
                                if let Some(ss) = std::fs::metadata(&t.src).ok() {
                                    if rec.0 == ss.len()
                                        && (rec.1 - mtime_of(&t.src).unwrap_or(f64::NAN)).abs()
                                            <= 1.0
                                    {
                                        st = St::PrevSkip;
                                    }
                                }
                            }
                            st
                        }
                        Ok(sd) => {
                            match std::fs::metadata(&t.src) {
                                Ok(ss) => {
                                    let _ = ss;
                                    let m_ok = mtime_of(&t.dst).unwrap_or(0.0)
                                        >= mtime_of(&t.src).unwrap_or(0.0) - 1.0;
                                    if sd.is_file() && sd.len() > 0 && m_ok && is_webp_file(&t.dst) {
                                        St::DoneComp
                                    } else {
                                        St::Todo
                                    }
                                }
                                Err(_) => St::Todo,
                            }
                        }
                    };
                    out.push((i, st));
                }
                let n = out.len();
                counter_c.fetch_add(n, Ordering::SeqCst);
                let c = counter_c.load(Ordering::SeqCst);
                let now = Instant::now();
                let mut last = last_cb_c.lock().unwrap();
                if now.duration_since(*last).as_secs_f64() >= 0.25 || c >= total {
                    *last = now;
                    progress_cb(c, total);
                }
                out
            }));
        }
        for start in (0..ncopy).step_by(chunk) {
            let end = (start + chunk).min(ncopy);
            let counter_c = counter.clone();
            let last_cb_c = last_cb.clone();
            handles.push(s.spawn(move || {
                let mut out = Vec::with_capacity(end - start);
                for i in start..end {
                    let t = &copies_ref[i];
                    let st = match (std::fs::metadata(&t.dst), std::fs::metadata(&t.src)) {
                        (Ok(sd), Ok(ss)) => {
                            let m_ok = mtime_of(&t.dst).unwrap_or(0.0)
                                >= mtime_of(&t.src).unwrap_or(0.0) - 1.0;
                            if sd.is_file() && sd.len() == ss.len() && m_ok {
                                St::DoneCopy
                            } else {
                                St::Todo
                            }
                        }
                        _ => St::Todo,
                    };
                    out.push((i, st));
                }
                let n = out.len();
                counter_c.fetch_add(n, Ordering::SeqCst);
                let c = counter_c.load(Ordering::SeqCst);
                let now = Instant::now();
                let mut last = last_cb_c.lock().unwrap();
                if now.duration_since(*last).as_secs_f64() >= 0.25 || c >= total {
                    *last = now;
                    progress_cb(c, total);
                }
                out
            }));
        }
        let mut task_status: Vec<St> = vec![St::Todo; ntasks];
        let mut copy_status: Vec<St> = vec![St::Todo; ncopy];
        for h in handles {
            if let Ok(res) = h.join() {
                for (i, st) in res {
                    if i < ntasks {
                        task_status[i] = st;
                    } else {
                        copy_status[i - ntasks] = st;
                    }
                }
            }
        }
        (task_status, copy_status)
    });

    for st in &task_status {
        match st {
            St::DoneComp => stats.done_comp += 1,
            St::PrevSkip => stats.prev_skip += 1,
            _ => {}
        }
    }
    for st in &copy_status {
        if *st == St::DoneCopy {
            stats.done_copy += 1;
        }
    }
    stats.checked = total;
    let rem_tasks: Vec<CompressTask> = tasks
        .into_iter()
        .zip(task_status.iter())
        .filter(|(_, st)| **st == St::Todo)
        .map(|(t, _)| t)
        .collect();
    let rem_copies: Vec<CopyTask> = copies
        .into_iter()
        .zip(copy_status.iter())
        .filter(|(_, st)| **st == St::Todo)
        .map(|(t, _)| t)
        .collect();
    (rem_tasks, rem_copies, stats)
}

/// 线程 id（数字，用于临时文件名，对应 Python threading.get_ident()）。
pub fn thread_ident() -> u64 {
    super::platform::thread_ident()
}

pub fn process_id() -> u64 {
    std::process::id() as u64
}

// 保留 RefCell 导入以避免未使用警告（如不需要可删）
#[allow(dead_code)]
fn _unused(_: RefCell<u32>) {}
