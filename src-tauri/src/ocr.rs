use std::path::{Path, PathBuf};

use image::imageops::FilterType;
use image::{Rgb, RgbImage};
use ort::session::builder::GraphOptimizationLevel;
use paddle_ocr_rs::ocr_lite::OcrLite;

use crate::models::{MegaphoneMessage, RoiConfig};
use crate::parser::{
    parse_chat_lines_by_slots, parse_megaphone_blocks, ChatLineSlot, DetectedBlock,
};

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

#[cfg(windows)]
fn make_absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    }
}

fn resolve_onnxruntime_path() -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    {
        if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
            let trimmed = env_path.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.is_file() {
                    return Ok(Some(make_absolute(p)));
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

        if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
            return Ok(Some(make_absolute(found)));
        }

        Err("找不到 onnxruntime.dll，请将压缩包完整解压到同一目录后再运行".to_string())
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

#[cfg(windows)]
fn preload_onnxruntime_dll(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // Intentionally keep the HMODULE loaded for process lifetime so bundled CRT/provider DLLs
    // resolved next to onnxruntime.dll stay pinned when `ort` opens it.
    match unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH) } {
        Ok(_hmodule) => Ok(()),
        Err(err) => {
            let raw_code = err.code().0 as u32;
            let win32_code = ((raw_code >> 16) == 0x8007).then_some(raw_code & 0xFFFF);
            let hint = match win32_code {
                Some(126) => "缺少依赖 DLL（如 VCRUNTIME140_1.dll / MSVCP140_1.dll / MSVCP140.dll），请完整解压压缩包或安装 VC++ 2015-2022 (x64) 运行库",
                Some(127) => "系统运行库版本过旧或缺少入口点，请确保同目录包含完整运行库 DLL 或安装最新版 VC++ 2015-2022 (x64)",
                Some(193) => "DLL 位数与程序不匹配或文件已损坏（需 64 位 x64 版本）",
                _ => return Err(format!("加载 onnxruntime.dll 失败 ({}): {err}", path.display())),
            };
            Err(format!("加载 onnxruntime.dll 失败: {hint} ({err})"))
        }
    }
}

/// PaddleOCR ONNX inference wrapper dedicated to the monitor background thread.
pub struct OcrEngine {
    lite: OcrLite,
}

impl OcrEngine {
    pub fn new() -> Result<Self, String> {
        if let Some(dll_path) = resolve_onnxruntime_path()? {
            #[cfg(windows)]
            preload_onnxruntime_dll(&dll_path)?;

            let dll_path_str = dll_path.to_string_lossy().into_owned();
            ort::init_from(&dll_path_str)
                .commit()
                .map_err(|e| format!("初始化 ONNX Runtime 环境失败 ({dll_path_str}): {e}"))?;
        }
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

const CHAT_BG_MAX: i32 = 124;
const CHAT_CANVAS_PAD_X: usize = 16;
const CHAT_CANVAS_PAD_Y: usize = 10;
const CHAT_CANVAS_ROW_GAP: usize = 18;

/// Synthesized white-text canvas ready for single-pass chat OCR without line merging.
#[derive(Debug, Clone)]
pub struct PreparedChatCanvas {
    pub canvas: RgbImage,
    pub slots: Vec<ChatLineSlot>,
    pub ocr_scale: f32,
}

/// Estimates white-text alpha over the semi-transparent dark chat backdrop (RGB <= 124).
pub fn chat_white_alpha(r: u8, g: u8, b: u8) -> f32 {
    let mx = r.max(g).max(b) as i32;
    let mn = r.min(g).min(b) as i32;
    if mx <= CHAT_BG_MAX {
        return 0.0;
    }
    if 255 * (mx - CHAT_BG_MAX) > (255 - CHAT_BG_MAX) * mn + 1200 {
        return 0.0;
    }
    let a_lo = (mx - CHAT_BG_MAX) as f32 / (255 - CHAT_BG_MAX) as f32;
    let a_hi = mn as f32 / 255.0;
    (0.5 * (a_lo + a_hi)).clamp(0.0, 1.0)
}

#[inline]
fn is_white_core(r: u8, g: u8, b: u8, alpha: f32) -> bool {
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    alpha >= 0.78 && (mx - mn) <= 24
}

fn split_tall_band(
    y0: usize,
    y1: usize,
    row_core: &[u32],
    est_line_h: f32,
    out: &mut Vec<(usize, usize)>,
) {
    let bh = y1 - y0 + 1;
    let split_thresh = (est_line_h * 1.65).round().max(18.0) as usize;
    if bh <= split_thresh {
        out.push((y0, y1));
        return;
    }

    let margin = (est_line_h * 0.45).round().max(4.0) as usize;
    let lo = y0 + margin;
    let hi = y1.saturating_sub(margin);
    if lo > hi {
        out.push((y0, y1));
        return;
    }

    let Some(valley_y) = (lo..=hi).min_by_key(|&y| row_core[y]) else {
        out.push((y0, y1));
        return;
    };
    let min_core = row_core[valley_y];
    let peak = row_core[y0..=y1].iter().copied().max().unwrap_or(0);

    if peak > 0 && min_core * 4 <= peak {
        if valley_y > y0 {
            split_tall_band(y0, valley_y - 1, row_core, est_line_h, out);
        }
        if valley_y < y1 {
            split_tall_band(valley_y + 1, y1, row_core, est_line_h, out);
        }
    } else {
        out.push((y0, y1));
    }
}

/// Extracts only white-text chat rows, rejects colored banners/system text, and places each row
/// onto a clean high-contrast white canvas with generous vertical gaps so OCR cannot merge lines.
pub fn extract_white_chat_canvas(roi_img: &RgbImage) -> Option<PreparedChatCanvas> {
    let rw = roi_img.width() as usize;
    let rh = roi_img.height() as usize;
    if rw < 16 || rh < 8 {
        return None;
    }

    let raw = roi_img.as_raw();
    let mut alpha_buf = vec![0.0f32; rw * rh];
    let mut row_core = vec![0u32; rh];
    let mut row_soft = vec![0u32; rh];
    let mut row_banner = vec![false; rh];

    for y in 0..rh {
        let row_off = y * rw;
        let mut core = 0u32;
        let mut soft = 0u32;
        let mut col_bg = 0usize;
        for x in 0..rw {
            let idx = (row_off + x) * 3;
            let r = raw[idx];
            let g = raw[idx + 1];
            let b = raw[idx + 2];
            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            if mx >= 150 && (mx - mn) >= 25 {
                col_bg += 1;
            }
            let a = chat_white_alpha(r, g, b);
            alpha_buf[row_off + x] = a;
            if is_white_core(r, g, b, a) {
                core += 1;
            }
            if a >= 0.18 {
                soft += 1;
            }
        }
        row_core[y] = core;
        row_soft[y] = soft;
        row_banner[y] = col_bg > rw / 4;
    }

    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut in_run = false;
    let mut run_start = 0usize;
    for y in 0..rh {
        let active = !row_banner[y] && row_core[y] >= 2;
        if active && !in_run {
            in_run = true;
            run_start = y;
        } else if !active && in_run {
            in_run = false;
            runs.push((run_start, y - 1));
        }
    }
    if in_run {
        runs.push((run_start, rh - 1));
    }
    if runs.is_empty() {
        return None;
    }

    let mut typical_heights: Vec<usize> = runs
        .iter()
        .map(|&(y0, y1)| y1 - y0 + 1)
        .filter(|&h| (6..=26).contains(&h))
        .collect();
    typical_heights.sort_unstable();
    let est_line_h = if typical_heights.is_empty() {
        (rh as f32 / 7.5).clamp(11.0, 24.0)
    } else {
        typical_heights[typical_heights.len() / 2] as f32
    };

    let mut raw_bands: Vec<(usize, usize)> = Vec::with_capacity(runs.len());
    for (y0, y1) in runs {
        split_tall_band(y0, y1, &row_core, est_line_h, &mut raw_bands);
    }

    let min_line_h = ((rh as f32 * 0.065).round() as usize).clamp(6, 14);
    let max_line_h = ((rh as f32 * 0.28).round() as usize).clamp(22, 48);

    let mut kept: Vec<(usize, usize, usize, usize)> = Vec::new();
    for (idx, &(y0, y1)) in raw_bands.iter().enumerate() {
        let prev_end = if idx > 0 { Some(raw_bands[idx - 1].1) } else { None };
        let next_start = raw_bands.get(idx + 1).map(|b| b.0);

        let ey0 = if y0 > 0
            && prev_end.is_none_or(|pe| y0 > pe + 1)
            && !row_banner[y0 - 1]
            && row_soft[y0 - 1] >= 2
            && row_core[y0 - 1] == 0
        {
            y0 - 1
        } else {
            y0
        };
        let ey1 = if y1 + 1 < rh
            && next_start.is_none_or(|ns| y1 + 1 < ns)
            && !row_banner[y1 + 1]
            && row_soft[y1 + 1] >= 2
            && row_core[y1 + 1] == 0
        {
            y1 + 1
        } else {
            y1
        };

        let bh = ey1 - ey0 + 1;
        if bh < min_line_h || bh > max_line_h {
            continue;
        }
        let tot_core: u32 = row_core[y0..=y1].iter().sum();
        if tot_core < 18 {
            continue;
        }

        let mut cx_min = rw;
        let mut cx_max = 0usize;
        let mut sx_min = rw;
        let mut sx_max = 0usize;
        let mut non_text_total = 0usize;
        let mut non_text_bright = 0usize;

        for y in ey0..=ey1 {
            let row_off = y * rw;
            for x in 0..rw {
                let idx3 = (row_off + x) * 3;
                let r = raw[idx3];
                let g = raw[idx3 + 1];
                let b = raw[idx3 + 2];
                let mx = r.max(g).max(b);
                let a = alpha_buf[row_off + x];

                if is_white_core(r, g, b, a) {
                    cx_min = cx_min.min(x);
                    cx_max = cx_max.max(x);
                }
                if a >= 0.18 {
                    sx_min = sx_min.min(x);
                    sx_max = sx_max.max(x);
                }
                if a < 0.15 {
                    non_text_total += 1;
                    if mx > 135 {
                        non_text_bright += 1;
                    }
                }
            }
        }

        if cx_min > rw / 6 || cx_max < cx_min + 6 || sx_min > sx_max {
            continue;
        }
        if non_text_bright * 5 > non_text_total.max(1) {
            continue;
        }

        let mut soft_in_span = 0usize;
        for y in ey0..=ey1 {
            let row_off = y * rw;
            for x in cx_min..=cx_max {
                if alpha_buf[row_off + x] >= 0.18 {
                    soft_in_span += 1;
                }
            }
        }
        let span_area = bh * (cx_max - cx_min + 1);
        if soft_in_span * 100 >= span_area * 55 {
            continue;
        }

        kept.push((ey0, ey1, sx_min, sx_max));
    }

    if kept.is_empty() {
        return None;
    }

    let gx_min = kept.iter().map(|b| b.2).min().unwrap_or(0);
    let gx_max = kept.iter().map(|b| b.3).max().unwrap_or(0);
    let content_w = gx_max - gx_min + 1;
    let canvas_w = content_w + 2 * CHAT_CANVAS_PAD_X;
    let lines_h: usize = kept.iter().map(|b| b.1 - b.0 + 1).sum();
    let canvas_h = 2 * CHAT_CANVAS_PAD_Y
        + lines_h
        + CHAT_CANVAS_ROW_GAP * kept.len().saturating_sub(1);

    let mut canvas = RgbImage::from_pixel(canvas_w as u32, canvas_h as u32, Rgb([255, 255, 255]));
    let mut slots = Vec::with_capacity(kept.len());
    let mut dest_y = CHAT_CANVAS_PAD_Y;

    for &(ey0, ey1, _, _) in &kept {
        let bh = ey1 - ey0 + 1;
        for y in ey0..=ey1 {
            let row_off = y * rw;
            let out_y = (dest_y + (y - ey0)) as u32;
            for x in gx_min..=gx_max {
                let a = alpha_buf[row_off + x];
                if a >= 0.15 {
                    let ink = (a * 1.25).clamp(0.0, 1.0);
                    let gray = (255.0 * (1.0 - ink)).round() as u8;
                    let out_x = (CHAT_CANVAS_PAD_X + (x - gx_min)) as u32;
                    canvas.put_pixel(out_x, out_y, Rgb([gray, gray, gray]));
                }
            }
        }
        slots.push(ChatLineSlot {
            y_min: dest_y as u32,
            y_max: (dest_y + bh - 1) as u32,
        });
        dest_y += bh + CHAT_CANVAS_ROW_GAP;
    }

    let mut band_heights: Vec<usize> = kept.iter().map(|b| b.1 - b.0 + 1).collect();
    band_heights.sort_unstable();
    let med_h = band_heights[band_heights.len() / 2].max(1);
    let ocr_scale = (24.0 / med_h as f32).clamp(1.25, 2.0);

    Some(PreparedChatCanvas {
        canvas,
        slots,
        ocr_scale,
    })
}

/// Fast pixel-difference check on synthesized white-text canvases to skip redundant chat OCR.
pub fn chat_canvas_changed(prev: &RgbImage, curr: &RgbImage) -> bool {
    if prev.width() != curr.width() || prev.height() != curr.height() {
        return true;
    }
    let mut changed = 0usize;
    for (p, c) in prev.as_raw().chunks_exact(3).zip(curr.as_raw().chunks_exact(3)) {
        if p[0].abs_diff(c[0]) >= 40 {
            changed += 1;
            if changed >= 8 {
                return true;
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

    #[test]
    fn white_alpha_accepts_white_and_rejects_colored_channels() {
        assert_eq!(chat_white_alpha(255, 255, 255), 1.0);
        assert!(chat_white_alpha(201, 197, 150) > 0.5);
        assert!(chat_white_alpha(184, 167, 150) > 0.45);
        assert!(is_white_core(255, 255, 255, 1.0));
        assert!(is_white_core(235, 232, 230, chat_white_alpha(235, 232, 230)));
        assert!(!is_white_core(204, 204, 204, chat_white_alpha(204, 204, 204)));

        for rgb in [
            (102, 204, 255), // cyan system
            (212, 212, 37),  // yellow system
            (255, 136, 204), // party pink
            (204, 136, 255), // guild purple
            (102, 255, 102), // whisper green
            (255, 170, 85),  // buddy orange
            (223, 176, 207), // pink megaphone backdrop
            (119, 119, 119), // chat dark backdrop ceiling
        ] {
            assert_eq!(chat_white_alpha(rgb.0, rgb.1, rgb.2), 0.0);
        }
    }

    fn draw_fake_row_text(img: &mut RgbImage, y0: u32, x_start: u32, char_count: u32, color: Rgb<u8>) {
        for i in 0..char_count {
            let cx = x_start + i * 10;
            for dy in 1..11 {
                for dx in 1..7 {
                    if (dx + dy) % 2 == 0 || dx == 1 || dy == 5 {
                        if cx + dx < img.width() && y0 + dy < img.height() {
                            img.put_pixel(cx + dx, y0 + dy, color);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn extract_white_chat_canvas_keeps_only_white_rows_and_separates_tight_lines() {
        let mut roi = RgbImage::from_pixel(550, 92, Rgb([40, 40, 40]));
        // Row 0 (y=1..12): cyan system text -> excluded
        draw_fake_row_text(&mut roi, 1, 5, 18, Rgb([102, 204, 255]));
        // Row 1 (y=14..25): white player 1 -> kept
        draw_fake_row_text(&mut roi, 14, 5, 14, Rgb([255, 255, 255]));
        // Row 2 (y=27..38): white player 2 only 1px below row 1 -> kept separately
        draw_fake_row_text(&mut roi, 27, 5, 10, Rgb([255, 255, 255]));
        // Row 3 (y=40..51): pink megaphone banner containing a 34px white CH05 badge -> excluded
        for y in 40..52 {
            for x in 2..540 {
                roi.put_pixel(x, y, Rgb([220, 172, 205]));
            }
            for x in 166..200 {
                if y == 42 || y == 49 {
                    roi.put_pixel(x, y, Rgb([255, 255, 255]));
                }
            }
        }
        // Row 4 (y=53..64): gray system line -> excluded
        draw_fake_row_text(&mut roi, 53, 5, 12, Rgb([190, 190, 190]));
        // Row 5 (y=66..77): white player 3 -> kept
        draw_fake_row_text(&mut roi, 66, 5, 16, Rgb([255, 255, 255]));

        let prep = extract_white_chat_canvas(&roi).expect("should extract 3 white lines");
        assert_eq!(prep.slots.len(), 3);
        assert!(prep.slots[1].y_min - prep.slots[0].y_max >= 18);
        assert!(prep.slots[2].y_min - prep.slots[1].y_max >= 18);

        // Background color change outside white text must not change the synthesized canvas
        let mut bg_changed = roi.clone();
        for y in 14..26 {
            for x in 300..450 {
                bg_changed.put_pixel(x, y, Rgb([95, 95, 95]));
            }
        }
        let prep_bg = extract_white_chat_canvas(&bg_changed).unwrap();
        assert!(!chat_canvas_changed(&prep.canvas, &prep_bg.canvas));

        // Changing white chat text triggers canvas diff
        draw_fake_row_text(&mut bg_changed, 27, 110, 2, Rgb([255, 255, 255]));
        let prep_txt = extract_white_chat_canvas(&bg_changed).unwrap();
        assert!(chat_canvas_changed(&prep.canvas, &prep_txt.canvas));
    }

    #[test]
    fn extract_white_chat_canvas_matches_local_test_assets_when_present() {
        let assets_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../test_assets");
        if !assets_dir.join("聊天-1.png").is_file() {
            return;
        }

        let chat_roi = RoiConfig::default_chat();
        let cases = [
            ("聊天-1.png", 4usize),
            ("聊天-2.png", 5usize),
            ("聊天-3.png", 6usize),
            ("喇叭-1.png", 0usize),
            ("喇叭-2.png", 0usize),
            ("喇叭-3.png", 0usize),
        ];

        for (name, expected_slots) in cases {
            let img = image::open(assets_dir.join(name))
                .expect("asset should open")
                .to_rgb8();
            let tb_h = (0..50u32.min(img.height()))
                .find(|&y| {
                    let p = img.get_pixel(img.width() / 2, y);
                    p[0] <= 240 || p[1] <= 240 || p[2] <= 240
                })
                .unwrap_or(0);
            let client = image::imageops::crop_imm(
                &img,
                0,
                tb_h,
                img.width(),
                img.height() - tb_h,
            )
            .to_image();
            let roi_img = crop_roi(&client, &chat_roi);
            let count = extract_white_chat_canvas(&roi_img).map_or(0, |p| p.slots.len());
            assert_eq!(count, expected_slots, "unexpected slot count for {name}");
        }
    }
}
