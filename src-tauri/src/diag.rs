//! 启动流水诊断、系统版本探测、Rust Panic 记录与 Win32 原生崩溃（SEH）弹窗模块。
//!
//! 目的：彻底排查 Windows 10 LTSC 2019 (1809) 等环境下可能出现的“白屏后无声闪退”问题，
//! 并将精确系统版本、启动步骤耗时及崩溃异常码/模块写入同目录或临时目录日志中。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const STARTUP_LOG_FILE: &str = "jarvis-startup.log";
const CRASH_LOG_FILE: &str = "jarvis-crash.log";
const MAX_STARTUP_LOG_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone)]
struct LogPaths {
    startup: PathBuf,
    crash: PathBuf,
}

static STARTED_AT: OnceLock<Instant> = OnceLock::new();
static LOG_PATHS: OnceLock<LogPaths> = OnceLock::new();
static LOG_LOCK: Mutex<()> = Mutex::new(());

fn started_at() -> Instant {
    *STARTED_AT.get_or_init(Instant::now)
}

fn portable_log_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.to_path_buf();
        }
    }
    std::env::temp_dir().join("rust-jarvis")
}

fn ensure_writable_dir(dir: &Path) -> bool {
    let probe = dir.join(STARTUP_LOG_FILE);
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&probe)
        .is_ok()
}

fn resolve_log_paths() -> LogPaths {
    let primary = portable_log_dir();
    let dir = if ensure_writable_dir(&primary) {
        primary
    } else {
        let fb = std::env::temp_dir().join("rust-jarvis");
        let _ = std::fs::create_dir_all(&fb);
        fb
    };
    LogPaths {
        startup: dir.join(STARTUP_LOG_FILE),
        crash: dir.join(CRASH_LOG_FILE),
    }
}

fn get_log_paths() -> &'static LogPaths {
    LOG_PATHS.get_or_init(resolve_log_paths)
}

fn format_log_line(level: &str, msg: &str) -> String {
    let ms = started_at().elapsed().as_millis();
    format!("[+{ms:06}ms][{level}] {msg}\n")
}

fn append_to_file(path: &Path, text: &str) {
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(text.as_bytes());
        let _ = file.flush();
    }
}

/// 返回崩溃日志完整路径字符串（用于启动失败弹窗指引用户查看）。
pub fn crash_log_path_display() -> String {
    get_log_paths().crash.display().to_string()
}

/// 返回启动日志完整路径字符串。
pub fn startup_log_path_display() -> String {
    get_log_paths().startup.display().to_string()
}

/// 记录一条启动/运行期诊断步骤日志。
pub fn log_step(msg: &str) {
    let line = format_log_line("INFO", msg);
    append_to_file(&get_log_paths().startup, &line);
}

/// 同时写入启动日志与崩溃日志的严重错误记录。
pub fn log_error(msg: &str) {
    let line = format_log_line("ERROR", msg);
    let paths = get_log_paths();
    append_to_file(&paths.startup, &line);
    append_to_file(&paths.crash, &line);
}

/// 查询 Windows 真实操作系统版本号 `(major, minor, build)`（绕过清单兼容伪装）。
///
/// 例如 Windows 10 LTSC 2019 (1809) 返回 `Some((10, 0, 17763))`；Win10 1903 返回 `Some((10, 0, 18362))`。
#[cfg(windows)]
pub fn windows_version() -> Option<(u32, u32, u32)> {
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    #[repr(C)]
    #[allow(non_snake_case)]
    struct OsversioninfoW {
        dwOSVersionInfoSize: u32,
        dwMajorVersion: u32,
        dwMinorVersion: u32,
        dwBuildNumber: u32,
        dwPlatformId: u32,
        szCSDVersion: [u16; 128],
    }

    let ntdll_wide: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    let hmod = unsafe { GetModuleHandleW(PCWSTR(ntdll_wide.as_ptr())) }.ok()?;
    let proc = unsafe { GetProcAddress(hmod, PCSTR(b"RtlGetVersion\0".as_ptr())) }?;
    let rtl_get_version: unsafe extern "system" fn(*mut OsversioninfoW) -> i32 =
        unsafe { std::mem::transmute(proc) };

    let mut info = OsversioninfoW {
        dwOSVersionInfoSize: std::mem::size_of::<OsversioninfoW>() as u32,
        dwMajorVersion: 0,
        dwMinorVersion: 0,
        dwBuildNumber: 0,
        dwPlatformId: 0,
        szCSDVersion: [0u16; 128],
    };
    let status = unsafe { rtl_get_version(&mut info) };
    if status == 0 {
        Some((
            info.dwMajorVersion,
            info.dwMinorVersion,
            info.dwBuildNumber,
        ))
    } else {
        None
    }
}

#[cfg(not(windows))]
pub fn windows_version() -> Option<(u32, u32, u32)> {
    None
}

/// 弹出原生错误对话框（不依赖 WebView2，可用于报告启动期/致命 SEH 异常）。
#[cfg(windows)]
pub fn show_fatal_dialog(title: &str, message: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let body_w: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(body_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
pub fn show_fatal_dialog(_title: &str, _message: &str) {}

#[cfg(windows)]
fn resolve_fault_module(addr: *const core::ffi::c_void) -> String {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };

    if addr.is_null() {
        return "null".to_string();
    }
    let mut hmod = HMODULE::default();
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(addr as *const u16),
            &mut hmod,
        )
    }
    .is_ok();
    if !ok || hmod.is_invalid() {
        return format!("未知模块@{addr:p}");
    }

    let mut buf = [0u16; 520];
    let len = unsafe { GetModuleFileNameW(Some(hmod), &mut buf) } as usize;
    let name = if len > 0 {
        let full = String::from_utf16_lossy(&buf[..len]);
        Path::new(&full)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or(full)
    } else {
        "未知模块".to_string()
    };
    let offset = (addr as usize).saturating_sub(hmod.0 as usize);
    format!("{name}+0x{offset:X}")
}

#[cfg(windows)]
unsafe extern "system" fn unhandled_exception_filter(
    info: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH;

    let (code, addr) = if !info.is_null() {
        let rec = unsafe { (*info).ExceptionRecord };
        if !rec.is_null() {
            unsafe { ((*rec).ExceptionCode.0 as u32, (*rec).ExceptionAddress as *const _) }
        } else {
            (0, core::ptr::null())
        }
    } else {
        (0, core::ptr::null())
    };

    let fault_loc = resolve_fault_module(addr);
    let msg = format!("捕获原生未处理异常: code=0x{code:08X}, location={fault_loc}");
    log_error(&msg);

    let dialog = format!(
        "程序遇到底层系统异常并即将退出。\n\n\
         异常代码: 0x{code:08X}\n\
         出错模块: {fault_loc}\n\n\
         详细启动与崩溃日志已写入:\n{}",
        crash_log_path_display()
    );
    show_fatal_dialog("洛洛音乐 - 运行异常", &dialog);

    EXCEPTION_CONTINUE_SEARCH
}

/// 初始化诊断系统：清空过期大日志、写入系统指纹、安装 Rust Panic Hook 与 Windows SEH 异常过滤器。
pub fn init() {
    let _ = started_at();
    let paths = get_log_paths();

    // 防止单机长期使用后启动日志无限膨胀
    if let Ok(meta) = std::fs::metadata(&paths.startup) {
        if meta.len() > MAX_STARTUP_LOG_BYTES {
            let _ = std::fs::write(&paths.startup, "");
        }
    }

    let os_desc = windows_version()
        .map(|(maj, min, bld)| format!("Windows {maj}.{min} Build {bld}"))
        .unwrap_or_else(|| std::env::consts::OS.to_string());
    let exe_desc = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());

    log_step(&format!(
        "==== 启动 rust-jarvis v{} | OS: {} | Arch: {} | Exe: {} ====",
        env!("CARGO_PKG_VERSION"),
        os_desc,
        std::env::consts::ARCH,
        exe_desc
    ));

    // 注意：Rust Panic Hook 仅落盘记录，不弹窗；因为 workers.rs 会用 catch_unwind 捕获并恢复切换异常。
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = panic_info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
            *s
        } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
            s.as_str()
        } else {
            "<non-string panic>"
        };
        log_error(&format!(
            "Rust panic on thread '{thread_name}' at {location}: {payload}"
        ));
        prev_hook(panic_info);
    }));

    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter;
        let _ = SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_append_log_do_not_panic() {
        let line = format_log_line("INFO", "diagnostic smoke check");
        assert!(line.contains("[INFO] diagnostic smoke check"));

        let temp_file = std::env::temp_dir().join(format!(
            "rust_jarvis_diag_test_{}.log",
            std::process::id()
        ));
        append_to_file(&temp_file, &line);
        let content = std::fs::read_to_string(&temp_file).unwrap();
        assert!(content.contains("diagnostic smoke check"));
        let _ = std::fs::remove_file(&temp_file);
    }
}
