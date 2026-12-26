use image::RgbImage;
use ort::execution_providers::CPUExecutionProvider;
use ort::session::builder::GraphOptimizationLevel;
use paddle_ocr_rs::ocr_lite::OcrLite;

use crate::models::OcrDevice;
use crate::ocr::runtime::ModelPaths;
use crate::ocr::{run_ocr_lite, OcrBackend};
use crate::parser::DetectedBlock;

/// Dedicated CPU inference backend tuned for minimal game CPU contention.
pub struct CpuOcrBackend {
    lite: OcrLite,
}

impl CpuOcrBackend {
    pub fn new(models: &ModelPaths) -> Result<Self, String> {
        let mut lite = OcrLite::new();
        lite.init_models_custom(
            &models.det.to_string_lossy(),
            &models.cls.to_string_lossy(),
            &models.rec.to_string_lossy(),
            |builder| {
                builder
                    .with_execution_providers([
                        CPUExecutionProvider::default()
                            .with_arena_allocator(true)
                            .build(),
                    ])?
                    .with_optimization_level(GraphOptimizationLevel::Level3)?
                    .with_intra_threads(1)?
                    .with_inter_threads(1)?
                    .with_parallel_execution(false)?
                    .with_intra_op_spinning(false)?
                    .with_inter_op_spinning(false)
            },
        )
        .map_err(|e| format!("加载 CPU OCR 模型失败: {e}"))?;

        Ok(Self { lite })
    }
}

impl OcrBackend for CpuOcrBackend {
    fn device(&self) -> OcrDevice {
        OcrDevice::Cpu
    }

    fn provider_label(&self) -> &'static str {
        "CPU"
    }

    fn detect_upscaled(&mut self, upscaled: &RgbImage) -> Result<Vec<DetectedBlock>, String> {
        run_ocr_lite(&mut self.lite, upscaled, "CPU OCR 推理失败")
    }
}
