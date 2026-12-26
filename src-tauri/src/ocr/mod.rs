pub mod cpu;
pub mod gpu;
pub mod preprocess;
pub mod runtime;

use image::imageops::FilterType;
use image::RgbImage;
use paddle_ocr_rs::ocr_lite::OcrLite;

use crate::models::{MegaphoneMessage, OcrDevice};
use crate::ocr::cpu::CpuOcrBackend;
use crate::ocr::gpu::GpuOcrBackend;
use crate::ocr::runtime::{
    ensure_ort_initialized, find_model_paths, ModelPaths, OcrRuntimeInfo,
};
use crate::parser::{
    parse_chat_lines_by_slots, parse_megaphone_blocks, DetectedBlock,
};

pub use preprocess::{
    chat_canvas_changed, chat_white_alpha, crop_roi, extract_white_chat_canvas,
    roi_has_meaningful_change, PreparedChatCanvas,
};
pub use runtime::find_models_dir;

/// Unified hardware backend interface implemented independently by CPU and GPU engines.
pub trait OcrBackend: Send {
    fn device(&self) -> OcrDevice;
    fn provider_label(&self) -> &'static str;
    fn detect_upscaled(&mut self, upscaled: &RgbImage) -> Result<Vec<DetectedBlock>, String>;
}

pub(crate) fn run_ocr_lite(
    lite: &mut OcrLite,
    upscaled: &RgbImage,
    err_prefix: &str,
) -> Result<Vec<DetectedBlock>, String> {
    let result = lite
        .detect(upscaled, 16, 0, 0.45, 0.30, 1.6, false, false)
        .map_err(|e| format!("{err_prefix}: {e}"))?;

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

fn build_backend(
    device: OcrDevice,
    models: &ModelPaths,
    runtime: &OcrRuntimeInfo,
) -> Result<Box<dyn OcrBackend>, String> {
    match device {
        OcrDevice::Cpu => Ok(Box::new(CpuOcrBackend::new(models)?)),
        OcrDevice::Gpu => Ok(Box::new(GpuOcrBackend::new(models, runtime)?)),
    }
}

/// Facade managing swappable CPU/GPU OCR backends for the monitor background thread.
pub struct OcrEngine {
    backend: Box<dyn OcrBackend>,
    models: ModelPaths,
    runtime: OcrRuntimeInfo,
}

impl OcrEngine {
    pub fn new() -> Result<Self, String> {
        Self::new_with_device(OcrDevice::Cpu)
    }

    pub fn new_with_device(device: OcrDevice) -> Result<Self, String> {
        let runtime = ensure_ort_initialized()?;
        let models = find_model_paths()?;
        let backend = build_backend(device, &models, &runtime)?;
        Ok(Self {
            backend,
            models,
            runtime,
        })
    }

    /// Initializes the requested device, falling back cleanly to CPU if GPU initialization fails.
    pub fn new_with_fallback(preferred: OcrDevice) -> Result<(Self, Option<String>), String> {
        let runtime = ensure_ort_initialized()?;
        let models = find_model_paths()?;
        match build_backend(preferred, &models, &runtime) {
            Ok(backend) => Ok((
                Self {
                    backend,
                    models,
                    runtime,
                },
                None,
            )),
            Err(gpu_err) if preferred == OcrDevice::Gpu => {
                let cpu_backend = build_backend(OcrDevice::Cpu, &models, &runtime)?;
                Ok((
                    Self {
                        backend: cpu_backend,
                        models,
                        runtime,
                    },
                    Some(format!("GPU 识别不可用，已回退至 CPU 识别: {gpu_err}")),
                ))
            }
            Err(err) => Err(err),
        }
    }

    /// Hot-swaps the active OCR backend in-place; retains the existing backend on failure.
    pub fn switch_device(&mut self, target: OcrDevice) -> Result<(), String> {
        if self.backend.device() == target {
            return Ok(());
        }
        let next_backend = build_backend(target, &self.models, &self.runtime)?;
        self.backend = next_backend;
        Ok(())
    }

    pub fn device(&self) -> OcrDevice {
        self.backend.device()
    }

    pub fn provider_label(&self) -> &'static str {
        self.backend.provider_label()
    }

    pub fn runtime_info(&self) -> &OcrRuntimeInfo {
        &self.runtime
    }

    /// Runs OCR on a cropped ROI image and parses a megaphone message if present.
    pub fn recognize_megaphone(&mut self, roi_img: &RgbImage) -> Result<Option<MegaphoneMessage>, String> {
        let blocks = self.detect_blocks(roi_img)?;
        Ok(parse_megaphone_blocks(&blocks))
    }

    /// Runs OCR on a pre-extracted white-text chat canvas and maps blocks to row slots.
    pub fn recognize_prepared_chat(
        &mut self,
        prepared: &PreparedChatCanvas,
    ) -> Result<Vec<String>, String> {
        let blocks = self.detect_blocks_with_scale(&prepared.canvas, prepared.ocr_scale)?;
        Ok(parse_chat_lines_by_slots(
            &blocks,
            &prepared.slots,
            prepared.ocr_scale,
        ))
    }

    /// Runs OCR on the bottom-left chat ROI and returns ordered visible white-text chat lines.
    pub fn recognize_chat_lines(&mut self, roi_img: &RgbImage) -> Result<Vec<String>, String> {
        let Some(prepared) = extract_white_chat_canvas(roi_img) else {
            return Ok(Vec::new());
        };
        self.recognize_prepared_chat(&prepared)
    }

    pub fn detect_blocks(&mut self, roi_img: &RgbImage) -> Result<Vec<DetectedBlock>, String> {
        self.detect_blocks_with_scale(roi_img, 1.5)
    }

    fn detect_blocks_with_scale(
        &mut self,
        roi_img: &RgbImage,
        scale: f32,
    ) -> Result<Vec<DetectedBlock>, String> {
        if roi_img.width() < 8 || roi_img.height() < 8 {
            return Ok(Vec::new());
        }

        // Scale up small game bitmap fonts (~12-13px -> ~20-24px) while keeping max_side_len = 0
        // to avoid unintended downscaling.
        let up_w = ((roi_img.width() as f32) * scale).round().max(1.0) as u32;
        let up_h = ((roi_img.height() as f32) * scale).round().max(1.0) as u32;
        let upscaled = image::imageops::resize(roi_img, up_w, up_h, FilterType::Triangle);

        self.backend.detect_upscaled(&upscaled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RoiConfig;

    #[test]
    fn ocr_engine_loads_models_and_runs_smoke_test() {
        let mut engine = OcrEngine::new().expect("OCR models must load in test environment");
        assert_eq!(engine.device(), OcrDevice::Cpu);
        let blank_client = RgbImage::new(640, 180);
        let roi_img = crop_roi(&blank_client, &RoiConfig::default());
        let res = engine
            .recognize_megaphone(&roi_img)
            .expect("OCR inference should succeed on valid RGB crop");
        assert!(res.is_none());
    }

    #[test]
    fn ocr_engine_gpu_fallback_when_unavailable() {
        let (mut engine, notice) =
            OcrEngine::new_with_fallback(OcrDevice::Gpu).expect("CPU fallback should succeed");
        if !engine.runtime_info().gpu_available {
            assert_eq!(engine.device(), OcrDevice::Cpu);
            assert!(notice.is_some());
            assert!(engine.switch_device(OcrDevice::Gpu).is_err());
            assert_eq!(engine.device(), OcrDevice::Cpu);
        } else {
            assert_eq!(engine.device(), OcrDevice::Gpu);
            engine.switch_device(OcrDevice::Cpu).unwrap();
            assert_eq!(engine.device(), OcrDevice::Cpu);
        }
    }
}
