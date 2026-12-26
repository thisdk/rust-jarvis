//! Tauri IPC 命令集合：处理窗口锚定、ROI/模式/提示音配置、OCR 设备切换与计时按键控制。

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use tauri::{AppHandle, Emitter, State, WebviewWindow};

use crate::alarm::AlarmKind;
use crate::key_timer::Win32KeySender;
use crate::models::{
    CaptureModePreference, KeySendMode, KeyTimerHotkey, KeyTimerRule, KeyTimerState, MonitorState,
    MonitorStatus, OcrDevice, PreviewTarget, RoiConfig, WindowInfo,
};
use crate::state::{
    lock_unpoisoned, persist_app_config, stop_key_timer_and_emit, update_and_emit_snapshot,
    AppState,
};
use crate::win32::window::{enumerate_visible_windows, query_window_info, start_cursor_picker};

#[tauri::command]
pub(crate) fn get_state(state: State<'_, Arc<AppState>>) -> MonitorState {
    lock_unpoisoned(&state.snapshot).clone()
}

#[tauri::command]
pub(crate) fn list_windows(window: WebviewWindow) -> Vec<WindowInfo> {
    let own_hwnd = {
        #[cfg(windows)]
        {
            window.hwnd().map(|h| h.0 as isize).unwrap_or(0)
        }
        #[cfg(not(windows))]
        {
            let _ = window;
            0isize
        }
    };
    enumerate_visible_windows(own_hwnd)
}

#[tauri::command]
pub(crate) fn bind_window(
    hwnd: isize,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if hwnd == 0 {
        return Err("无效的窗口句柄".to_string());
    }
    {
        let mut ctrl = lock_unpoisoned(&state.control);
        ctrl.target_hwnd = Some(hwnd);
        ctrl.target_generation = ctrl.target_generation.wrapping_add(1);
    }
    state.notify_monitor();
    stop_key_timer_and_emit(&app, state.inner(), None);
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.window = query_window_info(hwnd);
        snap.megaphone = None;
        snap.chat_messages.clear();
        snap.last_error = None;
        if snap.engine_ready {
            snap.status = MonitorStatus::Monitoring;
        }
    });
    Ok(())
}

#[tauri::command]
pub(crate) fn unbind_window(app: AppHandle, state: State<'_, Arc<AppState>>) {
    {
        let mut ctrl = lock_unpoisoned(&state.control);
        ctrl.target_hwnd = None;
        ctrl.target_generation = ctrl.target_generation.wrapping_add(1);
    }
    state.notify_monitor();
    stop_key_timer_and_emit(
        &app,
        state.inner(),
        Some("目标窗口已解除绑定，计时按键已停止".to_string()),
    );
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.window = None;
        snap.megaphone = None;
        snap.chat_messages.clear();
        snap.capture_backend.clear();
        snap.fps = 0.0;
        snap.ocr_ms = 0;
        snap.preview_jpeg_base64 = None;
        snap.last_error = None;
        snap.status = if snap.engine_ready {
            MonitorStatus::Unbound
        } else if snap.engine_error.is_some() {
            MonitorStatus::Error
        } else {
            MonitorStatus::LoadingEngine
        };
    });
}

#[tauri::command]
pub(crate) fn set_roi(roi: RoiConfig, app: AppHandle, state: State<'_, Arc<AppState>>) {
    let clamped = roi.clamped();
    lock_unpoisoned(&state.control).roi = clamped;
    state.notify_monitor();
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.roi = clamped;
    });
    let _ = persist_app_config(state.inner());
}

#[tauri::command]
pub(crate) fn set_chat_roi(roi: RoiConfig, app: AppHandle, state: State<'_, Arc<AppState>>) {
    let clamped = roi.clamped();
    lock_unpoisoned(&state.control).chat_roi = clamped;
    state.notify_monitor();
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.chat_roi = clamped;
    });
    let _ = persist_app_config(state.inner());
}

#[tauri::command]
pub(crate) fn set_preview_target(
    target: PreviewTarget,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) {
    lock_unpoisoned(&state.control).preview_target = target;
    state.notify_monitor();
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.preview_target = target;
    });
}

#[tauri::command]
pub(crate) fn set_preview_enabled(
    enabled: bool,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) {
    lock_unpoisoned(&state.control).preview_enabled = enabled;
    state.notify_monitor();
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.preview_enabled = enabled;
        if !enabled {
            snap.preview_jpeg_base64 = None;
        }
    });
}

#[tauri::command]
pub(crate) fn set_capture_mode(
    mode: CaptureModePreference,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) {
    {
        let mut ctrl = lock_unpoisoned(&state.control);
        ctrl.capture_mode = mode;
        ctrl.target_generation = ctrl.target_generation.wrapping_add(1);
    }
    state.notify_monitor();
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.capture_mode = mode;
    });
    let _ = persist_app_config(state.inner());
}

#[tauri::command]
pub(crate) fn set_sound_enabled(
    enabled: bool,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) {
    lock_unpoisoned(&state.control).sound_enabled = enabled;
    if !enabled {
        state.alarm.stop_kind(AlarmKind::Megaphone);
    }
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.sound_enabled = enabled;
        snap.alarm_ringing = state.alarm.is_ringing();
        snap.alarm_kind = state.alarm.active_kind().map(|k| k.as_str().to_string());
    });
    let _ = persist_app_config(state.inner());
}

#[tauri::command]
pub(crate) fn set_chat_sound_enabled(
    enabled: bool,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) {
    lock_unpoisoned(&state.control).chat_sound_enabled = enabled;
    if !enabled {
        state.alarm.stop_kind(AlarmKind::Chat);
    }
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.chat_sound_enabled = enabled;
        snap.alarm_ringing = state.alarm.is_ringing();
        snap.alarm_kind = state.alarm.active_kind().map(|k| k.as_str().to_string());
    });
    let _ = persist_app_config(state.inner());
}

#[tauri::command]
pub(crate) fn set_ocr_device(
    device: OcrDevice,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if device == OcrDevice::Gpu {
        let snap = lock_unpoisoned(&state.snapshot);
        if snap.engine_ready && !snap.gpu_available {
            return Err(snap
                .gpu_unavailable_reason
                .clone()
                .unwrap_or_else(|| "当前环境不支持 GPU DirectML 识别".to_string()));
        }
    }

    lock_unpoisoned(&state.control).ocr_device = device;

    // 内存切换必然生效；若主路径与 %APPDATA% 回退路径均无法保存，则降级为界面告警而不制造前后端状态撕裂。
    let persist_warn = persist_app_config(state.inner())
        .err()
        .map(|err| format!("配置保存失败（重启后可能恢复默认）: {err}"));

    if let Some(ref warn) = persist_warn {
        lock_unpoisoned(&state.control).pending_ocr_notice = Some(warn.clone());
    }

    update_and_emit_snapshot(&app, state.inner(), |snap| {
        if snap.ocr_device != device {
            snap.ocr_switching = true;
        }
        if let Some(ref warn) = persist_warn {
            snap.ocr_notice = Some(warn.clone());
        }
    });

    state.notify_monitor();
    Ok(())
}

#[tauri::command]
pub(crate) fn stop_alarm(app: AppHandle, state: State<'_, Arc<AppState>>) {
    state.alarm.stop();
    update_and_emit_snapshot(&app, state.inner(), |snap| {
        snap.alarm_ringing = false;
        snap.alarm_kind = None;
    });
}

#[tauri::command]
pub(crate) fn get_key_timer_state(state: State<'_, Arc<AppState>>) -> KeyTimerState {
    lock_unpoisoned(&state.key_timer).snapshot(Instant::now())
}

#[tauri::command]
pub(crate) fn save_key_timer_rules(
    rules: Vec<KeyTimerRule>,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<KeyTimerState, String> {
    {
        let mut kt = lock_unpoisoned(&state.key_timer);
        let _ = kt.set_rules(rules)?;
    }

    let persist_err = persist_app_config(state.inner()).err();
    let snap = {
        let mut kt = lock_unpoisoned(&state.key_timer);
        if let Some(err) = persist_err {
            kt.set_last_error(Some(format!("规则已生效，但保存配置失败: {err}")));
        }
        kt.snapshot(Instant::now())
    };

    let _ = app.emit("key-timer-state", snap.clone());
    Ok(snap)
}

#[tauri::command]
pub(crate) fn set_key_timer_send_mode(
    mode: KeySendMode,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<KeyTimerState, String> {
    {
        let mut kt = lock_unpoisoned(&state.key_timer);
        kt.set_send_mode(mode)?;
    }

    let persist_err = persist_app_config(state.inner()).err();
    let snap = {
        let mut kt = lock_unpoisoned(&state.key_timer);
        if let Some(err) = persist_err {
            kt.set_last_error(Some(format!("发送模式已切换，但保存配置失败: {err}")));
        }
        kt.snapshot(Instant::now())
    };

    let _ = app.emit("key-timer-state", snap.clone());
    Ok(snap)
}

#[tauri::command]
pub(crate) fn set_key_timer_hotkey(
    hotkey: Option<KeyTimerHotkey>,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<KeyTimerState, String> {
    {
        let mut kt = lock_unpoisoned(&state.key_timer);
        let _ = kt.set_hotkey(hotkey)?;
    }

    let persist_err = persist_app_config(state.inner()).err();
    let snap = {
        let mut kt = lock_unpoisoned(&state.key_timer);
        if let Some(err) = persist_err {
            kt.set_last_error(Some(format!("热键已生效，但保存配置失败: {err}")));
        }
        kt.snapshot(Instant::now())
    };

    state.notify_key_timer();
    let _ = app.emit("key-timer-state", snap.clone());
    Ok(snap)
}

#[tauri::command]
pub(crate) fn set_hotkey_recording(recording: bool, state: State<'_, Arc<AppState>>) {
    state.hotkey_recording.store(recording, Ordering::SeqCst);
}

#[tauri::command]
pub(crate) fn set_key_timer_running(
    enabled: bool,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<KeyTimerState, String> {
    let target_hwnd = lock_unpoisoned(&state.control).target_hwnd;
    let snap = {
        let mut kt = lock_unpoisoned(&state.key_timer);
        if enabled {
            kt.start(target_hwnd)?;
        } else {
            let mut sender = Win32KeySender;
            kt.stop(&mut sender, None);
        }
        kt.snapshot(Instant::now())
    };
    state.notify_key_timer();
    let _ = app.emit("key-timer-state", snap.clone());
    Ok(snap)
}

#[tauri::command]
pub(crate) fn start_window_pick(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if state
        .picking
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("窗口拾取已在进行中".to_string());
    }

    let own_hwnd = {
        #[cfg(windows)]
        {
            window.hwnd().map(|h| h.0 as isize).unwrap_or(0)
        }
        #[cfg(not(windows))]
        {
            let _ = window;
            0isize
        }
    };

    let picking_flag = state.picking.clone();
    let shared_state = state.inner().clone();
    let app_hover = app.clone();
    let app_complete = app.clone();
    let app_cancel = app;

    start_cursor_picker(
        own_hwnd,
        picking_flag,
        move |hover| {
            let _ = app_hover.emit("picker-hover", hover);
        },
        move |target_hwnd| {
            {
                let mut ctrl = lock_unpoisoned(&shared_state.control);
                ctrl.target_hwnd = Some(target_hwnd);
                ctrl.target_generation = ctrl.target_generation.wrapping_add(1);
            }
            shared_state.notify_monitor();
            stop_key_timer_and_emit(&app_complete, &shared_state, None);
            update_and_emit_snapshot(&app_complete, &shared_state, |snap| {
                snap.window = query_window_info(target_hwnd);
                snap.megaphone = None;
                snap.chat_messages.clear();
                snap.last_error = None;
                if snap.engine_ready {
                    snap.status = MonitorStatus::Monitoring;
                }
            });
            let _ = app_complete.emit("picker-complete", target_hwnd);
        },
        move || {
            let _ = app_cancel.emit("picker-cancelled", ());
        },
    );

    Ok(())
}
