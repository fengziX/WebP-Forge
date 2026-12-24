//! 会话状态持久化（对应 webp_gui 的 _state_dir / load_state / save_state）。
//! Linux 路径：$WEBPFORGE_STATE_DIR > $XDG_DATA_HOME/WebPForge > ~/.local/share/WebPForge
use std::path::PathBuf;

use super::types::SessionState;

pub fn state_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("WEBPFORGE_STATE_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    #[cfg(windows)]
    return {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .map(|p| PathBuf::from(p).join("AppData\\Local"))
            })
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("WebPForge")
    };
    #[cfg(not(windows))]
    {
        let base = match std::env::var_os("XDG_DATA_HOME") {
            Some(v) if !v.is_empty() => PathBuf::from(v),
            _ => {
                let home = std::env::var_os("HOME").unwrap_or_default();
                PathBuf::from(home).join(".local/share")
            }
        };
        base.join("WebPForge")
    }
}

pub fn state_path() -> PathBuf {
    state_dir().join("session.json")
}

pub fn load_state() -> SessionState {
    let path = state_path();
    let Ok(data) = std::fs::read(&path) else {
        return SessionState {
            version: super::types::STATE_VERSION,
            ..Default::default()
        };
    };
    serde_json::from_slice::<SessionState>(&data).unwrap_or_default()
}

pub fn save_state(data: &SessionState) {
    let dir = state_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = state_path();
    let tmp = path.with_extension(format!(
        "json.{}.{}.tmp",
        std::process::id(),
        super::resume::thread_ident()
    ));
    let Ok(json) = serde_json::to_vec(data) else {
        return;
    };
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn ts_hms(epoch: f64) -> String {
    let secs = epoch as i64 % 86400;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}
