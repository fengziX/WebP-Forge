//! 共享类型：与 Python 版 convert_to_webp.py / webp_gui.py 的数据结构一一对应。
use std::path::PathBuf;

/// 支持压缩的扩展名（与 core.SRC_EXTS 一致，小写）。
pub const SRC_EXTS: &[&str] = &[
    ".jpg", ".jpeg", ".png", ".tif", ".tiff", ".gif", ".bmp",
];

/// 扫描文件夹时跳过的系统目录（与 Python 版一致）。
pub const SKIP_DIRS: &[&str] = &["$RECYCLE.BIN", "System Volume Information"];

pub const STATE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GifMode {
    Lossless,
    Mixed,
    Lossy,
    Avif,
    Skip,
}

impl GifMode {
    pub fn parse(s: &str) -> Option<GifMode> {
        match s {
            "lossless" => Some(GifMode::Lossless),
            "mixed" => Some(GifMode::Mixed),
            "lossy" => Some(GifMode::Lossy),
            "avif" => Some(GifMode::Avif),
            "skip" => Some(GifMode::Skip),
            _ => None,
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            GifMode::Lossless => "lossless",
            GifMode::Mixed => "mixed",
            GifMode::Lossy => "lossy",
            GifMode::Avif => "avif",
            GifMode::Skip => "skip",
        }
    }
}

/// 转换参数：GUI 固定默认值（与 webp_gui.py 的 SimpleNamespace 一致），CLI 可调。
#[derive(Clone, Debug)]
pub struct ConvertArgs {
    pub cwebp: PathBuf,
    pub gif2webp: Option<PathBuf>,
    pub avifenc: Option<PathBuf>,
    pub dry_run: bool,
    pub overwrite: bool,
    pub keep_icc: bool,
    pub no_sharp_yuv: bool,
    pub jpg_quality: i32,
    pub png_quality: i32,
    pub effort: i32,
    pub nl_level: i32,
    pub nl_ratio: f64,
    pub gif_mode: GifMode,
    pub gif_quality: i32,
    pub avif_quality: i32,
    pub keep_larger: bool,
    pub replace: bool,
}

impl ConvertArgs {
    /// GUI 使用的固定参数（与 webp_gui.py `_on_primary` 中的 args 一致）。
    pub fn gui_defaults(cwebp: PathBuf, gif2webp: Option<PathBuf>, avifenc: Option<PathBuf>) -> Self {
        ConvertArgs {
            cwebp,
            gif2webp,
            avifenc,
            dry_run: false,
            overwrite: true,
            keep_icc: false,
            no_sharp_yuv: false,
            jpg_quality: 82,
            png_quality: 85,
            effort: 6,
            nl_level: 60,
            nl_ratio: 0.30,
            gif_mode: GifMode::Lossless,
            gif_quality: 82,
            avif_quality: 60,
            keep_larger: false,
            replace: false,
        }
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct CompressTask {
    pub idx: usize,
    pub src: PathBuf,
    pub dst: PathBuf,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct CopyTask {
    pub idx: usize,
    pub src: PathBuf,
    pub dst: PathBuf,
}

/// 单文件处理结果（对应 Python 的 rec dict）。
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Rec {
    pub idx: usize,
    pub src: PathBuf,
    pub dst: PathBuf,
    pub ext: String,
    pub src_bytes: u64,
    pub out_bytes: u64,
    pub mode: String,
    pub status: String,
    pub ms: f64,
    pub err: String,
}

impl Rec {
    pub fn new(idx: usize, src: PathBuf, dst: PathBuf) -> Self {
        let ext = crate::core::scan::ext_of(&src);
        let src_bytes = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
        Rec {
            idx,
            src,
            dst,
            ext,
            src_bytes,
            out_bytes: 0,
            mode: String::new(),
            status: String::new(),
            ms: 0.0,
            err: String::new(),
        }
    }
}

/// 来源条目（GUI 列表 / session.json 中的 sources[]）。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SourceEntry {
    pub path: String,
    pub kind: String, // "folder" | "file"
    pub n_files: u64,
    pub copy_files: u64,
    pub bytes: u64,
}

/// 上次运行进度统计（session.json 的 last_run）。
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct LastRun {
    pub started_at: f64,
    pub updated_at: f64,
    pub status: String, // completed | cancelled | running | empty
    pub all_total: u64,
    pub processed: u64,
    pub ok: u64,
    pub copied: u64,
    pub skip_larger: u64,
    pub err: u64,
    pub done_existing: u64,
    pub prev_skip: u64,
}

/// 任务身份 + 未变小记忆（session.json 的 job）。
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct JobState {
    pub dest: String,
    pub source_paths: Vec<String>,
    /// norm_key(dst) -> [src_size, src_mtime]
    pub skipped_larger: std::collections::HashMap<String, (u64, f64)>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SessionState {
    pub version: u32,
    pub saved_at: f64,
    pub sources: Vec<SourceEntry>,
    pub dest: String,
    pub workers: u32,
    pub job: JobState,
    #[serde(default)]
    pub last_run: Option<LastRun>,
}

pub fn cpu_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

pub fn default_workers() -> usize {
    cpu_threads().saturating_sub(2).max(1).min(16)
}

pub fn max_workers() -> usize {
    cpu_threads().max(1)
}

/// 人类可读大小（与 webp_gui.human_size 一致）。
pub fn human_size(n: u64) -> String {
    const GB: f64 = 1073741824.0;
    const MB: f64 = 1048576.0;
    const KB: f64 = 1024.0;
    let n = n as f64;
    if n >= GB {
        format!("{:.2} GB", n / GB)
    } else if n >= MB {
        format!("{:.1} MB", n / MB)
    } else if n >= KB {
        format!("{:.0} KB", n / KB)
    } else {
        format!("{} B", n as u64)
    }
}

/// 秒 -> 中文时长（与 webp_gui.fmt_secs 一致）。
pub fn fmt_secs(s: f64) -> String {
    let s = s.max(0.0) as i64;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}分{}秒", s / 60, s % 60)
    } else {
        format!("{}时{}分", s / 3600, (s % 3600) / 60)
    }
}

/// 路径规范化键（Linux 上 normcase 为恒等；abspath + 词法消除 . / .. + 去尾斜杠）。
pub fn norm_key(path: &str) -> String {
    let p = std::path::Path::new(path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_default()
            .join(p)
    };
    let mut out = Vec::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::Normal(c) => out.push(c.to_os_string()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::RootDir => out.push(std::ffi::OsString::from("/")),
            std::path::Component::Prefix(_) => {}
        }
    }
    let mut s = String::new();
    for c in &out {
        let t = c.to_string_lossy().to_string();
        if t == "/" {
            s = "/".into();
        } else if s.is_empty() || s == "/" {
            s.push_str(&t);
        } else {
            s.push('/');
            s.push_str(&t);
        }
    }
    if s.is_empty() {
        s = "/".into();
    }
    while s.ends_with('/') && s.len() > 1 {
        s.pop();
    }
    s
}
