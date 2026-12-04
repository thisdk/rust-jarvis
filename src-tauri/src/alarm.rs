use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const SAMPLE_RATE: u32 = 44_100;
const CYCLE_SAMPLES: usize = 44_100; // 1.0s cycle: "嘀-嘀-嘀" + short pause

/// Synthesizes a 1-second 16-bit mono PCM WAV ("嘀嘀嘀" triple beep) packed as `u16` words
/// so it is 2-byte aligned for Win32 `PlaySoundW(..., SND_MEMORY | SND_ASYNC | SND_LOOP)`.
pub fn build_di_di_di_wav_words() -> Vec<u16> {
    let data_bytes = (CYCLE_SAMPLES * 2) as u32;
    let riff_chunk_size = 36 + data_bytes;

    let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&riff_chunk_size.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    bytes.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    bytes.extend_from_slice(&1u16.to_le_bytes()); // NumChannels = 1 (Mono)
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // ByteRate
    bytes.extend_from_slice(&2u16.to_le_bytes()); // BlockAlign
    bytes.extend_from_slice(&16u16.to_le_bytes()); // BitsPerSample
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());

    // Three 100ms beeps at 0ms, 160ms, 320ms followed by silence until 1000ms.
    let pulses: [(usize, usize); 3] = [
        (0, 4_410),
        (7_056, 11_466),
        (14_112, 18_522),
    ];
    let fade_samples = 352.0f32; // ~8ms fade in/out to avoid click artifacts

    for idx in 0..CYCLE_SAMPLES {
        let mut env = 0.0f32;
        for &(start, end) in &pulses {
            if idx >= start && idx < end {
                let pos = (idx - start) as f32;
                let rem = (end - 1 - idx) as f32;
                let fade_in = (pos / fade_samples).min(1.0);
                let fade_out = (rem / fade_samples).min(1.0);
                env = fade_in.min(fade_out);
                break;
            }
        }

        let sample = if env > 0.0 {
            let t = idx as f32 / SAMPLE_RATE as f32;
            let wave = (TAU * 1046.5 * t).sin() + 0.25 * (TAU * 2093.0 * t).sin();
            (wave * 0.36 * env * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16
        } else {
            0i16
        };

        bytes.extend_from_slice(&sample.to_le_bytes());
    }

    bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect()
}

fn wav_words() -> &'static Vec<u16> {
    static WAV_DATA: OnceLock<Vec<u16>> = OnceLock::new();
    WAV_DATA.get_or_init(build_di_di_di_wav_words)
}

/// Thread-safe controller for playing a 20-second rhythmic alert even when hidden in the tray.
#[derive(Debug, Default)]
pub struct AlarmController {
    generation: Arc<AtomicU64>,
    ringing: Arc<AtomicBool>,
}

impl AlarmController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_ringing(&self) -> bool {
        self.ringing.load(Ordering::SeqCst)
    }

    pub fn trigger_20s(&self) {
        self.trigger_for(Duration::from_secs(20));
    }

    pub fn trigger_for(&self, duration: Duration) {
        let gen = self.generation.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        self.ringing.store(true, Ordering::SeqCst);

        #[cfg(windows)]
        {
            use windows::core::PCWSTR;
            use windows::Win32::Media::Audio::{
                PlaySoundW, SND_ASYNC, SND_LOOP, SND_MEMORY, SND_NODEFAULT,
            };

            let words = wav_words();
            unsafe {
                let _ = PlaySoundW(
                    PCWSTR(words.as_ptr()),
                    None,
                    SND_MEMORY | SND_ASYNC | SND_LOOP | SND_NODEFAULT,
                );
            }
        }
        #[cfg(not(windows))]
        {
            let _ = wav_words();
        }

        let gen_ref = self.generation.clone();
        let ringing_ref = self.ringing.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            while started.elapsed() < duration {
                if gen_ref.load(Ordering::SeqCst) != gen || !ringing_ref.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if gen_ref.load(Ordering::SeqCst) == gen {
                ringing_ref.store(false, Ordering::SeqCst);
                purge_native_sound();
            }
        });
    }

    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.ringing.store(false, Ordering::SeqCst);
        purge_native_sound();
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
        assert_eq!(bytes.len(), 44 + CYCLE_SAMPLES * 2);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), SAMPLE_RATE);
        assert_eq!(&bytes[36..40], b"data");

        // Sample inside first beep (~50ms -> sample 2205) should be non-zero.
        let beep_sample = i16::from_le_bytes([bytes[44 + 2205 * 2], bytes[44 + 2205 * 2 + 1]]);
        assert_ne!(beep_sample, 0);

        // Sample inside trailing silence (~700ms -> sample 30870) should be zero.
        let silent_sample = i16::from_le_bytes([bytes[44 + 30870 * 2], bytes[44 + 30870 * 2 + 1]]);
        assert_eq!(silent_sample, 0);
    }
}
