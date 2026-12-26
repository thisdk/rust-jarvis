//! 双通道提示音控制器：喇叭 20 秒循环报警拥有高优先级，可打断并屏蔽同时到达的 2 秒聊天提示音。
//!
//! 内部采用单个常驻 `Condvar` 定时线程管理自动停音，避免每次响铃都新建 OS 线程与 150ms 空转轮询。

use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MEGAPHONE_WAV_BYTES: &[u8] = include_bytes!("../sounds/megaphone_firework.wav");
const CHAT_WAV_BYTES: &[u8] = include_bytes!("../sounds/chat_message.wav");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlarmKind {
    Megaphone,
    Chat,
}

impl AlarmKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Megaphone => "megaphone",
            Self::Chat => "chat",
        }
    }
}

/// 将标准 PCM WAV 字节按小端序对齐为 `u16` 字切片，供 Win32 `PlaySoundW(..., SND_MEMORY)` 使用。
pub fn wav_bytes_to_aligned_words(bytes: &[u8]) -> Vec<u16> {
    let mut words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    if bytes.len() % 2 == 1 {
        words.push(u16::from_le_bytes([bytes[bytes.len() - 1], 0]));
    }
    words
}

fn megaphone_wav_words() -> &'static Vec<u16> {
    static WAV_DATA: OnceLock<Vec<u16>> = OnceLock::new();
    WAV_DATA.get_or_init(|| wav_bytes_to_aligned_words(MEGAPHONE_WAV_BYTES))
}

fn chat_chime_wav_words() -> &'static Vec<u16> {
    static WAV_DATA: OnceLock<Vec<u16>> = OnceLock::new();
    WAV_DATA.get_or_init(|| wav_bytes_to_aligned_words(CHAT_WAV_BYTES))
}

#[derive(Debug, Default)]
struct AlarmInner {
    generation: u64,
    kind: Option<AlarmKind>,
    deadline: Option<Instant>,
    worker_started: bool,
    shutdown: bool,
}

/// 线程安全的双优先级音频控制器，内部复用单一后台定时器线程负责到点自动静音。
#[derive(Debug)]
pub struct AlarmController {
    shared: Arc<(Mutex<AlarmInner>, Condvar)>,
}

impl Default for AlarmController {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AlarmController {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.shutdown = true;
        cvar.notify_all();
    }
}

impl AlarmController {
    pub fn new() -> Self {
        Self {
            shared: Arc::new((Mutex::new(AlarmInner::default()), Condvar::new())),
        }
    }

    pub fn is_ringing(&self) -> bool {
        self.active_kind().is_some()
    }

    pub fn active_kind(&self) -> Option<AlarmKind> {
        let (lock, _) = &*self.shared;
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.kind
    }

    pub fn trigger_megaphone_20s(&self) {
        self.start_alarm(AlarmKind::Megaphone, Duration::from_secs(20), true);
    }

    pub fn trigger_chat_2s(&self) {
        // chat_message.wav 时长约 1.94 秒，留出 2.3 秒窗口以防音频设备冷启动截断尾音。
        self.start_alarm(AlarmKind::Chat, Duration::from_millis(2300), false);
    }

    fn start_alarm(&self, kind: AlarmKind, duration: Duration, looped: bool) {
        let should_spawn = {
            let (lock, cvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if kind == AlarmKind::Chat && guard.kind == Some(AlarmKind::Megaphone) {
                return;
            }
            guard.generation = guard.generation.wrapping_add(1);
            guard.kind = Some(kind);
            guard.deadline = Instant::now().checked_add(duration);
            let spawn = !guard.worker_started;
            if spawn {
                guard.worker_started = true;
            }
            cvar.notify_all();
            spawn
        };

        if should_spawn {
            spawn_alarm_timer_worker(self.shared.clone());
        }

        play_native_sound(kind, looped);
    }

    pub fn stop(&self) {
        let was_active = {
            let (lock, cvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let active = guard.kind.is_some();
            guard.generation = guard.generation.wrapping_add(1);
            guard.kind = None;
            guard.deadline = None;
            cvar.notify_all();
            active
        };
        if was_active {
            purge_native_sound();
        } else {
            // 即便状态已归零仍调用一次静音，确保外部中断状态与系统音频通道严格一致。
            purge_native_sound();
        }
    }

    pub fn stop_kind(&self, target: AlarmKind) {
        let should_purge = {
            let (lock, cvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if guard.kind == Some(target) {
                guard.generation = guard.generation.wrapping_add(1);
                guard.kind = None;
                guard.deadline = None;
                cvar.notify_all();
                true
            } else {
                false
            }
        };
        if should_purge {
            purge_native_sound();
        }
    }
}

fn spawn_alarm_timer_worker(shared: Arc<(Mutex<AlarmInner>, Condvar)>) {
    std::thread::spawn(move || {
        let (lock, cvar) = &*shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());

        loop {
            if guard.shutdown {
                return;
            }

            match (guard.kind, guard.deadline) {
                (Some(_), Some(deadline)) => {
                    let now = Instant::now();
                    if now >= deadline {
                        guard.kind = None;
                        guard.deadline = None;
                        guard.generation = guard.generation.wrapping_add(1);
                        // 必须先释放互斥锁再调用 Win32 停音 API，防止设备调用阻塞状态查询。
                        drop(guard);
                        purge_native_sound();
                        guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    } else {
                        let wait_dur = deadline.saturating_duration_since(now);
                        let (next_guard, _) = cvar
                            .wait_timeout(guard, wait_dur)
                            .unwrap_or_else(|e| e.into_inner());
                        guard = next_guard;
                    }
                }
                _ => {
                    guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    });
}

fn play_native_sound(kind: AlarmKind, looped: bool) {
    let words = match kind {
        AlarmKind::Megaphone => megaphone_wav_words(),
        AlarmKind::Chat => chat_chime_wav_words(),
    };
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Media::Audio::{
            PlaySoundW, SND_ASYNC, SND_LOOP, SND_MEMORY, SND_NODEFAULT,
        };

        let mut flags = SND_MEMORY | SND_ASYNC | SND_NODEFAULT;
        if looped {
            flags |= SND_LOOP;
        }
        unsafe {
            let _ = PlaySoundW(PCWSTR(words.as_ptr()), None, flags);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (words, looped);
    }
}

fn purge_native_sound() {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Media::Audio::{PlaySoundW, SND_PURGE};

        unsafe {
            let _ = PlaySoundW(PCWSTR::null(), None, SND_PURGE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid_pcm_wav(bytes: &[u8], expected_sr: u32, min_secs: f32, max_secs: f32) {
        assert!(bytes.len() > 44);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        let fmt_size = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        let audio_format = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
        let channels = u16::from_le_bytes(bytes[22..24].try_into().unwrap());
        let sample_rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        let bits_per_sample = u16::from_le_bytes(bytes[34..36].try_into().unwrap());
        assert_eq!(fmt_size, 16);
        assert_eq!(audio_format, 1); // PCM
        assert_eq!(channels, 1); // Mono
        assert_eq!(sample_rate, expected_sr);
        assert_eq!(bits_per_sample, 16);
        assert_eq!(&bytes[36..40], b"data");

        let data_bytes = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        assert_eq!(bytes.len(), 44 + data_bytes);
        let dur = (data_bytes as f32 / 2.0) / sample_rate as f32;
        assert!(
            (min_secs..=max_secs).contains(&dur),
            "unexpected wav duration: {dur:.3}s"
        );

        let has_signal = bytes[44..]
            .chunks_exact(2)
            .any(|pair| i16::from_le_bytes([pair[0], pair[1]]).abs() > 500);
        assert!(has_signal, "embedded wav appears silent");

        let words = wav_bytes_to_aligned_words(bytes);
        assert_eq!(words.len() * 2, bytes.len());
        assert_eq!(words[0], u16::from_le_bytes([b'R', b'I']));
    }

    #[test]
    fn embedded_megaphone_wav_is_valid_pcm() {
        assert_valid_pcm_wav(MEGAPHONE_WAV_BYTES, 16_000, 4.0, 5.0);
    }

    #[test]
    fn embedded_chat_wav_and_priority_are_valid() {
        assert_valid_pcm_wav(CHAT_WAV_BYTES, 16_000, 1.5, 2.5);

        let controller = AlarmController::new();
        controller.trigger_megaphone_20s();
        assert_eq!(controller.active_kind(), Some(AlarmKind::Megaphone));

        // 聊天提示音不得打断正在播放的喇叭报警
        controller.trigger_chat_2s();
        assert_eq!(controller.active_kind(), Some(AlarmKind::Megaphone));

        // 按类型停音隔离：停用 Chat 不应中止 Megaphone
        controller.stop_kind(AlarmKind::Chat);
        assert_eq!(controller.active_kind(), Some(AlarmKind::Megaphone));
        controller.stop_kind(AlarmKind::Megaphone);
        assert_eq!(controller.active_kind(), None);

        // 高优先级喇叭允许打断聊天提示音
        controller.trigger_chat_2s();
        assert_eq!(controller.active_kind(), Some(AlarmKind::Chat));
        controller.trigger_megaphone_20s();
        assert_eq!(controller.active_kind(), Some(AlarmKind::Megaphone));
        controller.stop();
        assert_eq!(controller.active_kind(), None);
    }

    #[test]
    fn alarm_auto_expires_via_condvar_worker() {
        let controller = AlarmController::new();
        controller.start_alarm(AlarmKind::Chat, Duration::from_millis(45), false);
        assert_eq!(controller.active_kind(), Some(AlarmKind::Chat));

        let wait_start = Instant::now();
        while controller.active_kind().is_some() && wait_start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(controller.active_kind(), None);
    }
}
