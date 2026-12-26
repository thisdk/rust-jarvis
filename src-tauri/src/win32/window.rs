use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClientRect, GetCursorPos, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, WindowFromPoint, GA_ROOT,
};

use crate::models::{PickerHoverInfo, WindowInfo};
use crate::win32::ClientFrameGeometry;

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct PickingResetGuard(Arc<AtomicBool>);

impl Drop for PickingResetGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn get_process_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return String::new();
    };
    let _guard = HandleGuard(handle);

    let mut buf = [0u16; 520];
    let mut size = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
    }
    .is_ok();

    if !ok || size == 0 {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buf[..size as usize]);
    Path::new(&full)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or(full)
}

/// Queries metadata, resolution, DPI, and validity of a Win32 HWND.
pub fn query_window_info(hwnd_raw: isize) -> Option<WindowInfo> {
    if hwnd_raw == 0 {
        return None;
    }
    let hwnd = HWND(hwnd_raw as *mut c_void);
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return None;
    }

    let is_minimized = unsafe { IsIconic(hwnd) }.as_bool();

    let mut title_buf = [0u16; 512];
    let title_len = unsafe { GetWindowTextW(hwnd, &mut title_buf) };
    let title = if title_len > 0 {
        String::from_utf16_lossy(&title_buf[..title_len as usize])
            .trim()
            .to_string()
    } else {
        String::new()
    };

    let mut client_rect = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client_rect) };
    let client_width = (client_rect.right - client_rect.left).max(0) as u32;
    let client_height = (client_rect.bottom - client_rect.top).max(0) as u32;

    let mut win_rect = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut win_rect) };
    let window_width = (win_rect.right - win_rect.left).max(0) as u32;
    let window_height = (win_rect.bottom - win_rect.top).max(0) as u32;

    let dpi_raw = unsafe { GetDpiForWindow(hwnd) };
    let dpi = if dpi_raw == 0 { 96 } else { dpi_raw };

    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    let process_name = get_process_name(pid);

    Some(WindowInfo {
        hwnd: hwnd_raw,
        title,
        process_name,
        pid,
        client_width,
        client_height,
        window_width,
        window_height,
        dpi,
        is_minimized,
        is_valid: true,
    })
}

/// Computes the client area offset and dimensions relative to the DWM window frame
/// captured by Windows Graphics Capture.
pub fn get_client_frame_geometry(hwnd_raw: isize) -> Option<ClientFrameGeometry> {
    if hwnd_raw == 0 {
        return None;
    }
    let hwnd = HWND(hwnd_raw as *mut c_void);
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return None;
    }

    let mut frame_rect = RECT::default();
    let dwm_ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut frame_rect as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    }
    .is_ok();

    if !dwm_ok && unsafe { GetWindowRect(hwnd, &mut frame_rect) }.is_err() {
        return None;
    }

    let mut client_rect = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client_rect) }.is_err() {
        return None;
    }

    let mut client_origin = POINT { x: 0, y: 0 };
    if !unsafe { ClientToScreen(hwnd, &mut client_origin) }.as_bool() {
        return None;
    }

    let mut client_end = POINT {
        x: client_rect.right,
        y: client_rect.bottom,
    };
    let (client_width, client_height) =
        if unsafe { ClientToScreen(hwnd, &mut client_end) }.as_bool()
            && client_end.x > client_origin.x
            && client_end.y > client_origin.y
        {
            (
                (client_end.x - client_origin.x) as u32,
                (client_end.y - client_origin.y) as u32,
            )
        } else {
            (
                (client_rect.right - client_rect.left).max(0) as u32,
                (client_rect.bottom - client_rect.top).max(0) as u32,
            )
        };

    let frame_width = (frame_rect.right - frame_rect.left).max(0) as u32;
    let frame_height = (frame_rect.bottom - frame_rect.top).max(0) as u32;
    let offset_x = (client_origin.x - frame_rect.left).max(0) as u32;
    let offset_y = (client_origin.y - frame_rect.top).max(0) as u32;

    Some(ClientFrameGeometry {
        frame_width,
        frame_height,
        offset_x,
        offset_y,
        client_width,
        client_height,
    })
}

struct EnumWindowsState {
    exclude_hwnd: isize,
    windows: Vec<WindowInfo>,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut EnumWindowsState) };
    let raw = hwnd.0 as isize;
    if raw != 0 && raw != state.exclude_hwnd && unsafe { IsWindowVisible(hwnd) }.as_bool() {
        if let Some(info) = query_window_info(raw) {
            if !info.title.is_empty() && info.client_width >= 200 && info.client_height >= 150 {
                state.windows.push(info);
            }
        }
    }
    TRUE
}

/// Enumerates visible top-level windows suitable as capture targets.
pub fn enumerate_visible_windows(exclude_hwnd: isize) -> Vec<WindowInfo> {
    let mut state = EnumWindowsState {
        exclude_hwnd,
        windows: Vec::new(),
    };
    let _ = unsafe {
        EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&mut state as *mut EnumWindowsState as isize),
        )
    };
    state.windows
}

fn root_window_under_cursor(own_hwnd: isize) -> Option<isize> {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return None;
    }
    let child = unsafe { WindowFromPoint(pt) };
    if child.0.is_null() {
        return None;
    }
    let root = unsafe { GetAncestor(child, GA_ROOT) };
    let target = if root.0.is_null() { child } else { root };
    let raw = target.0 as isize;
    if raw == 0 || raw == own_hwnd {
        return None;
    }
    Some(raw)
}

/// Polls cursor position and left mouse button state without installing any global hook.
/// Completes as soon as the left mouse button is released over a valid non-self window.
pub fn start_cursor_picker<F1, F2, F3>(
    own_hwnd: isize,
    picking_flag: Arc<AtomicBool>,
    on_hover: F1,
    on_complete: F2,
    on_cancel: F3,
) where
    F1: Fn(Option<PickerHoverInfo>) + Send + 'static,
    F2: Fn(isize) + Send + 'static,
    F3: Fn() + Send + 'static,
{
    std::thread::spawn(move || {
        let _reset = PickingResetGuard(picking_flag.clone());
        let started = Instant::now();
        let mut seen_down = false;
        let mut last_emitted_hwnd: Option<isize> = Some(-1);
        let mut last_valid_hwnd: Option<isize> = None;

        while picking_flag.load(Ordering::SeqCst) {
            let esc_down = (unsafe { GetAsyncKeyState(0x1B) } as u16 & 0x8000) != 0;
            if esc_down {
                on_cancel();
                return;
            }

            let current_target = root_window_under_cursor(own_hwnd);
            if current_target != last_emitted_hwnd {
                last_emitted_hwnd = current_target;
                let hover = current_target.and_then(query_window_info).map(|info| PickerHoverInfo {
                    hwnd: info.hwnd,
                    title: info.title,
                    process_name: info.process_name,
                    client_width: info.client_width,
                    client_height: info.client_height,
                });
                if hover.is_some() {
                    last_valid_hwnd = current_target;
                } else {
                    last_valid_hwnd = None;
                }
                on_hover(hover);
            }

            let lbutton_down = (unsafe { GetAsyncKeyState(0x01) } as u16 & 0x8000) != 0;
            if lbutton_down {
                seen_down = true;
            } else if seen_down || started.elapsed() >= Duration::from_millis(120) {
                if let Some(target_hwnd) = last_valid_hwnd {
                    on_complete(target_hwnd);
                } else {
                    on_cancel();
                }
                return;
            }

            std::thread::sleep(Duration::from_millis(25));
        }

        on_cancel();
    });
}
