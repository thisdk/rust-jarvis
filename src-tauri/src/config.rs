//! 应用配置的持久化加载与保存，支持便携目录优先及只读目录回退至用户配置目录。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models::{
    CaptureModePreference, KeySendMode, KeyTimerHotkey, KeyTimerRule, OcrDevice, RoiConfig,
};

const CONFIG_FILE_NAME: &str = "jarvis-config.json";
const FALLBACK_APP_DIR: &str = "rust-jarvis";

/// 持久化到 `jarvis-config.json` 的用户偏好与规则配置。
///
/// 通过 `#[serde(default)]` 兼容旧版或手工裁剪的 JSON 文件，缺失字段会自动采用合理默认值。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct PersistedConfig {
    pub ocr_device: OcrDevice,
    pub capture_mode: CaptureModePreference,
    pub roi: RoiConfig,
    pub chat_roi: RoiConfig,
    pub sound_enabled: bool,
    pub chat_sound_enabled: bool,
    pub key_timer_send_mode: KeySendMode,
    pub key_timer_hotkey: Option<KeyTimerHotkey>,
    pub key_timer_rules: Vec<KeyTimerRule>,
}

impl Default for PersistedConfig {
    fn default() -> Self {
        // 显式手写 Default 而非 derive：聊天区 ROI 默认位置与两项提示音默认开启均不能取零值。
        Self {
            ocr_device: OcrDevice::Cpu,
            capture_mode: CaptureModePreference::Auto,
            roi: RoiConfig::default(),
            chat_roi: RoiConfig::default_chat(),
            sound_enabled: true,
            chat_sound_enabled: true,
            key_timer_send_mode: KeySendMode::Foreground,
            key_timer_hotkey: None,
            key_timer_rules: Vec::new(),
        }
    }
}

/// 返回便携配置文件路径（可执行文件同级目录，获取失败时退回当前工作目录）。
pub fn portable_config_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join(CONFIG_FILE_NAME);
        }
    }
    PathBuf::from(CONFIG_FILE_NAME)
}

/// 返回用户级只读目录回退路径（Windows 下为 `%APPDATA%/rust-jarvis/jarvis-config.json`）。
pub fn fallback_config_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|dir| PathBuf::from(dir).join(FALLBACK_APP_DIR).join(CONFIG_FILE_NAME))
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join(FALLBACK_APP_DIR).join(CONFIG_FILE_NAME));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join(".config")
                    .join(FALLBACK_APP_DIR)
                    .join(CONFIG_FILE_NAME)
            })
    }
}

/// 从便携目录加载配置；若文件不存在，则尝试从用户配置回退目录读取。
pub fn load_config() -> PersistedConfig {
    let primary = portable_config_path();
    if primary.is_file() {
        return load_config_from(&primary);
    }
    if let Some(fallback) = fallback_config_path() {
        if fallback.is_file() {
            return load_config_from(&fallback);
        }
    }
    PersistedConfig::default()
}

/// 保存配置：优先写入便携目录；若便携目录只读或无写入权限，则自动回退至用户配置目录。
pub fn save_config(cfg: &PersistedConfig) -> Result<(), String> {
    let primary = portable_config_path();
    let fallback = fallback_config_path();
    save_config_with_fallback(&primary, fallback.as_deref(), cfg)
}

/// 从指定路径读取并解析配置，同时对 ROI 执行范围钳制以防损坏配置影响裁剪。
pub fn load_config_from(path: &Path) -> PersistedConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return PersistedConfig::default();
    };
    let mut cfg: PersistedConfig = serde_json::from_str(&raw).unwrap_or_default();
    cfg.roi = cfg.roi.clamped();
    cfg.chat_roi = cfg.chat_roi.clamped();
    cfg
}

/// 先尝试写入主路径，若失败且提供回退路径则自动写入回退路径；两处均失败时返回合并错误。
pub fn save_config_with_fallback(
    primary: &Path,
    fallback: Option<&Path>,
    cfg: &PersistedConfig,
) -> Result<(), String> {
    match save_config_to(primary, cfg) {
        Ok(()) => Ok(()),
        Err(primary_err) => {
            if let Some(fb_path) = fallback {
                if save_config_to(fb_path, cfg).is_ok() {
                    return Ok(());
                }
            }
            Err(primary_err)
        }
    }
}

/// 采用临时文件 + 原子重命名的方式将配置写入指定路径，尽量避免写入中断造成半截 JSON。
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
            capture_mode: CaptureModePreference::PrintWindow,
            roi: RoiConfig {
                x_ratio: 0.2,
                y_ratio: 0.25,
                w_ratio: 0.6,
                h_ratio: 0.2,
            },
            chat_roi: RoiConfig {
                x_ratio: 0.02,
                y_ratio: 0.75,
                w_ratio: 0.45,
                h_ratio: 0.15,
            },
            sound_enabled: false,
            chat_sound_enabled: true,
            key_timer_send_mode: KeySendMode::Background,
            key_timer_hotkey: Some(KeyTimerHotkey {
                label: "Ctrl + F8".to_string(),
                vk_code: 0x77,
                ctrl: true,
                alt: false,
                shift: false,
            }),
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
        let updated = PersistedConfig::default();
        save_config_to(&path, &updated).expect("overwrite config should succeed");
        assert_eq!(load_config_from(&path), updated);

        // Test fallback save when primary path is unusable (pointing at an existing directory)
        let blocked_primary = dir.join("blocked_as_dir");
        std::fs::create_dir_all(&blocked_primary).unwrap();
        let fallback_file = dir.join("fallback").join("jarvis-config.json");
        save_config_with_fallback(&blocked_primary, Some(&fallback_file), &cfg)
            .expect("fallback config path should succeed when primary fails");
        assert_eq!(load_config_from(&fallback_file), cfg);

        let _ = std::fs::remove_dir_all(&dir);

        // Missing fields should fall back cleanly to sound=true and default_chat ROI
        let partial: PersistedConfig =
            serde_json::from_str(r#"{"keyTimerSendMode":"background"}"#).unwrap();
        assert_eq!(partial.ocr_device, OcrDevice::Cpu);
        assert_eq!(partial.capture_mode, CaptureModePreference::Auto);
        assert_eq!(partial.roi, RoiConfig::default());
        assert_eq!(partial.chat_roi, RoiConfig::default_chat());
        assert!(partial.sound_enabled);
        assert!(partial.chat_sound_enabled);
        assert_eq!(partial.key_timer_send_mode, KeySendMode::Background);
        assert!(partial.key_timer_hotkey.is_none());
        assert!(partial.key_timer_rules.is_empty());

        let empty: PersistedConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, PersistedConfig::default());
    }
}
