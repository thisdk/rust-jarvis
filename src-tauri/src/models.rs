use serde::{Deserialize, Serialize};

/// Information about a bound or candidate target window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub process_name: String,
    pub pid: u32,
    pub client_width: u32,
    pub client_height: u32,
    pub window_width: u32,
    pub window_height: u32,
    pub dpi: u32,
    pub is_minimized: bool,
    pub is_valid: bool,
}

/// Parsed megaphone message extracted from the game banner.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MegaphoneMessage {
    pub sender: String,
    pub content: String,
    pub raw_text: String,
    pub confidence: f32,
}

/// Normalized client-area ROI ratios in [0.0, 1.0].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoiConfig {
    pub x_ratio: f32,
    pub y_ratio: f32,
    pub w_ratio: f32,
    pub h_ratio: f32,
}

impl Default for RoiConfig {
    fn default() -> Self {
        Self {
            x_ratio: 0.14,
            y_ratio: 0.18,
            w_ratio: 0.72,
            h_ratio: 0.22,
        }
    }
}

impl RoiConfig {
    /// Default ROI targeting the bottom-left game chat channel box (excluding scrollbar and input bar).
    pub fn default_chat() -> Self {
        Self {
            x_ratio: 0.0,
            y_ratio: 0.775,
            w_ratio: 0.43,
            h_ratio: 0.128,
        }
    }

    /// Clamps ROI ratios to safe non-empty ranges inside the client image.
    pub fn clamped(self) -> Self {
        let x = self.x_ratio.clamp(0.0, 0.90);
        let y = self.y_ratio.clamp(0.0, 0.90);
        let w = self.w_ratio.clamp(0.10, 1.0 - x);
        let h = self.h_ratio.clamp(0.05, 1.0 - y);
        Self {
            x_ratio: x,
            y_ratio: y,
            w_ratio: w,
            h_ratio: h,
        }
    }
}

/// Single chat line recognized from the bottom-left chat box.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: u64,
    pub sender: Option<String>,
    pub content: String,
    pub text: String,
}

/// Which ROI region is currently selected in the debug preview/slider controls.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PreviewTarget {
    #[default]
    Megaphone,
    Chat,
}

/// User preference for Windows screen capture backend.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureModePreference {
    #[default]
    Auto,
    PrintWindow,
}

/// Current monitor lifecycle status displayed by the UI.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MonitorStatus {
    #[default]
    Unbound,
    LoadingEngine,
    Monitoring,
    Minimized,
    WindowClosed,
    Error,
}

/// Which OCR compute device is selected.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OcrDevice {
    #[default]
    Cpu,
    Gpu,
}

impl OcrDevice {
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
        }
    }
}

/// Full UI snapshot emitted from Rust to the H5 frontend.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MonitorState {
    pub status: MonitorStatus,
    pub engine_ready: bool,
    pub engine_error: Option<String>,
    pub ocr_device: OcrDevice,
    pub ocr_switching: bool,
    pub gpu_available: bool,
    pub gpu_unavailable_reason: Option<String>,
    pub ocr_provider: String,
    pub window: Option<WindowInfo>,
    pub megaphone: Option<MegaphoneMessage>,
    pub capture_backend: String,
    pub capture_mode: CaptureModePreference,
    pub fps: f32,
    pub ocr_ms: u64,
    pub roi: RoiConfig,
    pub preview_enabled: bool,
    pub preview_jpeg_base64: Option<String>,
    pub preview_target: PreviewTarget,
    pub sound_enabled: bool,
    pub chat_sound_enabled: bool,
    pub alarm_ringing: bool,
    pub alarm_kind: Option<String>,
    pub chat_messages: Vec<ChatMessage>,
    pub chat_roi: RoiConfig,
    pub last_error: Option<String>,
}

impl Default for MonitorState {
    fn default() -> Self {
        Self {
            status: MonitorStatus::LoadingEngine,
            engine_ready: false,
            engine_error: None,
            ocr_device: OcrDevice::Cpu,
            ocr_switching: false,
            gpu_available: false,
            gpu_unavailable_reason: None,
            ocr_provider: String::new(),
            window: None,
            megaphone: None,
            capture_backend: String::new(),
            capture_mode: CaptureModePreference::Auto,
            fps: 0.0,
            ocr_ms: 0,
            roi: RoiConfig::default(),
            preview_enabled: false,
            preview_jpeg_base64: None,
            preview_target: PreviewTarget::Megaphone,
            sound_enabled: true,
            chat_sound_enabled: true,
            alarm_ringing: false,
            alarm_kind: None,
            chat_messages: Vec::new(),
            chat_roi: RoiConfig::default_chat(),
            last_error: None,
        }
    }
}

/// Lightweight window preview emitted while dragging the crosshair picker.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PickerHoverInfo {
    pub hwnd: isize,
    pub title: String,
    pub process_name: String,
    pub client_width: u32,
    pub client_height: u32,
}

/// Keyboard injection backend for timed key presses.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum KeySendMode {
    #[default]
    Foreground,
    Background,
}

/// Single user-configured timed key rule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KeyTimerRule {
    pub id: u64,
    pub enabled: bool,
    pub name: String,
    pub key_label: String,
    pub vk_code: u16,
    pub scan_code: u16,
    pub extended: bool,
    pub interval_secs: f64,
    pub duration_secs: f64,
}

/// Live runtime phase of a timed key rule.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum KeyTimerPhase {
    Disabled,
    #[default]
    Idle,
    WaitingTrigger,
    Countdown,
    Holding,
    Paused,
}

/// Live countdown/status snapshot for one row in the timed-key table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct KeyTimerRowStatus {
    pub rule_id: u64,
    pub phase: KeyTimerPhase,
    pub remaining_ms: u64,
    pub total_ms: u64,
    pub label: String,
}

/// Full snapshot of the timed-key scheduler emitted via `key-timer-state`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct KeyTimerState {
    pub running: bool,
    pub send_mode: KeySendMode,
    pub rules: Vec<KeyTimerRule>,
    pub statuses: Vec<KeyTimerRowStatus>,
    pub active_count: usize,
    pub pause_reason: Option<String>,
    pub last_error: Option<String>,
}
