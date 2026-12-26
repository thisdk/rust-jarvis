//! 后台工作线程调度模块：包括 OCR 屏幕监控管线线程与计时按键独立定时线程。
//!
//! 关键并发与容错机制：
//! - 使用 `WakeSignal` (`Condvar`) 替代无条件长睡，控制指令（切窗口/调 ROI/切设备/启停按键）< 5ms 生效；
//! - `ocr_notice` 带 8 秒自动过期机制且与 `last_error` 解耦，避免引擎提示长期遮挡监控面板；
//! - GPU 运行期若连续 3 次推理失败，自动在 `catch_unwind` 保护下回退至 CPU 识别；
//! - 单次偶发截屏失败保留已有喇叭与聊天历史，避免 UAC 或瞬间遮挡导致界面闪烁清空。

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbImage;
use tauri::{AppHandle, Emitter};

use crate::diag;
use crate::key_timer::{is_hotkey_pressed, TargetWindowState, Win32KeySender};
use crate::models::{
    CaptureModePreference, KeySendMode, KeyTimerState, MonitorState, MonitorStatus, OcrDevice,
    PreviewTarget, RoiConfig,
};
use crate::ocr::{
    chat_canvas_changed, crop_roi, extract_white_chat_canvas, roi_has_meaningful_change, OcrEngine,
    PreparedChatCanvas,
};
use crate::parser::{ChatTracker, MegaphoneTracker};
use crate::state::{
    emit_snapshot, encode_preview_jpeg_base64, lock_unpoisoned, persist_app_config, AppState,
};
use crate::win32::capture::{capture_client_print_window, WgcSession};
use crate::win32::input::{is_vk_pressed, is_window_foreground};
use crate::win32::window::query_window_info;

const OCR_NOTICE_TTL: Duration = Duration::from_secs(8);
const GPU_ERROR_FALLBACK_THRESHOLD: u32 = 3;
const CAPTURE_CLEAR_ERROR_THRESHOLD: u32 = 3;

fn extract_panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "未知底层崩溃".to_string()
    }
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
            || self
                .last_ocr_at
                .is_some_and(|t| t.elapsed() >= refresh_interval);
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
            || self
                .last_ocr_at
                .is_some_and(|t| t.elapsed() >= refresh_interval);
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

/// 启动后台屏幕监控与双区（喇叭 + 聊天）OCR 识别线程。
pub(crate) fn spawn_monitor_worker(app: AppHandle, state: Arc<AppState>) {
    std::thread::spawn(move || {
        let (initial_device, init_roi, init_chat_roi) = {
            let ctrl = lock_unpoisoned(&state.control);
            (ctrl.ocr_device, ctrl.roi, ctrl.chat_roi)
        };

        let mut init_snap = lock_unpoisoned(&state.snapshot).clone();
        init_snap.status = MonitorStatus::LoadingEngine;
        init_snap.ocr_device = initial_device;
        emit_snapshot(&app, &state, init_snap);

        let mut engine: Option<OcrEngine> = None;
        let mut engine_error: Option<String> = None;
        let mut ocr_notice: Option<(String, Instant)> = None;

        match std::panic::catch_unwind(|| OcrEngine::new_with_fallback(initial_device)) {
            Ok(Ok((e, fallback_notice))) => {
                diag::log_step(&format!(
                    "OCR 引擎初始化完成: device={:?}, provider={}, gpu_available={}",
                    e.device(),
                    e.provider_label(),
                    e.runtime_info().gpu_available
                ));
                if let Some(msg) = fallback_notice {
                    lock_unpoisoned(&state.control).ocr_device = e.device();
                    let _ = persist_app_config(&state);
                    ocr_notice = Some((msg, Instant::now() + OCR_NOTICE_TTL));
                }
                engine = Some(e);
            }
            Ok(Err(err)) => {
                diag::log_error(&format!("OCR 引擎加载失败: {err}"));
                engine_error = Some(err);
            }
            Err(payload) => {
                let msg = format!("OCR 引擎初始化崩溃: {}", extract_panic_message(payload));
                diag::log_error(&msg);
                engine_error = Some(msg);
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

        let mut mega_cache = OcrRegionCache::new(init_roi);
        let mut chat_cache = ChatOcrCache::new(init_chat_roi);
        let mut last_wgc_seq: Option<u64> = None;
        let mut last_ocr_ms: u64 = 0;
        let mut chat_tick_counter: u64 = 0;
        let mut preview_cache: Option<(PreviewTarget, RoiConfig, u64, String)> = None;
        let mut consecutive_gpu_ocr_errors: u32 = 0;
        let mut consecutive_capture_errors: u32 = 0;

        loop {
            let tick_start = Instant::now();
            let seen_seq = state.monitor_wake.current_seq();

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
                pending_notice,
            ) = {
                let mut ctrl = lock_unpoisoned(&state.control);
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
                    ctrl.pending_ocr_notice.take(),
                )
            };

            if let Some(msg) = pending_notice {
                ocr_notice = Some((msg, Instant::now() + OCR_NOTICE_TTL));
            }
            if ocr_notice
                .as_ref()
                .is_some_and(|(_, expires_at)| Instant::now() >= *expires_at)
            {
                ocr_notice = None;
            }

            if generation != active_generation || target_hwnd != active_hwnd {
                if let Some(old) = wgc_session.take() {
                    old.stop();
                }
                if target_hwnd != active_hwnd {
                    tracker.clear();
                    chat_tracker.clear();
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
                consecutive_capture_errors = 0;
            }

            // 响应顶部栏 CPU / GPU 设备热切换请求
            if let Some(eng) = engine.as_mut() {
                if desired_ocr_device != eng.device() {
                    let mut switching_snap = lock_unpoisoned(&state.snapshot).clone();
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
                            consecutive_gpu_ocr_errors = 0;
                            ocr_notice = None;
                            let _ = persist_app_config(&state);
                        }
                        Ok(Err(err)) => {
                            lock_unpoisoned(&state.control).ocr_device = eng.device();
                            let _ = persist_app_config(&state);
                            ocr_notice = Some((err, Instant::now() + OCR_NOTICE_TTL));
                        }
                        Err(payload) => {
                            let msg = extract_panic_message(payload);
                            lock_unpoisoned(&state.control).ocr_device = eng.device();
                            let _ = persist_app_config(&state);
                            ocr_notice = Some((
                                format!("切换识别引擎异常 ({msg})，已保留当前引擎"),
                                Instant::now() + OCR_NOTICE_TTL,
                            ));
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
                ocr_notice: ocr_notice.as_ref().map(|(msg, _)| msg.clone()),
                roi,
                chat_roi,
                preview_enabled,
                preview_target,
                capture_mode,
                sound_enabled,
                chat_sound_enabled,
                alarm_ringing: state.alarm.is_ringing(),
                alarm_kind: state.alarm.active_kind().map(|k| k.as_str().to_string()),
                last_error: None,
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
                state
                    .monitor_wake
                    .wait_timeout_since(seen_seq, Duration::from_millis(500));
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
                consecutive_capture_errors = 0;
                snap.status = MonitorStatus::Unbound;
                emit_snapshot(&app, &state, snap);
                state
                    .monitor_wake
                    .wait_timeout_since(seen_seq, Duration::from_millis(500));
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
                consecutive_capture_errors = 0;
                snap.status = MonitorStatus::WindowClosed;
                snap.last_error = Some("目标窗口已关闭".to_string());
                emit_snapshot(&app, &state, snap);
                state
                    .monitor_wake
                    .wait_timeout_since(seen_seq, Duration::from_millis(500));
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
                consecutive_capture_errors = 0;
                snap.status = MonitorStatus::Minimized;
                snap.window = Some(win_info);
                emit_snapshot(&app, &state, snap);
                state
                    .monitor_wake
                    .wait_timeout_since(seen_seq, Duration::from_millis(500));
                continue;
            }

            snap.window = Some(win_info);

            // 自动模式下管理 WGC 会话生命周期（支持假死/意外结束恢复）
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
                    CaptureModePreference::PrintWindow => capture_client_print_window(hwnd)
                        .map(|img| (Arc::new(img), "PrintWindow", None)),
                    CaptureModePreference::Auto => {
                        if let Some(session) = &wgc_session {
                            if let Some((seq, img)) = session.latest_frame() {
                                Ok((img, "WGC", Some(seq)))
                            } else if session.elapsed_since_start() < Duration::from_millis(1200) {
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
                    consecutive_capture_errors = 0;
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
                    let mut frame_ocr_error = false;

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
                                    frame_ocr_error = true;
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
                                    frame_ocr_error = true;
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

                    // GPU 运行期连续出错自动降级回 CPU，防止坏驱动/DX12 异常导致持续报错不可用。
                    if engine_ref.device() == OcrDevice::Gpu && (run_mega || ran_chat) {
                        if frame_ocr_error {
                            consecutive_gpu_ocr_errors =
                                consecutive_gpu_ocr_errors.saturating_add(1);
                            if consecutive_gpu_ocr_errors >= GPU_ERROR_FALLBACK_THRESHOLD {
                                let fallback_res = std::panic::catch_unwind(
                                    std::panic::AssertUnwindSafe(|| {
                                        engine_ref.switch_device(OcrDevice::Cpu)
                                    }),
                                );
                                match fallback_res {
                                    Ok(Ok(())) => {
                                        consecutive_gpu_ocr_errors = 0;
                                        lock_unpoisoned(&state.control).ocr_device = OcrDevice::Cpu;
                                        let _ = persist_app_config(&state);
                                        mega_cache.reset();
                                        chat_cache.reset();
                                        snap.ocr_device = OcrDevice::Cpu;
                                        snap.ocr_provider =
                                            engine_ref.provider_label().to_string();
                                        let msg = "GPU 推理连续异常，已自动回退至 CPU 识别"
                                            .to_string();
                                        ocr_notice =
                                            Some((msg.clone(), Instant::now() + OCR_NOTICE_TTL));
                                        snap.ocr_notice = Some(msg);
                                        snap.last_error = None;
                                    }
                                    Ok(Err(_)) | Err(_) => {
                                        consecutive_gpu_ocr_errors = 0;
                                    }
                                }
                            }
                        } else {
                            consecutive_gpu_ocr_errors = 0;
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
                    consecutive_capture_errors = consecutive_capture_errors.saturating_add(1);
                    last_wgc_seq = None;
                    preview_cache = None;
                    snap.last_error = Some(err);
                    if consecutive_capture_errors >= CAPTURE_CLEAR_ERROR_THRESHOLD {
                        tracker.clear();
                        chat_tracker.clear();
                        mega_cache.reset();
                        chat_cache.reset();
                        snap.status = MonitorStatus::Error;
                    } else {
                        // 单次偶发截屏失败（如短暂遮挡或 UAC）保留现有消息列表，减少界面闪烁清空。
                        snap.status = MonitorStatus::Monitoring;
                        snap.megaphone = tracker.current().cloned();
                        snap.chat_messages = chat_tracker.messages();
                    }
                }
            }

            emit_snapshot(&app, &state, snap);

            let elapsed = tick_start.elapsed();
            let target_interval = Duration::from_millis(500);
            if elapsed < target_interval {
                state
                    .monitor_wake
                    .wait_timeout_since(seen_seq, target_interval - elapsed);
            }
        }
    });
}

/// 启动计时按键独立后台调度线程（约 40Hz 高精度 tick，并监听全局启停热键与播放启停提示音）。
pub(crate) fn spawn_key_timer_worker(app: AppHandle, state: Arc<AppState>) {
    std::thread::spawn(move || {
        let mut last_emitted: Option<KeyTimerState> = None;
        let mut last_emit_at = Instant::now();
        let mut hotkey_was_down = false;
        let mut last_hotkey_toggle_at: Option<Instant> = None;

        loop {
            let seen_seq = state.key_timer_wake.current_seq();
            let now = Instant::now();
            let target_hwnd = lock_unpoisoned(&state.control).target_hwnd;
            let is_recording = state.hotkey_recording.load(Ordering::Relaxed);

            let (hotkey_opt, self_injected) = {
                let kt = lock_unpoisoned(&state.key_timer);
                let hk = kt.hotkey();
                let injected = hk
                    .as_ref()
                    .is_some_and(|h| kt.is_vk_recently_injected(h.vk_code, now));
                (hk, injected)
            };

            let pressed_now = hotkey_opt
                .as_ref()
                .is_some_and(|hk| is_hotkey_pressed(hk, is_vk_pressed));

            let mut hotkey_forced_snap: Option<KeyTimerState> = None;
            if is_recording || self_injected {
                // 录制按键或引擎自身正在前台注入相同虚拟键期间屏蔽边沿触发，直至用户松键。
                if pressed_now {
                    hotkey_was_down = true;
                }
            } else {
                let rising_edge = pressed_now && !hotkey_was_down;
                hotkey_was_down = pressed_now;

                let cooldown_ok = last_hotkey_toggle_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(350));

                if rising_edge && cooldown_ok {
                    last_hotkey_toggle_at = Some(now);
                    let mut cue_started: Option<bool> = None;
                    let snap_after_toggle = {
                        let mut kt = lock_unpoisoned(&state.key_timer);
                        if kt.is_running() {
                            let mut sender = Win32KeySender;
                            kt.stop(&mut sender, None);
                            cue_started = Some(false);
                        } else {
                            match kt.start(target_hwnd) {
                                Ok(()) => {
                                    cue_started = Some(true);
                                }
                                Err(err) => {
                                    kt.set_last_error(Some(err));
                                    cue_started = Some(false);
                                }
                            }
                        }
                        kt.snapshot(now)
                    };
                    if let Some(started) = cue_started {
                        state.alarm.play_hotkey_cue(started);
                    }
                    hotkey_forced_snap = Some(snap_after_toggle);
                }
            }

            let (running, send_mode) = {
                let kt = lock_unpoisoned(&state.key_timer);
                (kt.is_running(), kt.send_mode())
            };

            if !running {
                if let Some(snap) = hotkey_forced_snap {
                    last_emitted = Some(snap.clone());
                    last_emit_at = Instant::now();
                    let _ = app.emit("key-timer-state", snap);
                } else {
                    last_emitted = None;
                }
                let idle_wait = if hotkey_opt.is_some() {
                    Duration::from_millis(35)
                } else {
                    Duration::from_secs(1)
                };
                state.key_timer_wake.wait_timeout_since(seen_seq, idle_wait);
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

            let snap = {
                let mut kt = lock_unpoisoned(&state.key_timer);
                let mut sender = Win32KeySender;
                kt.tick(now, win_state, &mut sender);
                kt.snapshot(now)
            };

            let structural_change = hotkey_forced_snap.is_some()
                || last_emitted.as_ref().is_none_or(|prev| {
                    prev.running != snap.running
                        || prev.pause_reason != snap.pause_reason
                        || prev.last_error != snap.last_error
                        || prev.hotkey != snap.hotkey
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

            state
                .key_timer_wake
                .wait_timeout_since(seen_seq, Duration::from_millis(25));
        }
    });
}
