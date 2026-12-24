//! 平台差异层：子进程优先级、线程 id、杀进程、打开文件夹。
use std::path::Path;
use std::process::Command;

#[cfg(unix)]
pub fn thread_ident() -> u64 {
    unsafe { libc::gettid() as u64 }
}

#[cfg(windows)]
pub fn thread_ident() -> u64 {
    win::GetCurrentThreadId() as u64
}

/// fork/exec 之间降低子进程优先级（Linux：nice +10）。Windows 在 spawn 后设置。
pub fn spawn_tweaks(_cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            _cmd.pre_exec(|| {
                unsafe {
                    libc::setpriority(libc::PRIO_PROCESS, 0, 10);
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        let _ = _cmd;
    }
}

/// 子进程启动后：Windows 上设为低于正常优先级（BELOW_NORMAL_PRIORITY_CLASS）。
pub fn post_spawn(_pid: u32) {
    #[cfg(windows)]
    {
        const PROCESS_SET_INFORMATION: u32 = 0x0200;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        unsafe {
            let h = win::OpenProcess(PROCESS_SET_INFORMATION, 0, _pid);
            if !h.is_null() {
                win::SetPriorityClass(h, BELOW_NORMAL_PRIORITY_CLASS);
                win::CloseHandle(h);
            }
        }
    }
    #[cfg(unix)]
    {
        let _ = _pid;
    }
}

pub fn kill_pid(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        const PROCESS_TERMINATE: u32 = 0x0001;
        unsafe {
            let h = win::OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                win::TerminateProcess(h, 1);
                win::CloseHandle(h);
            }
        }
    }
}

pub fn open_folder(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        Command::new("xdg-open").arg(dir).spawn()?;
    }
    #[cfg(windows)]
    {
        Command::new("cmd")
            .args(["/C", "start", "", &dir.to_string_lossy()])
            .spawn()?;
    }
    Ok(())
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        pub fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut c_void;
        pub fn SetPriorityClass(handle: *mut c_void, priority: u32) -> i32;
        pub fn TerminateProcess(handle: *mut c_void, exit_code: u32) -> i32;
        pub fn CloseHandle(handle: *mut c_void) -> i32;
        pub fn GetCurrentThreadId() -> u32;
    }
}