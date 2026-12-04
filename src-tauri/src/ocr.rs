use std::path::{Path, PathBuf};

use image::imageops::FilterType;
use image::RgbImage;
use ort::session::builder::GraphOptimizationLevel;
use paddle_ocr_rs::ocr_lite::OcrLite;

use crate::models::{MegaphoneMessage, RoiConfig};
use crate::parser::{parse_chat_lines, parse_megaphone_blocks, DetectedBlock};

const DET_MODEL_FILE: &str = "ch_PP-OCRv5_mobile_det.onnx";
const CLS_MODEL_FILE: &str = "ch_ppocr_mobile_v2.0_cls_infer.onnx";
const REC_MODEL_FILE: &str = "ch_PP-OCRv5_rec_mobile_infer.onnx";

/// Locates the directory containing the three PaddleOCR ONNX model files.
pub fn find_models_dir() -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(env_dir) = std::env::var("JARVIS_MODELS_DIR") {
        if !env_dir.trim().is_empty() {
            candidates.push(PathBuf::from(env_dir));
        }
    }

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            candidates.push(exe_dir.join("models"));
            if let Some(parent) = exe_dir.parent() {
                candidates.push(parent.join("models"));
            }
        }
    }

    candidates.push(PathBuf::from("models"));
    candidates.push(PathBuf::from("../models"));

    for dir in &candidates {
        if has_all_models(dir) {
            return Ok(dir.clone());
        }
    }

    let searched = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "找不到 OCR 模型文件 ({DET_MODEL_FILE}, {CLS_MODEL_FILE}, {REC_MODEL_FILE})，已检查: {searched}"
    ))
}

fn has_all_models(dir: &Path) -> bool {
    dir.join(DET_MODEL_FILE).is_file()
        && dir.join(CLS_MODEL_FILE).is_file()
        && dir.join(REC_MODEL_FILE).is_file()
}

/// Crops the configured normalized ROI from a client-area RGB image.
pub fn crop_roi(img: &RgbImage, roi: &RoiConfig) -> RgbImage {
    let img_w = img.width();
    let img_h = img.height();
    if img_w == 0 || img_h == 0 {
        return RgbImage::new(1, 1);
    }

    let clamped = roi.clamped();
    let x = ((img_w as f32) * clamped.x_ratio).round() as u32;
    let y = ((img_h as f32) * clamped.y_ratio).round() as u32;
    let x = x.min(img_w - 1);
    let y = y.min(img_h - 1);
    let w = (((img_w as f32) * clamped.w_ratio).round() as u32)
        .max(1)
        .min(img_w - x);
    let h = (((img_h as f32) * clamped.h_ratio).round() as u32)
        .max(1)
        .min(img_h - y);

    image::imageops::crop_imm(img, x, y, w, h).to_image()
}

fn ensure_onnxruntime_available() -> Result<(), String> {
    #[cfg(windows)]
    {
        if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
            let trimmed = env_path.trim();
            if !trimmed.is_empty() {
                if Path::new(trimmed).is_file() {
                    return Ok(());
                }
                return Err(format!("找不到指定的 onnxruntime.dll: {trimmed}"));
            }
        }

        let mut candidates = Vec::new();
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                candidates.push(exe_dir.join("onnxruntime.dll"));
            }
        }
        candidates.push(PathBuf::from("onnxruntime.dll"));

        if candidates.iter().any(|p| p.is_file()) {
            return Ok(());
        }

        return Err("找不到 onnxruntime.dll，请将压缩包完整解压到同一目录后再运行".to_string());
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// PaddleOCR ONNX inference wrapper dedicated to the monitor background thread.
pub struct OcrEngine {
    lite: OcrLite,
}

impl OcrEngine {
    pub fn new() -> Result<Self, String> {
        ensure_onnxruntime_available()?;
        let dir = find_models_dir()?;
        let det_path = dir.join(DET_MODEL_FILE);
        let cls_path = dir.join(CLS_MODEL_FILE);
        let rec_path = dir.join(REC_MODEL_FILE);

        let mut lite = OcrLite::new();
        lite.init_models_custom(
            &det_path.to_string_lossy(),
            &cls_path.to_string_lossy(),
            &rec_path.to_string_lossy(),
            |builder| {
                builder
                    .with_optimization_level(GraphOptimizationLevel::Level3)?
                    .with_intra_threads(1)?
                    .with_inter_threads(1)?
                    .with_parallel_execution(false)?
                    .with_intra_op_spinning(false)?
                    .with_inter_op_spinning(false)
            },
        )
        .map_err(|e| format!("加载 OCR 模型失败: {e}"))?;

        Ok(Self { lite })
    }

    /// Runs OCR on a cropped ROI image and parses a megaphone message if present.
    pub fn recognize_megaphone(&mut self, roi_img: &RgbImage) -> Result<Option<MegaphoneMessage>, String> {
        let blocks = self.detect_blocks(roi_img)?;
        Ok(parse_megaphone_blocks(&blocks))
    }

    /// Runs OCR on the bottom-left chat ROI and returns ordered visible chat lines.
    pub fn recognize_chat_lines(&mut self, roi_img: &RgbImage) -> Result<Vec<String>, String> {
        let blocks = self.detect_blocks(roi_img)?;
        Ok(parse_chat_lines(&blocks))
    }

    pub fn detect_blocks(&mut self, roi_img: &RgbImage) -> Result<Vec<DetectedBlock>, String> {
        if roi_img.width() < 8 || roi_img.height() < 8 {
            return Ok(Vec::new());
        }

        // Upscale 1.5x with bilinear filtering so 13px bitmap font reaches ~20px while
        // keeping DBNet pixel count compact. Pass max_side_len = 0 to prevent downscaling.
        let up_w = ((roi_img.width() as u64 * 3) / 2).max(1) as u32;
        let up_h = ((roi_img.height() as u64 * 3) / 2).max(1) as u32;
        let upscaled = image::imageops::resize(roi_img, up_w, up_h, FilterType::Triangle);

        let result = self
            .lite
            .detect(&upscaled, 16, 0, 0.45, 0.30, 1.6, false, false)
            .map_err(|e| format!("OCR 推理失败: {e}"))?;

        let blocks = result
            .text_blocks
            .into_iter()
            .filter_map(|tb| {
                if tb.box_points.is_empty() {
                    return None;
                }
                let x_min = tb.box_points.iter().map(|p| p.x).min().unwrap_or(0);
                let y_min = tb.box_points.iter().map(|p| p.y).min().unwrap_or(0);
                let x_max = tb.box_points.iter().map(|p| p.x).max().unwrap_or(0);
                let y_max = tb.box_points.iter().map(|p| p.y).max().unwrap_or(0);
                Some(DetectedBlock {
                    text: tb.text,
                    score: tb.text_score,
                    x_min,
                    y_min,
                    x_max,
                    y_max,
                })
            })
            .collect();

        Ok(blocks)
    }
}

/// Fast subsampled pixel-difference check used to skip OCR when an ROI is visually unchanged.
pub fn roi_has_meaningful_change(prev: &RgbImage, curr: &RgbImage) -> bool {
    let w = curr.width() as usize;
    let h = curr.height() as usize;
    if prev.width() as usize != w || prev.height() as usize != h {
        return true;
    }

    let prev_raw = prev.as_raw();
    let curr_raw = curr.as_raw();
    let stride = w * 3;
    let mut changed_samples = 0usize;

    for y in (0..h).step_by(2) {
        let row_offset = y * stride;
        for x in (0..w).step_by(3) {
            let idx = row_offset + x * 3;
            let diff = prev_raw[idx].abs_diff(curr_raw[idx]) as u16
                + prev_raw[idx + 1].abs_diff(curr_raw[idx + 1]) as u16
                + prev_raw[idx + 2].abs_diff(curr_raw[idx + 2]) as u16;
            if diff >= 45 {
                changed_samples += 1;
                if changed_samples >= 20 {
                    return true;
                }
            }
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roi_diff_ignores_static_or_tiny_noise_and_catches_text_change() {
        let img1 = RgbImage::from_pixel(300, 100, image::Rgb([30, 30, 30]));
        let mut img_noise = img1.clone();
        // Tiny sub-threshold noise across the ROI should not trigger OCR
        for p in img_noise.pixels_mut() {
            p.0 = [35, 35, 35];
        }
        assert!(!roi_has_meaningful_change(&img1, &img_noise));

        // Simulate a small bright text line (~30x14px) appearing
        let mut img_text = img1.clone();
        for y in 20..34 {
            for x in 10..46 {
                img_text.put_pixel(x, y, image::Rgb([230, 230, 230]));
            }
        }
        assert!(roi_has_meaningful_change(&img1, &img_text));
    }

    #[test]
    fn ocr_engine_loads_models_and_runs_smoke_test() {
        let mut engine = OcrEngine::new().expect("OCR models must load in test environment");
        let blank_client = RgbImage::new(640, 180);
        let roi_img = crop_roi(&blank_client, &RoiConfig::default());
        let res = engine
            .recognize_megaphone(&roi_img)
            .expect("OCR inference should succeed on valid RGB crop");
        assert!(res.is_none());
    }
}
