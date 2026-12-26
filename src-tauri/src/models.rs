//! 前后端共享的数据模型定义，所有序列化的字段均采用 `camelCase` 与 TypeScript 侧对齐。

use serde::{Deserialize, Serialize};

/// 目标窗口的基本信息、客户区/窗口区尺寸与 DPI 缩放状态。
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

/// 从地图喇叭横幅中识别并解析出的单条消息。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MegaphoneMessage {
    pub sender: String,
    pub content: String,
    pub raw_text: String,
    pub confidence: f32,
}

/// 以目标窗口客户区宽高为基准的归一化 ROI 裁剪区域（取值范围 `[0.0, 1.0]`）。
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
    /// 左下角聊天频道区域的默认 ROI（已避开滚动条与底部输入框）。
    pub fn default_chat() -> Self {
        Self {
            x_ratio: 0.0,
            y_ratio: 0.775,
            w_ratio: 0.43,
            h_ratio: 0.128,
        }
    }

    /// 将 ROI 比例钳制在安全且非空的边界内，避免裁剪出 0 像素图像或越界。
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

/// 从左下角聊天框提取的单条聊天记录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: u64,
    pub sender: Option<String>,
    pub content: String,
    pub text: String,
}

/// 调试抽屉当前正在预览和调整滑块的 ROI 目标区域。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PreviewTarget {
    #[default]
    Megaphone,
    Chat,
}

/// 画面采集后端偏好设置。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureModePreference {
    #[default]
    Auto,
    PrintWindow,
}

/// 监控管线整体运行状态（驱动顶部状态胶囊与提示文案）。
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

/// OCR 推理硬件计算设备选项。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OcrDevice {
    #[default]
    Cpu,
    Gpu,
}

impl OcrDevice {
    /// 返回简短的设备名称标签。
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
        }
    }
}

/// 后端通过 `monitor-state` 事件向前端推送的完整监控状态快照。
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
    /// 短暂的 OCR 引擎切换/自动降级通知，过期后自动清空，不长期占用 `last_error`。
    pub ocr_notice: Option<String>,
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
            ocr_notice: None,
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

/// 拖动准星拾取器过程中实时悬浮预览的窗口摘要。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PickerHoverInfo {
    pub hwnd: isize,
    pub title: String,
    pub process_name: String,
    pub client_width: u32,
    pub client_height: u32,
}

/// 计时按键的键位发送方式：前台（`SendInput` 硬件扫描码）或后台（`PostMessageW`）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum KeySendMode {
    #[default]
    Foreground,
    Background,
}

/// 单条用户配置的计时按键规则。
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

/// 计时按键后台全局启停热键配置（支持单键或 Ctrl/Alt/Shift 组合键）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct KeyTimerHotkey {
    pub label: String,
    pub vk_code: u16,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// 单条规则在调度周期内的实时阶段。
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

/// 计时按键表格中每一行的倒计时与状态徽标快照。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct KeyTimerRowStatus {
    pub rule_id: u64,
    pub phase: KeyTimerPhase,
    pub remaining_ms: u64,
    pub total_ms: u64,
    pub label: String,
}

/// 计时按键引擎通过 `key-timer-state` 事件推送的完整状态快照。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct KeyTimerState {
    pub running: bool,
    pub send_mode: KeySendMode,
    pub hotkey: Option<KeyTimerHotkey>,
    pub rules: Vec<KeyTimerRule>,
    pub statuses: Vec<KeyTimerRowStatus>,
    pub active_count: usize,
    pub pause_reason: Option<String>,
    pub last_error: Option<String>,
}
