//! 应用内文件/文件夹选择器（模态）。
//! 说明：原版 Windows 用 COM 原生多选对话框；Linux 无 root 装 GTK/zenity，
//! 这里用"一次只列一层"的懒加载浏览器替代（大目录也不会卡顿），支持多选与逐级进入。
use std::path::PathBuf;

#[derive(PartialEq, Clone, Copy)]
pub enum PickMode {
    Folders,
    Files,
}

pub struct PickerState {
    pub mode: PickMode,
    pub dir: PathBuf,
    pub entries: Vec<(String, bool)>, // (name, is_dir)
    pub selected: Vec<PathBuf>,
    pub err: String,
}

impl PickerState {
    pub fn open(dir: PathBuf, mode: PickMode) -> Self {
        let mut s = Self {
            mode,
            dir: dir.clone(),
            entries: Vec::new(),
            selected: Vec::new(),
            err: String::new(),
        };
        s.refresh();
        s
    }

    pub fn refresh(&mut self) {
        self.entries.clear();
        self.err.clear();
        let rd = match std::fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) => {
                self.err = format!("无法读取目录 {}: {e}", self.dir.display());
                return;
            }
        };
        let mut dirs: Vec<(String, bool)> = Vec::new();
        let mut files: Vec<(String, bool)> = Vec::new();
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name == "." || name == ".." {
                continue;
            }
            let is_dir = ent.path().is_dir();
            let ok = match self.mode {
                PickMode::Folders => is_dir,
                PickMode::Files => true,
            };
            if !ok {
                continue;
            }
            if is_dir {
                dirs.push((name, true));
            } else {
                files.push((name, false));
            }
        }
        dirs.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        files.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        dirs.extend(files);
        self.entries = dirs;
    }

    pub fn parent(&mut self) {
        if let Some(p) = self.dir.parent() {
            self.dir = p.to_path_buf();
            self.refresh();
        }
    }

    pub fn descend(&mut self, name: &str) {
        self.dir = self.dir.join(name);
        self.refresh();
    }

    pub fn toggle(&mut self, name: &str) {
        let path = self.dir.join(name);
        if let Some(pos) = self.selected.iter().position(|p| p == &path) {
            self.selected.remove(pos);
        } else {
            self.selected.push(path);
        }
    }

    pub fn is_selected(&self, name: &str) -> bool {
        let path = self.dir.join(name);
        self.selected.contains(&path)
    }
}
