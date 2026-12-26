use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAP_VIRTUAL_KEY_TYPE, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, IsIconic, IsWindow, PostMessageW, GA_ROOT, WM_KEYDOWN,
    WM_KEYUP,
};

use crate::models::KeySendMode;

/// Returns `true` when `hwnd_raw` is valid, non-minimized, and owns the current foreground window.
pub fn is_window_foreground(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = HWND(hwnd_raw as *mut c_void);
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
        return false;
    }
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return false;
    }
    if fg == hwnd {
        return true;
    }
    let fg_root = unsafe { GetAncestor(fg, GA_ROOT) };
    !fg_root.0.is_null() && fg_root == hwnd
}

fn normalize_bg_vk(vk: u16) -> u16 {
    match vk {
        0xA0 | 0xA1 => 0x10, // VK_LSHIFT / VK_RSHIFT -> VK_SHIFT
        0xA2 | 0xA3 => 0x11, // VK_LCONTROL / VK_RCONTROL -> VK_CONTROL
        0xA4 | 0xA5 => 0x12, // VK_LMENU / VK_RMENU -> VK_MENU
        other => other,
    }
}

/// Sends a keyboard down/up event using either hardware scan-code `SendInput` (Foreground)
/// or `PostMessageW` (Background). For Foreground mode, `key_up == true` is always permitted
/// even if focus moved away so held keys never get stuck.
pub fn send_key_event(
    hwnd_raw: isize,
    mode: KeySendMode,
    vk: u16,
    scan: u16,
    extended: bool,
    key_up: bool,
    repeat: bool,
) -> bool {
    if vk == 0 {
        return false;
    }

    let eff_scan = if scan != 0 {
        scan
    } else {
        unsafe { MapVirtualKeyW(vk as u32, MAP_VIRTUAL_KEY_TYPE(0)) as u16 }
    };

    match mode {
        KeySendMode::Foreground => {
            if !key_up && !is_window_foreground(hwnd_raw) {
                return false;
            }
            let mut flags = if eff_scan != 0 {
                KEYEVENTF_SCANCODE
            } else {
                KEYBD_EVENT_FLAGS(0)
            };
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if key_up {
                flags |= KEYEVENTF_KEYUP;
            }
            let w_vk = if eff_scan != 0 {
                VIRTUAL_KEY(0)
            } else {
                VIRTUAL_KEY(vk)
            };
            let input = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: w_vk,
                        wScan: eff_scan,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) > 0 }
        }
        KeySendMode::Background => {
            if hwnd_raw == 0 {
                return false;
            }
            let hwnd = HWND(hwnd_raw as *mut c_void);
            if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                return false;
            }
            let bg_vk = normalize_bg_vk(vk);
            let msg = if key_up { WM_KEYUP } else { WM_KEYDOWN };
            let repeat_count = 1u32;
            let scan_bits = ((eff_scan as u32) & 0xFF) << 16;
            let ext_bit = if extended { 1u32 << 24 } else { 0 };
            let state_bits = if key_up {
                (1u32 << 30) | (1u32 << 31)
            } else if repeat {
                1u32 << 30
            } else {
                0
            };
            let lp = repeat_count | scan_bits | ext_bit | state_bits;
            unsafe { PostMessageW(Some(hwnd), msg, WPARAM(bg_vk as usize), LPARAM(lp as isize)) }
                .is_ok()
        }
    }
}
