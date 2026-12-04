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

export interface MonitorState {
  status: MonitorStatus;
  engineReady: boolean;
  engineError: string | null;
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
