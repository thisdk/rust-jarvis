/**
 * @fileoverview 计时按键面板控制器：管理规则表格增删改、按键与全局热键录制、
 * 启动锁定灰显及实时倒计时进度条。
 *
 * 注意：行内所有事件监听仅捕获稳定主键 `ruleId`，每次事件触发时均通过 `getRule(ruleId)`
 * 从当前最新 `keyTimerState.rules` 读取对象，避免后端快照刷新替换数组引用后产生“旧引用幽灵编辑”。
 */

import { invoke } from "@tauri-apps/api/core";
import { isModifierCode, mapKeyboardEventToKey } from "./keyMap";
import type {
  KeySendMode,
  KeyTimerHotkey,
  KeyTimerRule,
  KeyTimerState,
} from "./types";

const MIN_INTERVAL_SECS = 0.1;
const MAX_INTERVAL_SECS = 86_400;
const MAX_DURATION_SECS = 3_600;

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

export interface KeyTimerViewOptions {
  /** 当计时按键面板折叠/展开导致布局变化时回调主窗口重算尺寸。 */
  onLayoutChange: () => Promise<void> | void;
}

export interface KeyTimerController {
  applyState: (next: KeyTimerState, fromUserAction?: boolean) => void;
  isCollapsed: () => boolean;
}

/** 初始化计时按键面板 DOM 绑定与全生命周期交互控制。 */
export function createKeyTimerController(
  options: KeyTimerViewOptions,
): KeyTimerController {
  const ktPanel = document.getElementById("key-timer-panel") as HTMLElement;
  const ktCollapseBtn = document.getElementById(
    "kt-collapse-btn",
  ) as HTMLButtonElement;
  const ktSummary = document.getElementById("kt-summary") as HTMLSpanElement;
  const ktModeSelect = document.getElementById(
    "kt-mode-select",
  ) as HTMLSelectElement;
  const ktAddBtn = document.getElementById("kt-add-btn") as HTMLButtonElement;
  const ktMasterToggle = document.getElementById(
    "kt-master-toggle",
  ) as HTMLInputElement;
  const ktMasterLabel = document.getElementById(
    "kt-master-label",
  ) as HTMLSpanElement;
  const ktHotkeyBtn = document.getElementById(
    "kt-hotkey-btn",
  ) as HTMLButtonElement;
  const ktNotice = document.getElementById("kt-notice") as HTMLDivElement;
  const ktTbody = document.getElementById("kt-tbody") as HTMLTableSectionElement;
  const ktEmpty = document.getElementById("kt-empty") as HTMLDivElement;

  let keyTimerCollapsed = false;
  let keyTimerState: KeyTimerState = {
    running: false,
    sendMode: "foreground",
    hotkey: null,
    rules: [],
    statuses: [],
    activeCount: 0,
    pauseReason: null,
    lastError: null,
  };
  let recordingRuleId: number | null = null;
  let recordingHotkey = false;
  let hotkeyPreviewText: string | null = null;
  let ktSaveTimer: number | null = null;
  let ktHasDirtyDraft = false;
  let ktLocalError: string | null = null;
  let ktToggleInFlight = false;
  let lastKtStructureKey = "";
  const ktRowRefs = new Map<number, KtRowDom>();

  function getRule(ruleId: number): KeyTimerRule | undefined {
    return keyTimerState.rules.find((r) => r.id === ruleId);
  }

  function syncRecordingGuard(): void {
    const active =
      !keyTimerState.running && (recordingRuleId !== null || recordingHotkey);
    invoke("set_hotkey_recording", { recording: active }).catch(() => {});
  }

  function formatModifierPreview(e: KeyboardEvent): string {
    const parts: string[] = [];
    if (e.ctrlKey) parts.push("Ctrl");
    if (e.altKey) parts.push("Alt");
    if (e.shiftKey) parts.push("Shift");
    return parts.length > 0 ? `${parts.join(" + ")} + …` : "请按热键…";
  }

  function syncHotkeyButton(): void {
    const isRec = !keyTimerState.running && recordingHotkey;
    ktHotkeyBtn.disabled = keyTimerState.running;
    ktHotkeyBtn.classList.toggle("recording", isRec);
    ktHotkeyBtn.classList.toggle("unassigned", !isRec && !keyTimerState.hotkey);
    ktHotkeyBtn.textContent = isRec
      ? (hotkeyPreviewText ?? "请按热键…")
      : (keyTimerState.hotkey?.label || "未设置");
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
    ktMasterToggle.disabled = ktToggleInFlight;
    ktMasterLabel.textContent = state.running ? "已启动" : "已停止";
    ktModeSelect.disabled = state.running;
    ktAddBtn.disabled = state.running;
    if (document.activeElement !== ktModeSelect) {
      ktModeSelect.value = state.sendMode;
    }
    syncHotkeyButton();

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

  function createKeyTimerRow(
    initialRule: KeyTimerRule,
    locked: boolean,
  ): HTMLTableRowElement {
    const ruleId = initialRule.id;
    const tr = document.createElement("tr");

    const tdEnable = document.createElement("td");
    tdEnable.className = "col-enable";
    const enableInput = document.createElement("input");
    enableInput.type = "checkbox";
    enableInput.className = "kt-enable-input";
    enableInput.checked = initialRule.enabled;
    enableInput.disabled = locked;
    enableInput.addEventListener("change", () => {
      const cur = getRule(ruleId);
      if (!cur || keyTimerState.running) return;
      cur.enabled = enableInput.checked;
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
    nameInput.value = initialRule.name;
    nameInput.disabled = locked;
    nameInput.addEventListener("input", () => {
      const cur = getRule(ruleId);
      if (!cur || keyTimerState.running) return;
      cur.name = nameInput.value;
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
      recordingHotkey = false;
      hotkeyPreviewText = null;
      recordingRuleId = recordingRuleId === ruleId ? null : ruleId;
      syncRecordingGuard();
      syncHotkeyButton();
      syncKeyButtons();
    });
    tdKey.appendChild(keyBtn);

    const tdInterval = document.createElement("td");
    tdInterval.className = "col-interval";
    const intervalInput = document.createElement("input");
    intervalInput.type = "number";
    intervalInput.className = "kt-input kt-num-input";
    intervalInput.min = String(MIN_INTERVAL_SECS);
    intervalInput.max = String(MAX_INTERVAL_SECS);
    intervalInput.step = "0.1";
    intervalInput.placeholder = "秒";
    intervalInput.title = "触发间隔（秒，范围 0.1~86400）";
    intervalInput.value = String(initialRule.intervalSecs);
    intervalInput.disabled = locked;
    intervalInput.addEventListener("input", () => {
      const cur = getRule(ruleId);
      if (!cur || keyTimerState.running) return;
      const val = Number(intervalInput.value);
      if (Number.isFinite(val) && val >= 0) {
        cur.intervalSecs = Math.min(
          MAX_INTERVAL_SECS,
          Math.round(val * 1000) / 1000,
        );
        ktLocalError = null;
        scheduleKeyTimerSave();
      }
    });
    intervalInput.addEventListener("blur", () => {
      const cur = getRule(ruleId);
      if (!cur || keyTimerState.running) return;
      const raw = intervalInput.value.trim();
      const parsed = raw === "" ? NaN : Number(raw);
      let nextVal = Number.isFinite(parsed)
        ? Math.round(parsed * 1000) / 1000
        : cur.intervalSecs;
      let clamped = false;
      if (!Number.isFinite(nextVal) || nextVal < MIN_INTERVAL_SECS) {
        nextVal = MIN_INTERVAL_SECS;
        clamped = true;
      } else if (nextVal > MAX_INTERVAL_SECS) {
        nextVal = MAX_INTERVAL_SECS;
        clamped = true;
      }
      if (nextVal !== cur.intervalSecs || raw !== String(nextVal)) {
        clamped = clamped || nextVal !== cur.intervalSecs;
        cur.intervalSecs = nextVal;
        intervalInput.value = String(nextVal);
      }
      // 即便 260ms 防抖刚写入了 0，失焦触发下限纠正时也必须补发一次保存保持前后端一致
      if (ktHasDirtyDraft || clamped) {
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
    durationInput.max = String(MAX_DURATION_SECS);
    durationInput.step = "0.1";
    durationInput.placeholder = "0";
    durationInput.title = "按住持续时间（秒，0 为单次短按，上限 3600）";
    durationInput.value = String(initialRule.durationSecs);
    durationInput.disabled = locked;
    durationInput.addEventListener("input", () => {
      const cur = getRule(ruleId);
      if (!cur || keyTimerState.running) return;
      const val = Number(durationInput.value);
      if (Number.isFinite(val) && val >= 0) {
        cur.durationSecs = Math.min(
          MAX_DURATION_SECS,
          Math.round(val * 1000) / 1000,
        );
        ktLocalError = null;
        scheduleKeyTimerSave();
      }
    });
    durationInput.addEventListener("blur", () => {
      const cur = getRule(ruleId);
      if (!cur || keyTimerState.running) return;
      const raw = durationInput.value.trim();
      const parsed = raw === "" ? NaN : Number(raw);
      let nextVal = Number.isFinite(parsed)
        ? Math.round(parsed * 1000) / 1000
        : cur.durationSecs;
      let clamped = false;
      if (!Number.isFinite(nextVal) || nextVal < 0) {
        nextVal = 0;
        clamped = true;
      } else if (nextVal > MAX_DURATION_SECS) {
        nextVal = MAX_DURATION_SECS;
        clamped = true;
      }
      if (nextVal !== cur.durationSecs || raw !== String(nextVal)) {
        clamped = clamped || nextVal !== cur.durationSecs;
        cur.durationSecs = nextVal;
        durationInput.value = String(nextVal);
      }
      if (ktHasDirtyDraft || clamped) {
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
      if (recordingRuleId === ruleId) {
        recordingRuleId = null;
        syncRecordingGuard();
      }
      keyTimerState.rules = keyTimerState.rules.filter((r) => r.id !== ruleId);
      ktLocalError = null;
      saveKeyTimerRulesNow().catch(console.error);
    });
    tdDel.appendChild(delBtn);

    tr.append(
      tdEnable,
      tdName,
      tdKey,
      tdInterval,
      tdDuration,
      tdStatus,
      tdDel,
    );
    ktRowRefs.set(ruleId, {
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

  function applyState(next: KeyTimerState, fromUserAction = false): void {
    if (!fromUserAction && ktHasDirtyDraft && !next.running) {
      keyTimerState = { ...next, rules: keyTimerState.rules };
    } else {
      keyTimerState = next;
    }
    if (next.running) {
      recordingRuleId = null;
      recordingHotkey = false;
      hotkeyPreviewText = null;
      ktLocalError = null;
      syncRecordingGuard();
    }
    renderKeyTimerHeaderControls(keyTimerState);
    renderKeyTimerNotice();
    renderKeyTimerTable(keyTimerState);
  }

  async function saveKeyTimerHotkeyNow(
    hotkey: KeyTimerHotkey | null,
  ): Promise<void> {
    if (keyTimerState.running) return;
    try {
      const updated = await invoke<KeyTimerState>("set_key_timer_hotkey", {
        hotkey,
      });
      applyState(updated, !ktHasDirtyDraft);
    } catch (err) {
      ktLocalError = String(err);
      renderKeyTimerNotice();
    }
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
      // 若等待保存响应期间用户继续编辑了其他单元格，则保留本地新草稿待下一次防抖保存
      applyState(updated, !ktHasDirtyDraft);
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
    if (keyTimerCollapsed && (recordingRuleId !== null || recordingHotkey)) {
      recordingRuleId = null;
      recordingHotkey = false;
      hotkeyPreviewText = null;
      syncRecordingGuard();
      syncKeyButtons();
      syncHotkeyButton();
    }
    await options.onLayoutChange();
  });

  ktHotkeyBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    if (keyTimerState.running) return;
    recordingRuleId = null;
    recordingHotkey = !recordingHotkey;
    hotkeyPreviewText = null;
    syncRecordingGuard();
    syncKeyButtons();
    syncHotkeyButton();
  });

  ktModeSelect.addEventListener("change", async () => {
    if (keyTimerState.running) return;
    const mode = ktModeSelect.value as KeySendMode;
    ktLocalError = null;
    try {
      const updated = await invoke<KeyTimerState>("set_key_timer_send_mode", {
        mode,
      });
      applyState(updated, true);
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
      Promise.resolve(options.onLayoutChange()).catch(console.error);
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
    if (ktToggleInFlight) {
      ktMasterToggle.checked = keyTimerState.running;
      return;
    }
    const wantRunning = ktMasterToggle.checked;
    ktLocalError = null;
    ktToggleInFlight = true;
    ktMasterToggle.disabled = true;

    try {
      if (wantRunning) {
        recordingRuleId = null;
        recordingHotkey = false;
        hotkeyPreviewText = null;
        syncRecordingGuard();
        if (ktHasDirtyDraft || ktSaveTimer !== null) {
          await saveKeyTimerRulesNow();
          if (ktLocalError) {
            ktMasterToggle.checked = false;
            return;
          }
        }
      }
      const updated = await invoke<KeyTimerState>("set_key_timer_running", {
        enabled: wantRunning,
      });
      applyState(updated, true);
    } catch (err) {
      ktMasterToggle.checked = !wantRunning;
      ktLocalError = String(err);
      renderKeyTimerNotice();
    } finally {
      ktToggleInFlight = false;
      renderKeyTimerHeaderControls(keyTimerState);
    }
  });

  window.addEventListener(
    "keydown",
    (e) => {
      if (keyTimerState.running) return;

      // 优先处理全局启停热键录制（支持单键或 Ctrl/Alt/Shift + 主键组合）
      if (recordingHotkey) {
        e.preventDefault();
        e.stopPropagation();
        if (e.repeat) return;

        if (e.code === "Escape") {
          recordingHotkey = false;
          hotkeyPreviewText = null;
          syncRecordingGuard();
          syncHotkeyButton();
          return;
        }

        if (e.code === "Backspace") {
          recordingHotkey = false;
          hotkeyPreviewText = null;
          ktLocalError = null;
          syncRecordingGuard();
          syncHotkeyButton();
          saveKeyTimerHotkeyNow(null).catch(console.error);
          return;
        }

        if (isModifierCode(e.code)) {
          hotkeyPreviewText = formatModifierPreview(e);
          syncHotkeyButton();
          return;
        }

        const desc = mapKeyboardEventToKey(e);
        if (!desc) {
          ktLocalError = `暂不支持绑定热键: ${e.code}`;
          renderKeyTimerNotice();
          return;
        }

        const parts: string[] = [];
        if (e.ctrlKey) parts.push("Ctrl");
        if (e.altKey) parts.push("Alt");
        if (e.shiftKey) parts.push("Shift");
        parts.push(desc.keyLabel);

        const nextHotkey: KeyTimerHotkey = {
          label: parts.join(" + "),
          vkCode: desc.vkCode,
          ctrl: e.ctrlKey,
          alt: e.altKey,
          shift: e.shiftKey,
        };
        recordingHotkey = false;
        hotkeyPreviewText = null;
        ktLocalError = null;
        syncRecordingGuard();
        syncHotkeyButton();
        saveKeyTimerHotkeyNow(nextHotkey).catch(console.error);
        return;
      }

      if (recordingRuleId === null) return;
      e.preventDefault();
      e.stopPropagation();
      // 忽略长按产生的自动连发事件，避免误触清除或报错提示
      if (e.repeat) return;

      const targetRule = getRule(recordingRuleId);
      if (!targetRule) {
        recordingRuleId = null;
        syncRecordingGuard();
        syncKeyButtons();
        return;
      }

      if (e.code === "Escape") {
        recordingRuleId = null;
        syncRecordingGuard();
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
        syncRecordingGuard();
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
      syncRecordingGuard();
      saveKeyTimerRulesNow().catch(console.error);
    },
    true,
  );

  window.addEventListener(
    "keyup",
    (e) => {
      if (!recordingHotkey || keyTimerState.running) return;
      hotkeyPreviewText = formatModifierPreview(e);
      syncHotkeyButton();
    },
    true,
  );

  document.addEventListener("mousedown", (e) => {
    if (recordingHotkey && e.target !== ktHotkeyBtn) {
      recordingHotkey = false;
      hotkeyPreviewText = null;
      syncRecordingGuard();
      syncHotkeyButton();
    }
    if (recordingRuleId !== null) {
      const dom = ktRowRefs.get(recordingRuleId);
      if (dom && e.target !== dom.keyBtn) {
        recordingRuleId = null;
        syncRecordingGuard();
        syncKeyButtons();
      }
    }
  });

  return {
    applyState,
    isCollapsed: () => keyTimerCollapsed,
  };
}
