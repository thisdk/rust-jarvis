/**
 * @fileoverview 监控主视图控制器：管理顶部窗口锚定栏、CPU/GPU OCR 切换、喇叭展示、
 * 聊天频道列表、底部实时状态栏以及调试抽屉。
 */

import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type {
  CaptureModePreference,
  MonitorState,
  OcrDevice,
  PreviewTarget,
  RoiConfig,
  WindowInfo,
} from "./types";

const DEFAULT_ROI: RoiConfig = {
  xRatio: 0.14,
  yRatio: 0.18,
  wRatio: 0.72,
  hRatio: 0.22,
};

const DEFAULT_CHAT_ROI: RoiConfig = {
  xRatio: 0.0,
  yRatio: 0.775,
  wRatio: 0.43,
  hRatio: 0.128,
};

export interface MonitorViewOptions {
  /** 当调试抽屉展开/收起导致内容高度变化时回调主窗口重算尺寸。 */
  onLayoutChange: () => Promise<void> | void;
}

export interface MonitorController {
  applyState: (state: MonitorState) => void;
  setPickingUi: (active: boolean, text?: string) => void;
  isPickingActive: () => boolean;
  isDebugExpanded: () => boolean;
}

/** 初始化监控视图各区域 DOM 绑定与交互监听。 */
export function createMonitorController(
  options: MonitorViewOptions,
): MonitorController {
  const pickerBtn = document.getElementById("picker-btn") as HTMLButtonElement;
  const pickerLabel = document.getElementById("picker-label") as HTMLSpanElement;
  const listBtn = document.getElementById("list-btn") as HTMLButtonElement;
  const unbindBtn = document.getElementById("unbind-btn") as HTMLButtonElement;
  const pinBtn = document.getElementById("pin-btn") as HTMLButtonElement;
  const ocrCpuBtn = document.getElementById("ocr-cpu-btn") as HTMLButtonElement;
  const ocrGpuBtn = document.getElementById("ocr-gpu-btn") as HTMLButtonElement;
  const statusPill = document.getElementById("status-pill") as HTMLSpanElement;
  const ocrNoticeEl = document.getElementById("ocr-notice") as HTMLDivElement;

  const windowPopover = document.getElementById("window-popover") as HTMLDivElement;
  const refreshWindowsBtn = document.getElementById(
    "refresh-windows-btn",
  ) as HTMLButtonElement;
  const windowListEl = document.getElementById("window-list") as HTMLDivElement;

  const megaphoneCard = document.getElementById("megaphone-card") as HTMLElement;
  const megaphoneSender = document.getElementById(
    "megaphone-sender",
  ) as HTMLSpanElement;
  const megaphoneContent = document.getElementById(
    "megaphone-content",
  ) as HTMLDivElement;
  const copyBtn = document.getElementById("copy-btn") as HTMLButtonElement;
  const stageHint = document.getElementById("stage-hint") as HTMLDivElement;
  const chatListEl = document.getElementById("chat-list") as HTMLDivElement;

  const paramWindow = document.getElementById("param-window") as HTMLSpanElement;
  const paramRes = document.getElementById("param-res") as HTMLSpanElement;
  const paramCapture = document.getElementById(
    "param-capture",
  ) as HTMLSpanElement;

  const debugToggleBtn = document.getElementById(
    "debug-toggle-btn",
  ) as HTMLButtonElement;
  const soundToggle = document.getElementById("sound-toggle") as HTMLInputElement;
  const chatSoundToggle = document.getElementById(
    "chat-sound-toggle",
  ) as HTMLInputElement;
  const stopAlarmBtn = document.getElementById(
    "stop-alarm-btn",
  ) as HTMLButtonElement;
  const debugDrawer = document.getElementById("debug-drawer") as HTMLElement;
  const captureModeSelect = document.getElementById(
    "capture-mode-select",
  ) as HTMLSelectElement;
  const targetMegaphoneBtn = document.getElementById(
    "target-megaphone-btn",
  ) as HTMLButtonElement;
  const targetChatBtn = document.getElementById(
    "target-chat-btn",
  ) as HTMLButtonElement;
  const roiResetBtn = document.getElementById(
    "roi-reset-btn",
  ) as HTMLButtonElement;

  const roiXInput = document.getElementById("roi-x") as HTMLInputElement;
  const roiYInput = document.getElementById("roi-y") as HTMLInputElement;
  const roiWInput = document.getElementById("roi-w") as HTMLInputElement;
  const roiHInput = document.getElementById("roi-h") as HTMLInputElement;
  const roiXVal = document.getElementById("roi-x-val") as HTMLElement;
  const roiYVal = document.getElementById("roi-y-val") as HTMLElement;
  const roiWVal = document.getElementById("roi-w-val") as HTMLElement;
  const roiHVal = document.getElementById("roi-h-val") as HTMLElement;

  const roiPreviewImg = document.getElementById(
    "roi-preview-img",
  ) as HTMLImageElement;
  const roiPreviewEmpty = document.getElementById(
    "roi-preview-empty",
  ) as HTMLDivElement;

  let isPicking = false;
  let isPinned = false;
  let debugExpanded = false;
  let currentState: MonitorState | null = null;
  let roiPushTimer: number | null = null;
  let lastSeenChatId = 0;
  let lastRenderedChatKey = "";
  let localOcrNotice: string | null = null;
  let localOcrNoticeTimer: number | null = null;

  function setPickingUi(active: boolean, text?: string): void {
    isPicking = active;
    pickerBtn.classList.toggle("picking", active);
    pickerLabel.textContent = active
      ? (text ?? "拖动到游戏窗口松开")
      : "按住拖动锚定窗口";
  }

  function showLocalOcrNotice(message: string): void {
    localOcrNotice = message;
    if (localOcrNoticeTimer !== null) {
      window.clearTimeout(localOcrNoticeTimer);
    }
    localOcrNoticeTimer = window.setTimeout(() => {
      localOcrNotice = null;
      localOcrNoticeTimer = null;
      if (currentState) {
        renderOcrNotice(currentState);
      }
    }, 5000);
    if (currentState) {
      renderOcrNotice(currentState);
    } else {
      ocrNoticeEl.textContent = message;
      ocrNoticeEl.classList.remove("hidden");
    }
  }

  function renderOcrNotice(state: MonitorState): void {
    const notice = localOcrNotice ?? state.ocrNotice;
    if (notice) {
      ocrNoticeEl.textContent = notice;
      ocrNoticeEl.classList.remove("hidden");
    } else {
      ocrNoticeEl.textContent = "";
      ocrNoticeEl.classList.add("hidden");
    }
  }

  function renderStatusPill(state: MonitorState): void {
    statusPill.className = "status-pill";
    if (state.ocrSwitching) {
      statusPill.textContent = "切换引擎中";
      statusPill.classList.add("status-loading");
      return;
    }
    if (!state.engineReady && !state.engineError && state.status === "loading_engine") {
      statusPill.textContent = "引擎加载中";
      statusPill.classList.add("status-loading");
      return;
    }
    switch (state.status) {
      case "unbound":
        statusPill.textContent = "未绑定";
        statusPill.classList.add("status-unbound");
        break;
      case "loading_engine":
        statusPill.textContent = "引擎加载中";
        statusPill.classList.add("status-loading");
        break;
      case "monitoring":
        statusPill.textContent = "监控中";
        statusPill.classList.add("status-monitoring");
        break;
      case "minimized":
        statusPill.textContent = "已最小化";
        statusPill.classList.add("status-warn");
        break;
      case "window_closed":
        statusPill.textContent = "窗口已关闭";
        statusPill.classList.add("status-error");
        break;
      case "error":
        statusPill.textContent = "出错";
        statusPill.classList.add("status-error");
        break;
    }
  }

  function renderStage(state: MonitorState): void {
    if (state.megaphone) {
      megaphoneSender.textContent = state.megaphone.sender;
      megaphoneContent.textContent = state.megaphone.content;
      megaphoneCard.classList.remove("hidden");
      stageHint.classList.add("hidden");
      return;
    }

    // 严格同步：未检测到有效喇叭时保持喇叭卡片隐藏
    megaphoneCard.classList.add("hidden");
    megaphoneSender.textContent = "";
    megaphoneContent.textContent = "";

    if (state.engineError) {
      stageHint.textContent = `OCR 引擎异常: ${state.engineError}`;
      stageHint.classList.remove("hidden");
    } else if (state.lastError) {
      stageHint.textContent = state.lastError;
      stageHint.classList.remove("hidden");
    } else if (state.status === "unbound") {
      stageHint.textContent = "按住左上角准星并拖动到游戏窗口松开以绑定";
      stageHint.classList.remove("hidden");
    } else if (state.status === "loading_engine") {
      stageHint.textContent = "正在加载 OCR 识别模型…";
      stageHint.classList.remove("hidden");
    } else if (state.status === "minimized") {
      stageHint.textContent = "目标窗口已最小化，恢复窗口后自动继续监测";
      stageHint.classList.remove("hidden");
    } else if (state.status === "window_closed") {
      stageHint.textContent = "目标窗口已关闭，请重新锚定窗口";
      stageHint.classList.remove("hidden");
    } else {
      stageHint.textContent = "";
      stageHint.classList.add("hidden");
    }
  }

  function renderOcrDeviceControls(state: MonitorState): void {
    const isGpu = state.ocrDevice === "gpu";
    ocrCpuBtn.classList.toggle("active", !isGpu);
    ocrGpuBtn.classList.toggle("active", isGpu);

    const busy = state.ocrSwitching || !state.engineReady;
    ocrCpuBtn.disabled = busy;
    ocrGpuBtn.disabled = busy || (state.engineReady && !state.gpuAvailable);

    if (state.engineReady && !state.gpuAvailable) {
      ocrGpuBtn.title =
        state.gpuUnavailableReason ?? "当前环境不支持 GPU DirectML 识别";
    } else {
      ocrGpuBtn.title =
        "使用 DirectML GPU 进行文字识别（支持 NVIDIA / AMD / Intel 显卡）";
    }
  }

  function renderParams(state: MonitorState): void {
    const win = state.window;
    if (win) {
      const titleText = win.title || "(无标题窗口)";
      paramWindow.textContent = win.processName
        ? `${titleText} · ${win.processName}`
        : titleText;
      const scalePct = Math.round((win.dpi / 96) * 100);
      paramRes.textContent = `${win.clientWidth} × ${win.clientHeight} · ${scalePct}%`;
    } else {
      paramWindow.textContent = "未绑定窗口";
      paramRes.textContent = "— × —";
    }

    if (state.status === "monitoring") {
      const backendLabel = state.captureBackend || "-";
      const ocrLabel =
        state.ocrProvider || (state.ocrDevice === "gpu" ? "GPU" : "CPU");
      const fpsText = state.fps > 0 ? `${state.fps.toFixed(1)} FPS` : "-- FPS";
      const ocrText = state.ocrMs > 0 ? `${state.ocrMs}ms` : "--ms";
      paramCapture.textContent = `${backendLabel} · ${ocrLabel} · ${fpsText} · ${ocrText}`;
    } else if (state.status === "minimized") {
      paramCapture.textContent = "已暂停 (最小化)";
    } else if (state.status === "window_closed") {
      paramCapture.textContent = "窗口已关闭";
    } else {
      paramCapture.textContent = "待机";
    }

    unbindBtn.classList.toggle("hidden", !win);
  }

  function formatPct(ratio: number): string {
    const pct = Math.round(ratio * 1000) / 10;
    return Number.isInteger(pct) ? String(pct) : pct.toFixed(1);
  }

  function syncRoiControls(roi: RoiConfig): void {
    const x = formatPct(roi.xRatio);
    const y = formatPct(roi.yRatio);
    const w = formatPct(roi.wRatio);
    const h = formatPct(roi.hRatio);

    if (document.activeElement !== roiXInput) roiXInput.value = x;
    if (document.activeElement !== roiYInput) roiYInput.value = y;
    if (document.activeElement !== roiWInput) roiWInput.value = w;
    if (document.activeElement !== roiHInput) roiHInput.value = h;

    roiXVal.textContent = `${x}%`;
    roiYVal.textContent = `${y}%`;
    roiWVal.textContent = `${w}%`;
    roiHVal.textContent = `${h}%`;
  }

  function renderChat(state: MonitorState): void {
    const msgs = state.chatMessages ?? [];
    const key = msgs
      .map((m) => `${m.id}:${m.sender ?? ""}:${m.content}`)
      .join("\n");
    if (key === lastRenderedChatKey) {
      return;
    }
    lastRenderedChatKey = key;

    chatListEl.replaceChildren();
    if (msgs.length === 0) {
      lastSeenChatId = 0;
      const empty = document.createElement("div");
      empty.className = "chat-empty";
      empty.textContent = state.window
        ? "等待聊天消息识别…"
        : "绑定窗口后显示最新 2 条聊天记录";
      chatListEl.appendChild(empty);
      return;
    }

    let maxId = lastSeenChatId;
    for (const msg of msgs) {
      const row = document.createElement("div");
      row.className = "chat-row";
      if (lastSeenChatId > 0 && msg.id > lastSeenChatId) {
        row.classList.add("fresh");
      }

      if (msg.sender) {
        const senderEl = document.createElement("span");
        senderEl.className = "chat-sender";
        senderEl.textContent = msg.sender;

        const contentEl = document.createElement("span");
        contentEl.className = "chat-content";
        contentEl.textContent = msg.content;

        row.append(senderEl, contentEl);
      } else {
        const sysEl = document.createElement("span");
        sysEl.className = "chat-system";
        sysEl.textContent = msg.content || msg.text;
        row.appendChild(sysEl);
      }

      let copyResetTimer: number | null = null;
      row.title = `${msg.text}（点击复制）`;
      row.addEventListener("click", () => {
        navigator.clipboard
          .writeText(msg.text)
          .then(() => {
            row.classList.add("copied");
            if (copyResetTimer !== null) {
              window.clearTimeout(copyResetTimer);
            }
            copyResetTimer = window.setTimeout(() => {
              row.classList.remove("copied");
              copyResetTimer = null;
            }, 1000);
          })
          .catch(console.error);
      });
      chatListEl.appendChild(row);
      if (msg.id > maxId) {
        maxId = msg.id;
      }
    }
    lastSeenChatId = maxId;
  }

  function renderDebug(state: MonitorState): void {
    if (document.activeElement !== captureModeSelect) {
      captureModeSelect.value = state.captureMode;
    }
    const target: PreviewTarget = state.previewTarget ?? "megaphone";
    targetMegaphoneBtn.classList.toggle("active", target === "megaphone");
    targetChatBtn.classList.toggle("active", target === "chat");

    const activeRoi = target === "chat" ? state.chatRoi : state.roi;
    syncRoiControls(activeRoi);

    if (debugExpanded && state.previewJpegBase64) {
      roiPreviewImg.src = `data:image/jpeg;base64,${state.previewJpegBase64}`;
      roiPreviewImg.classList.remove("hidden");
      roiPreviewEmpty.classList.add("hidden");
    } else {
      roiPreviewImg.classList.add("hidden");
      roiPreviewEmpty.classList.remove("hidden");
    }
  }

  function applyState(state: MonitorState): void {
    currentState = state;
    renderOcrDeviceControls(state);
    renderOcrNotice(state);
    renderStatusPill(state);
    renderStage(state);
    renderChat(state);
    renderParams(state);
    soundToggle.checked = state.soundEnabled;
    chatSoundToggle.checked = state.chatSoundEnabled;
    stopAlarmBtn.textContent =
      state.alarmKind === "chat" ? "停止播报" : "停止响铃";
    stopAlarmBtn.classList.toggle("hidden", !state.alarmRinging);
    renderDebug(state);
  }

  function setWindowListMessage(text: string): void {
    const msgEl = document.createElement("div");
    msgEl.className = "window-item-meta";
    msgEl.style.padding = "6px";
    msgEl.textContent = text;
    windowListEl.replaceChildren(msgEl);
  }

  async function refreshWindowList(): Promise<void> {
    setWindowListMessage("加载窗口列表中…");
    try {
      const windows = await invoke<WindowInfo[]>("list_windows");
      windowListEl.replaceChildren();
      if (windows.length === 0) {
        setWindowListMessage("未发现可用窗口");
        return;
      }
      for (const w of windows) {
        const item = document.createElement("button");
        item.type = "button";
        item.className = "window-item";

        const titleSpan = document.createElement("span");
        titleSpan.className = "window-item-title";
        titleSpan.textContent = w.title || "(无标题)";

        const metaSpan = document.createElement("span");
        metaSpan.className = "window-item-meta";
        metaSpan.textContent = `${w.processName || "app"} · ${w.clientWidth}×${w.clientHeight}`;

        item.append(titleSpan, metaSpan);
        item.addEventListener("click", async () => {
          windowPopover.classList.add("hidden");
          await invoke("bind_window", { hwnd: w.hwnd });
        });
        windowListEl.appendChild(item);
      }
    } catch (err) {
      setWindowListMessage(`读取失败: ${String(err)}`);
    }
  }

  function scheduleRoiPush(): void {
    const roi: RoiConfig = {
      xRatio: Number(roiXInput.value) / 100,
      yRatio: Number(roiYInput.value) / 100,
      wRatio: Number(roiWInput.value) / 100,
      hRatio: Number(roiHInput.value) / 100,
    };
    roiXVal.textContent = `${formatPct(roi.xRatio)}%`;
    roiYVal.textContent = `${formatPct(roi.yRatio)}%`;
    roiWVal.textContent = `${formatPct(roi.wRatio)}%`;
    roiHVal.textContent = `${formatPct(roi.hRatio)}%`;

    if (roiPushTimer !== null) {
      window.clearTimeout(roiPushTimer);
    }
    const cmd = currentState?.previewTarget === "chat" ? "set_chat_roi" : "set_roi";
    roiPushTimer = window.setTimeout(() => {
      invoke(cmd, { roi }).catch(console.error);
    }, 60);
  }

  async function switchOcrDevice(device: OcrDevice): Promise<void> {
    if (currentState?.ocrSwitching || currentState?.ocrDevice === device) {
      return;
    }
    try {
      await invoke("set_ocr_device", { device });
    } catch (err) {
      showLocalOcrNotice(String(err));
      if (currentState) {
        renderOcrDeviceControls(currentState);
      }
    }
  }

  pickerBtn.addEventListener("mousedown", async (e) => {
    if (e.button !== 0 || isPicking) return;
    e.preventDefault();
    windowPopover.classList.add("hidden");
    setPickingUi(true);
    try {
      await invoke("start_window_pick");
    } catch (err) {
      console.error("start_window_pick failed:", err);
      setPickingUi(false);
    }
  });

  listBtn.addEventListener("click", async (e) => {
    e.stopPropagation();
    const willOpen = windowPopover.classList.contains("hidden");
    windowPopover.classList.toggle("hidden", !willOpen);
    if (willOpen) {
      await refreshWindowList();
    }
  });

  refreshWindowsBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    refreshWindowList().catch(console.error);
  });

  document.addEventListener("click", (e) => {
    if (!windowPopover.classList.contains("hidden")) {
      const target = e.target as Node;
      if (!windowPopover.contains(target) && target !== listBtn) {
        windowPopover.classList.add("hidden");
      }
    }
  });

  unbindBtn.addEventListener("click", async () => {
    await invoke("unbind_window").catch(console.error);
  });

  pinBtn.addEventListener("click", async () => {
    const next = !isPinned;
    try {
      await getCurrentWindow().setAlwaysOnTop(next);
      isPinned = next;
      pinBtn.classList.toggle("active", isPinned);
    } catch (err) {
      console.error("setAlwaysOnTop failed:", err);
    }
  });

  ocrCpuBtn.addEventListener("click", () => {
    switchOcrDevice("cpu").catch(console.error);
  });

  ocrGpuBtn.addEventListener("click", () => {
    switchOcrDevice("gpu").catch(console.error);
  });

  copyBtn.addEventListener("click", async () => {
    const msg = currentState?.megaphone;
    if (!msg) return;
    try {
      await navigator.clipboard.writeText(`${msg.sender}: ${msg.content}`);
      copyBtn.textContent = "已复制";
      window.setTimeout(() => {
        copyBtn.textContent = "复制";
      }, 1200);
    } catch (err) {
      console.error("clipboard write failed:", err);
    }
  });

  debugToggleBtn.addEventListener("click", async () => {
    debugExpanded = !debugExpanded;
    debugToggleBtn.classList.toggle("active", debugExpanded);
    debugDrawer.classList.toggle("hidden", !debugExpanded);

    await invoke("set_preview_enabled", { enabled: debugExpanded }).catch(
      console.error,
    );
    await options.onLayoutChange();
  });

  soundToggle.addEventListener("change", () => {
    invoke("set_sound_enabled", { enabled: soundToggle.checked }).catch(
      console.error,
    );
  });

  chatSoundToggle.addEventListener("change", () => {
    invoke("set_chat_sound_enabled", { enabled: chatSoundToggle.checked }).catch(
      console.error,
    );
  });

  stopAlarmBtn.addEventListener("click", () => {
    invoke("stop_alarm").catch(console.error);
  });

  captureModeSelect.addEventListener("change", () => {
    const mode = captureModeSelect.value as CaptureModePreference;
    invoke("set_capture_mode", { mode }).catch(console.error);
  });

  targetMegaphoneBtn.addEventListener("click", () => {
    invoke("set_preview_target", { target: "megaphone" }).catch(console.error);
  });

  targetChatBtn.addEventListener("click", () => {
    invoke("set_preview_target", { target: "chat" }).catch(console.error);
  });

  roiResetBtn.addEventListener("click", () => {
    const isChat = currentState?.previewTarget === "chat";
    const roi = isChat ? DEFAULT_CHAT_ROI : DEFAULT_ROI;
    const cmd = isChat ? "set_chat_roi" : "set_roi";
    syncRoiControls(roi);
    invoke(cmd, { roi }).catch(console.error);
  });

  for (const input of [roiXInput, roiYInput, roiWInput, roiHInput]) {
    input.addEventListener("input", scheduleRoiPush);
  }

  return {
    applyState,
    setPickingUi,
    isPickingActive: () => isPicking,
    isDebugExpanded: () => debugExpanded,
  };
}
