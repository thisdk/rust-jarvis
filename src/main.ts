import "./style.css";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { mapKeyboardEventToKey } from "./keyMap";
import type {
  CaptureModePreference,
  KeySendMode,
  KeyTimerRule,
  KeyTimerState,
  MonitorState,
  OcrDevice,
  PickerHoverInfo,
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

const pickerBtn = document.getElementById("picker-btn") as HTMLButtonElement;
const pickerLabel = document.getElementById("picker-label") as HTMLSpanElement;
const listBtn = document.getElementById("list-btn") as HTMLButtonElement;
const unbindBtn = document.getElementById("unbind-btn") as HTMLButtonElement;
const pinBtn = document.getElementById("pin-btn") as HTMLButtonElement;
const ocrCpuBtn = document.getElementById("ocr-cpu-btn") as HTMLButtonElement;
const ocrGpuBtn = document.getElementById("ocr-gpu-btn") as HTMLButtonElement;
const statusPill = document.getElementById("status-pill") as HTMLSpanElement;

const windowPopover = document.getElementById("window-popover") as HTMLDivElement;
const refreshWindowsBtn = document.getElementById("refresh-windows-btn") as HTMLButtonElement;
const windowListEl = document.getElementById("window-list") as HTMLDivElement;

const megaphoneCard = document.getElementById("megaphone-card") as HTMLElement;
const megaphoneSender = document.getElementById("megaphone-sender") as HTMLSpanElement;
const megaphoneContent = document.getElementById("megaphone-content") as HTMLDivElement;
const copyBtn = document.getElementById("copy-btn") as HTMLButtonElement;
const stageHint = document.getElementById("stage-hint") as HTMLDivElement;
const chatListEl = document.getElementById("chat-list") as HTMLDivElement;

const paramWindow = document.getElementById("param-window") as HTMLSpanElement;
const paramRes = document.getElementById("param-res") as HTMLSpanElement;
const paramCapture = document.getElementById("param-capture") as HTMLSpanElement;

const debugToggleBtn = document.getElementById("debug-toggle-btn") as HTMLButtonElement;
const soundToggle = document.getElementById("sound-toggle") as HTMLInputElement;
const chatSoundToggle = document.getElementById("chat-sound-toggle") as HTMLInputElement;
const stopAlarmBtn = document.getElementById("stop-alarm-btn") as HTMLButtonElement;
const debugDrawer = document.getElementById("debug-drawer") as HTMLElement;
const captureModeSelect = document.getElementById("capture-mode-select") as HTMLSelectElement;
const targetMegaphoneBtn = document.getElementById("target-megaphone-btn") as HTMLButtonElement;
const targetChatBtn = document.getElementById("target-chat-btn") as HTMLButtonElement;
const roiResetBtn = document.getElementById("roi-reset-btn") as HTMLButtonElement;

const roiXInput = document.getElementById("roi-x") as HTMLInputElement;
const roiYInput = document.getElementById("roi-y") as HTMLInputElement;
const roiWInput = document.getElementById("roi-w") as HTMLInputElement;
const roiHInput = document.getElementById("roi-h") as HTMLInputElement;
const roiXVal = document.getElementById("roi-x-val") as HTMLElement;
const roiYVal = document.getElementById("roi-y-val") as HTMLElement;
const roiWVal = document.getElementById("roi-w-val") as HTMLElement;
const roiHVal = document.getElementById("roi-h-val") as HTMLElement;

const roiPreviewImg = document.getElementById("roi-preview-img") as HTMLImageElement;
const roiPreviewEmpty = document.getElementById("roi-preview-empty") as HTMLDivElement;

const ktPanel = document.getElementById("key-timer-panel") as HTMLElement;
const ktCollapseBtn = document.getElementById("kt-collapse-btn") as HTMLButtonElement;
const ktSummary = document.getElementById("kt-summary") as HTMLSpanElement;
const ktModeSelect = document.getElementById("kt-mode-select") as HTMLSelectElement;
const ktAddBtn = document.getElementById("kt-add-btn") as HTMLButtonElement;
const ktMasterToggle = document.getElementById("kt-master-toggle") as HTMLInputElement;
const ktMasterLabel = document.getElementById("kt-master-label") as HTMLSpanElement;
const ktNotice = document.getElementById("kt-notice") as HTMLDivElement;
const ktTbody = document.getElementById("kt-tbody") as HTMLTableSectionElement;
const ktEmpty = document.getElementById("kt-empty") as HTMLDivElement;

let isPicking = false;
let isPinned = false;
let debugExpanded = false;
let keyTimerCollapsed = false;
let currentState: MonitorState | null = null;
let roiPushTimer: number | null = null;
let lastSeenChatId = 0;
let lastRenderedChatKey = "";

interface KtRowDom {
  enableInput: HTMLInputElement;
  nameInput: HTMLInputElement;
  keyBtn: HTMLButtonElement;
  intervalInput: HTMLInputElement;
  durationInput: HTMLInputElement;
  delBtn: HTMLButtonElement;
  statusWrap: HTMLDivElement;
  statusBadge: HTMLSpanElement;
  progressFill: HTMLDivElement;
}

let keyTimerState: KeyTimerState = {
  running: false,
  sendMode: "foreground",
  rules: [],
  statuses: [],
  activeCount: 0,
  pauseReason: null,
  lastError: null,
};
let recordingRuleId: number | null = null;
let ktSaveTimer: number | null = null;
let ktHasDirtyDraft = false;
let ktLocalError: string | null = null;
let lastKtStructureKey = "";
const ktRowRefs = new Map<number, KtRowDom>();

function setPickingUi(active: boolean, text?: string): void {
  isPicking = active;
  pickerBtn.classList.toggle("picking", active);
  pickerLabel.textContent = active
    ? (text ?? "拖动到游戏窗口松开")
    : "按住拖动锚定窗口";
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

  // Strict live-sync: hide card when no active megaphone exists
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
    // Bound and actively monitoring, no megaphone present -> keep stage clean & quiet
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
    ocrGpuBtn.title = "使用 DirectML GPU 进行文字识别（支持 NVIDIA / AMD / Intel 显卡）";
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
    const ocrLabel = state.ocrProvider || (state.ocrDevice === "gpu" ? "GPU" : "CPU");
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
  const key = msgs.map((m) => `${m.id}:${m.sender ?? ""}:${m.content}`).join("\n");
  if (key === lastRenderedChatKey) {
    return;
  }
  lastRenderedChatKey = key;

  chatListEl.replaceChildren();
  if (msgs.length === 0) {
    lastSeenChatId = 0;
    const empty = document.createElement("div");
    empty.className = "chat-empty";
    empty.textContent = state.window ? "等待聊天消息识别…" : "绑定窗口后显示最新 2 条聊天记录";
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
  renderStatusPill(state);
  renderStage(state);
  renderChat(state);
  renderParams(state);
  soundToggle.checked = state.soundEnabled;
  chatSoundToggle.checked = state.chatSoundEnabled;
  stopAlarmBtn.textContent = state.alarmKind === "chat" ? "停止播报" : "停止响铃";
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

// Pointer drag-to-bind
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

async function switchOcrDevice(device: OcrDevice): Promise<void> {
  if (currentState?.ocrSwitching || currentState?.ocrDevice === device) {
    return;
  }
  try {
    await invoke("set_ocr_device", { device });
  } catch (err) {
    if (!currentState?.megaphone) {
      stageHint.textContent = String(err);
      stageHint.classList.remove("hidden");
    }
    if (currentState) {
      renderOcrDeviceControls(currentState);
    }
  }
}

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

  await invoke("set_preview_enabled", { enabled: debugExpanded }).catch(console.error);
  await resizeMainWindow();
});

async function resizeMainWindow(): Promise<void> {
  try {
    const win = getCurrentWindow();
    const factor = await win.scaleFactor();
    const phys = await win.innerSize();
    const logicalW = Math.max(480, Math.round(phys.width / factor));
    const targetH = debugExpanded
      ? keyTimerCollapsed
        ? 570
        : 740
      : keyTimerCollapsed
        ? 350
        : 530;
    await win.setSize(new LogicalSize(logicalW, targetH));
  } catch {
    // Ignore resize failure outside Tauri runtime
  }
}

function renderKeyTimerNotice(): void {
  const errMsg = ktLocalError ?? keyTimerState.lastError;
  if (errMsg) {
    ktNotice.textContent = errMsg;
    ktNotice.className = "kt-notice kt-notice-error";
    return;
  }
  if (keyTimerState.running && keyTimerState.pauseReason) {
    ktNotice.textContent = `已暂停：${keyTimerState.pauseReason}`;
    ktNotice.className = "kt-notice kt-notice-warn";
    return;
  }
  ktNotice.textContent = "";
  ktNotice.className = "kt-notice hidden";
}

function renderKeyTimerHeaderControls(state: KeyTimerState): void {
  ktPanel.classList.toggle("is-running", state.running);
  ktMasterToggle.checked = state.running;
  ktMasterLabel.textContent = state.running ? "已启动" : "已停止";
  ktModeSelect.disabled = state.running;
  ktAddBtn.disabled = state.running;
  if (document.activeElement !== ktModeSelect) {
    ktModeSelect.value = state.sendMode;
  }

  ktSummary.className = "kt-summary";
  if (state.running) {
    if (state.pauseReason) {
      ktSummary.classList.add("paused");
      ktSummary.textContent = `暂停 (${state.activeCount})`;
    } else {
      ktSummary.classList.add("running");
      ktSummary.textContent = `运行中 (${state.activeCount}/${state.rules.length})`;
    }
  } else if (state.rules.length > 0) {
    ktSummary.textContent = `共 ${state.rules.length} 项`;
  } else {
    ktSummary.textContent = "待机";
  }
}

function syncKeyButtons(): void {
  for (const rule of keyTimerState.rules) {
    const dom = ktRowRefs.get(rule.id);
    if (!dom) continue;
    const isRec = !keyTimerState.running && recordingRuleId === rule.id;
    dom.keyBtn.classList.toggle("recording", isRec);
    dom.keyBtn.classList.toggle("unassigned", !isRec && !rule.keyLabel);
    dom.keyBtn.textContent = isRec ? "请按键…" : rule.keyLabel || "点击设置";
  }
}

function updateKeyTimerStatuses(state: KeyTimerState): void {
  const statusMap = new Map(state.statuses.map((s) => [s.ruleId, s]));
  for (const rule of state.rules) {
    const dom = ktRowRefs.get(rule.id);
    if (!dom) continue;
    const st = statusMap.get(rule.id);
    const phase = st?.phase ?? (rule.enabled ? "idle" : "disabled");
    const label = st?.label ?? (rule.enabled ? "待机" : "已停用");
    dom.statusBadge.className = `kt-status-badge phase-${phase}`;
    dom.statusBadge.textContent = label;
    dom.statusWrap.className = `kt-status-wrap phase-${phase}`;

    let pct = 0;
    if (st) {
      if ((phase === "countdown" || phase === "holding") && st.totalMs > 0) {
        pct = Math.max(0, Math.min(100, (st.remainingMs / st.totalMs) * 100));
      } else if (phase === "waiting_trigger") {
        pct = 100;
      }
    }
    dom.progressFill.style.width = `${pct.toFixed(1)}%`;
  }
}

function createKeyTimerRow(rule: KeyTimerRule, locked: boolean): HTMLTableRowElement {
  const tr = document.createElement("tr");

  const tdEnable = document.createElement("td");
  tdEnable.className = "col-enable";
  const enableInput = document.createElement("input");
  enableInput.type = "checkbox";
  enableInput.className = "kt-enable-input";
  enableInput.checked = rule.enabled;
  enableInput.disabled = locked;
  enableInput.addEventListener("change", () => {
    rule.enabled = enableInput.checked;
    ktLocalError = null;
    saveKeyTimerRulesNow().catch(console.error);
  });
  tdEnable.appendChild(enableInput);

  const tdName = document.createElement("td");
  tdName.className = "col-name";
  const nameInput = document.createElement("input");
  nameInput.type = "text";
  nameInput.className = "kt-input kt-name-input";
  nameInput.placeholder = "名称";
  nameInput.maxLength = 24;
  nameInput.value = rule.name;
  nameInput.disabled = locked;
  nameInput.addEventListener("input", () => {
    rule.name = nameInput.value;
    ktLocalError = null;
    scheduleKeyTimerSave();
  });
  nameInput.addEventListener("blur", () => {
    if (ktHasDirtyDraft) {
      saveKeyTimerRulesNow().catch(console.error);
    }
  });
  tdName.appendChild(nameInput);

  const tdKey = document.createElement("td");
  tdKey.className = "col-key";
  const keyBtn = document.createElement("button");
  keyBtn.type = "button";
  keyBtn.className = "kt-key-btn";
  keyBtn.disabled = locked;
  keyBtn.title = "点击后按下键盘按键绑定；按 Esc 取消，Backspace 清除";
  keyBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    if (keyTimerState.running) return;
    recordingRuleId = recordingRuleId === rule.id ? null : rule.id;
    syncKeyButtons();
  });
  tdKey.appendChild(keyBtn);

  const tdInterval = document.createElement("td");
  tdInterval.className = "col-interval";
  const intervalInput = document.createElement("input");
  intervalInput.type = "number";
  intervalInput.className = "kt-input kt-num-input";
  intervalInput.min = "0.1";
  intervalInput.step = "0.1";
  intervalInput.placeholder = "秒";
  intervalInput.title = "触发间隔（秒）";
  intervalInput.value = String(rule.intervalSecs);
  intervalInput.disabled = locked;
  intervalInput.addEventListener("input", () => {
    const val = Number(intervalInput.value);
    if (Number.isFinite(val) && val >= 0) {
      rule.intervalSecs = Math.round(val * 1000) / 1000;
      ktLocalError = null;
      scheduleKeyTimerSave();
    }
  });
  intervalInput.addEventListener("blur", () => {
    if (!Number.isFinite(rule.intervalSecs) || rule.intervalSecs < 0.1) {
      rule.intervalSecs = 0.1;
      intervalInput.value = "0.1";
    }
    if (ktHasDirtyDraft) {
      saveKeyTimerRulesNow().catch(console.error);
    }
  });
  tdInterval.appendChild(intervalInput);

  const tdDuration = document.createElement("td");
  tdDuration.className = "col-duration";
  const durationInput = document.createElement("input");
  durationInput.type = "number";
  durationInput.className = "kt-input kt-num-input";
  durationInput.min = "0";
  durationInput.step = "0.1";
  durationInput.placeholder = "0";
  durationInput.title = "按住持续时间（秒，0 为单次短按）";
  durationInput.value = String(rule.durationSecs);
  durationInput.disabled = locked;
  durationInput.addEventListener("input", () => {
    const val = Number(durationInput.value);
    if (Number.isFinite(val) && val >= 0) {
      rule.durationSecs = Math.round(val * 1000) / 1000;
      ktLocalError = null;
      scheduleKeyTimerSave();
    }
  });
  durationInput.addEventListener("blur", () => {
    if (!Number.isFinite(rule.durationSecs) || rule.durationSecs < 0) {
      rule.durationSecs = 0;
      durationInput.value = "0";
    }
    if (ktHasDirtyDraft) {
      saveKeyTimerRulesNow().catch(console.error);
    }
  });
  tdDuration.appendChild(durationInput);

  const tdStatus = document.createElement("td");
  tdStatus.className = "col-status kt-status-cell";
  const statusWrap = document.createElement("div");
  statusWrap.className = "kt-status-wrap";
  const statusBadge = document.createElement("span");
  statusBadge.className = "kt-status-badge";
  const progressBar = document.createElement("div");
  progressBar.className = "kt-progress-bar";
  const progressFill = document.createElement("div");
  progressFill.className = "kt-progress-fill";
  progressBar.appendChild(progressFill);
  statusWrap.append(statusBadge, progressBar);
  tdStatus.appendChild(statusWrap);

  const tdDel = document.createElement("td");
  tdDel.className = "col-del";
  const delBtn = document.createElement("button");
  delBtn.type = "button";
  delBtn.className = "kt-del-btn";
  delBtn.title = "删除规则";
  delBtn.setAttribute("aria-label", "删除规则");
  delBtn.textContent = "×";
  delBtn.disabled = locked;
  delBtn.addEventListener("click", () => {
    if (keyTimerState.running) return;
    if (recordingRuleId === rule.id) {
      recordingRuleId = null;
    }
    keyTimerState.rules = keyTimerState.rules.filter((r) => r.id !== rule.id);
    ktLocalError = null;
    saveKeyTimerRulesNow().catch(console.error);
  });
  tdDel.appendChild(delBtn);

  tr.append(tdEnable, tdName, tdKey, tdInterval, tdDuration, tdStatus, tdDel);
  ktRowRefs.set(rule.id, {
    enableInput,
    nameInput,
    keyBtn,
    intervalInput,
    durationInput,
    delBtn,
    statusWrap,
    statusBadge,
    progressFill,
  });
  return tr;
}

function renderKeyTimerTable(state: KeyTimerState): void {
  ktEmpty.classList.toggle("hidden", state.rules.length > 0);
  const structureKey = `${state.running ? 1 : 0}|${state.rules.map((r) => r.id).join(",")}`;

  if (structureKey !== lastKtStructureKey) {
    lastKtStructureKey = structureKey;
    ktRowRefs.clear();
    const frag = document.createDocumentFragment();
    for (const rule of state.rules) {
      frag.appendChild(createKeyTimerRow(rule, state.running));
    }
    ktTbody.replaceChildren(frag);
  } else {
    for (const rule of state.rules) {
      const dom = ktRowRefs.get(rule.id);
      if (!dom) continue;
      dom.enableInput.disabled = state.running;
      dom.nameInput.disabled = state.running;
      dom.keyBtn.disabled = state.running;
      dom.intervalInput.disabled = state.running;
      dom.durationInput.disabled = state.running;
      dom.delBtn.disabled = state.running;

      if (document.activeElement !== dom.enableInput) {
        dom.enableInput.checked = rule.enabled;
      }
      if (document.activeElement !== dom.nameInput) {
        dom.nameInput.value = rule.name;
      }
      if (document.activeElement !== dom.intervalInput) {
        dom.intervalInput.value = String(rule.intervalSecs);
      }
      if (document.activeElement !== dom.durationInput) {
        dom.durationInput.value = String(rule.durationSecs);
      }
    }
  }

  syncKeyButtons();
  updateKeyTimerStatuses(state);
}

function applyKeyTimerState(next: KeyTimerState, fromUserAction = false): void {
  if (!fromUserAction && ktHasDirtyDraft && !next.running) {
    keyTimerState = { ...next, rules: keyTimerState.rules };
  } else {
    keyTimerState = next;
  }
  if (next.running) {
    recordingRuleId = null;
    ktLocalError = null;
  }
  renderKeyTimerHeaderControls(keyTimerState);
  renderKeyTimerNotice();
  renderKeyTimerTable(keyTimerState);
}

async function saveKeyTimerRulesNow(): Promise<void> {
  if (ktSaveTimer !== null) {
    window.clearTimeout(ktSaveTimer);
    ktSaveTimer = null;
  }
  if (keyTimerState.running) return;
  ktHasDirtyDraft = false;
  try {
    const updated = await invoke<KeyTimerState>("save_key_timer_rules", {
      rules: keyTimerState.rules,
    });
    applyKeyTimerState(updated, true);
  } catch (err) {
    ktLocalError = String(err);
    renderKeyTimerNotice();
  }
}

function scheduleKeyTimerSave(): void {
  ktHasDirtyDraft = true;
  if (ktSaveTimer !== null) {
    window.clearTimeout(ktSaveTimer);
  }
  ktSaveTimer = window.setTimeout(() => {
    ktSaveTimer = null;
    saveKeyTimerRulesNow().catch(console.error);
  }, 260);
}

ktCollapseBtn.addEventListener("click", async () => {
  keyTimerCollapsed = !keyTimerCollapsed;
  ktPanel.classList.toggle("collapsed", keyTimerCollapsed);
  ktCollapseBtn.setAttribute("aria-expanded", String(!keyTimerCollapsed));
  if (keyTimerCollapsed && recordingRuleId !== null) {
    recordingRuleId = null;
    syncKeyButtons();
  }
  await resizeMainWindow();
});

ktModeSelect.addEventListener("change", async () => {
  if (keyTimerState.running) return;
  const mode = ktModeSelect.value as KeySendMode;
  ktLocalError = null;
  try {
    const updated = await invoke<KeyTimerState>("set_key_timer_send_mode", { mode });
    applyKeyTimerState(updated, true);
  } catch (err) {
    ktLocalError = String(err);
    renderKeyTimerNotice();
    renderKeyTimerHeaderControls(keyTimerState);
  }
});

ktAddBtn.addEventListener("click", () => {
  if (keyTimerState.running) return;
  if (keyTimerCollapsed) {
    keyTimerCollapsed = false;
    ktPanel.classList.remove("collapsed");
    ktCollapseBtn.setAttribute("aria-expanded", "true");
    resizeMainWindow().catch(console.error);
  }
  const maxId = keyTimerState.rules.reduce((acc, r) => Math.max(acc, r.id), 0);
  const nextRule: KeyTimerRule = {
    id: maxId + 1,
    enabled: true,
    name: `按键 ${keyTimerState.rules.length + 1}`,
    keyLabel: "",
    vkCode: 0,
    scanCode: 0,
    extended: false,
    intervalSecs: 60,
    durationSecs: 0,
  };
  keyTimerState.rules = [...keyTimerState.rules, nextRule];
  ktLocalError = null;
  saveKeyTimerRulesNow().catch(console.error);
});

ktMasterToggle.addEventListener("change", async () => {
  const wantRunning = ktMasterToggle.checked;
  ktLocalError = null;
  if (wantRunning) {
    recordingRuleId = null;
    if (ktHasDirtyDraft || ktSaveTimer !== null) {
      await saveKeyTimerRulesNow();
      if (ktLocalError) {
        ktMasterToggle.checked = false;
        return;
      }
    }
  }
  try {
    const updated = await invoke<KeyTimerState>("set_key_timer_running", {
      enabled: wantRunning,
    });
    applyKeyTimerState(updated, true);
  } catch (err) {
    ktMasterToggle.checked = !wantRunning;
    ktLocalError = String(err);
    renderKeyTimerNotice();
    renderKeyTimerHeaderControls(keyTimerState);
  }
});

window.addEventListener(
  "keydown",
  (e) => {
    if (recordingRuleId === null || keyTimerState.running) return;
    e.preventDefault();
    e.stopPropagation();

    const targetRule = keyTimerState.rules.find((r) => r.id === recordingRuleId);
    if (!targetRule) {
      recordingRuleId = null;
      syncKeyButtons();
      return;
    }

    if (e.code === "Escape") {
      recordingRuleId = null;
      syncKeyButtons();
      return;
    }

    if (e.code === "Backspace") {
      targetRule.keyLabel = "";
      targetRule.vkCode = 0;
      targetRule.scanCode = 0;
      targetRule.extended = false;
      recordingRuleId = null;
      ktLocalError = null;
      saveKeyTimerRulesNow().catch(console.error);
      return;
    }

    const desc = mapKeyboardEventToKey(e);
    if (!desc) {
      ktLocalError = `暂不支持绑定按键: ${e.code}`;
      renderKeyTimerNotice();
      return;
    }

    targetRule.keyLabel = desc.keyLabel;
    targetRule.vkCode = desc.vkCode;
    targetRule.scanCode = desc.scanCode;
    targetRule.extended = desc.extended;
    recordingRuleId = null;
    ktLocalError = null;
    saveKeyTimerRulesNow().catch(console.error);
  },
  true,
);

document.addEventListener("mousedown", (e) => {
  if (recordingRuleId === null) return;
  const dom = ktRowRefs.get(recordingRuleId);
  if (dom && e.target !== dom.keyBtn) {
    recordingRuleId = null;
    syncKeyButtons();
  }
});

soundToggle.addEventListener("change", () => {
  invoke("set_sound_enabled", { enabled: soundToggle.checked }).catch(console.error);
});

chatSoundToggle.addEventListener("change", () => {
  invoke("set_chat_sound_enabled", { enabled: chatSoundToggle.checked }).catch(console.error);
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

async function init(): Promise<void> {
  await listen<MonitorState>("monitor-state", (event) => {
    applyState(event.payload);
  });

  await listen<KeyTimerState>("key-timer-state", (event) => {
    applyKeyTimerState(event.payload);
  });

  await listen<PickerHoverInfo | null>("picker-hover", (event) => {
    if (!isPicking) return;
    const info = event.payload;
    if (info) {
      const label = info.title || info.processName || `HWND ${info.hwnd}`;
      setPickingUi(true, `目标: ${label}`);
    } else {
      setPickingUi(true, "拖动到游戏窗口松开");
    }
  });

  await listen("picker-complete", () => {
    setPickingUi(false);
  });

  await listen("picker-cancelled", () => {
    setPickingUi(false);
  });

  try {
    const [initial, initialKt] = await Promise.all([
      invoke<MonitorState>("get_state"),
      invoke<KeyTimerState>("get_key_timer_state"),
    ]);
    applyState(initial);
    applyKeyTimerState(initialKt, true);
  } catch (err) {
    console.error("init state failed:", err);
  }
}

init().catch(console.error);
