/**
 * @fileoverview 浏览器 KeyboardEvent.code 到 Windows 虚拟键码（VK）与硬件扫描码（Scan Code）的映射表。
 */

/** Windows 键盘事件注入所需的完整键位描述。 */
export interface KeyDescriptor {
  keyLabel: string;
  vkCode: number;
  scanCode: number;
  extended: boolean;
}

const CODE_MAP: Record<string, KeyDescriptor> = {
  // Letters A-Z
  KeyA: { keyLabel: "A", vkCode: 0x41, scanCode: 0x1e, extended: false },
  KeyB: { keyLabel: "B", vkCode: 0x42, scanCode: 0x30, extended: false },
  KeyC: { keyLabel: "C", vkCode: 0x43, scanCode: 0x2e, extended: false },
  KeyD: { keyLabel: "D", vkCode: 0x44, scanCode: 0x20, extended: false },
  KeyE: { keyLabel: "E", vkCode: 0x45, scanCode: 0x12, extended: false },
  KeyF: { keyLabel: "F", vkCode: 0x46, scanCode: 0x21, extended: false },
  KeyG: { keyLabel: "G", vkCode: 0x47, scanCode: 0x22, extended: false },
  KeyH: { keyLabel: "H", vkCode: 0x48, scanCode: 0x23, extended: false },
  KeyI: { keyLabel: "I", vkCode: 0x49, scanCode: 0x17, extended: false },
  KeyJ: { keyLabel: "J", vkCode: 0x4a, scanCode: 0x24, extended: false },
  KeyK: { keyLabel: "K", vkCode: 0x4b, scanCode: 0x25, extended: false },
  KeyL: { keyLabel: "L", vkCode: 0x4c, scanCode: 0x26, extended: false },
  KeyM: { keyLabel: "M", vkCode: 0x4d, scanCode: 0x32, extended: false },
  KeyN: { keyLabel: "N", vkCode: 0x4e, scanCode: 0x31, extended: false },
  KeyO: { keyLabel: "O", vkCode: 0x4f, scanCode: 0x18, extended: false },
  KeyP: { keyLabel: "P", vkCode: 0x50, scanCode: 0x19, extended: false },
  KeyQ: { keyLabel: "Q", vkCode: 0x51, scanCode: 0x10, extended: false },
  KeyR: { keyLabel: "R", vkCode: 0x52, scanCode: 0x13, extended: false },
  KeyS: { keyLabel: "S", vkCode: 0x53, scanCode: 0x1f, extended: false },
  KeyT: { keyLabel: "T", vkCode: 0x54, scanCode: 0x14, extended: false },
  KeyU: { keyLabel: "U", vkCode: 0x55, scanCode: 0x16, extended: false },
  KeyV: { keyLabel: "V", vkCode: 0x56, scanCode: 0x2f, extended: false },
  KeyW: { keyLabel: "W", vkCode: 0x57, scanCode: 0x11, extended: false },
  KeyX: { keyLabel: "X", vkCode: 0x58, scanCode: 0x2d, extended: false },
  KeyY: { keyLabel: "Y", vkCode: 0x59, scanCode: 0x15, extended: false },
  KeyZ: { keyLabel: "Z", vkCode: 0x5a, scanCode: 0x2c, extended: false },

  // Top-row digits
  Digit1: { keyLabel: "1", vkCode: 0x31, scanCode: 0x02, extended: false },
  Digit2: { keyLabel: "2", vkCode: 0x32, scanCode: 0x03, extended: false },
  Digit3: { keyLabel: "3", vkCode: 0x33, scanCode: 0x04, extended: false },
  Digit4: { keyLabel: "4", vkCode: 0x34, scanCode: 0x05, extended: false },
  Digit5: { keyLabel: "5", vkCode: 0x35, scanCode: 0x06, extended: false },
  Digit6: { keyLabel: "6", vkCode: 0x36, scanCode: 0x07, extended: false },
  Digit7: { keyLabel: "7", vkCode: 0x37, scanCode: 0x08, extended: false },
  Digit8: { keyLabel: "8", vkCode: 0x38, scanCode: 0x09, extended: false },
  Digit9: { keyLabel: "9", vkCode: 0x39, scanCode: 0x0a, extended: false },
  Digit0: { keyLabel: "0", vkCode: 0x30, scanCode: 0x0b, extended: false },

  // Function keys F1-F12
  F1: { keyLabel: "F1", vkCode: 0x70, scanCode: 0x3b, extended: false },
  F2: { keyLabel: "F2", vkCode: 0x71, scanCode: 0x3c, extended: false },
  F3: { keyLabel: "F3", vkCode: 0x72, scanCode: 0x3d, extended: false },
  F4: { keyLabel: "F4", vkCode: 0x73, scanCode: 0x3e, extended: false },
  F5: { keyLabel: "F5", vkCode: 0x74, scanCode: 0x3f, extended: false },
  F6: { keyLabel: "F6", vkCode: 0x75, scanCode: 0x40, extended: false },
  F7: { keyLabel: "F7", vkCode: 0x76, scanCode: 0x41, extended: false },
  F8: { keyLabel: "F8", vkCode: 0x77, scanCode: 0x42, extended: false },
  F9: { keyLabel: "F9", vkCode: 0x78, scanCode: 0x43, extended: false },
  F10: { keyLabel: "F10", vkCode: 0x79, scanCode: 0x44, extended: false },
  F11: { keyLabel: "F11", vkCode: 0x7a, scanCode: 0x57, extended: false },
  F12: { keyLabel: "F12", vkCode: 0x7b, scanCode: 0x58, extended: false },

  // Modifiers & common keys
  Space: { keyLabel: "Space", vkCode: 0x20, scanCode: 0x39, extended: false },
  Tab: { keyLabel: "Tab", vkCode: 0x09, scanCode: 0x0f, extended: false },
  Enter: { keyLabel: "Enter", vkCode: 0x0d, scanCode: 0x1c, extended: false },
  CapsLock: { keyLabel: "Caps", vkCode: 0x14, scanCode: 0x3a, extended: false },
  ShiftLeft: { keyLabel: "LShift", vkCode: 0xa0, scanCode: 0x2a, extended: false },
  ShiftRight: { keyLabel: "RShift", vkCode: 0xa1, scanCode: 0x36, extended: false },
  ControlLeft: { keyLabel: "LCtrl", vkCode: 0xa2, scanCode: 0x1d, extended: false },
  ControlRight: { keyLabel: "RCtrl", vkCode: 0xa3, scanCode: 0x1d, extended: true },
  AltLeft: { keyLabel: "LAlt", vkCode: 0xa4, scanCode: 0x38, extended: false },
  AltRight: { keyLabel: "RAlt", vkCode: 0xa5, scanCode: 0x38, extended: true },

  // Navigation cluster (extended scan codes)
  Insert: { keyLabel: "Ins", vkCode: 0x2d, scanCode: 0x52, extended: true },
  Delete: { keyLabel: "Del", vkCode: 0x2e, scanCode: 0x53, extended: true },
  Home: { keyLabel: "Home", vkCode: 0x24, scanCode: 0x47, extended: true },
  End: { keyLabel: "End", vkCode: 0x23, scanCode: 0x4f, extended: true },
  PageUp: { keyLabel: "PgUp", vkCode: 0x21, scanCode: 0x49, extended: true },
  PageDown: { keyLabel: "PgDn", vkCode: 0x22, scanCode: 0x51, extended: true },
  ArrowUp: { keyLabel: "↑", vkCode: 0x26, scanCode: 0x48, extended: true },
  ArrowDown: { keyLabel: "↓", vkCode: 0x28, scanCode: 0x50, extended: true },
  ArrowLeft: { keyLabel: "←", vkCode: 0x25, scanCode: 0x4b, extended: true },
  ArrowRight: { keyLabel: "→", vkCode: 0x27, scanCode: 0x4d, extended: true },

  // Numpad
  Numpad0: { keyLabel: "Num0", vkCode: 0x60, scanCode: 0x52, extended: false },
  Numpad1: { keyLabel: "Num1", vkCode: 0x61, scanCode: 0x4f, extended: false },
  Numpad2: { keyLabel: "Num2", vkCode: 0x62, scanCode: 0x50, extended: false },
  Numpad3: { keyLabel: "Num3", vkCode: 0x63, scanCode: 0x51, extended: false },
  Numpad4: { keyLabel: "Num4", vkCode: 0x64, scanCode: 0x4b, extended: false },
  Numpad5: { keyLabel: "Num5", vkCode: 0x65, scanCode: 0x4c, extended: false },
  Numpad6: { keyLabel: "Num6", vkCode: 0x66, scanCode: 0x4d, extended: false },
  Numpad7: { keyLabel: "Num7", vkCode: 0x67, scanCode: 0x47, extended: false },
  Numpad8: { keyLabel: "Num8", vkCode: 0x68, scanCode: 0x48, extended: false },
  Numpad9: { keyLabel: "Num9", vkCode: 0x69, scanCode: 0x49, extended: false },
  NumpadMultiply: { keyLabel: "Num*", vkCode: 0x6a, scanCode: 0x37, extended: false },
  NumpadAdd: { keyLabel: "Num+", vkCode: 0x6b, scanCode: 0x4e, extended: false },
  NumpadSubtract: { keyLabel: "Num-", vkCode: 0x6d, scanCode: 0x4a, extended: false },
  NumpadDecimal: { keyLabel: "Num.", vkCode: 0x6e, scanCode: 0x53, extended: false },
  NumpadDivide: { keyLabel: "Num/", vkCode: 0x6f, scanCode: 0x35, extended: true },
  NumpadEnter: { keyLabel: "NumEnter", vkCode: 0x0d, scanCode: 0x1c, extended: true },

  // Punctuation
  Backquote: { keyLabel: "`", vkCode: 0xc0, scanCode: 0x29, extended: false },
  Minus: { keyLabel: "-", vkCode: 0xbd, scanCode: 0x0c, extended: false },
  Equal: { keyLabel: "=", vkCode: 0xbb, scanCode: 0x0d, extended: false },
  BracketLeft: { keyLabel: "[", vkCode: 0xdb, scanCode: 0x1a, extended: false },
  BracketRight: { keyLabel: "]", vkCode: 0xdd, scanCode: 0x1b, extended: false },
  Backslash: { keyLabel: "\\", vkCode: 0xdc, scanCode: 0x2b, extended: false },
  Semicolon: { keyLabel: ";", vkCode: 0xba, scanCode: 0x27, extended: false },
  Quote: { keyLabel: "'", vkCode: 0xde, scanCode: 0x28, extended: false },
  Comma: { keyLabel: ",", vkCode: 0xbc, scanCode: 0x33, extended: false },
  Period: { keyLabel: ".", vkCode: 0xbe, scanCode: 0x34, extended: false },
  Slash: { keyLabel: "/", vkCode: 0xbf, scanCode: 0x35, extended: false },
  PrintScreen: { keyLabel: "PrtSc", vkCode: 0x2c, scanCode: 0x37, extended: true },
  ScrollLock: { keyLabel: "ScrLk", vkCode: 0x91, scanCode: 0x46, extended: false },
  Pause: { keyLabel: "Pause", vkCode: 0x13, scanCode: 0x45, extended: false },
};

/** 判断是否为纯粹修饰键（用于在组合热键录制阶段持续等待主键）。 */
export function isModifierCode(code: string): boolean {
  return (
    code === "ControlLeft" ||
    code === "ControlRight" ||
    code === "AltLeft" ||
    code === "AltRight" ||
    code === "ShiftLeft" ||
    code === "ShiftRight"
  );
}

/** Maps a DOM `KeyboardEvent` to its Win32 VK/scan-code descriptor, or `null` if ignored/unsupported. */
export function mapKeyboardEventToKey(e: KeyboardEvent): KeyDescriptor | null {
  const mapped = CODE_MAP[e.code];
  return mapped ? { ...mapped } : null;
}
