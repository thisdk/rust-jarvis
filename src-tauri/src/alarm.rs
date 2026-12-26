use std::sync::{Arc, Mutex, OnceLock};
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

/// Packs a standard PCM WAV byte slice into 2-byte-aligned `u16` words (padding an odd trailing
/// byte with 0) for Win32 `PlaySoundW(..., SND_MEMORY | SND_ASYNC)`.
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
}

/// Thread-safe dual-tone audio controller where high-priority 20s megaphone alerts
/// always take precedence over 2s chat chimes.
#[derive(Debug, Default)]
pub struct AlarmController {
    inner: Arc<Mutex<AlarmInner>>,
}

impl AlarmController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_ringing(&self) -> bool {
        self.active_kind().is_some()
    }

    pub fn active_kind(&self) -> Option<AlarmKind> {
        self.inner.lock().ok().and_then(|g| g.kind)
    }

    pub fn trigger_megaphone_20s(&self) {
        self.start_alarm(AlarmKind::Megaphone, Duration::from_secs(20), true);
    }

    pub fn trigger_chat_2s(&self) {
        // chat_message.wav is ~1.94s; keep 2.3s window so audio device startup never clips the tail.
        self.start_alarm(AlarmKind::Chat, Duration::from_millis(2300), false);
    }

    fn start_alarm(&self, kind: AlarmKind, duration: Duration, looped: bool) {
        let gen = {
            let mut guard = self.inner.lock().unwrap();
            if kind == AlarmKind::Chat && guard.kind == Some(AlarmKind::Megaphone) {
                return;
            }
            guard.generation = guard.generation.wrapping_add(1);
            guard.kind = Some(kind);
            guard.generation
        };

        play_native_sound(kind, looped);

        let inner_ref = self.inner.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            while started.elapsed() < duration {
                let active = inner_ref
                    .lock()
                    .map(|g| g.generation == gen && g.kind.is_some())
                    .unwrap_or(false);
                if !active {
                    return;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            let should_purge = inner_ref
                .lock()
                .map(|mut g| {
                    if g.generation == gen {
                        g.kind = None;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if should_purge {
                purge_native_sound();
            }
        });
    }

    pub fn stop(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.generation = guard.generation.wrapping_add(1);
            guard.kind = None;
        }
        purge_native_sound();
    }

    pub fn stop_kind(&self, target: AlarmKind) {
        let should_purge = self
            .inner
            .lock()
            .map(|mut g| {
                if g.kind == Some(target) {
                    g.generation = g.generation.wrapping_add(1);
                    g.kind = None;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if should_purge {
            purge_native_sound();
        }
    }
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

        // Chat chime must NOT preempt an active megaphone alarm
        controller.trigger_chat_2s();
        assert_eq!(controller.active_kind(), Some(AlarmKind::Megaphone));

        // Stopping Chat should NOT cancel Megaphone; stopping Megaphone clears it
        controller.stop_kind(AlarmKind::Chat);
        assert_eq!(controller.active_kind(), Some(AlarmKind::Megaphone));
        controller.stop_kind(AlarmKind::Megaphone);
        assert_eq!(controller.active_kind(), None);

        // Megaphone CAN preempt an active Chat chime
        controller.trigger_chat_2s();
        assert_eq!(controller.active_kind(), Some(AlarmKind::Chat));
        controller.trigger_megaphone_20s();
        assert_eq!(controller.active_kind(), Some(AlarmKind::Megaphone));
        controller.stop();
        assert_eq!(controller.active_kind(), None);
    }
}
