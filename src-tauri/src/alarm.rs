use std::f32::consts::TAU;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const SAMPLE_RATE: u32 = 44_100;
const MEGAPHONE_CYCLE_SAMPLES: usize = 44_100; // 1.0s loopable cycle: "嘀-嘀-嘀"
const CHAT_CHIME_SAMPLES: usize = 88_200; // 2.0s one-shot chime: "叮—咚 ... 叮—咚"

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

fn build_pcm_wav_words(sample_count: usize, sample_at: impl Fn(usize) -> i16) -> Vec<u16> {
    let data_bytes = (sample_count * 2) as u32;
    let riff_chunk_size = 36 + data_bytes;

    let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&riff_chunk_size.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // Mono
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());

    for idx in 0..sample_count {
        bytes.extend_from_slice(&sample_at(idx).to_le_bytes());
    }

    bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect()
}

/// Synthesizes a 1-second 16-bit mono PCM WAV ("嘀嘀嘀" triple beep) packed as `u16` words
/// so it is 2-byte aligned for Win32 `PlaySoundW(..., SND_MEMORY | SND_ASYNC | SND_LOOP)`.
pub fn build_di_di_di_wav_words() -> Vec<u16> {
    let pulses: [(usize, usize); 3] = [(0, 4_410), (7_056, 11_466), (14_112, 18_522)];
    let fade_samples = 352.0f32;

    build_pcm_wav_words(MEGAPHONE_CYCLE_SAMPLES, |idx| {
        let mut env = 0.0f32;
        for &(start, end) in &pulses {
            if idx >= start && idx < end {
                let pos = (idx - start) as f32;
                let rem = (end - 1 - idx) as f32;
                env = (pos / fade_samples).min(1.0).min((rem / fade_samples).min(1.0));
                break;
            }
        }
        if env <= 0.0 {
            return 0;
        }
        let t = idx as f32 / SAMPLE_RATE as f32;
        let wave = (TAU * 1046.5 * t).sin() + 0.25 * (TAU * 2093.0 * t).sin();
        (wave * 0.36 * env * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16
    })
}

/// Synthesizes a 2-second soft two-tone chime ("叮—咚 ... 叮—咚") for new chat messages.
pub fn build_chat_chime_wav_words() -> Vec<u16> {
    // (start_sec, duration_sec, freq_hz)
    let notes: [(f32, f32, f32); 4] = [
        (0.00, 0.34, 587.33), // D5
        (0.24, 0.56, 880.00), // A5
        (1.00, 0.34, 587.33), // D5
        (1.24, 0.60, 880.00), // A5
    ];

    build_pcm_wav_words(CHAT_CHIME_SAMPLES, |idx| {
        let t = idx as f32 / SAMPLE_RATE as f32;
        let mut acc = 0.0f32;
        for &(start, dur, freq) in &notes {
            if t >= start && t < start + dur {
                let local = t - start;
                let attack = (local / 0.008).min(1.0);
                let tail = ((start + dur - t) / 0.03).min(1.0);
                let decay = (-local * 5.2).exp();
                let tone = (TAU * freq * local).sin() + 0.18 * (TAU * freq * 2.0 * local).sin();
                acc += tone * attack * tail * decay * 0.28;
            }
        }
        if acc.abs() < 1e-5 {
            0
        } else {
            (acc * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16
        }
    })
}

fn megaphone_wav_words() -> &'static Vec<u16> {
    static WAV_DATA: OnceLock<Vec<u16>> = OnceLock::new();
    WAV_DATA.get_or_init(build_di_di_di_wav_words)
}

fn chat_chime_wav_words() -> &'static Vec<u16> {
    static WAV_DATA: OnceLock<Vec<u16>> = OnceLock::new();
    WAV_DATA.get_or_init(build_chat_chime_wav_words)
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
        self.start_alarm(AlarmKind::Chat, Duration::from_secs(2), false);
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

    #[test]
    fn wav_header_and_length_are_valid() {
        let words = build_di_di_di_wav_words();
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(bytes.len(), 44 + MEGAPHONE_CYCLE_SAMPLES * 2);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            SAMPLE_RATE
        );
        assert_eq!(&bytes[36..40], b"data");

        // Sample inside first beep (~50ms -> sample 2205) should be non-zero.
        let beep_sample = i16::from_le_bytes([bytes[44 + 2205 * 2], bytes[44 + 2205 * 2 + 1]]);
        assert_ne!(beep_sample, 0);

        // Sample inside trailing silence (~700ms -> sample 30870) should be zero.
        let silent_sample = i16::from_le_bytes([bytes[44 + 30870 * 2], bytes[44 + 30870 * 2 + 1]]);
        assert_eq!(silent_sample, 0);
    }

    #[test]
    fn chat_chime_wav_and_priority_are_valid() {
        let words = build_chat_chime_wav_words();
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(bytes.len(), 44 + CHAT_CHIME_SAMPLES * 2);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");

        let chime_sample = i16::from_le_bytes([bytes[44 + 2205 * 2], bytes[44 + 2205 * 2 + 1]]);
        assert_ne!(chime_sample, 0);
        let tail_silence = i16::from_le_bytes([bytes[44 + 86000 * 2], bytes[44 + 86000 * 2 + 1]]);
        assert_eq!(tail_silence, 0);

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
