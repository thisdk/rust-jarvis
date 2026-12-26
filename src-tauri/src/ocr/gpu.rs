use image::RgbImage;
use ort::execution_providers::DirectMLExecutionProvider;
use ort::session::builder::GraphOptimizationLevel;
use paddle_ocr_rs::ocr_lite::OcrLite;

use crate::models::OcrDevice;
use crate::ocr::runtime::{ModelPaths, OcrRuntimeInfo};
use crate::ocr::{run_ocr_lite, OcrBackend};
use crate::parser::DetectedBlock;

/// Dedicated Windows DirectML GPU inference backend supporting NVIDIA, AMD, and Intel GPUs.
pub struct GpuOcrBackend {
    lite: OcrLite,
}

impl GpuOcrBackend {
    pub fn new(models: &ModelPaths, runtime: &OcrRuntimeInfo) -> Result<Self, String> {
        if !runtime.gpu_available {
            return Err(runtime
                .gpu_unavailable_reason
                .clone()
                .unwrap_or_else(|| "当前环境不支持 GPU DirectML 识别".to_string()));
        }

        let mut lite = OcrLite::new();
        lite.init_models_custom(
            &models.det.to_string_lossy(),
            &models.cls.to_string_lossy(),
            &models.rec.to_string_lossy(),
            |builder| {
                // DirectML requires disabling memory pattern and parallel execution for dynamic OCR shapes.
                builder
                    .with_execution_providers([
                        DirectMLExecutionProvider::default()
                            .with_device_id(0)
                            .build()
                            .error_on_failure(),
                    ])?
                    .with_optimization_level(GraphOptimizationLevel::Level3)?
                    .with_memory_pattern(false)?
                    .with_parallel_execution(false)?
                    .with_intra_threads(1)?
                    .with_inter_threads(1)
            },
        )
        .map_err(|e| format!("初始化 GPU (DirectML) OCR 模型失败: {e}"))?;

        // Smoke-check inference once so driver/DX12 issues are caught immediately on switch.
        let warmup = RgbImage::new(64, 64);
        run_ocr_lite(&mut lite, &warmup, "GPU (DirectML) OCR 自检失败")?;

        Ok(Self { lite })
    }
}

impl OcrBackend for GpuOcrBackend {
    fn device(&self) -> OcrDevice {
        OcrDevice::Gpu
    }

    fn provider_label(&self) -> &'static str {
        "GPU (DirectML)"
    }

    fn detect_upscaled(&mut self, upscaled: &RgbImage) -> Result<Vec<DetectedBlock>, String> {
        run_ocr_lite(&mut self.lite, upscaled, "GPU OCR 推理失败")
    }
}
