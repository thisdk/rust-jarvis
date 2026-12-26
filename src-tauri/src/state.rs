//! 全局共享状态容器、事件防抖广播辅助、线程唤醒信号与配置落盘封装。
//!
//! 锁定约束：所有快照推送必须遵循“先克隆、释放 `MutexGuard`，再调用 `app.emit`”原则，
//! 防止事件回调期间持有共享锁引发重入等待或卡顿。

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder, RgbImage};
use tauri::{AppHandle, Emitter};

use crate::alarm::AlarmController;
use crate::config::{self, PersistedConfig};
use crate::key_timer::{KeyTimerEngine, Win32KeySender};
use crate::models::{CaptureModePreference, MonitorState, OcrDevice, PreviewTarget, RoiConfig};

/// 获取互斥锁并在发生 poison 时平滑恢复内部数据，避免后台线程因级联 unwrap 崩溃。
pub(crate) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 基于单调序列号与 `Condvar` 的唤醒器，避免唤醒先于等待发生时丢失通知。
pub(crate) struct WakeSignal {
    seq: Mutex<u64>,
    cvar: Condvar,
}

impl Default for WakeSignal {
    fn default() -> Self {
        Self {
            seq: Mutex::new(0),
            cvar: Condvar::new(),
        }
    }
}

impl WakeSignal {
    pub(crate) fn notify(&self) {
        let mut guard = lock_unpoisoned(&self.seq);
        *guard = guard.wrapping_add(1);
        self.cvar.notify_all();
    }

    pub(crate) fn current_seq(&self) -> u64 {
        *lock_unpoisoned(&self.seq)
    }

    pub(crate) fn wait_timeout_since(&self, seen_seq: u64, timeout: Duration) {
        let guard = lock_unpoisoned(&self.seq);
        if *guard != seen_seq {
            return;
        }
        let _ = self
            .cvar
            .wait_timeout_while(guard, timeout, |cur| *cur == seen_seq)
            .unwrap_or_else(|e| e.into_inner());
    }
}

/// 监控后台线程消费的可变控制参数。
pub(crate) struct MonitorControl {
    pub target_hwnd: Option<isize>,
    pub target_generation: u64,
    pub roi: RoiConfig,
    pub chat_roi: RoiConfig,
    pub preview_enabled: bool,
    pub preview_target: PreviewTarget,
    pub capture_mode: CaptureModePreference,
    pub ocr_device: OcrDevice,
    pub sound_enabled: bool,
    pub chat_sound_enabled: bool,
    /// 命令层产生的短暂 OCR 提示（如配置保存失败警告），由监控线程转入带过期时间的 `ocr_notice`。
    pub pending_ocr_notice: Option<String>,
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
            pending_ocr_notice: None,
        }
    }
}

/// Tauri 托管的应用级共享状态。
pub(crate) struct AppState {
    pub control: Mutex<MonitorControl>,
    pub snapshot: Mutex<MonitorState>,
    pub picking: Arc<AtomicBool>,
    pub alarm: Arc<AlarmController>,
    pub key_timer: Mutex<KeyTimerEngine>,
    pub hotkey_recording: Arc<AtomicBool>,
    pub monitor_wake: WakeSignal,
    pub key_timer_wake: WakeSignal,
}

impl Default for AppState {
    fn default() -> Self {
        let cfg = config::load_config();
        let roi = cfg.roi.clamped();
        let chat_roi = cfg.chat_roi.clamped();
        let control = MonitorControl {
            roi,
            chat_roi,
            capture_mode: cfg.capture_mode,
            ocr_device: cfg.ocr_device,
            sound_enabled: cfg.sound_enabled,
            chat_sound_enabled: cfg.chat_sound_enabled,
            ..MonitorControl::default()
        };
        let snapshot = MonitorState {
            roi,
            chat_roi,
            capture_mode: cfg.capture_mode,
            ocr_device: cfg.ocr_device,
            sound_enabled: cfg.sound_enabled,
            chat_sound_enabled: cfg.chat_sound_enabled,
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
                cfg.key_timer_hotkey,
            )),
            hotkey_recording: Arc::new(AtomicBool::new(false)),
            monitor_wake: WakeSignal::default(),
            key_timer_wake: WakeSignal::default(),
        }
    }
}

impl AppState {
    pub(crate) fn notify_monitor(&self) {
        self.monitor_wake.notify();
    }

    pub(crate) fn notify_key_timer(&self) {
        self.key_timer_wake.notify();
    }
}

pub(crate) fn encode_preview_jpeg_base64(img: &RgbImage) -> Option<String> {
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

/// 仅当监控快照发生变化时更新缓存并在无锁状态下推送给前端。
pub(crate) fn emit_snapshot(app: &AppHandle, state: &Arc<AppState>, snapshot: MonitorState) {
    let to_emit = {
        let mut guard = lock_unpoisoned(&state.snapshot);
        if *guard == snapshot {
            None
        } else {
            *guard = snapshot.clone();
            Some(snapshot)
        }
    };
    if let Some(snap) = to_emit {
        let _ = app.emit("monitor-state", snap);
    }
}

/// 原子更新监控快照并在释放锁之后向前端广播 `monitor-state`。
pub(crate) fn update_and_emit_snapshot<F>(app: &AppHandle, state: &Arc<AppState>, update: F)
where
    F: FnOnce(&mut MonitorState),
{
    let to_emit = {
        let mut guard = lock_unpoisoned(&state.snapshot);
        let prev = guard.clone();
        update(&mut guard);
        if *guard == prev {
            None
        } else {
            Some(guard.clone())
        }
    };
    if let Some(snap) = to_emit {
        let _ = app.emit("monitor-state", snap);
    }
}

/// 采集全部持久化设置并写入配置文件，严格分两次独立加锁避免锁顺序隐患。
pub(crate) fn persist_app_config(state: &Arc<AppState>) -> Result<(), String> {
    let (ocr_device, capture_mode, roi, chat_roi, sound_enabled, chat_sound_enabled) = {
        let ctrl = lock_unpoisoned(&state.control);
        (
            ctrl.ocr_device,
            ctrl.capture_mode,
            ctrl.roi,
            ctrl.chat_roi,
            ctrl.sound_enabled,
            ctrl.chat_sound_enabled,
        )
    };
    let (key_timer_send_mode, key_timer_hotkey, key_timer_rules) = {
        let kt = lock_unpoisoned(&state.key_timer);
        (kt.send_mode(), kt.hotkey(), kt.rules())
    };
    config::save_config(&PersistedConfig {
        ocr_device,
        capture_mode,
        roi,
        chat_roi,
        sound_enabled,
        chat_sound_enabled,
        key_timer_send_mode,
        key_timer_hotkey,
        key_timer_rules,
    })
}

/// 在解绑或重新绑定窗口时立刻安全停用计时按键、释放按住键并推送最新状态。
pub(crate) fn stop_key_timer_and_emit(
    app: &AppHandle,
    state: &Arc<AppState>,
    reason: Option<String>,
) {
    let snap_opt = {
        let mut kt = lock_unpoisoned(&state.key_timer);
        if kt.is_running() {
            let mut sender = Win32KeySender;
            kt.stop(&mut sender, reason);
            Some(kt.snapshot(Instant::now()))
        } else {
            None
        }
    };
    if let Some(snap) = snap_opt {
        state.notify_key_timer();
        let _ = app.emit("key-timer-state", snap);
    }
}
