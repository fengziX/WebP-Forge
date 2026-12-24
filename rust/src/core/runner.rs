//! GUI 运行引擎：复制阶段 + 压缩阶段 + 取消 + 进度/会话持久化（对应 webp_gui._worker）。
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::convert::{self, ActiveRegistry};
use super::resume;
use super::scan;
use super::state;
use super::types::*;

pub const FIXED_RULE_TEXT: &str =
    "JPG q82 · PNG q85(+近无损兜底) · GIF 无损 · BMP q85 · 其他格式原样复制";

#[derive(Clone, Debug)]
pub struct Finish {
    pub fatal: Option<String>,
    pub all_done: bool,
    pub total: usize,
    pub ok: usize,
    pub copied: usize,
    pub copied_bytes: u64,
    pub skip_larger: usize,
    pub err: usize,
    pub errors: Vec<(String, String)>,
    pub elapsed: f64,
    pub out_bytes: u64,
    pub ok_src_bytes: u64,
    pub ok_out_bytes: u64,
    pub modes: BTreeMap<String, usize>,
    pub cancelled: bool,
    pub done_existing: usize,
    pub done_comp: usize,
    pub done_copy: usize,
    pub prev_skip: usize,
    #[allow(dead_code)]
    pub all_total: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub phase: String, // check | copy | compress | done
    pub checked: usize,
    pub check_total: usize,
    pub done: usize,
    pub total: usize,
    pub ok: usize,
    pub copied: usize,
    pub skip_larger: usize,
    pub err: usize,
    pub current: String,
    pub elapsed: f64,
    pub src_bytes: u64,
    pub finished: Option<Finish>,
    pub logs: Vec<(String, String)>,
}

pub struct Shared {
    pub cancel: AtomicBool,
    pub reg: ActiveRegistry,
    pub snap: Mutex<Snapshot>,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Shared {
            cancel: AtomicBool::new(false),
            reg: ActiveRegistry::new(),
            snap: Mutex::new(Snapshot::default()),
        })
    }
    pub fn log(&self, msg: &str) {
        let ts = state::ts_hms(state::now_epoch());
        let mut s = self.snap.lock().unwrap();
        s.logs.push((ts, msg.to_string()));
        if s.logs.len() > 200 {
            let n = s.logs.len() - 200;
            s.logs.drain(0..n);
        }
    }
}

#[derive(Default)]
struct Counters {
    done: usize,
    ok: usize,
    copied: usize,
    skip_larger: usize,
    err: usize,
    copied_bytes: u64,
    ok_src_bytes: u64,
    ok_out_bytes: u64,
    out_bytes: u64,
    modes: BTreeMap<String, usize>,
    errors: Vec<(String, String)>,
    cancelled: bool,
}

struct RunCtx {
    shared: Arc<Shared>,
    sources: Vec<SourceEntry>,
    dest: String,
    workers: usize,
    job_dest: String,
    job_sources: Vec<String>,
    skipped: Arc<Mutex<HashMap<String, (u64, f64)>>>,
    counters: Arc<Mutex<Counters>>,
    last_flush: Mutex<f64>,
    done_existing: usize,
    prev_skip: usize,
    all_total: usize,
    t_start_epoch: f64,
    total: usize,
}

impl RunCtx {
    fn flush(&self, status: &str, force: bool) {
        let now = state::now_epoch();
        {
            let mut lf = self.last_flush.lock().unwrap();
            if !force && now - *lf < 3.0 {
                return;
            }
            *lf = now;
        }
        let c = self.counters.lock().unwrap();
        let last_run = LastRun {
            started_at: self.t_start_epoch,
            updated_at: now,
            status: status.into(),
            all_total: self.all_total as u64,
            processed: (self.done_existing
                + self.prev_skip
                + c.ok
                + c.copied
                + c.skip_larger
                + c.err) as u64,
            ok: c.ok as u64,
            copied: c.copied as u64,
            skip_larger: c.skip_larger as u64,
            err: c.err as u64,
            done_existing: self.done_existing as u64,
            prev_skip: self.prev_skip as u64,
        };
        let data = SessionState {
            version: STATE_VERSION,
            saved_at: now,
            sources: self.sources.clone(),
            dest: self.dest.clone(),
            workers: self.workers as u32,
            job: JobState {
                dest: self.job_dest.clone(),
                source_paths: self.job_sources.clone(),
                skipped_larger: self.skipped.lock().unwrap().clone(),
            },
            last_run: Some(last_run),
        };
        state::save_state(&data);
    }

    fn update_snap(&self, current: &str, phase: &str, elapsed_base: Instant) {
        let c = self.counters.lock().unwrap();
        let mut s = self.shared.snap.lock().unwrap();
        s.done = c.done;
        s.total = self.total;
        s.ok = c.ok;
        s.copied = c.copied;
        s.skip_larger = c.skip_larger;
        s.err = c.err;
        s.current = current.to_string();
        s.elapsed = elapsed_base.elapsed().as_secs_f64();
        s.src_bytes = c.ok_src_bytes + c.copied_bytes;
        s.phase = phase.into();
    }
}

fn mtime_f(m: &std::fs::Metadata) -> f64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 启动后台运行线程（对应 _worker）。
pub fn spawn_run(
    shared: Arc<Shared>,
    sources: Vec<SourceEntry>,
    dest: String,
    workers: usize,
    prev_skips: HashMap<String, (u64, f64)>,
    args: ConvertArgs,
) {
    std::thread::spawn(move || {
        let t_start = Instant::now();
        let t_start_epoch = state::now_epoch();
        {
            let mut s = shared.snap.lock().unwrap();
            s.phase = "check".into();
            s.elapsed = 0.0;
        }
        let dest_path = PathBuf::from(&dest);
        let (mut copies, mut tasks) = scan::build_tasks(&sources, &dest_path, &args);

        let job_dest = norm_key(&dest);
        let job_sources: Vec<String> = sources.iter().map(|s| norm_key(&s.path)).collect();

        // ---------- 断点续传：并行核对 ----------
        {
            let shared_cb = shared.clone();
            let cb = move |c: usize, t: usize| {
                let mut s = shared_cb.snap.lock().unwrap();
                s.checked = c;
                s.check_total = t;
            };
            let (rem_tasks, rem_copies, st_pf) = resume::prefilter_resume(
                std::mem::take(&mut tasks),
                std::mem::take(&mut copies),
                &prev_skips,
                &cb,
            );
            tasks = rem_tasks;
            copies = rem_copies;
            let done_comp = st_pf.done_comp;
            let done_copy = st_pf.done_copy;
            let prev_skip = st_pf.prev_skip;
            let done_existing = done_comp + done_copy;
            let pf_sec = t_start.elapsed().as_secs_f64();

            // 清理上次中断遗留的隐藏临时文件
            let mut dst_dirs: HashSet<PathBuf> = HashSet::new();
            for t in &tasks {
                if let Some(p) = t.dst.parent() {
                    dst_dirs.insert(p.to_path_buf());
                }
            }
            for t in &copies {
                if let Some(p) = t.dst.parent() {
                    dst_dirs.insert(p.to_path_buf());
                }
            }
            let cleaned = resume::cleanup_stale_temps(&dst_dirs);
            if cleaned > 0 {
                shared.log(&format!("已清理上次中断遗留的临时文件 {cleaned} 个"));
            }

            let total = copies.len() + tasks.len();
            let all_total = done_existing + prev_skip + total;
            if total == 0 {
                let last_run = LastRun {
                    started_at: t_start_epoch,
                    updated_at: state::now_epoch(),
                    status: if done_existing > 0 || prev_skip > 0 {
                        "completed".into()
                    } else {
                        "empty".into()
                    },
                    all_total: all_total as u64,
                    processed: (done_existing + prev_skip) as u64,
                    ok: 0,
                    copied: 0,
                    skip_larger: 0,
                    err: 0,
                    done_existing: done_existing as u64,
                    prev_skip: prev_skip as u64,
                };
                let data = SessionState {
                    version: STATE_VERSION,
                    saved_at: state::now_epoch(),
                    sources: sources.clone(),
                    dest: dest.clone(),
                    workers: workers as u32,
                    job: JobState {
                        dest: job_dest.clone(),
                        source_paths: job_sources.clone(),
                        skipped_larger: prev_skips.clone(),
                    },
                    last_run: Some(last_run),
                };
                state::save_state(&data);
                let mut s = shared.snap.lock().unwrap();
                s.phase = "done".into();
                s.finished = Some(Finish {
                    fatal: if done_existing > 0 || prev_skip > 0 {
                        None
                    } else {
                        Some("没有找到可处理的文件。".into())
                    },
                    all_done: true,
                    total: 0,
                    ok: 0,
                    copied: 0,
                    copied_bytes: 0,
                    skip_larger: 0,
                    err: 0,
                    errors: vec![],
                    elapsed: pf_sec,
                    out_bytes: 0,
                    ok_src_bytes: 0,
                    ok_out_bytes: 0,
                    modes: BTreeMap::new(),
                    cancelled: false,
                    done_existing,
                    done_comp,
                    done_copy,
                    prev_skip,
                    all_total,
                });
                return;
            }
            if done_existing > 0 || prev_skip > 0 {
                let mut bits = vec![];
                if done_existing > 0 {
                    bits.push(format!(
                        "跳过已完成 {done_existing} 个（压缩 {done_comp} · 复制 {done_copy}）"
                    ));
                }
                if prev_skip > 0 {
                    bits.push(format!("跳过上次判定未变小 {prev_skip} 张"));
                }
                shared.log(&format!(
                    "断点续传：{}，本次剩余 {total} 个，并行 {workers} 进程（核对耗时 {pf_sec:.1}s）",
                    bits.join("，")
                ));
            } else {
                shared.log(&format!(
                    "待处理 {total} 个文件（待压缩 {} · 原样复制 {}），并行 {workers} 进程（核对耗时 {pf_sec:.1}s）",
                    tasks.len(),
                    copies.len()
                ));
            }
            {
                let mut s = shared.snap.lock().unwrap();
                s.done = 0;
                s.total = total;
                s.checked = 0;
                s.check_total = 0;
            }

            let ctx = Arc::new(RunCtx {
                shared: shared.clone(),
                sources: sources.clone(),
                dest: dest.clone(),
                workers,
                job_dest: job_dest.clone(),
                job_sources: job_sources.clone(),
                skipped: Arc::new(Mutex::new(prev_skips.clone())),
                counters: Arc::new(Mutex::new(Counters::default())),
                last_flush: Mutex::new(0.0),
                done_existing,
                prev_skip,
                all_total,
                t_start_epoch,
                total,
            });

            // ---------- 阶段 1：原样复制（轻量线程池 ≤8） ----------
            if !copies.is_empty() {
                let copy_workers = workers.clamp(2, 8).min(8).max(2);
                let queue = Arc::new(Mutex::new(VecDeque::from(copies)));
                std::thread::scope(|s| {
                    let mut handles = Vec::new();
                    for _ in 0..copy_workers {
                        let queue = queue.clone();
                        let ctx = ctx.clone();
                        handles.push(s.spawn(move || {
                            loop {
                                if ctx.shared.cancel.load(Ordering::SeqCst) {
                                    break;
                                }
                                let task = queue.lock().unwrap().pop_front();
                                let Some(task) = task else { break };
                                let rec = convert::copy_one(&task.src, &task.dst);
                                {
                                    let mut c = ctx.counters.lock().unwrap();
                                    if rec.status == "copied" {
                                        c.copied += 1;
                                        c.copied_bytes += rec.out_bytes;
                                        c.out_bytes += rec.out_bytes;
                                    } else if !ctx.shared.cancel.load(Ordering::SeqCst) {
                                        c.err += 1;
                                        c.errors.push((
                                            task.src.to_string_lossy().to_string(),
                                            rec.err.clone(),
                                        ));
                                    }
                                    c.done += 1;
                                }
                                ctx.update_snap(&task.src.to_string_lossy(), "copy", t_start);
                                ctx.flush("running", false);
                            }
                        }));
                    }
                    for h in handles {
                        let _ = h.join();
                    }
                });
                if ctx.shared.cancel.load(Ordering::SeqCst) {
                    ctx.counters.lock().unwrap().cancelled = true;
                }
            }

            // ---------- 阶段 2：压缩（进程池 / 线程调度子进程） ----------
            if !tasks.is_empty() && !ctx.shared.cancel.load(Ordering::SeqCst) {
                let queue = Arc::new(Mutex::new(VecDeque::from(tasks)));
                let args = Arc::new(args);
                std::thread::scope(|s| {
                    let mut handles = Vec::new();
                    for _ in 0..workers.max(1) {
                        let queue = queue.clone();
                        let ctx = ctx.clone();
                        let args = args.clone();
                        handles.push(s.spawn(move || {
                            loop {
                                if ctx.shared.cancel.load(Ordering::SeqCst) {
                                    break;
                                }
                                let task = queue.lock().unwrap().pop_front();
                                let Some(task) = task else { break };
                                let rec = convert::convert_one(
                                    &ctx.shared.reg,
                                    &task.src,
                                    &task.dst,
                                    &args,
                                );
                                let dst_key = norm_key(&task.dst.to_string_lossy());
                                {
                                    let mut c = ctx.counters.lock().unwrap();
                                    // 与原版一致：任何结果先清除该 dst 的未变小记录
                                    ctx.skipped.lock().unwrap().remove(&dst_key);
                                    if rec.status == "ok" {
                                        c.ok += 1;
                                        c.out_bytes += rec.out_bytes;
                                        c.ok_src_bytes += rec.src_bytes;
                                        c.ok_out_bytes += rec.out_bytes;
                                        *c.modes.entry(rec.mode.clone()).or_insert(0) += 1;
                                    } else if rec.status == "error" {
                                        if !ctx.shared.cancel.load(Ordering::SeqCst) {
                                            c.err += 1;
                                            c.errors.push((
                                                task.src.to_string_lossy().to_string(),
                                                rec.err.clone(),
                                            ));
                                        }
                                    } else {
                                        c.skip_larger += 1;
                                        if rec.status == "skip-larger" {
                                            if let Ok(m) = std::fs::metadata(&task.src) {
                                                ctx.skipped.lock().unwrap()
                                                    .insert(dst_key, (m.len(), mtime_f(&m)));
                                            }
                                        }
                                    }
                                    c.done += 1;
                                }
                                ctx.update_snap(&task.src.to_string_lossy(), "compress", t_start);
                                ctx.flush("running", false);
                            }
                        }));
                    }
                    for h in handles {
                        let _ = h.join();
                    }
                });
            } else if ctx.shared.cancel.load(Ordering::SeqCst) {
                ctx.counters.lock().unwrap().cancelled = true;
            }

            let elapsed = t_start.elapsed().as_secs_f64();
            let cancelled = {
                let c = ctx.counters.lock().unwrap();
                c.cancelled || ctx.shared.cancel.load(Ordering::SeqCst)
            };
            ctx.flush(if cancelled { "cancelled" } else { "completed" }, true);
            let c = ctx.counters.lock().unwrap();
            let finish = Finish {
                fatal: None,
                all_done: false,
                total: ctx.total,
                ok: c.ok,
                copied: c.copied,
                copied_bytes: c.copied_bytes,
                skip_larger: c.skip_larger,
                err: c.err,
                errors: c.errors.iter().take(8).cloned().collect(),
                elapsed,
                out_bytes: c.out_bytes,
                ok_src_bytes: c.ok_src_bytes,
                ok_out_bytes: c.ok_out_bytes,
                modes: c.modes.clone(),
                cancelled,
                done_existing,
                done_comp,
                done_copy,
                prev_skip: ctx.prev_skip,
                all_total: ctx.all_total,
            };
            drop(c);
            let mut s = shared.snap.lock().unwrap();
            s.phase = "done".into();
            s.finished = Some(finish);
        }
    });
}
