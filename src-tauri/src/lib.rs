pub mod alarm;
pub mod config;
pub mod key_timer;
pub mod models;
pub mod ocr;
pub mod parser;
pub mod win32;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder, RgbImage};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WindowEvent};

use crate::alarm::{AlarmController, AlarmKind};
use crate::config::PersistedConfig;
use crate::key_timer::{KeyTimerEngine, TargetWindowState, Win32KeySender};
use crate::models::{
    CaptureModePreference, KeySendMode, KeyTimerRule, KeyTimerState, MonitorState, MonitorStatus,
    OcrDevice, PreviewTarget, RoiConfig, WindowInfo,
};
use crate::ocr::{
    chat_canvas_changed, crop_roi, extract_white_chat_canvas, roi_has_meaningful_change, OcrEngine,
    PreparedChatCanvas,
};
use crate::parser::{ChatTracker, MegaphoneTracker};
use crate::win32::capture::{capture_client_print_window, WgcSession};
use crate::win32::input::is_window_foreground;
use crate::win32::window::{enumerate_visible_windows, query_window_info, start_cursor_picker};

struct MonitorControl {
    target_hwnd: Option<isize>,
    target_generation: u64,
    roi: RoiConfig,
    chat_roi: RoiConfig,
    preview_enabled: bool,
    preview_target: PreviewTarget,
    capture_mode: CaptureModePreference,
    ocr_device: OcrDevice,
    sound_enabled: bool,
    chat_sound_enabled: bool,
}

impl Default for MonitorControl {
    fn default() -> Self {
        Self {
            target_hwnd: None,
            target_generation: 0,
            roi: RoiConfig::default(),
            chat_roi: RoiConfig::default_chat(),
            preview_enabled: false,
            preview_target: PreviewTarget::Megaphone,
            capture_mode: CaptureModePreference::Auto,
            ocr_device: OcrDevice::Cpu,
            sound_enabled: true,
            chat_sound_enabled: true,
        }
    }
}

struct AppState {
    control: Mutex<MonitorControl>,
    snapshot: Mutex<MonitorState>,
    picking: Arc<AtomicBool>,
    alarm: Arc<AlarmController>,
    key_timer: Mutex<KeyTimerEngine>,
}

impl Default for AppState {
    fn default() -> Self {
        let cfg = config::load_config();
        let control = MonitorControl {
            ocr_device: cfg.ocr_device,
            ..MonitorControl::default()
        };
        let snapshot = MonitorState {
            ocr_device: cfg.ocr_device,
            ..MonitorState::default()
        };
        Self {
            control: Mutex::new(control),
            snapshot: Mutex::new(snapshot),
            picking: Arc::new(AtomicBool::new(false)),
            alarm: Arc::new(AlarmController::new()),
            key_timer: Mutex::new(KeyTimerEngine::new(
                cfg.key_timer_send_mode,
                cfg.key_timer_rules,
            )),
        }
    }
}

fn encode_preview_jpeg_base64(img: &RgbImage) -> Option<String> {
    let mut buf = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut buf, 75);
    encoder
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(STANDARD.encode(&buf))
}

fn emit_snapshot(app: &AppHandle, state: &Arc<AppState>, snapshot: MonitorState) {
    let changed = if let Ok(mut guard) = state.snapshot.lock() {
        if *guard == snapshot {
            false
        } else {
            *guard = snapshot.clone();
            true
        }
    } else {
        true
    };
    if changed {
        let _ = app.emit("monitor-state", snapshot);
    }
}

fn persist_app_config(state: &Arc<AppState>) -> Result<(), String> {
    let ocr_device = state
        .control
        .lock()
        .map(|c| c.ocr_device)
        .unwrap_or(OcrDevice::Cpu);
    let (key_timer_send_mode, key_timer_rules) = {
        let kt = state
            .key_timer
            .lock()
            .map_err(|_| "计时按键状态锁异常".to_string())?;
        (kt.send_mode(), kt.rules())
    };
    config::save_config(&PersistedConfig {
        ocr_device,
        key_timer_send_mode,
        key_timer_rules,
    })
}

fn stop_key_timer_and_emit(app: &AppHandle, state: &Arc<AppState>, reason: Option<String>) {
    let snap_opt = if let Ok(mut kt) = state.key_timer.lock() {
        if kt.is_running() {
            let mut sender = Win32KeySender;
            kt.stop(&mut sender, reason);
            Some(kt.snapshot(Instant::now()))
        } else {
            None
        }
    } else {
        None
    };
    if let Some(snap) = snap_opt {
        let _ = app.emit("key-timer-state", snap);
    }
}

#[tauri::command]
fn get_state(state: State<'_, Arc<AppState>>) -> MonitorState {
    state
        .snapshot
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default()
}

#[tauri::command]
fn list_windows(window: WebviewWindow) -> Vec<WindowInfo> {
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
fn bind_window(
    hwnd: isize,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if hwnd == 0 {
        return Err("无效的窗口句柄".to_string());
    }
    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.target_hwnd = Some(hwnd);
        ctrl.target_generation = ctrl.target_generation.wrapping_add(1);
    }
    stop_key_timer_and_emit(&app, state.inner(), None);
    if let Ok(mut snap) = state.snapshot.lock() {
        snap.window = query_window_info(hwnd);
        snap.megaphone = None;
        snap.chat_messages.clear();
        snap.last_error = None;
        if snap.engine_ready {
            snap.status = MonitorStatus::Monitoring;
        }
        let _ = app.emit("monitor-state", snap.clone());
    }
    Ok(())
}

#[tauri::command]
fn unbind_window(app: AppHandle, state: State<'_, Arc<AppState>>) {
    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.target_hwnd = None;
        ctrl.target_generation = ctrl.target_generation.wrapping_add(1);
    }
    stop_key_timer_and_emit(
        &app,
        state.inner(),
        Some("目标窗口已解除绑定，计时按键已停止".to_string()),
    );
    if let Ok(mut snap) = state.snapshot.lock() {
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
        let _ = app.emit("monitor-state", snap.clone());
    }
}

#[tauri::command]
fn set_roi(roi: RoiConfig, app: AppHandle, state: State<'_, Arc<AppState>>) {
    let clamped = roi.clamped();
    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.roi = clamped;
    }
    if let Ok(mut snap) = state.snapshot.lock() {
        snap.roi = clamped;
        let _ = app.emit("monitor-state", snap.clone());
    }
}

#[tauri::command]
fn set_chat_roi(roi: RoiConfig, app: AppHandle, state: State<'_, Arc<AppState>>) {
    let clamped = roi.clamped();
    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.chat_roi = clamped;
    }
    if let Ok(mut snap) = state.snapshot.lock() {
        snap.chat_roi = clamped;
        let _ = app.emit("monitor-state", snap.clone());
    }
}

#[tauri::command]
fn set_preview_target(target: PreviewTarget, app: AppHandle, state: State<'_, Arc<AppState>>) {
    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.preview_target = target;
    }
    if let Ok(mut snap) = state.snapshot.lock() {
        snap.preview_target = target;
        let _ = app.emit("monitor-state", snap.clone());
    }
}

#[tauri::command]
fn set_preview_enabled(enabled: bool, app: AppHandle, state: State<'_, Arc<AppState>>) {
    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.preview_enabled = enabled;
    }
    if let Ok(mut snap) = state.snapshot.lock() {
        snap.preview_enabled = enabled;
        if !enabled {
            snap.preview_jpeg_base64 = None;
        }
        let _ = app.emit("monitor-state", snap.clone());
    }
}

#[tauri::command]
fn set_capture_mode(
    mode: CaptureModePreference,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) {
    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.capture_mode = mode;
        ctrl.target_generation = ctrl.target_generation.wrapping_add(1);
    }
    if let Ok(mut snap) = state.snapshot.lock() {
        snap.capture_mode = mode;
        let _ = app.emit("monitor-state", snap.clone());
    }
}

#[tauri::command]
fn set_sound_enabled(enabled: bool, app: AppHandle, state: State<'_, Arc<AppState>>) {
    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.sound_enabled = enabled;
    }
    if !enabled {
        state.alarm.stop_kind(AlarmKind::Megaphone);
    }
    if let Ok(mut snap) = state.snapshot.lock() {
        snap.sound_enabled = enabled;
        snap.alarm_ringing = state.alarm.is_ringing();
        snap.alarm_kind = state.alarm.active_kind().map(|k| k.as_str().to_string());
        let _ = app.emit("monitor-state", snap.clone());
    }
}

#[tauri::command]
fn set_chat_sound_enabled(enabled: bool, app: AppHandle, state: State<'_, Arc<AppState>>) {
    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.chat_sound_enabled = enabled;
    }
    if !enabled {
        state.alarm.stop_kind(AlarmKind::Chat);
    }
    if let Ok(mut snap) = state.snapshot.lock() {
        snap.chat_sound_enabled = enabled;
        snap.alarm_ringing = state.alarm.is_ringing();
        snap.alarm_kind = state.alarm.active_kind().map(|k| k.as_str().to_string());
        let _ = app.emit("monitor-state", snap.clone());
    }
}

#[tauri::command]
fn set_ocr_device(
    device: OcrDevice,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if device == OcrDevice::Gpu {
        if let Ok(snap) = state.snapshot.lock() {
            if snap.engine_ready && !snap.gpu_available {
                return Err(snap
                    .gpu_unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "当前环境不支持 GPU DirectML 识别".to_string()));
            }
        }
    }

    if let Ok(mut ctrl) = state.control.lock() {
        ctrl.ocr_device = device;
    }
    if let Ok(mut snap) = state.snapshot.lock() {
        if snap.ocr_device != device {
            snap.ocr_switching = true;
            let _ = app.emit("monitor-state", snap.clone());
        }
    }
    persist_app_config(state.inner())
}

#[tauri::command]
fn stop_alarm(app: AppHandle, state: State<'_, Arc<AppState>>) {
    state.alarm.stop();
    if let Ok(mut snap) = state.snapshot.lock() {
        snap.alarm_ringing = false;
        snap.alarm_kind = None;
        let _ = app.emit("monitor-state", snap.clone());
    }
}

#[tauri::command]
fn get_key_timer_state(state: State<'_, Arc<AppState>>) -> KeyTimerState {
    state
        .key_timer
        .lock()
        .map(|kt| kt.snapshot(Instant::now()))
        .unwrap_or_default()
}

#[tauri::command]
fn save_key_timer_rules(
    rules: Vec<KeyTimerRule>,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<KeyTimerState, String> {
    let snap = {
        let mut kt = state
            .key_timer
            .lock()
            .map_err(|_| "计时按键状态锁异常".to_string())?;
        let _ = kt.set_rules(rules)?;
        kt.snapshot(Instant::now())
    };
    persist_app_config(state.inner())?;
    let _ = app.emit("key-timer-state", snap.clone());
    Ok(snap)
}

#[tauri::command]
fn set_key_timer_send_mode(
    mode: KeySendMode,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<KeyTimerState, String> {
    let snap = {
        let mut kt = state
            .key_timer
            .lock()
            .map_err(|_| "计时按键状态锁异常".to_string())?;
        kt.set_send_mode(mode)?;
        kt.snapshot(Instant::now())
    };
    persist_app_config(state.inner())?;
    let _ = app.emit("key-timer-state", snap.clone());
    Ok(snap)
}

#[tauri::command]
fn set_key_timer_running(
    enabled: bool,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<KeyTimerState, String> {
    let target_hwnd = state.control.lock().ok().and_then(|c| c.target_hwnd);
    let snap = {
        let mut kt = state
            .key_timer
            .lock()
            .map_err(|_| "计时按键状态锁异常".to_string())?;
        if enabled {
            kt.start(target_hwnd)?;
        } else {
            let mut sender = Win32KeySender;
            kt.stop(&mut sender, None);
        }
        kt.snapshot(Instant::now())
    };
    let _ = app.emit("key-timer-state", snap.clone());
    Ok(snap)
}

#[tauri::command]
fn start_window_pick(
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
            if let Ok(mut ctrl) = shared_state.control.lock() {
                ctrl.target_hwnd = Some(target_hwnd);
                ctrl.target_generation = ctrl.target_generation.wrapping_add(1);
            }
            stop_key_timer_and_emit(&app_complete, &shared_state, None);
            if let Ok(mut snap) = shared_state.snapshot.lock() {
                snap.window = query_window_info(target_hwnd);
                snap.megaphone = None;
                snap.chat_messages.clear();
                snap.last_error = None;
                if snap.engine_ready {
                    snap.status = MonitorStatus::Monitoring;
                }
                let _ = app_complete.emit("monitor-state", snap.clone());
            }
            let _ = app_complete.emit("picker-complete", target_hwnd);
        },
        move || {
            let _ = app_cancel.emit("picker-cancelled", ());
        },
    );

    Ok(())
}

struct OcrRegionCache {
    prev_roi: Option<RgbImage>,
    last_cfg: RoiConfig,
    last_ocr_at: Option<Instant>,
}

impl OcrRegionCache {
    fn new(initial_cfg: RoiConfig) -> Self {
        Self {
            prev_roi: None,
            last_cfg: initial_cfg,
            last_ocr_at: None,
        }
    }

    fn reset(&mut self) {
        self.prev_roi = None;
        self.last_ocr_at = None;
    }

    fn sync_cfg(&mut self, cfg: RoiConfig) {
        if cfg != self.last_cfg {
            self.reset();
            self.last_cfg = cfg;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare(
        &self,
        client_img: &RgbImage,
        cfg: &RoiConfig,
        refresh_interval: Duration,
        is_pending: bool,
        in_slot: bool,
        is_same_wgc_frame: bool,
        need_preview: bool,
    ) -> (Option<RgbImage>, bool) {
        let force = self.last_ocr_at.is_none()
            || is_pending
            || self.last_ocr_at.is_some_and(|t| t.elapsed() >= refresh_interval);
        let need_crop = (in_slot && (force || !is_same_wgc_frame)) || need_preview;
        if !need_crop {
            return (None, false);
        }
        let img = crop_roi(client_img, cfg);
        let should_run = in_slot
            && (force
                || (!is_same_wgc_frame
                    && self
                        .prev_roi
                        .as_ref()
                        .is_none_or(|prev| roi_has_meaningful_change(prev, &img))));
        (Some(img), should_run)
    }

    fn record_ran(&mut self, img: RgbImage) {
        self.prev_roi = Some(img);
        self.last_ocr_at = Some(Instant::now());
    }
}

enum ChatTickAction {
    Skip,
    EmptyWhiteChat,
    RunOcr(PreparedChatCanvas),
}

struct ChatOcrCache {
    prev_canvas: Option<RgbImage>,
    last_cfg: RoiConfig,
    last_ocr_at: Option<Instant>,
}

impl ChatOcrCache {
    fn new(initial_cfg: RoiConfig) -> Self {
        Self {
            prev_canvas: None,
            last_cfg: initial_cfg,
            last_ocr_at: None,
        }
    }

    fn reset(&mut self) {
        self.prev_canvas = None;
        self.last_ocr_at = None;
    }

    fn sync_cfg(&mut self, cfg: RoiConfig) {
        if cfg != self.last_cfg {
            self.reset();
            self.last_cfg = cfg;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare(
        &self,
        client_img: &RgbImage,
        cfg: &RoiConfig,
        refresh_interval: Duration,
        is_pending: bool,
        in_slot: bool,
        is_same_wgc_frame: bool,
        need_preview: bool,
    ) -> (Option<RgbImage>, ChatTickAction) {
        let force = self.last_ocr_at.is_none()
            || is_pending
            || self.last_ocr_at.is_some_and(|t| t.elapsed() >= refresh_interval);
        let need_eval = in_slot && (force || !is_same_wgc_frame);
        if !need_eval && !need_preview {
            return (None, ChatTickAction::Skip);
        }

        let raw_crop = crop_roi(client_img, cfg);
        if !need_eval {
            return (Some(raw_crop), ChatTickAction::Skip);
        }

        match extract_white_chat_canvas(&raw_crop) {
            None => (Some(raw_crop), ChatTickAction::EmptyWhiteChat),
            Some(prepared) => {
                let should_run = force
                    || self
                        .prev_canvas
                        .as_ref()
                        .is_none_or(|prev| chat_canvas_changed(prev, &prepared.canvas));
                if should_run {
                    (Some(raw_crop), ChatTickAction::RunOcr(prepared))
                } else {
                    (Some(raw_crop), ChatTickAction::Skip)
                }
            }
        }
    }

    fn record_ran(&mut self, canvas: RgbImage) {
        self.prev_canvas = Some(canvas);
        self.last_ocr_at = Some(Instant::now());
    }

    fn record_empty(&mut self) {
        self.prev_canvas = None;
        self.last_ocr_at = Some(Instant::now());
    }
}

fn spawn_monitor_worker(app: AppHandle, state: Arc<AppState>) {
    std::thread::spawn(move || {
        let initial_device = state
            .control
            .lock()
            .map(|c| c.ocr_device)
            .unwrap_or(OcrDevice::Cpu);

        let mut init_snap = state.snapshot.lock().map(|s| s.clone()).unwrap_or_default();
        init_snap.status = MonitorStatus::LoadingEngine;
        init_snap.ocr_device = initial_device;
        emit_snapshot(&app, &state, init_snap);

        let mut engine: Option<OcrEngine> = None;
        let mut engine_error: Option<String> = None;
        let mut ocr_switch_notice: Option<String> = None;

        match std::panic::catch_unwind(|| OcrEngine::new_with_fallback(initial_device)) {
            Ok(Ok((e, fallback_notice))) => {
                if fallback_notice.is_some() {
                    if let Ok(mut ctrl) = state.control.lock() {
                        ctrl.ocr_device = e.device();
                    }
                    let _ = persist_app_config(&state);
                    ocr_switch_notice = fallback_notice;
                }
                engine = Some(e);
            }
            Ok(Err(err)) => {
                engine_error = Some(err);
            }
            Err(payload) => {
                let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                    (*s).to_string()
                } else if let Some(s) = payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "未知底层崩溃".to_string()
                };
                engine_error = Some(format!("OCR 引擎初始化崩溃: {msg}"));
            }
        }

        let mut tracker = MegaphoneTracker::new(2, 2);
        let mut chat_tracker = ChatTracker::default();
        let mut wgc_session: Option<WgcSession> = None;
        let mut wgc_failed_for_gen = false;
        let mut wgc_retry_after: Option<Instant> = None;
        let mut wgc_restart_count: u32 = 0;
        let mut active_generation: u64 = u64::MAX;
        let mut active_hwnd: Option<isize> = None;
        let mut last_tick_at = Instant::now();
        let mut ema_fps = 0.0f32;

        let mut mega_cache = OcrRegionCache::new(RoiConfig::default());
        let mut chat_cache = ChatOcrCache::new(RoiConfig::default_chat());
        let mut last_wgc_seq: Option<u64> = None;
        let mut last_ocr_ms: u64 = 0;
        let mut chat_tick_counter: u64 = 0;
        let mut preview_cache: Option<(PreviewTarget, RoiConfig, u64, String)> = None;

        loop {
            let tick_start = Instant::now();
            let (
                target_hwnd,
                generation,
                roi,
                chat_roi,
                preview_enabled,
                preview_target,
                capture_mode,
                desired_ocr_device,
                sound_enabled,
                chat_sound_enabled,
            ) = {
                let ctrl = state.control.lock().unwrap();
                (
                    ctrl.target_hwnd,
                    ctrl.target_generation,
                    ctrl.roi,
                    ctrl.chat_roi,
                    ctrl.preview_enabled,
                    ctrl.preview_target,
                    ctrl.capture_mode,
                    ctrl.ocr_device,
                    ctrl.sound_enabled,
                    ctrl.chat_sound_enabled,
                )
            };

            if generation != active_generation || target_hwnd != active_hwnd {
                if let Some(old) = wgc_session.take() {
                    old.stop();
                }
                if target_hwnd != active_hwnd {
                    tracker.clear();
                    chat_tracker.clear();
                    ocr_switch_notice = None;
                }
                wgc_failed_for_gen = false;
                wgc_retry_after = None;
                wgc_restart_count = 0;
                active_generation = generation;
                active_hwnd = target_hwnd;
                ema_fps = 0.0;
                mega_cache.reset();
                chat_cache.reset();
                last_wgc_seq = None;
                last_ocr_ms = 0;
                chat_tick_counter = 0;
                preview_cache = None;
            }

            if let Some(eng) = engine.as_mut() {
                if desired_ocr_device != eng.device() {
                    let mut switching_snap =
                        state.snapshot.lock().map(|s| s.clone()).unwrap_or_default();
                    switching_snap.ocr_switching = true;
                    emit_snapshot(&app, &state, switching_snap);

                    let switch_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        eng.switch_device(desired_ocr_device)
                    }));
                    match switch_res {
                        Ok(Ok(())) => {
                            mega_cache.reset();
                            chat_cache.reset();
                            last_ocr_ms = 0;
                            ocr_switch_notice = None;
                            let _ = persist_app_config(&state);
                        }
                        Ok(Err(err)) => {
                            if let Ok(mut ctrl) = state.control.lock() {
                                ctrl.ocr_device = eng.device();
                            }
                            let _ = persist_app_config(&state);
                            ocr_switch_notice = Some(err);
                        }
                        Err(payload) => {
                            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                                (*s).to_string()
                            } else if let Some(s) = payload.downcast_ref::<String>() {
                                s.clone()
                            } else {
                                "未知底层崩溃".to_string()
                            };
                            if let Ok(mut ctrl) = state.control.lock() {
                                ctrl.ocr_device = eng.device();
                            }
                            let _ = persist_app_config(&state);
                            ocr_switch_notice = Some(format!("切换识别引擎异常 ({msg})，已保留当前引擎"));
                        }
                    }
                }
            }

            mega_cache.sync_cfg(roi);
            chat_cache.sync_cfg(chat_roi);

            let (ocr_device, gpu_available, gpu_unavailable_reason, ocr_provider) =
                if let Some(eng) = &engine {
                    let rt = eng.runtime_info();
                    (
                        eng.device(),
                        rt.gpu_available,
                        rt.gpu_unavailable_reason.clone(),
                        eng.provider_label().to_string(),
                    )
                } else {
                    (desired_ocr_device, false, None, String::new())
                };

            let mut snap = MonitorState {
                engine_ready: engine.is_some(),
                engine_error: engine_error.clone(),
                ocr_device,
                ocr_switching: false,
                gpu_available,
                gpu_unavailable_reason,
                ocr_provider,
                roi,
                chat_roi,
                preview_enabled,
                preview_target,
                capture_mode,
                sound_enabled,
                chat_sound_enabled,
                alarm_ringing: state.alarm.is_ringing(),
                alarm_kind: state.alarm.active_kind().map(|k| k.as_str().to_string()),
                last_error: ocr_switch_notice.clone(),
                ..Default::default()
            };

            if let Some(err) = &engine_error {
                preview_cache = None;
                snap.status = MonitorStatus::Error;
                snap.last_error = Some(err.clone());
                if let Some(hwnd) = target_hwnd {
                    snap.window = query_window_info(hwnd);
                }
                emit_snapshot(&app, &state, snap);
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }

            let Some(hwnd) = target_hwnd else {
                tracker.clear();
                chat_tracker.clear();
                mega_cache.reset();
                chat_cache.reset();
                last_wgc_seq = None;
                last_ocr_ms = 0;
                preview_cache = None;
                snap.status = MonitorStatus::Unbound;
                emit_snapshot(&app, &state, snap);
                std::thread::sleep(Duration::from_millis(500));
                continue;
            };

            let Some(win_info) = query_window_info(hwnd) else {
                if let Some(old) = wgc_session.take() {
                    old.stop();
                }
                tracker.clear();
                chat_tracker.clear();
                mega_cache.reset();
                chat_cache.reset();
                last_wgc_seq = None;
                preview_cache = None;
                snap.status = MonitorStatus::WindowClosed;
                snap.last_error = Some("目标窗口已关闭".to_string());
                emit_snapshot(&app, &state, snap);
                std::thread::sleep(Duration::from_millis(500));
                continue;
            };

            if win_info.is_minimized || win_info.client_width == 0 || win_info.client_height == 0 {
                if let Some(old) = wgc_session.take() {
                    old.stop();
                }
                wgc_retry_after = None;
                tracker.clear();
                chat_tracker.clear();
                mega_cache.reset();
                chat_cache.reset();
                last_wgc_seq = None;
                preview_cache = None;
                snap.status = MonitorStatus::Minimized;
                snap.window = Some(win_info);
                emit_snapshot(&app, &state, snap);
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }

            snap.window = Some(win_info);

            // Manage WGC session lifecycle when capture_mode is Auto
            if capture_mode == CaptureModePreference::Auto {
                let dead_session = wgc_session.as_ref().is_some_and(|s| {
                    s.is_finished()
                        || (!s.has_received_frame()
                            && s.elapsed_since_start() >= Duration::from_secs(10))
                });
                if dead_session {
                    let had_frame = wgc_session
                        .as_ref()
                        .is_some_and(|s| s.has_received_frame());
                    if let Some(old) = wgc_session.take() {
                        old.stop();
                    }
                    last_wgc_seq = None;
                    if had_frame && wgc_restart_count < 5 {
                        wgc_restart_count += 1;
                        wgc_retry_after = Some(Instant::now() + Duration::from_secs(2));
                    } else {
                        wgc_failed_for_gen = true;
                    }
                }

                if wgc_session.is_none()
                    && !wgc_failed_for_gen
                    && wgc_retry_after.is_none_or(|t| Instant::now() >= t)
                {
                    wgc_retry_after = None;
                    match WgcSession::start(hwnd) {
                        Ok(session) => {
                            wgc_session = Some(session);
                        }
                        Err(_) => {
                            wgc_failed_for_gen = true;
                        }
                    }
                }
            } else if let Some(old) = wgc_session.take() {
                old.stop();
                last_wgc_seq = None;
            }

            let captured: Result<(Arc<RgbImage>, &'static str, Option<u64>), String> =
                match capture_mode {
                    CaptureModePreference::PrintWindow => {
                        capture_client_print_window(hwnd).map(|img| (Arc::new(img), "PrintWindow", None))
                    }
                    CaptureModePreference::Auto => {
                        if let Some(session) = &wgc_session {
                            if let Some((seq, img)) = session.latest_frame() {
                                Ok((img, "WGC", Some(seq)))
                            } else if session.elapsed_since_start() < Duration::from_millis(1200) {
                                // Briefly fall back to PrintWindow while waiting for first WGC frame
                                capture_client_print_window(hwnd)
                                    .map(|img| (Arc::new(img), "PrintWindow", None))
                            } else {
                                capture_client_print_window(hwnd)
                                    .map(|img| (Arc::new(img), "PrintWindow (回退)", None))
                            }
                        } else {
                            capture_client_print_window(hwnd)
                                .map(|img| (Arc::new(img), "PrintWindow (回退)", None))
                        }
                    }
                };

            match captured {
                Ok((client_img, backend_name, frame_seq)) => {
                    let is_same_wgc_frame = frame_seq.is_some() && frame_seq == last_wgc_seq;
                    chat_tick_counter = chat_tick_counter.wrapping_add(1);

                    if !preview_enabled {
                        preview_cache = None;
                    }
                    let active_preview_roi = match preview_target {
                        PreviewTarget::Megaphone => roi,
                        PreviewTarget::Chat => chat_roi,
                    };
                    let cached_preview_b64 = if preview_enabled && is_same_wgc_frame {
                        preview_cache.as_ref().and_then(|(t, r, seq, b64)| {
                            if *t == preview_target
                                && *r == active_preview_roi
                                && frame_seq == Some(*seq)
                            {
                                Some(b64.clone())
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };
                    let need_fresh_preview = preview_enabled && cached_preview_b64.is_none();

                    let (mega_roi_img, run_mega) = mega_cache.prepare(
                        client_img.as_ref(),
                        &roi,
                        Duration::from_secs(3),
                        tracker.is_pending(),
                        true,
                        is_same_wgc_frame,
                        need_fresh_preview && preview_target == PreviewTarget::Megaphone,
                    );

                    let chat_slot = chat_tick_counter % 2 == 1
                        || chat_tracker.is_pending()
                        || chat_cache.last_ocr_at.is_none();
                    let (chat_roi_img, chat_action) = chat_cache.prepare(
                        client_img.as_ref(),
                        &chat_roi,
                        Duration::from_secs(6),
                        chat_tracker.is_pending(),
                        chat_slot,
                        is_same_wgc_frame,
                        need_fresh_preview && preview_target == PreviewTarget::Chat,
                    );

                    if preview_enabled {
                        if let Some(b64) = cached_preview_b64 {
                            snap.preview_jpeg_base64 = Some(b64);
                        } else {
                            let preview_img = match preview_target {
                                PreviewTarget::Megaphone => mega_roi_img.as_ref(),
                                PreviewTarget::Chat => chat_roi_img.as_ref(),
                            };
                            if let Some(b64) = preview_img.and_then(encode_preview_jpeg_base64) {
                                if let Some(seq) = frame_seq {
                                    preview_cache =
                                        Some((preview_target, active_preview_roi, seq, b64.clone()));
                                }
                                snap.preview_jpeg_base64 = Some(b64);
                            }
                        }
                    }

                    let ocr_start = Instant::now();
                    let engine_ref = engine.as_mut().expect("engine checked above");

                    if run_mega {
                        if let Some(mega_img) = mega_roi_img {
                            match engine_ref.recognize_megaphone(&mega_img) {
                                Ok(detected) => {
                                    let update = tracker.update(detected);
                                    snap.megaphone = update.current;
                                    if update.is_new_alert && sound_enabled {
                                        state.alarm.trigger_megaphone_20s();
                                    }
                                }
                                Err(err) => {
                                    snap.last_error = Some(err);
                                    snap.megaphone = tracker.current().cloned();
                                }
                            }
                            mega_cache.record_ran(mega_img);
                        }
                    } else {
                        snap.megaphone = tracker.current().cloned();
                    }

                    let mut ran_chat = false;
                    match chat_action {
                        ChatTickAction::RunOcr(prepared) => {
                            ran_chat = true;
                            match engine_ref.recognize_prepared_chat(&prepared) {
                                Ok(lines) => {
                                    let chat_update = chat_tracker.update(lines);
                                    snap.chat_messages = chat_update.messages;
                                    if chat_update.new_count > 0 && chat_sound_enabled {
                                        state.alarm.trigger_chat_2s();
                                    }
                                }
                                Err(err) => {
                                    if snap.last_error.is_none() {
                                        snap.last_error = Some(err);
                                    }
                                    snap.chat_messages = chat_tracker.messages();
                                }
                            }
                            chat_cache.record_ran(prepared.canvas);
                        }
                        ChatTickAction::EmptyWhiteChat => {
                            let chat_update = chat_tracker.update(Vec::new());
                            snap.chat_messages = chat_update.messages;
                            chat_cache.record_empty();
                        }
                        ChatTickAction::Skip => {
                            snap.chat_messages = chat_tracker.messages();
                        }
                    }

                    if run_mega || ran_chat {
                        last_ocr_ms = ocr_start.elapsed().as_millis() as u64;
                    }
                    last_wgc_seq = frame_seq;

                    let dt = last_tick_at.elapsed().as_secs_f32().max(0.05);
                    last_tick_at = Instant::now();
                    let inst_fps = 1.0 / dt;
                    ema_fps = if ema_fps == 0.0 {
                        inst_fps
                    } else {
                        ema_fps * 0.75 + inst_fps * 0.25
                    };

                    snap.status = MonitorStatus::Monitoring;
                    snap.capture_backend = backend_name.to_string();
                    snap.fps = (ema_fps * 10.0).round() / 10.0;
                    snap.ocr_ms = last_ocr_ms;
                    snap.alarm_ringing = state.alarm.is_ringing();
                    snap.alarm_kind = state.alarm.active_kind().map(|k| k.as_str().to_string());
                }
                Err(err) => {
                    tracker.clear();
                    chat_tracker.clear();
                    mega_cache.reset();
                    chat_cache.reset();
                    last_wgc_seq = None;
                    preview_cache = None;
                    snap.status = MonitorStatus::Error;
                    snap.last_error = Some(err);
                }
            }

            emit_snapshot(&app, &state, snap);

            let elapsed = tick_start.elapsed();
            let target_interval = Duration::from_millis(500);
            if elapsed < target_interval {
                std::thread::sleep(target_interval - elapsed);
            }
        }
    });
}

fn spawn_key_timer_worker(app: AppHandle, state: Arc<AppState>) {
    std::thread::spawn(move || {
        let mut last_emitted: Option<KeyTimerState> = None;
        let mut last_emit_at = Instant::now();

        loop {
            let target_hwnd = state.control.lock().ok().and_then(|c| c.target_hwnd);

            let (running, send_mode) = match state.key_timer.lock() {
                Ok(kt) => (kt.is_running(), kt.send_mode()),
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            };

            if !running {
                last_emitted = None;
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }

            let win_state = match target_hwnd {
                None => TargetWindowState::Unbound,
                Some(hwnd) => match query_window_info(hwnd) {
                    None => TargetWindowState::Closed,
                    Some(info) if info.is_minimized => TargetWindowState::Minimized,
                    Some(_) => {
                        if send_mode == KeySendMode::Foreground && !is_window_foreground(hwnd) {
                            TargetWindowState::NotForeground
                        } else {
                            TargetWindowState::Ready(hwnd)
                        }
                    }
                },
            };

            let now = Instant::now();
            let snap = {
                let Ok(mut kt) = state.key_timer.lock() else {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                };
                let mut sender = Win32KeySender;
                kt.tick(now, win_state, &mut sender);
                kt.snapshot(now)
            };

            let structural_change = last_emitted.as_ref().is_none_or(|prev| {
                prev.running != snap.running
                    || prev.pause_reason != snap.pause_reason
                    || prev.last_error != snap.last_error
                    || prev.statuses.len() != snap.statuses.len()
                    || prev
                        .statuses
                        .iter()
                        .zip(snap.statuses.iter())
                        .any(|(a, b)| a.phase != b.phase || a.label != b.label)
            });

            if structural_change || last_emit_at.elapsed() >= Duration::from_millis(120) {
                let changed = last_emitted.as_ref() != Some(&snap);
                if changed {
                    last_emitted = Some(snap.clone());
                    last_emit_at = Instant::now();
                    let _ = app.emit("key-timer-state", snap);
                }
            }

            std::thread::sleep(Duration::from_millis(25));
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let shared_state = Arc::new(AppState::default());

    tauri::Builder::default()
        .manage(shared_state.clone())
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(move |app| {
            let show_item = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
            let stop_alarm_item =
                MenuItem::with_id(app, "stop_alarm", "停止响铃", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出程序", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&show_item, &stop_alarm_item, &quit_item])?;

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .tooltip("洛洛音乐")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.unminimize();
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "stop_alarm" => {
                        let st = app.state::<Arc<AppState>>().inner().clone();
                        st.alarm.stop();
                        if let Ok(mut snap) = st.snapshot.lock() {
                            snap.alarm_ringing = false;
                            snap.alarm_kind = None;
                            let _ = app.emit("monitor-state", snap.clone());
                        };
                    }
                    "quit" => {
                        let st = app.state::<Arc<AppState>>();
                        st.alarm.stop();
                        if let Ok(mut kt) = st.key_timer.lock() {
                            let mut sender = Win32KeySender;
                            kt.stop(&mut sender, None);
                        }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            if window.is_visible().unwrap_or(false) {
                                let _ = window.hide();
                            } else {
                                let _ = window.unminimize();
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            tray_builder.build(app)?;

            let handle = app.handle().clone();
            let worker_state = app.state::<Arc<AppState>>().inner().clone();
            spawn_monitor_worker(handle.clone(), worker_state.clone());
            spawn_key_timer_worker(handle, worker_state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            list_windows,
            bind_window,
            unbind_window,
            set_roi,
            set_chat_roi,
            set_preview_enabled,
            set_preview_target,
            set_capture_mode,
            set_ocr_device,
            set_sound_enabled,
            set_chat_sound_enabled,
            stop_alarm,
            start_window_pick,
            get_key_timer_state,
            save_key_timer_rules,
            set_key_timer_send_mode,
            set_key_timer_running,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
