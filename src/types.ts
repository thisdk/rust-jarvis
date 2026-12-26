/**
 * @fileoverview 前后端 IPC 状态与配置类型定义（与 Rust `src-tauri/src/models.rs` 保持严格对齐）。
 */

export type CaptureModePreference = "auto" | "print_window";

export type MonitorStatus =
  | "unbound"
  | "loading_engine"
  | "monitoring"
  | "minimized"
  | "window_closed"
  | "error";

export interface WindowInfo {
  hwnd: number;
  title: string;
  processName: string;
  pid: number;
  clientWidth: number;
  clientHeight: number;
  windowWidth: number;
  windowHeight: number;
  dpi: number;
  isMinimized: boolean;
  isValid: boolean;
}

export interface MegaphoneMessage {
  sender: string;
  content: string;
  rawText: string;
  confidence: number;
}

export interface RoiConfig {
  xRatio: number;
  yRatio: number;
  wRatio: number;
  hRatio: number;
}

export type PreviewTarget = "megaphone" | "chat";

export interface ChatMessage {
  id: number;
  sender: string | null;
  content: string;
  text: string;
}

export type OcrDevice = "cpu" | "gpu";

/** 监控管线完整状态快照，由后端 `monitor-state` 事件推送。 */
export interface MonitorState {
  status: MonitorStatus;
  engineReady: boolean;
  engineError: string | null;
  ocrDevice: OcrDevice;
  ocrSwitching: boolean;
  gpuAvailable: boolean;
  gpuUnavailableReason: string | null;
  ocrProvider: string;
  /** 短暂 OCR 引擎切换/自动降级通知，过期后自动消隐。 */
  ocrNotice: string | null;
  window: WindowInfo | null;
  megaphone: MegaphoneMessage | null;
  captureBackend: string;
  captureMode: CaptureModePreference;
  fps: number;
  ocrMs: number;
  roi: RoiConfig;
  previewEnabled: boolean;
  previewJpegBase64: string | null;
  previewTarget: PreviewTarget;
  soundEnabled: boolean;
  chatSoundEnabled: boolean;
  alarmRinging: boolean;
  alarmKind: PreviewTarget | null;
  chatMessages: ChatMessage[];
  chatRoi: RoiConfig;
  lastError: string | null;
}

export interface PickerHoverInfo {
  hwnd: number;
  title: string;
  processName: string;
  clientWidth: number;
  clientHeight: number;
}

export type KeySendMode = "foreground" | "background";

/** 计时按键全局启停热键配置（支持单键或修饰组合键）。 */
export interface KeyTimerHotkey {
  label: string;
  vkCode: number;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
}

export interface KeyTimerRule {
  id: number;
  enabled: boolean;
  name: string;
  keyLabel: string;
  vkCode: number;
  scanCode: number;
  extended: boolean;
  intervalSecs: number;
  durationSecs: number;
}

export type KeyTimerPhase =
  | "disabled"
  | "idle"
  | "waiting_trigger"
  | "countdown"
  | "holding"
  | "paused";

export interface KeyTimerRowStatus {
  ruleId: number;
  phase: KeyTimerPhase;
  remainingMs: number;
  totalMs: number;
  label: string;
}

/** 计时按键引擎状态快照，由后端 `key-timer-state` 事件推送。 */
export interface KeyTimerState {
  running: boolean;
  sendMode: KeySendMode;
  hotkey: KeyTimerHotkey | null;
  rules: KeyTimerRule[];
  statuses: KeyTimerRowStatus[];
  activeCount: number;
  pauseReason: string | null;
  lastError: string | null;
}
