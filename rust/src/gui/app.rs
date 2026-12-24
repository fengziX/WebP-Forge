//! GUI 主应用（布局与行为对照 webp_gui.py v1.6.1 / 界面预览.png）。
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui::{
    Context, Entity, FocusHandle, Focusable, Render, Stateful, Window, div, px, prelude::*, rgb,
};

use crate::core::runner::{FIXED_RULE_TEXT, Finish};
use crate::core::state;
use crate::core::tools;
use crate::core::types::*;
use super::line_edit::LineEdit;
use super::picker::{PickMode, PickerState};

#[derive(Clone, PartialEq)]
pub enum Modal {
    None,
    PickFolders,
    PickFiles,
    PickDest,
    Info(String, String),
    Error(String, String),
    ConfirmQuit,
}

#[derive(PartialEq, Clone, Copy)]
pub enum PickKind {
    Folders,
    Files,
    Dest,
}

pub struct WebpForgeApp {
    focus_handle: FocusHandle,
    sources: Vec<SourceEntry>,
    source_keys: HashSet<String>,
    dest: Entity<LineEdit>,
    dest_text: String,
    workers: usize,
    pub running: bool,
    shared: Arc<crate::core::runner::Shared>,
    last_dir: PathBuf,
    job: JobState,
    last_run: Option<LastRun>,
    pub modal: Modal,
    status: String,
    detail: String,
    picker: Option<PickerState>,
    pick_kind: PickKind,
    dropdown_open: bool,
    output_dir: Option<PathBuf>,
    progress_frac: f64,
    auto_run: bool,
    picker_opened: bool,
}

const BG: u32 = 0xF3F3F3;
const CARD: u32 = 0xFFFFFF;
const ACCENT: u32 = 0x0067C0;
const TEXT: u32 = 0x1A1A1A;
const SUB: u32 = 0x6B6B6B;
const LINE: u32 = 0xE5E5E5;
const SOFT: u32 = 0xF7F9FB;
const WARN: u32 = 0xC2571A;

fn missing_path(s: &SourceEntry) -> bool {
    let p = Path::new(&s.path);
    (s.kind == "folder" && !p.is_dir()) || (s.kind == "file" && !p.is_file())
}

impl WebpForgeApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let saved = state::load_state();
        let mut workers = saved.workers as usize;
        if workers == 0 {
            workers = default_workers();
        }
        workers = workers.clamp(1, max_workers());
        let mut app = Self {
            focus_handle: cx.focus_handle(),
            sources: Vec::new(),
            source_keys: HashSet::new(),
            dest: cx.new(|cx| LineEdit::new(cx, "选择压缩后的输出文件夹…")),
            dest_text: String::new(),
            workers,
            running: false,
            shared: crate::core::runner::Shared::new(),
            last_dir: dirs_home(),
            job: saved.job,
            last_run: saved.last_run,
            modal: Modal::None,
            status: "等待添加文件".into(),
            detail: String::new(),
            picker: None,
            pick_kind: PickKind::Folders,
            dropdown_open: false,
            output_dir: None,
            progress_frac: 0.0,
            auto_run: std::env::var_os("WEBPFORGE_AUTORUN").is_some(),
            picker_opened: false,
        };
        if !saved.dest.is_empty() {
            app.dest_text = saved.dest.clone();
            app.dest.update(cx, |e, cx| e.set_content(&saved.dest, cx));
        }
        let mut missing = 0usize;
        for s in saved.sources {
            if s.path.is_empty() {
                continue;
            }
            if missing_path(&s) {
                missing += 1;
            }
            let key = norm_key(&s.path);
            if app.source_keys.contains(&key) {
                continue;
            }
            app.source_keys.insert(key);
            app.sources.push(s);
        }
        if !app.sources.is_empty() || !saved.dest.is_empty() {
            let mut msg = format!("已恢复上次任务：{} 项来源", app.sources.len());
            if !saved.dest.is_empty() {
                msg += &format!(" → {}", saved.dest);
            }
            if missing > 0 {
                msg += &format!("（其中 {missing} 项路径当前不可访问，可能磁盘未连接或已移动）");
            }
            app.log(&msg);
        }
        if missing > 0 {
            app.status = format!(
                "已恢复上次任务：{} 项中有 {missing} 项当前不可访问（磁盘未连接？）",
                app.sources.len()
            );
            app.detail = "请接回对应磁盘后直接点「开始压缩」续传，或移除不可用条目".into();
        } else if let Some(lr) = &app.last_run {
            if lr.all_total > 0 {
                let st_cn = match lr.status.as_str() {
                    "completed" => "已完成",
                    "cancelled" => "上次已取消",
                    "running" => "上次运行中断",
                    other => other,
                };
                app.status = format!(
                    "已恢复上次任务：{st_cn} {} / {}，点「开始压缩」继续",
                    lr.processed, lr.all_total
                );
                app.detail = "进度已保存，再次开始会直接跳过已完成的输出与已判定未变小的文件".into();
            }
        }
        app
    }

    fn log(&mut self, msg: impl AsRef<str>) {
        let ts = state::ts_hms(state::now_epoch());
        let mut s = self.shared.snap.lock().unwrap();
        s.logs.push((ts, msg.as_ref().to_string()));
        if s.logs.len() > 200 {
            let n = s.logs.len() - 200;
            s.logs.drain(0..n);
        }
    }

    pub fn save_session(&mut self) {
        let dest_norm = norm_key(&self.dest_text);
        let paths: Vec<String> = self.sources.iter().map(|s| norm_key(&s.path)).collect();
        let identity_ok = !dest_norm.is_empty()
            && !paths.is_empty()
            && self.job.dest == dest_norm
            && self.job.source_paths == paths;
        if !identity_ok {
            self.job = JobState {
                dest: dest_norm,
                source_paths: paths,
                skipped_larger: HashMap::new(),
            };
            self.last_run = None;
        }
        let data = SessionState {
            version: STATE_VERSION,
            saved_at: state::now_epoch(),
            sources: self.sources.clone(),
            dest: self.dest_text.clone(),
            workers: self.workers as u32,
            job: self.job.clone(),
            last_run: self.last_run.clone(),
        };
        state::save_state(&data);
    }

    // ----------------------------------------------------------- 来源管理
    fn add_folders(&mut self, paths: Vec<PathBuf>, _cx: &mut Context<Self>) {
        let mut added = 0usize;
        let mut skipped = 0usize;
        let mut sorted: Vec<PathBuf> = paths
            .iter()
            .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
            .collect();
        sorted.sort_by_key(|p| (p.components().count(), p.to_string_lossy().to_lowercase()));
        for path in sorted {
            if !path.is_dir() {
                skipped += 1;
                continue;
            }
            let key = norm_key(&path.to_string_lossy());
            let dup = self.source_keys.contains(&key)
                || self
                    .sources
                    .iter()
                    .any(|s| s.kind == "folder" && is_under(&path, Path::new(&s.path)));
            if dup {
                skipped += 1;
                continue;
            }
            let (cn, cb, pn, pb) = crate::core::scan::scan_counts(&path);
            if cn == 0 && pn == 0 {
                skipped += 1;
                continue;
            }
            self.source_keys.insert(key);
            self.sources.push(SourceEntry {
                path: path.to_string_lossy().to_string(),
                kind: "folder".into(),
                n_files: cn,
                copy_files: pn,
                bytes: cb + pb,
            });
            added += 1;
            self.log(format!(
                "添加文件夹：{}（压缩 {cn} 个 · 原样复制 {pn} 个 · {}）",
                path.display(),
                human_size(cb + pb)
            ));
        }
        if skipped > 0 {
            self.log(format!("已忽略 {skipped} 个重复/已包含/空文件夹"));
        }
        let _ = added;
        self.save_session();
    }

    fn add_files(&mut self, paths: Vec<PathBuf>, _cx: &mut Context<Self>) {
        let mut added = 0usize;
        let mut comp = 0usize;
        let mut cp = 0usize;
        for p in paths {
            let p = std::fs::canonicalize(&p).unwrap_or(p);
            let key = norm_key(&p.to_string_lossy());
            if self.source_keys.contains(&key) {
                continue;
            }
            if self
                .sources
                .iter()
                .any(|s| s.kind == "folder" && is_under(&p, Path::new(&s.path)))
            {
                continue;
            }
            let size = match std::fs::metadata(&p) {
                Ok(m) => m.len(),
                Err(_) => continue,
            };
            let is_compress = crate::core::scan::is_src_ext(&crate::core::scan::ext_of(&p));
            self.source_keys.insert(key);
            self.sources.push(SourceEntry {
                path: p.to_string_lossy().to_string(),
                kind: "file".into(),
                n_files: if is_compress { 1 } else { 0 },
                copy_files: if is_compress { 0 } else { 1 },
                bytes: size,
            });
            added += 1;
            if is_compress {
                comp += 1;
            } else {
                cp += 1;
            }
        }
        if added > 0 {
            self.log(format!("添加文件：{added} 个（待压缩 {comp} 个 · 原样复制 {cp} 个）"));
        }
        self.save_session();
    }

    fn remove_source(&mut self, idx: usize) {
        if self.running || idx >= self.sources.len() {
            return;
        }
        let s = self.sources.remove(idx);
        self.source_keys.remove(&norm_key(&s.path));
        self.log(format!("移除：{}", s.path));
        self.save_session();
    }

    fn clear_sources(&mut self) {
        if self.running {
            return;
        }
        self.sources.clear();
        self.source_keys.clear();
        self.log("已清空列表");
        self.save_session();
    }

    // ------------------------------------------------------------- 运行
    fn on_primary(&mut self, cx: &mut Context<Self>) {
        if self.running {
            if !self.shared.cancel.load(Ordering::SeqCst) {
                self.shared.cancel.store(true, Ordering::SeqCst);
                self.status = "正在取消…".into();
                self.shared.log("收到取消指令，正在终止编码进程…");
                self.shared.reg.kill_all();
            }
            cx.notify();
            return;
        }
        if self.sources.is_empty() {
            self.modal = Modal::Info("提示".into(), "请先添加要压缩的文件夹或文件。".into());
            cx.notify();
            return;
        }
        let missing: Vec<String> = self
            .sources
            .iter()
            .filter(|s| missing_path(s))
            .map(|s| s.path.clone())
            .collect();
        if !missing.is_empty() {
            let mut shown = missing.iter().take(5).cloned().collect::<Vec<_>>().join("\n");
            if missing.len() > 5 {
                shown += &format!("\n…（共 {} 项）", missing.len());
            }
            let msg = format!(
                "以下来源路径当前不可用（磁盘未连接或路径已改变）：\n{shown}\n\n请接回对应的磁盘/设备后重试，或移除这些条目。"
            );
            self.status = "未开始：来源路径不可用（磁盘未连接？）".into();
            self.detail = String::new();
            self.log(format!("错误：{} 项来源路径当前不可用（磁盘未连接？）", missing.len()));
            self.modal = Modal::Error("来源路径不可用".into(), msg);
            cx.notify();
            return;
        }
        let dest_raw = self.dest_text.trim().trim_matches('"').to_string();
        if dest_raw.is_empty() {
            self.modal = Modal::Info("提示".into(), "请先选择输出文件夹位置。".into());
            cx.notify();
            return;
        }
        let dest = normalize_abs(Path::new(&dest_raw));
        if let Err(e) = std::fs::create_dir_all(&dest) {
            let msg = format!("无法创建或访问输出文件夹：\n{}\n\n{e}", dest.display());
            self.status = "未开始：输出文件夹不可用".into();
            self.log(format!("错误：{}", msg.replace('\n', " ")));
            self.modal = Modal::Error("输出文件夹不可用".into(), msg);
            cx.notify();
            return;
        }
        if !dest.is_dir() {
            self.modal = Modal::Error("输出文件夹不可用".into(), "目标不是文件夹。".into());
            cx.notify();
            return;
        }
        let (cwebp, gif2webp, avifenc) = tools::discover_tools_with(None, None);
        let Some(cwebp) = cwebp else {
            self.modal = Modal::Error(
                "缺少组件".into(),
                "找不到 cwebp（应位于程序目录的 tools 文件夹）。".into(),
            );
            cx.notify();
            return;
        };
        self.workers = self.workers.clamp(1, max_workers());
        self.output_dir = Some(dest.clone());
        self.shared = crate::core::runner::Shared::new();
        let shared = self.shared.clone();
        self.running = true;
        self.status = "正在扫描待处理文件…".into();
        self.detail = String::new();
        self.progress_frac = 0.0;
        self.log(format!(
            "开始：{} 项来源 → {}（并行 {} 进程）",
            self.sources.len(),
            dest.display(),
            self.workers
        ));
        self.save_session();
        let run_sources = self.sources.clone();
        let dest_str = dest.to_string_lossy().to_string();
        let prev_skips = if self.job.dest == norm_key(&dest_str) {
            self.job.skipped_larger.clone()
        } else {
            HashMap::new()
        };
        let args = ConvertArgs::gui_defaults(cwebp, gif2webp, avifenc);
        crate::core::runner::spawn_run(shared, run_sources, dest_str, self.workers, prev_skips, args);
        cx.notify();
    }

    fn apply_finish(&mut self, fin: Finish) {
        self.running = false;
        if let Some(fatal) = fin.fatal {
            self.status = format!("未开始：{fatal}");
            self.detail = String::new();
            self.log(format!("错误：{fatal}"));
            self.modal = Modal::Error("提示".into(), fatal);
            return;
        }
        if fin.all_done {
            self.progress_frac = 1.0;
            let de = fin.done_existing;
            let ps = fin.prev_skip;
            if de > 0 && ps > 0 {
                self.status =
                    format!("全部已完成：{de} 个输出已存在，另 {ps} 张上次判定未变小（断点续传）");
            } else if de > 0 {
                self.status = format!("全部已完成：{de} 个输出已存在（断点续传），无需重新处理");
            } else {
                self.status = format!("全部已处理：{ps} 张上次判定未变小（断点续传），无需重新处理");
            }
            self.detail = "进度已保存；如需强制重压，可清空输出文件夹后重试".into();
            let mut msg = format!(
                "断点续传：已完成 {de} 个（压缩 {} · 原样复制 {}）",
                fin.done_comp, fin.done_copy
            );
            if ps > 0 {
                msg += &format!("，跳过上次判定未变小 {ps} 张");
            }
            msg += "，无需重新处理";
            self.log(msg);
            return;
        }
        let total_in = fin.ok_src_bytes + fin.copied_bytes;
        let total_out = fin.ok_out_bytes + fin.copied_bytes;
        if fin.cancelled {
            self.status = format!(
                "已取消：已完成 {} / {}（压缩 {} · 复制 {}）",
                fin.ok + fin.copied,
                fin.total,
                fin.ok,
                fin.copied
            );
            self.detail = format!(
                "输出 {} · 用时 {} · 进度已保存，下次自动续传",
                human_size(fin.out_bytes),
                fmt_secs(fin.elapsed)
            );
            self.log(format!(
                "已取消：压缩 {} · 复制 {} / 共 {}，输出 {}，用时 {}",
                fin.ok,
                fin.copied,
                fin.total,
                human_size(fin.out_bytes),
                fmt_secs(fin.elapsed)
            ));
            self.log("进度已保存：下次打开会自动恢复任务，点「开始压缩」即可直接续传");
            return;
        }
        self.progress_frac = 1.0;
        let mut msg = format!("完成：压缩成功 {} 张", fin.ok);
        if fin.copied > 0 {
            msg += &format!(" · 原样复制 {} 个", fin.copied);
        }
        if fin.done_existing > 0 {
            msg += &format!(" · 已存在跳过 {} 个（续传）", fin.done_existing);
        }
        if fin.prev_skip > 0 {
            msg += &format!(" · 跳过上次未变小 {} 张（续传）", fin.prev_skip);
        }
        if fin.skip_larger > 0 {
            msg += &format!(" · 跳过 {} 张（本次压缩后没变小）", fin.skip_larger);
        }
        if fin.err > 0 {
            msg += &format!(" · 失败 {} 个", fin.err);
        }
        self.status = msg.clone();
        let pct = if total_in > 0 {
            (1.0 - total_out as f64 / total_in as f64) * 100.0
        } else {
            0.0
        };
        let rate = (fin.ok + fin.copied) as f64 / fin.elapsed.max(0.001);
        self.detail = format!(
            "{} → {}（-{:.1}%）· 用时 {}（{:.1} 文件/s）",
            human_size(total_in),
            human_size(total_out),
            pct,
            fmt_secs(fin.elapsed),
            rate
        );
        self.log(msg.clone());
        self.log(self.detail.clone());
        if !fin.modes.is_empty() {
            let modes: Vec<String> = fin.modes.iter().map(|(k, v)| format!("{k}×{v}")).collect();
            self.log(format!("编码模式：{}", modes.join("，")));
        }
        for (src, err) in &fin.errors {
            let name = Path::new(src).file_name().unwrap_or(src.as_ref());
            self.log(format!("失败：{} — {err}", name.to_string_lossy()));
        }
    }

    fn open_output(&mut self) {
        if let Some(dir) = &self.output_dir {
            if dir.is_dir() {
                if let Err(e) = crate::core::platform::open_folder(dir) {
                    self.log(format!("无法打开输出文件夹：{e}"));
                }
            }
        }
    }
}

fn dirs_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn is_under(path: &Path, folder: &Path) -> bool {
    let p = normalize_abs(path);
    let f = normalize_abs(folder);
    p == f || p.starts_with(f)
}

fn normalize_abs(p: &Path) -> PathBuf {
    PathBuf::from(norm_key(&p.to_string_lossy()))
}

impl Focusable for WebpForgeApp {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WebpForgeApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        self.dest_text = self.dest.read(cx).content.to_string();
        if self.auto_run && !self.running && self.modal == Modal::None {
            self.auto_run = false;
            self.on_primary(cx);
        }
        // 测试钩子：WEBPFORGE_OPEN_PICKER=folders|files|dest 启动时打开选择器
        if !self.picker_opened && self.modal == Modal::None {
            self.picker_opened = true;
            if let Some(kind) = std::env::var_os("WEBPFORGE_OPEN_PICKER") {
                match kind.to_string_lossy().as_ref() {
                    "folders" => {
                        self.picker = Some(PickerState::open(self.last_dir.clone(), PickMode::Folders));
                        self.pick_kind = PickKind::Folders;
                        self.modal = Modal::PickFolders;
                    }
                    "files" => {
                        self.picker = Some(PickerState::open(self.last_dir.clone(), PickMode::Files));
                        self.pick_kind = PickKind::Files;
                        self.modal = Modal::PickFiles;
                    }
                    "dest" => {
                        self.picker = Some(PickerState::open(self.last_dir.clone(), PickMode::Folders));
                        self.pick_kind = PickKind::Dest;
                        self.modal = Modal::PickDest;
                    }
                    _ => {}
                }
            }
        }
        let snap = self.shared.snap.lock().unwrap().clone();
        if self.running {
            if let Some(fin) = snap.finished.clone() {
                self.shared.snap.lock().unwrap().finished = None;
                self.apply_finish(fin);
            } else {
                match snap.phase.as_str() {
                    "check" => {
                        self.status =
                            format!("正在核对已有进度 {} / {}…", snap.checked, snap.check_total);
                        self.detail =
                            "已完成的输出与上次判定未变小的文件会直接跳过，不会重新压缩".into();
                        self.progress_frac = if snap.check_total > 0 {
                            (snap.checked as f64 / snap.check_total as f64).min(0.999)
                        } else {
                            0.0
                        };
                    }
                    "copy" | "compress" => {
                        let el = snap.elapsed.max(0.001);
                        let rate = snap.done as f64 / el;
                        let mut line1 =
                            format!("正在处理 {} / {}：{}", snap.done, snap.total, snap.current);
                        if snap.phase == "copy" {
                            line1 = format!(
                                "正在复制未压缩格式文件 {} / {}：{}",
                                snap.done, snap.total, snap.current
                            );
                        }
                        let mut line2 = format!(
                            "压缩成功 {} · 原样复制 {} · 跳过 {} · 失败 {} · {:.1} 文件/s · {}/s · 已用 {}",
                            snap.ok,
                            snap.copied,
                            snap.skip_larger,
                            snap.err,
                            rate,
                            human_size((snap.src_bytes as f64 / el) as u64),
                            fmt_secs(snap.elapsed)
                        );
                        if snap.done > 0 {
                            let eta = (snap.total - snap.done) as f64 / rate.max(1e-9);
                            line2 += &format!(" · 预计剩余 {}", fmt_secs(eta));
                        }
                        self.status = line1;
                        self.detail = line2;
                        self.progress_frac = if snap.total > 0 {
                            (snap.done as f64 / snap.total as f64).min(1.0)
                        } else {
                            0.0
                        };
                    }
                    _ => {}
                }
                window.request_animation_frame();
            }
        }

        let lock_label = format!("并行 {} 进程 · 子进程低优先级", self.workers);
        let summary = if self.sources.is_empty() {
            String::new()
        } else {
            let comp: u64 = self.sources.iter().map(|s| s.n_files).sum();
            let cp: u64 = self.sources.iter().map(|s| s.copy_files).sum();
            let bytes: u64 = self.sources.iter().map(|s| s.bytes).sum();
            format!(
                "{} 项 · {comp} 个压缩 · {cp} 个原样复制 · {}",
                self.sources.len(),
                human_size(bytes)
            )
        };

        let root = div()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .p(px(20.0))
            .gap(px(14.0))
            .track_focus(&self.focus_handle)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_start()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(24.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(TEXT))
                                    .child("WebP 批量压缩工具"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(SUB))
                                    .child(FIXED_RULE_TEXT),
                            ),
                    )
                    .child(div().text_size(px(13.0)).text_color(rgb(SUB)).child(lock_label)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_grow_1()
                    .bg(rgb(CARD))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(rgb(LINE))
                    .p(px(16.0))
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(TEXT))
                                    .child("① 添加要压缩的文件或文件夹（均可多选）"),
                            )
                            .child(div().flex_grow_1())
                            .child(div().text_size(px(13.0)).text_color(rgb(SUB)).child(summary))
                            .child(button(
                                "add-dir",
                                "添加文件夹",
                                122.0,
                                cx.listener(|a, _, _, cx| {
                                    if a.running {
                                        return;
                                    }
                                    a.picker =
                                        Some(PickerState::open(a.last_dir.clone(), PickMode::Folders));
                                    a.pick_kind = PickKind::Folders;
                                    a.modal = Modal::PickFolders;
                                    cx.notify();
                                }),
                            ))
                            .child(button(
                                "add-files",
                                "添加文件",
                                104.0,
                                cx.listener(|a, _, _, cx| {
                                    if a.running {
                                        return;
                                    }
                                    a.picker =
                                        Some(PickerState::open(a.last_dir.clone(), PickMode::Files));
                                    a.pick_kind = PickKind::Files;
                                    a.modal = Modal::PickFiles;
                                    cx.notify();
                                }),
                            ))
                            .child(button(
                                "clear-list",
                                "清空列表",
                                92.0,
                                cx.listener(|a, _, _, cx| {
                                    a.clear_sources();
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .id("src-list")
                            .flex()
                            .flex_col()
                            .flex_grow_1()
                            .bg(rgb(0xFAFBFC))
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(rgb(LINE))
                            .overflow_y_scroll()
                            .p(px(8.0))
                            .gap(px(8.0))
                            .when(self.sources.is_empty(), |d| {
                                d.child(
                                    div()
                                        .w_full()
                                        .py(px(120.0))
                                        .text_size(px(13.0))
                                        .text_color(rgb(SUB))
                                        .child(
                                            "还没有添加内容。点「添加文件夹」弹出选择器（可一次多选多个文件夹）；「添加文件」同样支持多选。",
                                        ),
                                )
                            })
                            .children(self.sources.iter().enumerate().map(|(i, s)| {
                                source_row(i, s, self.running, cx)
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(SUB))
                            .child(
                                "提示：文件夹按原目录结构镜像到输出文件夹；支持的图片压缩为 WebP，其他格式（含已有 .webp）原样复制一份。原文件不会被修改或删除；同一输出目录再次开始会自动跳过已完成文件（断点续传）。",
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .bg(rgb(CARD))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(rgb(LINE))
                    .px(px(24.0))
                    .py(px(14.0))
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(TEXT))
                            .child("② 输出位置："),
                    )
                    .child(
                        div()
                            .flex_grow_1()
                            .h(px(38.0))
                            .bg(rgb(0xFFFFFF))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(rgb(LINE))
                            .px(px(10.0))
                            .text_size(px(14.0))
                            .child(self.dest.clone()),
                    )
                    .child(button(
                        "pick-dest",
                        "选择文件夹",
                        108.0,
                        cx.listener(|a, _, _, cx| {
                            if a.running {
                                return;
                            }
                            a.picker = Some(PickerState::open(a.last_dir.clone(), PickMode::Folders));
                            a.pick_kind = PickKind::Dest;
                            a.modal = Modal::PickDest;
                            cx.notify();
                        }),
                    ))
                    .child(div().w(px(1.0)).h(px(26.0)).bg(rgb(LINE)).mx(px(10.0)))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .text_color(rgb(TEXT))
                            .child("并行进程数："),
                    )
                    .child(workers_dropdown(self, cx))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(SUB))
                            .child(format!(
                                "1–{max}，默认 {def}（本机 {cpu} 线程，低优先级不卡前台）",
                                max = max_workers(),
                                def = default_workers(),
                                cpu = cpu_threads()
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .bg(rgb(CARD))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(rgb(LINE))
                    .p(px(16.0))
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(16.0))
                            .child(primary_button(self, cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_grow_1()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(15.0))
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(rgb(TEXT))
                                            .child(self.status.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(rgb(SUB))
                                            .child(self.detail.clone()),
                                    ),
                            )
                            .when(self.output_dir.is_some() && !self.running, |d| {
                                d.child(button(
                                    "open-out",
                                    "打开输出文件夹",
                                    128.0,
                                    cx.listener(|a, _, _, cx| {
                                        a.open_output();
                                        cx.notify();
                                    }),
                                ))
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(12.0))
                            .rounded(px(6.0))
                            .bg(rgb(0xE8ECF0))
                            .child(
                                div()
                                    .h(px(12.0))
                                    .rounded(px(6.0))
                                    .bg(rgb(ACCENT))
                                    .w(gpui::relative(self.progress_frac as f32)),
                            ),
                    )
                    .child(
                        div()
                            .id("log-list")
                            .flex_grow_1()
                            .min_h(px(150.0))
                            .bg(rgb(0xFAFBFC))
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(rgb(LINE))
                            .overflow_y_scroll()
                            .p(px(10.0))
                            .font_family("Noto Sans Mono CJK SC")
                            .text_size(px(13.0))
                            .text_color(rgb(0x444444))
                            .children(snap.logs.iter().map(|(ts, msg)| {
                                div().child(format!("[{ts}] {msg}"))
                            })),
                    ),
            );

        let root = match &self.modal.clone() {
            Modal::None => root,
            other => overlay(root, render_modal(self, other, cx)),
        };
        root
    }
}

fn source_row(i: usize, s: &SourceEntry, running: bool, cx: &mut Context<WebpForgeApp>) -> gpui::Div {
    let missing = missing_path(s);
    let (badge, bgc, fgc, meta) = if missing {
        (
            "不可用",
            0xFDF0E6u32,
            0xA2460Fu32,
            "路径当前不可访问（磁盘未连接或已移动）· 接回磁盘后可直接续传".to_string(),
        )
    } else if s.kind == "folder" {
        (
            "文件夹",
            0xE8F1FBu32,
            0x0B4F8Au32,
            format!(
                "{} 个压缩 · {} 个原样复制 · {}",
                s.n_files,
                s.copy_files,
                human_size(s.bytes)
            ),
        )
    } else if s.n_files > 0 {
        (
            "文件",
            0xE3F5EFu32,
            0x0B6B5Bu32,
            format!("1 个待压缩文件 · {}", human_size(s.bytes)),
        )
    } else {
        (
            "复制",
            0xFDF0E6u32,
            0xA2460Fu32,
            format!("非压缩格式，原样复制 · {}", human_size(s.bytes)),
        )
    };
    let remove_id = format!("rm-{i}");
    div()
        .flex()
        .flex_row()
        .items_center()
        .bg(rgb(0xFFFFFF))
        .rounded(px(8.0))
        .border_1()
        .border_color(rgb(LINE))
        .px(px(12.0))
        .py(px(9.0))
        .gap(px(12.0))
        .child(
            div()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(rgb(bgc))
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(fgc))
                .child(badge),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_grow_1()
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(rgb(TEXT))
                        .child(s.path.clone()),
                )
                .child(div().text_size(px(12.0)).text_color(rgb(SUB)).child(meta)),
        )
        .child(div().when(!running, |d| {
            d.child(button_text(remove_id, "移除", 64.0, cx.listener(move |a, _, _, cx| {
                a.remove_source(i);
                cx.notify();
            })))
        }))
}

fn button<L>(id: &'static str, label: &'static str, w: f32, on_click: L) -> Stateful<gpui::Div>
where
    L: Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
{
    div()
        .id(id)
        .w(px(w))
        .h(px(36.0))
        .rounded(px(8.0))
        .bg(rgb(SOFT))
        .border_1()
        .border_color(rgb(LINE))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(13.0))
        .text_color(rgb(TEXT))
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
}

fn button_text<L>(id: String, label: &'static str, w: f32, on_click: L) -> Stateful<gpui::Div>
where
    L: Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
{
    div()
        .id(id)
        .w(px(w))
        .h(px(28.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(rgb(SUB))
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
}

fn primary_button(a: &WebpForgeApp, cx: &mut Context<WebpForgeApp>) -> Stateful<gpui::Div> {
    let running = a.running;
    div()
        .id("primary")
        .w(px(168.0))
        .h(px(46.0))
        .rounded(px(8.0))
        .bg(rgb(if running { WARN } else { ACCENT }))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(15.0))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(rgb(0xFFFFFF))
        .cursor_pointer()
        .on_click(cx.listener(move |a, _, _, cx| {
            a.on_primary(cx);
        }))
        .child(if running { "取消压缩" } else { "开始压缩" })
}

fn workers_dropdown(a: &mut WebpForgeApp, cx: &mut Context<WebpForgeApp>) -> gpui::Div {
    let open = a.dropdown_open;
    let cur = a.workers;
    let max = max_workers();
    div()
        .flex()
        .flex_col()
        .relative()
        .child(
            div()
                .id("dd-toggle")
                .w(px(84.0))
                .h(px(34.0))
                .rounded(px(8.0))
                .bg(rgb(SOFT))
                .border_1()
                .border_color(rgb(LINE))
                .flex()
                .items_center()
                .justify_between()
                .px(px(10.0))
                .text_size(px(13.0))
                .text_color(rgb(TEXT))
                .cursor_pointer()
                .on_click(cx.listener(|a, _, _, cx| {
                    a.dropdown_open = !a.dropdown_open;
                    cx.notify();
                }))
                .child(format!("{cur}"))
                .child("▾"),
        )
        .when(open, |d| {
            d.child(
                div()
                    .id("dd-pop")
                    .absolute()
                    .top(px(36.0))
                    .left(px(0.0))
                    .w(px(84.0))
                    .max_h(px(300.0))
                    .overflow_y_scroll()
                    .bg(rgb(0xFFFFFF))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgb(LINE))
                    .children((1..=max).map(|n| {
                        let id = format!("dd-{n}");
                        div()
                            .id(id)
                            .px(px(10.0))
                            .py(px(6.0))
                            .text_size(px(13.0))
                            .text_color(rgb(TEXT))
                            .bg(rgb(if n == cur { 0xEAF2FB } else { 0xFFFFFF }))
                            .cursor_pointer()
                            .on_click(cx.listener(move |a, _, _, cx| {
                                a.workers = n;
                                a.dropdown_open = false;
                                a.save_session();
                                cx.notify();
                            }))
                            .child(format!("{n}"))
                    })),
            )
        })
}

fn render_modal(a: &mut WebpForgeApp, m: &Modal, cx: &mut Context<WebpForgeApp>) -> gpui::Div {
    match m {
        Modal::None => div(),
        Modal::Info(title, msg) | Modal::Error(title, msg) => div()
            .w(px(560.0))
            .bg(rgb(CARD))
            .rounded(px(12.0))
            .border_1()
            .border_color(rgb(LINE))
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(TEXT))
                    .child(title.clone()),
            )
            .child(div().text_size(px(13.0)).text_color(rgb(TEXT)).child(msg.clone()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .child(button(
                        "modal-ok",
                        "确定",
                        88.0,
                        cx.listener(|a, _, _, cx| {
                            a.modal = Modal::None;
                            cx.notify();
                        }),
                    )),
            ),
        Modal::ConfirmQuit => div()
            .w(px(520.0))
            .bg(rgb(CARD))
            .rounded(px(12.0))
            .border_1()
            .border_color(rgb(LINE))
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(TEXT))
                    .child("正在压缩"),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(rgb(TEXT))
                    .child(
                        "压缩仍在进行，确定退出吗？\n未完成的文件不会写入输出文件夹；已完成文件会保留，下次自动续传。",
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(10.0))
                    .child(button_text(
                        "quit-cancel".into(),
                        "取消",
                        88.0,
                        cx.listener(|a, _, _, cx| {
                            a.modal = Modal::None;
                            cx.notify();
                        }),
                    ))
                    .child(button(
                        "quit-ok",
                        "确定退出",
                        108.0,
                        cx.listener(|a, _, _, cx| {
                            a.shared.cancel.store(true, Ordering::SeqCst);
                            a.shared.reg.kill_all();
                            a.save_session();
                            a.modal = Modal::None;
                            cx.notify();
                            std::process::exit(0);
                        }),
                    )),
            ),
        Modal::PickFolders | Modal::PickFiles | Modal::PickDest => {
            let Some(picker) = a.picker.as_mut() else {
                return div();
            };
            let mode_label = match a.modal {
                Modal::PickDest => "选择输出文件夹",
                Modal::PickFolders => "选择要压缩的文件夹（可多选）",
                _ => "选择要压缩的图片/文件（可多选）",
            };
            let mut crumbs: Vec<String> = Vec::new();
            let mut acc = PathBuf::new();
            for comp in picker.dir.components() {
                acc.push(comp.as_os_str());
                crumbs.push(acc.to_string_lossy().to_string());
            }
            let sel_count = picker.selected.len();
            div()
                .w(px(880.0))
                .h(px(620.0))
                .bg(rgb(CARD))
                .rounded(px(12.0))
                .border_1()
                .border_color(rgb(LINE))
                .flex()
                .flex_col()
                .p(px(16.0))
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgb(TEXT))
                        .child(mode_label),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(4.0))
                        .text_size(px(12.0))
                        .children(crumbs.iter().enumerate().map(|(i, c)| {
                            let target = c.clone();
                            let id = format!("cr-{i}");
                            div()
                                .id(id)
                                .text_color(rgb(ACCENT))
                                .cursor_pointer()
                                .on_click(cx.listener(move |a, _, _, cx| {
                                    if let Some(p) = a.picker.as_mut() {
                                        p.dir = PathBuf::from(&target);
                                        p.refresh();
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    Path::new(c)
                                        .file_name()
                                        .unwrap_or(c.as_ref())
                                        .to_string_lossy()
                                        .to_string(),
                                )
                        })),
                )
                .child(
                    div()
                        .id("pick-list")
                        .flex()
                        .flex_col()
                        .flex_grow_1()
                        .overflow_y_scroll()
                        .bg(rgb(0xFAFBFC))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(rgb(LINE))
                        .p(px(6.0))
                        .when(picker.dir.parent().is_some(), |d| {
                            d.child(
                                div()
                                    .id("pick-up")
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .text_size(px(13.0))
                                    .text_color(rgb(SUB))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|a, _, _, cx| {
                                        if let Some(p) = a.picker.as_mut() {
                                            p.parent();
                                        }
                                        cx.notify();
                                    }))
                                    .child(".."),
                            )
                        })
                        .children(picker.entries.iter().map(|(name, is_dir)| {
                            let sel = picker.is_selected(name);
                            let name2 = name.clone();
                            let name_for_child = name2.clone();
                            let is_dir2 = *is_dir;
                            let row_id = format!("pr-{name}");
                            div()
                                .id(row_id)
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .bg(rgb(if sel { 0xEAF2FB } else { 0xFAFBFC }))
                                .cursor_pointer()
                                .on_click(cx.listener(move |a, ev: &gpui::ClickEvent, _w, cx| {
                                    if let Some(p) = a.picker.as_mut() {
                                        if ev.click_count() >= 2 && is_dir2 {
                                            p.descend(&name2);
                                        } else {
                                            p.toggle(&name2);
                                        }
                                    }
                                    cx.notify();
                                }))
                                .child(div().text_size(px(12.0)).child(if sel { "✓" } else { " " }))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(rgb(SUB))
                                        .child(if is_dir2 { "📁" } else { "📄" }),
                                )
                                .child(
                                    div()
                                        .flex_grow_1()
                                        .text_size(px(13.0))
                                        .text_color(rgb(TEXT))
                                        .child(name_for_child)
                                )
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_grow_1()
                                .text_size(px(13.0))
                                .text_color(rgb(SUB))
                                .child(format!("已选 {sel_count} 项")),
                        )
                        .child(button_text(
                            "pick-cancel".into(),
                            "取消",
                            88.0,
                            cx.listener(|a, _, _, cx| {
                                a.modal = Modal::None;
                                a.picker = None;
                                cx.notify();
                            }),
                        ))
                        .when(sel_count > 0, |d| {
                            d.child(button(
                                "pick-ok",
                                "确定",
                                88.0,
                                cx.listener(|a, _, _, cx| {
                                    let Some(p) = a.picker.take() else { return };
                                    let paths = p.selected.clone();
                                    let dir = p.dir.clone();
                                    a.last_dir = dir;
                                    a.modal = Modal::None;
                                    match a.pick_kind {
                                        PickKind::Folders => a.add_folders(paths, cx),
                                        PickKind::Files => a.add_files(paths, cx),
                                        PickKind::Dest => {
                                            if let Some(first) = paths.first() {
                                                let s = first.to_string_lossy().to_string();
                                                a.dest_text = s.clone();
                                                a.dest.update(cx, |e, cx| e.set_content(&s, cx));
                                                a.log(format!("输出文件夹：{s}"));
                                                a.save_session();
                                            }
                                        }
                                    }
                                    cx.notify();
                                })
                            ))
                        })
                )
        }
    }
}

fn overlay(root: gpui::Div, panel: gpui::Div) -> gpui::Div {
    root.child(
        div()
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x00000060))
            .flex()
            .items_center()
            .justify_center()
            .child(panel),
    )
}
