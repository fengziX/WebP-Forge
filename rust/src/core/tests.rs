//! 核心逻辑单元测试。
#[cfg(test)]
mod tests {
    use crate::core::resume::is_temp_name;
    use crate::core::scan;
    use crate::core::types::*;

    #[test]
    fn temp_name_patterns() {
        // 本工具生成的临时文件模式应匹配
        assert!(is_temp_name(".a.webp.1234.5678.lossy.tmp.webp"));
        assert!(is_temp_name(".a.b.jpg.webp.12.34.nl.tmp.webp"));
        assert!(is_temp_name(".x.12.34.gif.tmp.avif"));
        // 原版正则要求 .{pid}.{tid} 段：裸后缀不匹配（不会被误清理）
        assert!(!is_temp_name(".gif.tmp.webp"));
        // 原版模式：.name.pid.tid.kind.tmp.ext —— gif2webp 临时
        assert!(is_temp_name(".anim.gif.99.88.gif.tmp.webp"));
        // 复制临时
        assert!(is_temp_name("photo.jpg.part.99.88"));
        assert!(is_temp_name(".src.png.1.2.src.png"));
        // 不应匹配
        assert!(!is_temp_name("normal.jpg"));
        assert!(!is_temp_name(".hidden.txt"));
        assert!(!is_temp_name("photo.jpg.part.99"));
        assert!(!is_temp_name("photo.jpg.part.ab.cd"));
        assert!(!is_temp_name(".a.webp.12.34.lossy.tmp.png"));
    }

    #[test]
    fn ext_classification() {
        assert!(scan::is_src_ext(".jpg"));
        assert!(scan::is_src_ext(".JPEG"));
        assert!(scan::is_src_ext(".tiff"));
        assert!(!scan::is_src_ext(".webp"));
        assert!(!scan::is_src_ext(".txt"));
    }

    #[test]
    fn human_size_format() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2 KB");
        assert_eq!(human_size(5 * 1048576), "5.0 MB");
        assert_eq!(human_size(3 * 1073741824), "3.00 GB");
    }

    #[test]
    fn fmt_secs_format() {
        assert_eq!(fmt_secs(45.0), "45s");
        assert_eq!(fmt_secs(125.0), "2分5秒");
        assert_eq!(fmt_secs(3700.0), "1时1分");
    }

    #[test]
    fn gif_mode_parse() {
        assert_eq!(GifMode::parse("lossless"), Some(GifMode::Lossless));
        assert_eq!(GifMode::parse("avif"), Some(GifMode::Avif));
        assert_eq!(GifMode::parse("bogus"), None);
    }

    #[test]
    fn norm_key_stable() {
        let a = norm_key("/data/rust//x/../y/");
        let b = norm_key("/data/rust/y");
        assert_eq!(a, b);
    }
}

#[cfg(test)]
mod gif_dbg {
    #[test]
    fn dbg_anim1() {
        let p = std::path::Path::new("/data/rust/gif-test/anim1.gif");
        let data = std::fs::read(p).unwrap();
        // 手工扫结构：打印每个块标记
        let mut i = 6;
        // 跳 LSD/GCT 粗略：直接扫 0x2C/0x21/0x3B 太脆；改为调用 decode_gif 看错误
        match crate::core::gif::decode_gif(p) {
            Ok(g) => println!("frames={} {}x{} loop={}", g.frames.len(), g.width, g.height, g.loop_count),
            Err(e) => println!("ERR {e}"),
        }
        println!("file len {}", data.len());
    }
}


#[cfg(test)]
mod prev_skip_mem {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use crate::core::resume::prefilter_resume;
    use crate::core::types::{CompressTask, CopyTask, norm_key};

    #[test]
    fn prev_skip_memory_hit() {
        // 源文件存在；目标不存在；上次判定"未变小"记录 size+mtime 匹配 → prev_skip
        let dir = std::env::temp_dir().join("webp-forge-prevskip-test");
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("tiny.png");
        std::fs::write(&src, [0x89, b'P', b'N', b'G', 1, 2, 3, 4]).unwrap();
        let dst = dir.join("out/tiny.webp");
        let sm = std::fs::metadata(&src).unwrap();
        let mtime = sm.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        let mut prev = HashMap::new();
        prev.insert(norm_key(&dst.to_string_lossy()), (sm.len(), mtime));
        let tasks = vec![CompressTask { idx: 1, src: src.clone(), dst: dst.clone() }];
        let copies: Vec<CopyTask> = vec![];
        let (rem, _rc, st) = prefilter_resume(tasks, copies, &prev, &|_, _| {});
        assert_eq!(st.prev_skip, 1, "应命中未变小记忆");
        assert_eq!(rem.len(), 0);
        // mtime 不匹配 → 重压
        let mut prev2 = HashMap::new();
        prev2.insert(norm_key(&dst.to_string_lossy()), (sm.len(), mtime - 10.0));
        let tasks2 = vec![CompressTask { idx: 1, src, dst }];
        let (rem2, _, st2) = prefilter_resume(tasks2, vec![], &prev2, &|_, _| {});
        assert_eq!(st2.prev_skip, 0);
        assert_eq!(rem2.len(), 1);
    }
}
