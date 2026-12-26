//! 计时按键纯状态机调度引擎：负责间隔倒计时、启停、首次触发错峰、持续按住、防卡键释放与全局热键匹配。
//!
//! 关键安全机制：
//! - 间隔/持续数值设置安全上限并用 `checked_add` 防止极值溢出导致线程池 panic；
//! - 前台模式从非前台切回游戏时提供 `300ms` 稳定缓冲期并避开物理 `Alt`/`Ctrl`/`Shift`/`Win`，
//!   避免 `Alt+Tab` 切窗瞬间误触成 `Alt+F4` 或 `Alt+Space`；
//! - 按物理键帽 / 逻辑 VK 维护抬起引用计数，避免同一按键的多条规则互相提前释放 `KeyUp`；
//! - 支持记录刚注入的前台 `vk_code`，防止热键与规则同键时误将自身触发的按键识别为停机热键。

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::models::{
    KeySendMode, KeyTimerHotkey, KeyTimerPhase, KeyTimerRowStatus, KeyTimerRule, KeyTimerState,
};

const DEFAULT_TAP_MS: u64 = 50;
const MIN_PRESS_MS: u64 = 40;
const MIN_INTERVAL_MS: u64 = 100;
pub const MAX_INTERVAL_SECS: f64 = 86_400.0;
pub const MAX_DURATION_SECS: f64 = 3_600.0;
const MAX_INTERVAL_MS: u64 = 86_400_000;
const MAX_DURATION_MS: u64 = 3_600_000;
const STAGGER_GAP_MS: u64 = 90;
const BG_HOLD_REPEAT_MS: u64 = 100;
const FOREGROUND_SETTLE_MS: u64 = 300;
const SELF_INJECT_GUARD_MS: u64 = 150;

/// 抽象键盘注入接口，便于在非 Windows 环境进行纯状态机单元测试。
pub trait KeySender {
    #[allow(clippy::too_many_arguments)]
    fn send_key(
        &mut self,
        hwnd: isize,
        mode: KeySendMode,
        vk: u16,
        scan: u16,
        extended: bool,
        key_up: bool,
        repeat: bool,
    ) -> bool;

    /// 检测指定虚拟键当前是否被用户物理按住（用于前台模式避开 `Alt`/`Ctrl`/`Shift`/`Win` 组合误触）。
    fn is_physical_modifier_held(&self, _vk: u16) -> bool {
        false
    }
}

/// 生产环境键盘发送器，底层委托给 Win32 `SendInput` / `PostMessageW`。
pub struct Win32KeySender;

impl KeySender for Win32KeySender {
    fn send_key(
        &mut self,
        hwnd: isize,
        mode: KeySendMode,
        vk: u16,
        scan: u16,
        extended: bool,
        key_up: bool,
        repeat: bool,
    ) -> bool {
        crate::win32::input::send_key_event(hwnd, mode, vk, scan, extended, key_up, repeat)
    }

    fn is_physical_modifier_held(&self, vk: u16) -> bool {
        crate::win32::input::is_vk_pressed(vk)
    }
}

/// 每个调度周期检测到的绑定目标窗口可用性状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetWindowState {
    Unbound,
    Closed,
    Minimized,
    NotForeground,
    Ready(isize),
}

#[derive(Debug, Clone, Copy)]
enum RuntimePhase {
    Disabled,
    Idle,
    PendingImmediate,
    Countdown {
        next_fire_at: Instant,
        total_ms: u64,
    },
    Holding {
        release_at: Instant,
        total_ms: u64,
        is_tap: bool,
        last_repeat_at: Instant,
    },
    Paused {
        was_pending_immediate: bool,
        saved_remaining_ms: Option<u64>,
        total_ms: u64,
    },
}

#[derive(Debug, Clone)]
struct RuleRuntime {
    rule: KeyTimerRule,
    phase: RuntimePhase,
    pressed_mode: Option<KeySendMode>,
}

fn add_millis_safe(base: Instant, ms: u64) -> Instant {
    base.checked_add(Duration::from_millis(ms)).unwrap_or(base)
}

fn logical_vk(mode: KeySendMode, vk: u16) -> u16 {
    if mode == KeySendMode::Background {
        match vk {
            0xA0 | 0xA1 => 0x10,
            0xA2 | 0xA3 => 0x11,
            0xA4 | 0xA5 => 0x12,
            other => other,
        }
    } else {
        vk
    }
}

fn modifier_group(vk: u16) -> Option<u16> {
    match vk {
        0x10 | 0xA0 | 0xA1 => Some(0x10), // Shift
        0x11 | 0xA2 | 0xA3 => Some(0x11), // Ctrl
        0x12 | 0xA4 | 0xA5 => Some(0x12), // Alt
        0x5B => Some(0x5B),               // LWin
        0x5C => Some(0x5C),               // RWin
        _ => None,
    }
}

fn normalize_hotkey(raw: Option<KeyTimerHotkey>) -> Option<KeyTimerHotkey> {
    let mut hk = raw?;
    if hk.vk_code == 0 {
        return None;
    }
    hk.label = hk.label.trim().to_string();
    // 若主键本身是修饰键（例如只按 RCtrl），避免把自身归入多余额外修饰约束
    match modifier_group(hk.vk_code) {
        Some(0x11) => hk.ctrl = false,
        Some(0x12) => hk.alt = false,
        Some(0x10) => hk.shift = false,
        _ => {}
    }
    Some(hk)
}

/// 纯热键匹配逻辑：校验主键与 `Ctrl` / `Alt` / `Shift` 修饰键状态是否精确一致。
pub fn is_hotkey_pressed(hk: &KeyTimerHotkey, is_vk_down: impl Fn(u16) -> bool) -> bool {
    if hk.vk_code == 0 || !is_vk_down(hk.vk_code) {
        return false;
    }
    let own_group = modifier_group(hk.vk_code);
    let check_mod = |required: bool, mod_vk: u16| -> bool {
        if own_group == Some(mod_vk) {
            return true;
        }
        is_vk_down(mod_vk) == required
    };
    check_mod(hk.ctrl, 0x11) && check_mod(hk.alt, 0x12) && check_mod(hk.shift, 0x10)
}

fn is_rule_runnable(rule: &KeyTimerRule) -> bool {
    rule.enabled
        && rule.vk_code != 0
        && rule.interval_secs.is_finite()
        && rule.interval_secs >= (MIN_INTERVAL_MS as f64 / 1000.0)
}

fn interval_ms(rule: &KeyTimerRule) -> u64 {
    if !rule.interval_secs.is_finite() || rule.interval_secs <= 0.0 {
        return MIN_INTERVAL_MS;
    }
    let clamped = rule.interval_secs.min(MAX_INTERVAL_SECS);
    ((clamped * 1000.0).round() as u64).clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS)
}

fn hold_duration_ms(rule: &KeyTimerRule) -> (u64, bool) {
    if !rule.duration_secs.is_finite() || rule.duration_secs <= 0.0 {
        (DEFAULT_TAP_MS, true)
    } else {
        let clamped = rule.duration_secs.min(MAX_DURATION_SECS);
        let ms = ((clamped * 1000.0).round() as u64).clamp(MIN_PRESS_MS, MAX_DURATION_MS);
        (ms, false)
    }
}

fn normalize_rules(raw: Vec<KeyTimerRule>) -> Vec<KeyTimerRule> {
    let mut seen_ids = HashSet::new();
    let mut next_id = raw.iter().map(|r| r.id).max().unwrap_or(0).max(1);
    let mut out = Vec::with_capacity(raw.len());

    for mut rule in raw {
        if rule.id == 0 || !seen_ids.insert(rule.id) {
            while seen_ids.contains(&next_id) || next_id == 0 {
                next_id = next_id.wrapping_add(1);
            }
            rule.id = next_id;
            seen_ids.insert(rule.id);
        }
        rule.name = rule.name.trim().to_string();
        rule.key_label = rule.key_label.trim().to_string();
        if !rule.interval_secs.is_finite() || rule.interval_secs < 0.0 {
            rule.interval_secs = 0.0;
        } else {
            let clamped = rule.interval_secs.min(MAX_INTERVAL_SECS);
            rule.interval_secs = (clamped * 1000.0).round() / 1000.0;
        }
        if !rule.duration_secs.is_finite() || rule.duration_secs < 0.0 {
            rule.duration_secs = 0.0;
        } else {
            let clamped = rule.duration_secs.min(MAX_DURATION_SECS);
            rule.duration_secs = (clamped * 1000.0).round() / 1000.0;
        }
        out.push(rule);
    }

    out
}

fn format_countdown(ms: u64) -> String {
    if ms >= 60_000 {
        let secs_total = (ms + 500) / 1000;
        format!("{}:{:02}", secs_total / 60, secs_total % 60)
    } else {
        let tenths = (ms + 99) / 100;
        format!("{:.1}s", tenths as f64 / 10.0)
    }
}

/// 计时按键纯状态机调度器。
#[derive(Debug)]
pub struct KeyTimerEngine {
    running: bool,
    send_mode: KeySendMode,
    hotkey: Option<KeyTimerHotkey>,
    entries: Vec<RuleRuntime>,
    active_hwnd: Option<isize>,
    last_key_down_at: Option<Instant>,
    last_injected_vk: Option<(u16, Instant)>,
    was_paused: bool,
    foreground_settle_until: Option<Instant>,
    pause_reason: Option<String>,
    last_error: Option<String>,
}

impl KeyTimerEngine {
    pub fn new(
        send_mode: KeySendMode,
        rules: Vec<KeyTimerRule>,
        hotkey: Option<KeyTimerHotkey>,
    ) -> Self {
        let normalized = normalize_rules(rules);
        let entries = normalized
            .into_iter()
            .map(|rule| {
                let phase = if is_rule_runnable(&rule) {
                    RuntimePhase::Idle
                } else {
                    RuntimePhase::Disabled
                };
                RuleRuntime {
                    rule,
                    phase,
                    pressed_mode: None,
                }
            })
            .collect();

        Self {
            running: false,
            send_mode,
            hotkey: normalize_hotkey(hotkey),
            entries,
            active_hwnd: None,
            last_key_down_at: None,
            last_injected_vk: None,
            was_paused: false,
            foreground_settle_until: None,
            pause_reason: None,
            last_error: None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn send_mode(&self) -> KeySendMode {
        self.send_mode
    }

    pub fn hotkey(&self) -> Option<KeyTimerHotkey> {
        self.hotkey.clone()
    }

    pub fn rules(&self) -> Vec<KeyTimerRule> {
        self.entries.iter().map(|e| e.rule.clone()).collect()
    }

    /// 判断指定 `vk` 是否正处于本引擎的前台按住状态或在短时间内刚被注入，
    /// 避免“规则键与全局热键设成同一个按键”时触发自锁自停。
    pub fn is_vk_recently_injected(&self, vk: u16, now: Instant) -> bool {
        if vk == 0 {
            return false;
        }
        let target_group = modifier_group(vk);
        let matches_vk = |candidate: u16| -> bool {
            candidate == vk || (target_group.is_some() && modifier_group(candidate) == target_group)
        };
        let holding_fg = self.entries.iter().any(|e| {
            e.pressed_mode == Some(KeySendMode::Foreground) && matches_vk(e.rule.vk_code)
        });
        if holding_fg {
            return true;
        }
        self.last_injected_vk.is_some_and(|(inj_vk, ts)| {
            matches_vk(inj_vk)
                && now.saturating_duration_since(ts) <= Duration::from_millis(SELF_INJECT_GUARD_MS)
        })
    }

    /// 写入非致命状态提示（例如配置文件保存回退警告），保留当前运行数据。
    pub fn set_last_error(&mut self, err: Option<String>) {
        self.last_error = err;
    }

    pub fn set_hotkey(
        &mut self,
        hotkey: Option<KeyTimerHotkey>,
    ) -> Result<Option<KeyTimerHotkey>, String> {
        if self.running {
            return Err("计时按键运行中，请先关闭启动开关再修改热键".to_string());
        }
        let normalized = normalize_hotkey(hotkey);
        self.hotkey = normalized.clone();
        self.last_error = None;
        Ok(normalized)
    }

    pub fn set_rules(&mut self, rules: Vec<KeyTimerRule>) -> Result<Vec<KeyTimerRule>, String> {
        if self.running {
            return Err("计时按键运行中，请先关闭启动开关再修改".to_string());
        }
        let normalized = normalize_rules(rules);
        self.entries = normalized
            .iter()
            .cloned()
            .map(|rule| {
                let phase = if is_rule_runnable(&rule) {
                    RuntimePhase::Idle
                } else {
                    RuntimePhase::Disabled
                };
                RuleRuntime {
                    rule,
                    phase,
                    pressed_mode: None,
                }
            })
            .collect();
        self.last_error = None;
        Ok(normalized)
    }

    pub fn set_send_mode(&mut self, mode: KeySendMode) -> Result<(), String> {
        if self.running {
            return Err("计时按键运行中，请先关闭启动开关再切换发送模式".to_string());
        }
        self.send_mode = mode;
        self.last_error = None;
        Ok(())
    }

    pub fn start(&mut self, target_hwnd: Option<isize>) -> Result<(), String> {
        if target_hwnd.is_none_or(|h| h == 0) {
            return Err("请先绑定目标游戏窗口".to_string());
        }
        if !self.entries.iter().any(|e| is_rule_runnable(&e.rule)) {
            return Err("请至少启用一条已设按键且间隔≥0.1秒的规则".to_string());
        }

        self.running = true;
        self.active_hwnd = target_hwnd;
        self.last_key_down_at = None;
        self.was_paused = false;
        self.foreground_settle_until = None;
        self.pause_reason = None;
        self.last_error = None;

        for entry in &mut self.entries {
            entry.pressed_mode = None;
            entry.phase = if is_rule_runnable(&entry.rule) {
                RuntimePhase::PendingImmediate
            } else {
                RuntimePhase::Disabled
            };
        }

        Ok(())
    }

    pub fn stop(&mut self, sender: &mut dyn KeySender, error: Option<String>) {
        self.release_all_pressed(Instant::now(), sender);
        self.running = false;
        self.active_hwnd = None;
        self.last_key_down_at = None;
        self.was_paused = false;
        self.foreground_settle_until = None;
        self.pause_reason = None;
        self.last_error = error;

        for entry in &mut self.entries {
            entry.phase = if is_rule_runnable(&entry.rule) {
                RuntimePhase::Idle
            } else {
                RuntimePhase::Disabled
            };
        }
    }

    fn release_all_pressed(&mut self, now: Instant, sender: &mut dyn KeySender) {
        let Some(hwnd) = self.active_hwnd else {
            for entry in &mut self.entries {
                entry.pressed_mode = None;
            }
            return;
        };
        let mut released_keys: HashSet<(u8, u16)> = HashSet::new();
        for entry in &mut self.entries {
            if let Some(mode) = entry.pressed_mode.take() {
                let mode_tag = match mode {
                    KeySendMode::Foreground => 0u8,
                    KeySendMode::Background => 1u8,
                };
                // 同一 (模式, 逻辑键) 若被多条规则同时按住，仅发送一次 KeyUp，防止重复抬键。
                let key_id = (mode_tag, logical_vk(mode, entry.rule.vk_code));
                if released_keys.insert(key_id)
                    && sender.send_key(
                        hwnd,
                        mode,
                        entry.rule.vk_code,
                        entry.rule.scan_code,
                        entry.rule.extended,
                        true,
                        false,
                    )
                    && mode == KeySendMode::Foreground
                {
                    self.last_injected_vk = Some((entry.rule.vk_code, now));
                }
            }
        }
    }

    /// 前台模式下检查是否有用户物理按住的修饰键（Alt/Ctrl/Shift/Win），
    /// 若存在且既不是候选规则自身、也不是本调度器正在按住的键，则推迟发送以避免合成组合热键。
    fn has_interfering_physical_modifier(&self, candidate_vk: u16, sender: &dyn KeySender) -> bool {
        if self.send_mode != KeySendMode::Foreground {
            return false;
        }
        let own_group = modifier_group(candidate_vk);
        for mod_vk in [0x12u16, 0x11, 0x10, 0x5B, 0x5C] {
            if own_group == Some(mod_vk) {
                continue;
            }
            let engine_holding = self.entries.iter().any(|e| {
                e.pressed_mode == Some(KeySendMode::Foreground)
                    && modifier_group(e.rule.vk_code) == Some(mod_vk)
            });
            if !engine_holding && sender.is_physical_modifier_held(mod_vk) {
                return true;
            }
        }
        false
    }

    pub fn tick(
        &mut self,
        now: Instant,
        win_state: TargetWindowState,
        sender: &mut dyn KeySender,
    ) {
        if !self.running {
            return;
        }

        match win_state {
            TargetWindowState::Unbound => {
                self.stop(sender, Some("目标窗口已解除绑定，计时按键已停止".to_string()));
            }
            TargetWindowState::Closed => {
                self.stop(sender, Some("目标窗口已关闭，计时按键已停止".to_string()));
            }
            TargetWindowState::Minimized | TargetWindowState::NotForeground => {
                let reason = if matches!(win_state, TargetWindowState::NotForeground) {
                    "等待游戏窗口前台"
                } else {
                    "目标窗口已最小化"
                };
                self.pause_reason = Some(reason.to_string());
                self.was_paused = true;
                self.foreground_settle_until = None;
                self.release_all_pressed(now, sender);

                for entry in &mut self.entries {
                    let iv_ms = interval_ms(&entry.rule);
                    match entry.phase {
                        RuntimePhase::PendingImmediate => {
                            entry.phase = RuntimePhase::Paused {
                                was_pending_immediate: true,
                                saved_remaining_ms: None,
                                total_ms: iv_ms,
                            };
                        }
                        RuntimePhase::Countdown {
                            next_fire_at,
                            total_ms,
                        } => {
                            let rem = next_fire_at.saturating_duration_since(now).as_millis() as u64;
                            entry.phase = RuntimePhase::Paused {
                                was_pending_immediate: false,
                                saved_remaining_ms: Some(rem),
                                total_ms,
                            };
                        }
                        RuntimePhase::Holding { .. } => {
                            entry.phase = RuntimePhase::Paused {
                                was_pending_immediate: false,
                                saved_remaining_ms: None,
                                total_ms: iv_ms,
                            };
                        }
                        RuntimePhase::Paused { .. }
                        | RuntimePhase::Idle
                        | RuntimePhase::Disabled => {}
                    }
                }
            }
            TargetWindowState::Ready(hwnd) => {
                self.active_hwnd = Some(hwnd);
                self.pause_reason = None;

                if self.was_paused {
                    self.was_paused = false;
                    // 前台模式从非前台（如 Alt+Tab）切回游戏时等待 300ms 稳定期，避开未松开的 Alt。
                    if self.send_mode == KeySendMode::Foreground {
                        self.foreground_settle_until =
                            Some(add_millis_safe(now, FOREGROUND_SETTLE_MS));
                    }
                }

                // 1. 恢复之前因切出前台或最小化而暂停的规则
                for entry in &mut self.entries {
                    if let RuntimePhase::Paused {
                        was_pending_immediate,
                        saved_remaining_ms,
                        total_ms,
                    } = entry.phase
                    {
                        entry.phase = if was_pending_immediate {
                            RuntimePhase::PendingImmediate
                        } else if let Some(rem) = saved_remaining_ms {
                            RuntimePhase::Countdown {
                                next_fire_at: add_millis_safe(now, rem),
                                total_ms,
                            }
                        } else {
                            let iv = interval_ms(&entry.rule);
                            RuntimePhase::Countdown {
                                next_fire_at: add_millis_safe(now, iv),
                                total_ms: iv,
                            }
                        };
                    }
                }

                // 2. 结束已到期的按住状态（带同键引用计数保护），或发送后台长按重复脉冲
                for i in 0..self.entries.len() {
                    if let RuntimePhase::Holding {
                        release_at,
                        is_tap,
                        last_repeat_at,
                        ..
                    } = self.entries[i].phase
                    {
                        if now >= release_at {
                            if let Some(mode) = self.entries[i].pressed_mode.take() {
                                let vk_code = self.entries[i].rule.vk_code;
                                let scan_code = self.entries[i].rule.scan_code;
                                let extended = self.entries[i].rule.extended;
                                let target_vk = logical_vk(mode, vk_code);
                                // 仅当没有其他仍在按住的规则复用同一按键时才发送 KeyUp。
                                let still_held =
                                    self.entries.iter().enumerate().any(|(j, other)| {
                                        j != i
                                            && other.pressed_mode == Some(mode)
                                            && logical_vk(mode, other.rule.vk_code) == target_vk
                                    });
                                if !still_held
                                    && sender.send_key(
                                        hwnd, mode, vk_code, scan_code, extended, true, false,
                                    )
                                    && mode == KeySendMode::Foreground
                                {
                                    self.last_injected_vk = Some((vk_code, now));
                                }
                            }
                            let iv = interval_ms(&self.entries[i].rule);
                            self.entries[i].phase = RuntimePhase::Countdown {
                                next_fire_at: add_millis_safe(now, iv),
                                total_ms: iv,
                            };
                        } else if !is_tap
                            && self.send_mode == KeySendMode::Background
                            && now.saturating_duration_since(last_repeat_at)
                                >= Duration::from_millis(BG_HOLD_REPEAT_MS)
                        {
                            let vk_code = self.entries[i].rule.vk_code;
                            let scan_code = self.entries[i].rule.scan_code;
                            let extended = self.entries[i].rule.extended;
                            if sender.send_key(
                                hwnd,
                                KeySendMode::Background,
                                vk_code,
                                scan_code,
                                extended,
                                false,
                                true,
                            ) {
                                if let RuntimePhase::Holding {
                                    last_repeat_at: ref mut rep_ts,
                                    ..
                                } = self.entries[i].phase
                                {
                                    *rep_ts = now;
                                }
                            }
                        }
                    }
                }

                // 3. 每个调度周期最多触发一条到期规则（保持 >= STAGGER_GAP_MS 错峰间隔与切窗安全校验）
                let settle_ready = self.foreground_settle_until.is_none_or(|t| now >= t);
                let stagger_ok = self.last_key_down_at.is_none_or(|t| {
                    now.saturating_duration_since(t) >= Duration::from_millis(STAGGER_GAP_MS)
                });
                if settle_ready && stagger_ok {
                    self.foreground_settle_until = None;
                    let due_idx = self
                        .entries
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, e)| {
                            if self.has_interfering_physical_modifier(e.rule.vk_code, sender) {
                                return None;
                            }
                            match e.phase {
                                RuntimePhase::PendingImmediate => Some((idx, 0u8, now)),
                                RuntimePhase::Countdown { next_fire_at, .. }
                                    if now >= next_fire_at =>
                                {
                                    Some((idx, 1u8, next_fire_at))
                                }
                                _ => None,
                            }
                        })
                        .min_by(|a, b| {
                            a.1.cmp(&b.1)
                                .then_with(|| a.2.cmp(&b.2))
                                .then_with(|| a.0.cmp(&b.0))
                        })
                        .map(|(idx, _, _)| idx);

                    if let Some(idx) = due_idx {
                        let entry = &mut self.entries[idx];
                        if sender.send_key(
                            hwnd,
                            self.send_mode,
                            entry.rule.vk_code,
                            entry.rule.scan_code,
                            entry.rule.extended,
                            false,
                            false,
                        ) {
                            entry.pressed_mode = Some(self.send_mode);
                            if self.send_mode == KeySendMode::Foreground {
                                self.last_injected_vk = Some((entry.rule.vk_code, now));
                            }
                            self.last_key_down_at = Some(now);
                            let (hold_ms, is_tap) = hold_duration_ms(&entry.rule);
                            entry.phase = RuntimePhase::Holding {
                                release_at: add_millis_safe(now, hold_ms),
                                total_ms: hold_ms,
                                is_tap,
                                last_repeat_at: now,
                            };
                        }
                    }
                }
            }
        }
    }

    pub fn snapshot(&self, now: Instant) -> KeyTimerState {
        let mut rules = Vec::with_capacity(self.entries.len());
        let mut statuses = Vec::with_capacity(self.entries.len());
        let mut active_count = 0usize;

        for entry in &self.entries {
            if is_rule_runnable(&entry.rule) {
                active_count += 1;
            }
            rules.push(entry.rule.clone());

            let row_status = match entry.phase {
                RuntimePhase::Disabled => {
                    let label = if !entry.rule.enabled {
                        "已停用"
                    } else if entry.rule.vk_code == 0 {
                        "未设按键"
                    } else {
                        "间隔无效"
                    };
                    KeyTimerRowStatus {
                        rule_id: entry.rule.id,
                        phase: KeyTimerPhase::Disabled,
                        remaining_ms: 0,
                        total_ms: 0,
                        label: label.to_string(),
                    }
                }
                RuntimePhase::Idle => KeyTimerRowStatus {
                    rule_id: entry.rule.id,
                    phase: KeyTimerPhase::Idle,
                    remaining_ms: 0,
                    total_ms: 0,
                    label: "待机".to_string(),
                },
                RuntimePhase::PendingImmediate => KeyTimerRowStatus {
                    rule_id: entry.rule.id,
                    phase: KeyTimerPhase::WaitingTrigger,
                    remaining_ms: 0,
                    total_ms: 0,
                    label: "即将触发".to_string(),
                },
                RuntimePhase::Countdown {
                    next_fire_at,
                    total_ms,
                } => {
                    let rem = next_fire_at.saturating_duration_since(now).as_millis() as u64;
                    KeyTimerRowStatus {
                        rule_id: entry.rule.id,
                        phase: KeyTimerPhase::Countdown,
                        remaining_ms: rem,
                        total_ms,
                        label: format_countdown(rem),
                    }
                }
                RuntimePhase::Holding {
                    release_at,
                    total_ms,
                    is_tap,
                    ..
                } => {
                    let rem = release_at.saturating_duration_since(now).as_millis() as u64;
                    let label = if is_tap {
                        "触发中".to_string()
                    } else {
                        format!("按住 {}", format_countdown(rem))
                    };
                    KeyTimerRowStatus {
                        rule_id: entry.rule.id,
                        phase: KeyTimerPhase::Holding,
                        remaining_ms: rem,
                        total_ms,
                        label,
                    }
                }
                RuntimePhase::Paused {
                    saved_remaining_ms,
                    total_ms,
                    ..
                } => {
                    let label = if self.send_mode == KeySendMode::Foreground
                        && self.pause_reason.as_deref() == Some("等待游戏窗口前台")
                    {
                        "待前台"
                    } else {
                        "已暂停"
                    };
                    KeyTimerRowStatus {
                        rule_id: entry.rule.id,
                        phase: KeyTimerPhase::Paused,
                        remaining_ms: saved_remaining_ms.unwrap_or(0),
                        total_ms,
                        label: label.to_string(),
                    }
                }
            };

            statuses.push(row_status);
        }

        KeyTimerState {
            running: self.running,
            send_mode: self.send_mode,
            hotkey: self.hotkey.clone(),
            rules,
            statuses,
            active_count,
            pause_reason: self.pause_reason.clone(),
            last_error: self.last_error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MockKeySender {
        events: Vec<(isize, KeySendMode, u16, bool, bool)>,
        held_modifiers: HashSet<u16>,
    }

    impl KeySender for MockKeySender {
        fn send_key(
            &mut self,
            hwnd: isize,
            mode: KeySendMode,
            vk: u16,
            _scan: u16,
            _extended: bool,
            key_up: bool,
            repeat: bool,
        ) -> bool {
            self.events.push((hwnd, mode, vk, key_up, repeat));
            true
        }

        fn is_physical_modifier_held(&self, vk: u16) -> bool {
            self.held_modifiers.contains(&vk)
        }
    }

    fn rule(id: u64, enabled: bool, vk: u16, interval_secs: f64, duration_secs: f64) -> KeyTimerRule {
        KeyTimerRule {
            id,
            enabled,
            name: format!("Skill{id}"),
            key_label: format!("F{id}"),
            vk_code: vk,
            scan_code: 0x3A + id as u16,
            extended: false,
            interval_secs,
            duration_secs,
        }
    }

    #[test]
    fn start_validation_and_running_lock_checks() {
        let mut engine = KeyTimerEngine::new(
            KeySendMode::Foreground,
            vec![rule(1, false, 0x70, 5.0, 0.0)],
            None,
        );
        assert!(engine.start(None).is_err());
        assert!(engine.start(Some(100)).is_err());

        let updated = engine
            .set_rules(vec![rule(1, true, 0x70, 5.0, 0.0)])
            .expect("should update while stopped");
        assert_eq!(updated.len(), 1);
        engine.start(Some(100)).expect("valid rule should start");
        assert!(engine.is_running());

        assert!(engine.set_rules(Vec::new()).is_err());
        assert!(engine.set_send_mode(KeySendMode::Background).is_err());
        assert!(engine.set_hotkey(None).is_err());

        let mut sender = MockKeySender::default();
        engine.stop(&mut sender, None);
        assert!(!engine.is_running());
    }

    #[test]
    fn hotkey_matching_and_self_injection_guard() {
        let single_f8 = KeyTimerHotkey {
            label: "F8".to_string(),
            vk_code: 0x77,
            ctrl: false,
            alt: false,
            shift: false,
        };
        assert!(is_hotkey_pressed(&single_f8, |vk| vk == 0x77));
        assert!(!is_hotkey_pressed(&single_f8, |vk| vk == 0x77 || vk == 0x11));

        let combo_ctrl_f8 = KeyTimerHotkey {
            label: "Ctrl + F8".to_string(),
            vk_code: 0x77,
            ctrl: true,
            alt: false,
            shift: false,
        };
        assert!(is_hotkey_pressed(&combo_ctrl_f8, |vk| vk == 0x77 || vk == 0x11));
        assert!(!is_hotkey_pressed(&combo_ctrl_f8, |vk| vk == 0x77));
        assert!(!is_hotkey_pressed(&combo_ctrl_f8, |vk| vk == 0x77 || vk == 0x11 || vk == 0x12));

        let t0 = Instant::now();
        let mut sender = MockKeySender::default();
        let mut engine = KeyTimerEngine::new(
            KeySendMode::Foreground,
            vec![rule(1, true, 0x70, 5.0, 0.0)],
            Some(KeyTimerHotkey {
                label: "F1".to_string(),
                vk_code: 0x70,
                ctrl: false,
                alt: false,
                shift: false,
            }),
        );
        engine.start(Some(42)).unwrap();
        engine.tick(t0, TargetWindowState::Ready(42), &mut sender);
        assert!(engine.is_vk_recently_injected(0x70, t0));
        assert!(engine.is_vk_recently_injected(0x70, t0 + Duration::from_millis(40)));
        engine.tick(t0 + Duration::from_millis(50), TargetWindowState::Ready(42), &mut sender);
        assert!(engine.is_vk_recently_injected(0x70, t0 + Duration::from_millis(120)));
        assert!(!engine.is_vk_recently_injected(0x70, t0 + Duration::from_millis(300)));
    }

    #[test]
    fn triggers_immediately_with_stagger_and_handles_tap_and_hold() {
        let t0 = Instant::now();
        let mut sender = MockKeySender::default();
        let mut engine = KeyTimerEngine::new(
            KeySendMode::Foreground,
            vec![
                rule(1, true, 0x70, 2.0, 0.0),  // 50ms tap, 2s interval
                rule(2, true, 0x71, 3.0, 1.5),  // 1.5s hold, 3s interval
            ],
            None,
        );
        engine.start(Some(42)).unwrap();

        // t=0ms: rule 1 fires down; rule 2 waits for stagger gap
        engine.tick(t0, TargetWindowState::Ready(42), &mut sender);
        assert_eq!(
            sender.events,
            vec![(42, KeySendMode::Foreground, 0x70, false, false)]
        );

        // t=50ms: rule 1 releases; stagger < 90ms so rule 2 hasn't fired yet
        let t50 = t0 + Duration::from_millis(50);
        engine.tick(t50, TargetWindowState::Ready(42), &mut sender);
        assert_eq!(sender.events.len(), 2);
        assert_eq!(sender.events[1], (42, KeySendMode::Foreground, 0x70, true, false));

        // t=100ms: stagger >= 90ms -> rule 2 fires down
        let t100 = t0 + Duration::from_millis(100);
        engine.tick(t100, TargetWindowState::Ready(42), &mut sender);
        assert_eq!(sender.events.len(), 3);
        assert_eq!(sender.events[2], (42, KeySendMode::Foreground, 0x71, false, false));

        // t=1550ms: before 1.5s hold completes (started at 100ms -> releases at 1600ms)
        let t1550 = t0 + Duration::from_millis(1550);
        engine.tick(t1550, TargetWindowState::Ready(42), &mut sender);
        let snap = engine.snapshot(t1550);
        assert_eq!(snap.statuses[1].phase, KeyTimerPhase::Holding);
        assert!(snap.statuses[1].label.starts_with("按住 "));

        // t=1600ms: rule 2 releases and starts 3s countdown
        let t1600 = t0 + Duration::from_millis(1600);
        engine.tick(t1600, TargetWindowState::Ready(42), &mut sender);
        assert_eq!(sender.events.len(), 4);
        assert_eq!(sender.events[3], (42, KeySendMode::Foreground, 0x71, true, false));
        assert_eq!(engine.snapshot(t1600).statuses[1].phase, KeyTimerPhase::Countdown);

        // t=2050ms: rule 1 countdown (50ms + 2000ms) fires again
        let t2050 = t0 + Duration::from_millis(2050);
        engine.tick(t2050, TargetWindowState::Ready(42), &mut sender);
        assert_eq!(sender.events.len(), 5);
        assert_eq!(sender.events[4], (42, KeySendMode::Foreground, 0x70, false, false));
    }

    #[test]
    fn foreground_waits_settle_period_and_releases_held_keys_on_focus_loss_or_close() {
        let t0 = Instant::now();
        let mut sender = MockKeySender::default();
        let mut engine = KeyTimerEngine::new(
            KeySendMode::Foreground,
            vec![rule(1, true, 0x70, 5.0, 2.0)],
            None,
        );
        engine.start(Some(77)).unwrap();

        // 启动时游戏未在前台 -> 进入暂停等待前台，不发送任何按键
        engine.tick(t0, TargetWindowState::NotForeground, &mut sender);
        assert!(sender.events.is_empty());
        let s1 = engine.snapshot(t0);
        assert_eq!(s1.statuses[0].phase, KeyTimerPhase::Paused);
        assert_eq!(s1.statuses[0].label, "待前台");

        // 切入前台瞬间（0ms）需等待 300ms 切窗稳定期（防止误触 Alt+F4）
        let t1 = t0 + Duration::from_millis(500);
        engine.tick(t1, TargetWindowState::Ready(77), &mut sender);
        assert!(sender.events.is_empty());

        let t_before_settle = t1 + Duration::from_millis(250);
        engine.tick(t_before_settle, TargetWindowState::Ready(77), &mut sender);
        assert!(sender.events.is_empty());

        // 满 300ms 后安全发送 KeyDown
        let t_settled = t1 + Duration::from_millis(300);
        engine.tick(t_settled, TargetWindowState::Ready(77), &mut sender);
        assert_eq!(
            sender.events,
            vec![(77, KeySendMode::Foreground, 0x70, false, false)]
        );

        // 按住途中 Alt+Tab 切出 -> 立即发送 KeyUp 防卡键
        let t2 = t_settled + Duration::from_millis(200);
        engine.tick(t2, TargetWindowState::NotForeground, &mut sender);
        assert_eq!(sender.events.len(), 2);
        assert_eq!(sender.events[1], (77, KeySendMode::Foreground, 0x70, true, false));

        // 窗口关闭 -> 安全停止并报告原因
        let t3 = t2 + Duration::from_millis(200);
        engine.tick(t3, TargetWindowState::Closed, &mut sender);
        assert!(!engine.is_running());
        assert!(engine.snapshot(t3).last_error.is_some());
    }

    #[test]
    fn extreme_interval_and_duration_values_are_clamped_without_panic() {
        let mut sender = MockKeySender::default();
        let rules = vec![
            rule(1, true, 0x70, 1e20, 1e15),
            rule(2, true, 0x71, f64::INFINITY, f64::NAN),
            rule(3, true, 0x72, -50.0, -1.0),
        ];
        let mut engine = KeyTimerEngine::new(KeySendMode::Foreground, rules, None);
        let normalized = engine.rules();
        assert_eq!(normalized[0].interval_secs, MAX_INTERVAL_SECS);
        assert_eq!(normalized[0].duration_secs, MAX_DURATION_SECS);
        assert_eq!(normalized[1].interval_secs, 0.0);
        assert_eq!(normalized[1].duration_secs, 0.0);
        assert_eq!(normalized[2].interval_secs, 0.0);
        assert_eq!(normalized[2].duration_secs, 0.0);

        engine.start(Some(99)).unwrap();
        let t0 = Instant::now();
        engine.tick(t0, TargetWindowState::Ready(99), &mut sender);
        assert_eq!(sender.events.len(), 1);
        let snap = engine.snapshot(t0);
        assert_eq!(snap.statuses[0].total_ms, MAX_DURATION_MS);
    }

    #[test]
    fn foreground_defers_trigger_while_physical_alt_is_held() {
        let t0 = Instant::now();
        let mut sender = MockKeySender::default();
        sender.held_modifiers.insert(0x12); // 用户正按住物理 Alt

        let mut engine = KeyTimerEngine::new(
            KeySendMode::Foreground,
            vec![rule(1, true, 0x73, 5.0, 0.0)], // F4
            None,
        );
        engine.start(Some(55)).unwrap();

        // 只要物理 Alt 仍被按住，绝不触发 F4（避免 Alt+F4 关闭游戏）
        engine.tick(t0, TargetWindowState::Ready(55), &mut sender);
        assert!(sender.events.is_empty());

        // 用户松开 Alt 后下一轮立即安全触发 F4
        sender.held_modifiers.clear();
        let t1 = t0 + Duration::from_millis(50);
        engine.tick(t1, TargetWindowState::Ready(55), &mut sender);
        assert_eq!(
            sender.events,
            vec![(55, KeySendMode::Foreground, 0x73, false, false)]
        );
    }

    #[test]
    fn same_vk_rules_share_hold_without_premature_keyup() {
        let t0 = Instant::now();
        let mut sender = MockKeySender::default();
        // 规则 1：F1 每 0.6s 短按（下次触发 1300ms）；规则 2：同一 F1 每 5s 按住 1.0s（100..1100ms）
        let mut engine = KeyTimerEngine::new(
            KeySendMode::Foreground,
            vec![
                rule(1, true, 0x70, 0.6, 0.0),
                rule(2, true, 0x70, 5.0, 1.0),
            ],
            None,
        );
        engine.start(Some(88)).unwrap();

        // t=0ms: rule 1 down; t=50ms: rule 1 up (rule 2 尚未按下)
        engine.tick(t0, TargetWindowState::Ready(88), &mut sender);
        let t50 = t0 + Duration::from_millis(50);
        engine.tick(t50, TargetWindowState::Ready(88), &mut sender);
        assert_eq!(sender.events.len(), 2);
        assert!(sender.events[1].3); // KeyUp

        // t=100ms: rule 2 down (持续至 1100ms)
        let t100 = t0 + Duration::from_millis(100);
        engine.tick(t100, TargetWindowState::Ready(88), &mut sender);
        assert_eq!(sender.events.len(), 3);
        assert!(!sender.events[2].3); // KeyDown

        // t=650ms: rule 1 再次触发；t=700ms: rule 1 结束短按，但因 rule 2 仍在按住 F1，不应提前抬键
        let t650 = t0 + Duration::from_millis(650);
        engine.tick(t650, TargetWindowState::Ready(88), &mut sender);
        let t700 = t0 + Duration::from_millis(700);
        engine.tick(t700, TargetWindowState::Ready(88), &mut sender);
        assert_eq!(sender.events.len(), 4);
        assert!(
            !sender.events[3..].iter().any(|e| e.3),
            "should not emit KeyUp while sibling rule still holds F1"
        );

        // t=1100ms: rule 2 到期释放（且 rule 1 下次触发为 1300ms 尚未到期），此时发出唯一一次 KeyUp
        let t1100 = t0 + Duration::from_millis(1100);
        engine.tick(t1100, TargetWindowState::Ready(88), &mut sender);
        assert_eq!(sender.events.len(), 5);
        assert_eq!(
            sender.events[4],
            (88, KeySendMode::Foreground, 0x70, true, false)
        );
    }
}
