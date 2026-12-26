/**
 * @fileoverview 前端应用入口：装配监控主视图与计时按键控制器，订阅 Tauri 后端事件并同步主窗口尺寸。
 */

import "./style.css";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { createKeyTimerController } from "./keyTimerView";
import { createMonitorController } from "./monitorView";
import type { KeyTimerState, MonitorState, PickerHoverInfo } from "./types";

const MIN_LOGICAL_WIDTH = 520;

let monitorView: ReturnType<typeof createMonitorController>;
let keyTimerView: ReturnType<typeof createKeyTimerController>;

async function resizeMainWindow(): Promise<void> {
  try {
    const win = getCurrentWindow();
    const factor = await win.scaleFactor();
    const phys = await win.innerSize();
    const logicalW = Math.max(MIN_LOGICAL_WIDTH, Math.round(phys.width / factor));
    const debugExpanded = monitorView.isDebugExpanded();
    const keyTimerCollapsed = keyTimerView.isCollapsed();
    const targetH = debugExpanded
      ? keyTimerCollapsed
        ? 570
        : 765
      : keyTimerCollapsed
        ? 350
        : 555;
    await win.setSize(new LogicalSize(logicalW, targetH));
  } catch {
    // 非 Tauri 运行环境（如纯浏览器调试）忽略缩放报错
  }
}

monitorView = createMonitorController({ onLayoutChange: resizeMainWindow });
keyTimerView = createKeyTimerController({ onLayoutChange: resizeMainWindow });

async function init(): Promise<void> {
  await listen<MonitorState>("monitor-state", (event) => {
    monitorView.applyState(event.payload);
  });

  await listen<KeyTimerState>("key-timer-state", (event) => {
    keyTimerView.applyState(event.payload);
  });

  await listen<PickerHoverInfo | null>("picker-hover", (event) => {
    if (!monitorView.isPickingActive()) return;
    const info = event.payload;
    if (info) {
      const label = info.title || info.processName || `HWND ${info.hwnd}`;
      monitorView.setPickingUi(true, `目标: ${label}`);
    } else {
      monitorView.setPickingUi(true, "拖动到游戏窗口松开");
    }
  });

  await listen("picker-complete", () => {
    monitorView.setPickingUi(false);
  });

  await listen("picker-cancelled", () => {
    monitorView.setPickingUi(false);
  });

  try {
    const [initial, initialKt] = await Promise.all([
      invoke<MonitorState>("get_state"),
      invoke<KeyTimerState>("get_key_timer_state"),
    ]);
    monitorView.applyState(initial);
    keyTimerView.applyState(initialKt, true);
  } catch (err) {
    console.error("init state failed:", err);
  }
}

init().catch(console.error);
