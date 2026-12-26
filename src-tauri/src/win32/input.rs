//! Win32 键盘事件注入与物理按键状态查询：支持前台 `SendInput` 硬件扫描码及后台 `PostMessageW`。

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
    MAP_VIRTUAL_KEY_TYPE, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, IsIconic, IsWindow, PostMessageW, GA_ROOT, WM_KEYDOWN,
    WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::models::KeySendMode;

/// 判断目标窗口是否有效、未最小化且当前正处于系统前台（含其所属根窗口检查）。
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

/// 查询指定虚拟键当前是否处于物理按下状态（最高位为 1）。
///
/// 传入通用修饰键（如 `VK_MENU` `0x12`、`VK_CONTROL` `0x11`、`VK_SHIFT` `0x10`）时，
/// Windows 会自动聚合左右两侧按键状态，常用于前台发键前避开用户正在按住的 `Alt`/`Ctrl` 组合。
pub fn is_vk_pressed(vk: u16) -> bool {
    if vk == 0 {
        return false;
    }
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

fn normalize_bg_vk(vk: u16) -> u16 {
    match vk {
        0xA0 | 0xA1 => 0x10, // VK_LSHIFT / VK_RSHIFT -> VK_SHIFT
        0xA2 | 0xA3 => 0x11, // VK_LCONTROL / VK_RCONTROL -> VK_CONTROL
        0xA4 | 0xA5 => 0x12, // VK_LMENU / VK_RMENU -> VK_MENU
        other => other,
    }
}

/// 向目标窗口发送一次按键按下或抬起事件。
///
/// - 前台模式使用 `SendInput` 注入硬件扫描码以兼容 DirectInput / 老游戏客户端；
///   为防止切窗卡键，仅拦截 `key_up == false`，失焦后的 `key_up == true` 总是无条件放行。
/// - 后台模式使用 `PostMessageW` 向绑定窗口投递完整构造 `lParam` 位域的键盘消息，
///   其中 `Alt (VK_MENU)` 与 `F10` 按 Windows 规范发送 `WM_SYSKEYDOWN` / `WM_SYSKEYUP`。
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
            let is_sys_key = matches!(bg_vk, 0x12 | 0x79);
            let msg = match (is_sys_key, key_up) {
                (true, true) => WM_SYSKEYUP,
                (true, false) => WM_SYSKEYDOWN,
                (false, true) => WM_KEYUP,
                (false, false) => WM_KEYDOWN,
            };

            // Win32 lParam 位域：[0..15] 重复次数 | [16..23] 扫描码 | [24] 扩展键标志 | [30] 前序状态 | [31] 抬起转换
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
