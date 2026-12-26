use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::models::{
    KeySendMode, KeyTimerPhase, KeyTimerRowStatus, KeyTimerRule, KeyTimerState,
};

const DEFAULT_TAP_MS: u64 = 50;
const MIN_PRESS_MS: u64 = 40;
const MIN_INTERVAL_MS: u64 = 100;
const STAGGER_GAP_MS: u64 = 90;
const BG_HOLD_REPEAT_MS: u64 = 100;

/// Abstracts keyboard event dispatch so scheduler logic can be thoroughly unit-tested off-Windows.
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
}

/// Production keyboard sender backed by Win32 `SendInput` / `PostMessageW`.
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
}

/// Current eligibility of the bound target window on each scheduler tick.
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

fn is_rule_runnable(rule: &KeyTimerRule) -> bool {
    rule.enabled
        && rule.vk_code != 0
        && rule.interval_secs.is_finite()
        && rule.interval_secs >= (MIN_INTERVAL_MS as f64 / 1000.0)
}

fn interval_ms(rule: &KeyTimerRule) -> u64 {
    if !rule.interval_secs.is_finite() {
        return MIN_INTERVAL_MS;
    }
    ((rule.interval_secs * 1000.0).round() as u64).max(MIN_INTERVAL_MS)
}

fn hold_duration_ms(rule: &KeyTimerRule) -> (u64, bool) {
    if !rule.duration_secs.is_finite() || rule.duration_secs <= 0.0 {
        (DEFAULT_TAP_MS, true)
    } else {
        let ms = (rule.duration_secs * 1000.0).round() as u64;
        (ms.max(MIN_PRESS_MS), false)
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
            rule.interval_secs = (rule.interval_secs * 1000.0).round() / 1000.0;
        }
        if !rule.duration_secs.is_finite() || rule.duration_secs < 0.0 {
            rule.duration_secs = 0.0;
        } else {
            rule.duration_secs = (rule.duration_secs * 1000.0).round() / 1000.0;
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

/// Pure state-machine scheduler for timed key presses with foreground/background dispatch,
/// immediate initial trigger, multi-key stagger, and anti-stuck-key cleanup.
#[derive(Debug)]
pub struct KeyTimerEngine {
    running: bool,
    send_mode: KeySendMode,
    entries: Vec<RuleRuntime>,
    active_hwnd: Option<isize>,
    last_key_down_at: Option<Instant>,
    pause_reason: Option<String>,
    last_error: Option<String>,
}

impl KeyTimerEngine {
    pub fn new(send_mode: KeySendMode, rules: Vec<KeyTimerRule>) -> Self {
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
            entries,
            active_hwnd: None,
            last_key_down_at: None,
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

    pub fn rules(&self) -> Vec<KeyTimerRule> {
        self.entries.iter().map(|e| e.rule.clone()).collect()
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
        self.release_all_pressed(sender);
        self.running = false;
        self.active_hwnd = None;
        self.last_key_down_at = None;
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

    fn release_all_pressed(&mut self, sender: &mut dyn KeySender) {
        let Some(hwnd) = self.active_hwnd else {
            for entry in &mut self.entries {
                entry.pressed_mode = None;
            }
            return;
        };
        for entry in &mut self.entries {
            if let Some(mode) = entry.pressed_mode.take() {
                sender.send_key(
                    hwnd,
                    mode,
                    entry.rule.vk_code,
                    entry.rule.scan_code,
                    entry.rule.extended,
                    true,
                    false,
                );
            }
        }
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
                self.release_all_pressed(sender);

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

                // 1. Resume paused entries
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
                                next_fire_at: now + Duration::from_millis(rem),
                                total_ms,
                            }
                        } else {
                            let iv = interval_ms(&entry.rule);
                            RuntimePhase::Countdown {
                                next_fire_at: now + Duration::from_millis(iv),
                                total_ms: iv,
                            }
                        };
                    }
                }

                // 2. Complete finished holds or emit background key repeat
                for entry in &mut self.entries {
                    if let RuntimePhase::Holding {
                        release_at,
                        is_tap,
                        last_repeat_at,
                        ..
                    } = entry.phase
                    {
                        if now >= release_at {
                            if let Some(mode) = entry.pressed_mode.take() {
                                sender.send_key(
                                    hwnd,
                                    mode,
                                    entry.rule.vk_code,
                                    entry.rule.scan_code,
                                    entry.rule.extended,
                                    true,
                                    false,
                                );
                            }
                            let iv = interval_ms(&entry.rule);
                            entry.phase = RuntimePhase::Countdown {
                                next_fire_at: now + Duration::from_millis(iv),
                                total_ms: iv,
                            };
                        } else if !is_tap
                            && self.send_mode == KeySendMode::Background
                            && now.saturating_duration_since(last_repeat_at)
                                >= Duration::from_millis(BG_HOLD_REPEAT_MS)
                        {
                            if sender.send_key(
                                hwnd,
                                KeySendMode::Background,
                                entry.rule.vk_code,
                                entry.rule.scan_code,
                                entry.rule.extended,
                                false,
                                true,
                            ) {
                                if let RuntimePhase::Holding {
                                    last_repeat_at: ref mut rep_ts,
                                    ..
                                } = entry.phase
                                {
                                    *rep_ts = now;
                                }
                            }
                        }
                    }
                }

                // 3. Fire at most one due entry per tick with >= STAGGER_GAP_MS separation
                let stagger_ok = self.last_key_down_at.is_none_or(|t| {
                    now.saturating_duration_since(t) >= Duration::from_millis(STAGGER_GAP_MS)
                });
                if stagger_ok {
                    let due_idx = self
                        .entries
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, e)| match e.phase {
                            RuntimePhase::PendingImmediate => Some((idx, 0u8, now)),
                            RuntimePhase::Countdown { next_fire_at, .. }
                                if now >= next_fire_at =>
                            {
                                Some((idx, 1u8, next_fire_at))
                            }
                            _ => None,
                        })
                        .min_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)).then_with(|| a.0.cmp(&b.0)))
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
                            self.last_key_down_at = Some(now);
                            let (hold_ms, is_tap) = hold_duration_ms(&entry.rule);
                            entry.phase = RuntimePhase::Holding {
                                release_at: now + Duration::from_millis(hold_ms),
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

        let mut sender = MockKeySender::default();
        engine.stop(&mut sender, None);
        assert!(!engine.is_running());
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
    fn foreground_waits_to_fire_and_releases_held_keys_on_focus_loss_or_close() {
        let t0 = Instant::now();
        let mut sender = MockKeySender::default();
        let mut engine = KeyTimerEngine::new(
            KeySendMode::Foreground,
            vec![rule(1, true, 0x70, 5.0, 2.0)],
        );
        engine.start(Some(77)).unwrap();

        // Game not in foreground at startup -> paused as WaitingTrigger without sending key
        engine.tick(t0, TargetWindowState::NotForeground, &mut sender);
        assert!(sender.events.is_empty());
        let s1 = engine.snapshot(t0);
        assert_eq!(s1.statuses[0].phase, KeyTimerPhase::Paused);
        assert_eq!(s1.statuses[0].label, "待前台");

        // Switch into foreground -> fires immediately!
        let t1 = t0 + Duration::from_millis(500);
        engine.tick(t1, TargetWindowState::Ready(77), &mut sender);
        assert_eq!(
            sender.events,
            vec![(77, KeySendMode::Foreground, 0x70, false, false)]
        );

        // Alt-tab out mid-hold -> immediately sends KeyUp to prevent stuck key
        let t2 = t1 + Duration::from_millis(200);
        engine.tick(t2, TargetWindowState::NotForeground, &mut sender);
        assert_eq!(sender.events.len(), 2);
        assert_eq!(sender.events[1], (77, KeySendMode::Foreground, 0x70, true, false));

        // Window closes -> stops cleanly
        let t3 = t2 + Duration::from_millis(200);
        engine.tick(t3, TargetWindowState::Closed, &mut sender);
        assert!(!engine.is_running());
        assert!(engine.snapshot(t3).last_error.is_some());
    }
}
