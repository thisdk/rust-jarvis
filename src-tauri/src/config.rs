use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models::{KeySendMode, KeyTimerRule, OcrDevice};

const CONFIG_FILE_NAME: &str = "jarvis-config.json";

/// User settings persisted alongside the portable executable.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct PersistedConfig {
    pub ocr_device: OcrDevice,
    pub key_timer_send_mode: KeySendMode,
    pub key_timer_rules: Vec<KeyTimerRule>,
}

/// Resolves the path to `jarvis-config.json` next to the executable (falling back to CWD).
pub fn config_file_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join(CONFIG_FILE_NAME);
        }
    }
    PathBuf::from(CONFIG_FILE_NAME)
}

pub fn load_config() -> PersistedConfig {
    load_config_from(&config_file_path())
}

pub fn save_config(cfg: &PersistedConfig) -> Result<(), String> {
    save_config_to(&config_file_path(), cfg)
}

pub fn load_config_from(path: &Path) -> PersistedConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return PersistedConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_config_to(path: &Path, cfg: &PersistedConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建配置目录失败: {e}"))?;
        }
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("序列化配置失败: {e}"))?;
    let tmp_path = path.with_extension("json.tmp");
    if std::fs::write(&tmp_path, &json).is_ok() {
        if std::fs::rename(&tmp_path, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp_path);
    }
    std::fs::write(path, &json).map_err(|e| format!("保存配置文件失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_persisted_config_and_handles_partial_json() {
        let dir = std::env::temp_dir().join(format!(
            "rust_jarvis_cfg_test_{}",
            std::process::id()
        ));
        let path = dir.join("jarvis-config.json");

        let cfg = PersistedConfig {
            ocr_device: OcrDevice::Gpu,
            key_timer_send_mode: KeySendMode::Background,
            key_timer_rules: vec![KeyTimerRule {
                id: 1,
                enabled: true,
                name: "火眼".to_string(),
                key_label: "F1".to_string(),
                vk_code: 0x70,
                scan_code: 0x3B,
                extended: false,
                interval_secs: 180.0,
                duration_secs: 0.1,
            }],
        };

        save_config_to(&path, &cfg).expect("save config should succeed");
        let loaded = load_config_from(&path);
        assert_eq!(loaded, cfg);

        // Overwrite existing file to exercise Windows-safe overwrite path
        let updated = PersistedConfig {
            ocr_device: OcrDevice::Cpu,
            key_timer_send_mode: KeySendMode::Foreground,
            key_timer_rules: Vec::new(),
        };
        save_config_to(&path, &updated).expect("overwrite config should succeed");
        assert_eq!(load_config_from(&path), updated);

        let _ = std::fs::remove_dir_all(&dir);

        // Missing fields should fall back cleanly via serde(default)
        let partial: PersistedConfig =
            serde_json::from_str(r#"{"keyTimerSendMode":"background"}"#).unwrap();
        assert_eq!(partial.ocr_device, OcrDevice::Cpu);
        assert_eq!(partial.key_timer_send_mode, KeySendMode::Background);
        assert!(partial.key_timer_rules.is_empty());

        let empty: PersistedConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, PersistedConfig::default());
    }
}
