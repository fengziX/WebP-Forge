//! 扫描 / 分类 / 任务构建（对应 convert_to_webp.main 的扫描段 + webp_gui.build_tasks）。
use std::path::{Path, PathBuf};

use super::types::*;

pub fn ext_of(path: &Path) -> String {
    match path.extension() {
        Some(e) => format!(".{}", e.to_string_lossy().to_lowercase()),
        None => String::new(),
    }
}

pub fn is_src_ext(ext: &str) -> bool {
    let e = ext.to_lowercase();
    SRC_EXTS.contains(&e.as_str())
}

/// 递归收集 (完整路径, 相对路径)；跳过 SKIP_DIRS；目录排序、同目录文件排序（与 os.walk 顺序一致）。
pub fn walk_entries(root: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut out = Vec::new();
    walk_into(root, root, &mut out);
    out
}

fn walk_into(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, PathBuf)>) {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };
    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for ent in rd.flatten() {
        let p = ent.path();
        let ft = match ent.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_dir() {
            let name = ent.file_name().to_string_lossy().to_string();
            if SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            subdirs.push(p);
        } else if ft.is_file() {
            files.push(p);
        }
    }
    subdirs.sort();
    files.sort();
    for f in &files {
        let rel = f.strip_prefix(root).unwrap_or(f).to_path_buf();
        out.push((f.clone(), rel));
    }
    for d in &subdirs {
        walk_into(root, d, out);
    }
}

/// 统计 (压缩文件数, 压缩字节, 复制文件数, 复制字节)（对应 webp_gui._scan_folder）。
pub fn scan_counts(root: &Path) -> (u64, u64, u64, u64) {
    let (mut cn, mut cb, mut pn, mut pb) = (0u64, 0u64, 0u64, 0u64);
    for (full, _) in walk_entries(root) {
        let sz = match std::fs::metadata(&full) {
            Ok(m) => m.len(),
            Err(_) => continue,
        };
        if is_src_ext(&ext_of(&full)) {
            cn += 1;
            cb += sz;
        } else {
            pn += 1;
            pb += sz;
        }
    }
    (cn, cb, pn, pb)
}

/// CLI 扫描：返回 (tasks, skipped_webp, total_src_bytes)，按体积降序。
pub fn cli_scan(
    src_root: &Path,
    out_root: Option<&Path>,
    replace: bool,
    gif_mode: GifMode,
    limit: usize,
) -> (Vec<(usize, PathBuf, PathBuf)>, u64, u64) {
    let mut tasks: Vec<(usize, PathBuf, PathBuf)> = Vec::new();
    let mut skipped_webp = 0u64;
    let mut total_src_bytes = 0u64;
    let mut idx = 0usize;
    for (full, rel) in walk_entries(src_root) {
        let ext = ext_of(&full);
        if ext == ".webp" {
            skipped_webp += 1;
            continue;
        }
        if !is_src_ext(&ext) {
            continue;
        }
        idx += 1;
        total_src_bytes += std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
        let new_ext = if ext == ".gif" && gif_mode == GifMode::Avif {
            ".avif"
        } else {
            ".webp"
        };
        let dst = if replace {
            full.with_extension(new_ext.trim_start_matches('.'))
        } else {
            let out_root = out_root.unwrap_or(src_root);
            let stem = rel.with_extension("");
            out_root.join(stem.with_extension(new_ext.trim_start_matches('.')))
        };
        tasks.push((idx, full, dst));
    }
    if limit > 0 && tasks.len() > limit {
        tasks.truncate(limit);
    }
    tasks.sort_by(|a, b| {
        let sa = std::fs::metadata(&a.1).map(|m| m.len()).unwrap_or(0);
        let sb = std::fs::metadata(&b.1).map(|m| m.len()).unwrap_or(0);
        sb.cmp(&sa)
    });
    (tasks, skipped_webp, total_src_bytes)
}

fn unique_dst(dst: &Path, used: &mut std::collections::HashSet<String>) -> PathBuf {
    let key = dst.to_string_lossy().to_string();
    if !used.contains(&key) {
        used.insert(key);
        return dst.to_path_buf();
    }
    let stem = dst.with_extension("");
    let ext = dst
        .extension()
        .map(|e| e.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut k = 2usize;
    loop {
        let name = format!("{} ({}).{}", stem.file_name().unwrap_or_default().to_string_lossy(), k, ext);
        let cand = dst.parent().unwrap_or(Path::new("")).join(name);
        let ckey = cand.to_string_lossy().to_string();
        if !used.contains(&ckey) {
            used.insert(ckey);
            return cand;
        }
        k += 1;
    }
}

/// GUI 任务构建（对应 webp_gui.build_tasks）：文件夹镜像 + 同名冲突 " (k)"；大文件优先。
pub fn build_tasks(
    sources: &[SourceEntry],
    dest: &Path,
    args: &ConvertArgs,
) -> (Vec<CopyTask>, Vec<CompressTask>) {
    let mut copies: Vec<CopyTask> = Vec::new();
    let mut tasks: Vec<CompressTask> = Vec::new();
    let mut c_idx = 0usize;
    let mut t_idx = 0usize;
    let mut used_dirs: std::collections::HashSet<String> = Default::default();
    let mut used_paths: std::collections::HashSet<String> = Default::default();
    let _ = args;

    for s in sources {
        let sp = Path::new(&s.path);
        if s.kind == "folder" {
            let base = sp
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "root".to_string());
            let mut name = base.clone();
            let mut k = 2usize;
            while used_dirs.contains(&name.to_lowercase()) {
                name = format!("{base} ({k})");
                k += 1;
            }
            used_dirs.insert(name.to_lowercase());
            let out_base = dest.join(&name);
            let entries = walk_entries(sp);
            // 第一遍：非支持格式原样复制，保留原始文件名（优先占位）
            for (full, rel) in &entries {
                if !is_src_ext(&ext_of(full)) {
                    let dst = out_base.join(rel);
                    let key = dst.to_string_lossy().to_string();
                    if !used_paths.contains(&key) {
                        used_paths.insert(key);
                        c_idx += 1;
                        copies.push(CopyTask {
                            idx: c_idx,
                            src: full.clone(),
                            dst,
                        });
                    }
                }
            }
            // 第二遍：支持格式压缩为 .webp，避开已复制的同名文件
            for (full, rel) in &entries {
                if is_src_ext(&ext_of(full)) {
                    let stem = rel.with_extension("");
                    let cand = out_base.join(stem.with_extension("webp"));
                    let dst = unique_dst(&cand, &mut used_paths);
                    t_idx += 1;
                    tasks.push(CompressTask {
                        idx: t_idx,
                        src: full.clone(),
                        dst,
                    });
                }
            }
        } else {
            if s.n_files > 0 {
                let stem = sp.file_stem().unwrap_or_default().to_string_lossy().to_string();
                let dst = unique_dst(&dest.join(format!("{stem}.webp")), &mut used_paths);
                t_idx += 1;
                tasks.push(CompressTask {
                    idx: t_idx,
                    src: sp.to_path_buf(),
                    dst,
                });
            } else {
                let name = sp.file_name().unwrap_or_default().to_string_lossy().to_string();
                let dst = unique_dst(&dest.join(name), &mut used_paths);
                c_idx += 1;
                copies.push(CopyTask {
                    idx: c_idx,
                    src: sp.to_path_buf(),
                    dst,
                });
            }
        }
    }
    tasks.sort_by(|a, b| {
        let sa = std::fs::metadata(&a.src).map(|m| m.len()).unwrap_or(0);
        let sb = std::fs::metadata(&b.src).map(|m| m.len()).unwrap_or(0);
        sb.cmp(&sa)
    });
    (copies, tasks)
}
