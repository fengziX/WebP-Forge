//! 编码器发现与子进程环境（对应 Python find_exe / find_tool）。
use std::path::{Path, PathBuf};

pub const TOOLS_SUBDIRS: &[&str] = &["tools", "work/bin"];

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default()
}

/// 候选目录：显式路径 > 可执行目录/tools > 可执行目录/work/bin > 开发期 manifest tools > PATH。
pub fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    let ed = exe_dir();
    if !ed.as_os_str().is_empty() {
        for sub in TOOLS_SUBDIRS {
            dirs.push(ed.join(sub));
        }
    }
    // 开发期：源码目录下的 tools/（发布后该路径不存在，自动失效）
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    dirs.push(manifest.join("tools"));
    dirs
}

pub fn find_exe(explicit: Option<&Path>, name: &str, extra: Vec<PathBuf>) -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Some(e) = explicit {
        cands.push(e.to_path_buf());
    }
    // Windows 上可执行文件带 .exe 后缀
    #[cfg(windows)]
    let name_with_ext = format!("{name}.exe");
    #[cfg(windows)]
    let names: Vec<&str> = vec![name, &name_with_ext];
    #[cfg(not(windows))]
    let names: Vec<&str> = vec![name];
    for d in extra {
        for n in &names {
            cands.push(d.join(n));
        }
    }
    for d in candidate_dirs() {
        for n in &names {
            cands.push(d.join(n));
        }
    }
    // PATH 查找（shutil.which 等价）
    if let Some(w) = names.iter().find_map(|n| which(n)) {
        cands.push(w);
    }
    for c in cands {
        if c.is_file() {
            return std::fs::canonicalize(&c).ok().or(Some(c));
        }
    }
    None
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// 若二进制来自我们自带的 tools 树，则把 tools/lib 加入 LD_LIBRARY_PATH。
pub fn tool_env(binary: &Path) -> Vec<(String, String)> {
    let mut env = vec![];
    let bin_str = binary.to_string_lossy().to_string();
    let roots = [
        exe_dir().join("tools"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tools"),
    ];
    let bundled = roots.iter().any(|r| bin_str.starts_with(&r.to_string_lossy().to_string()));
    if bundled {
        if let Some(lib) = roots
            .iter()
            .map(|r| r.join("lib"))
            .find(|d| d.is_dir())
        {
            let cur = std::env::var_os("LD_LIBRARY_PATH")
                .map(|v| v.to_string_lossy().to_string())
                .unwrap_or_default();
            let joined = if cur.is_empty() {
                lib.to_string_lossy().to_string()
            } else {
                format!("{}:{}", lib.to_string_lossy(), cur)
            };
            env.push(("LD_LIBRARY_PATH".to_string(), joined));
        }
    }
    env
}

pub fn discover_tools_with(
    explicit_cwebp: Option<PathBuf>,
    explicit_gif2webp: Option<PathBuf>,
) -> (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) {
    let cwebp = find_exe(explicit_cwebp.as_deref(), "cwebp", vec![]);
    let mut extra = vec![];
    if let Some(d) = cwebp.as_ref().and_then(|p| p.parent()) {
        extra.push(d.to_path_buf());
    }
    let gif2webp = find_exe(explicit_gif2webp.as_deref(), "gif2webp", extra);
    let avifenc = find_exe(None, "avifenc", vec![]).or_else(|| {
        // 解包布局：tools/avif/avifenc
        candidate_dirs()
            .into_iter()
            .map(|d| d.join("avif/avifenc"))
            .find(|p| p.is_file())
    });
    (cwebp, gif2webp, avifenc)
}
