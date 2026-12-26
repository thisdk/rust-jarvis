use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const DET_MODEL_FILE: &str = "ch_PP-OCRv5_mobile_det.onnx";
const CLS_MODEL_FILE: &str = "ch_ppocr_mobile_v2.0_cls_infer.onnx";
const REC_MODEL_FILE: &str = "ch_PP-OCRv5_rec_mobile_infer.onnx";

/// Resolved filesystem paths to the three PaddleOCR v5 ONNX models.
#[derive(Debug, Clone)]
pub struct ModelPaths {
    pub det: PathBuf,
    pub cls: PathBuf,
    pub rec: PathBuf,
}

/// Runtime capability metadata discovered when initializing ONNX Runtime once per process.
#[derive(Debug, Clone)]
pub struct OcrRuntimeInfo {
    pub gpu_available: bool,
    pub gpu_unavailable_reason: Option<String>,
    pub loaded_dll: Option<PathBuf>,
}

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

pub fn find_model_paths() -> Result<ModelPaths, String> {
    let dir = find_models_dir()?;
    Ok(ModelPaths {
        det: dir.join(DET_MODEL_FILE),
        cls: dir.join(CLS_MODEL_FILE),
        rec: dir.join(REC_MODEL_FILE),
    })
}

fn has_all_models(dir: &Path) -> bool {
    dir.join(DET_MODEL_FILE).is_file()
        && dir.join(CLS_MODEL_FILE).is_file()
        && dir.join(REC_MODEL_FILE).is_file()
}

/// Initializes ONNX Runtime once per process, preferring the `ort-gpu/` DirectML runtime when
/// compatible with the host Windows version and transparently falling back to root pure-CPU
/// `onnxruntime.dll` (e.g. on Windows 10 LTSC 2019 without `dxcore.dll`).
pub fn ensure_ort_initialized() -> Result<OcrRuntimeInfo, String> {
    static INIT: OnceLock<Result<OcrRuntimeInfo, String>> = OnceLock::new();
    INIT.get_or_init(init_ort_once).clone()
}

#[cfg(not(windows))]
fn init_ort_once() -> Result<OcrRuntimeInfo, String> {
    Ok(OcrRuntimeInfo {
        gpu_available: false,
        gpu_unavailable_reason: Some("GPU DirectML 识别仅支持 Windows 平台".to_string()),
        loaded_dll: None,
    })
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

#[cfg(windows)]
fn preload_ort_dll(path: &Path) -> Result<bool, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_APPLICATION_DIR,
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // Search order:
    // 1. DLL's own directory (`ort-gpu/` for DirectML.dll & provider DLL)
    // 2. Application root (`rust-jarvis.exe` dir for bundled MSVC CRT DLLs)
    // 3. System default dirs (`System32` for `dxcore.dll` / `d3d12.dll`)
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
        | LOAD_LIBRARY_SEARCH_APPLICATION_DIR
        | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;

    let hmodule = match unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, flags) } {
        Ok(m) => m,
        Err(err) => {
            let raw_code = err.code().0 as u32;
            let win32_code = ((raw_code >> 16) == 0x8007).then_some(raw_code & 0xFFFF);
            let hint = match win32_code {
                Some(126) => "缺少依赖 DLL（如 dxcore.dll / DirectML.dll / VC++ 运行库）",
                Some(127) => "系统运行库或 DirectX 12 组件版本过旧，缺少所需入口点",
                Some(193) => "DLL 位数与程序不匹配或文件已损坏（需 64 位 x64 版本）",
                _ => "系统不支持或组件加载失败",
            };
            return Err(format!(
                "加载 {} 失败: {hint} ({err})",
                path.display()
            ));
        }
    };

    let has_dml = unsafe {
        GetProcAddress(
            hmodule,
            PCSTR(b"OrtSessionOptionsAppendExecutionProvider_DML\0".as_ptr()),
        )
    }
    .is_some();

    Ok(has_dml)
}

#[cfg(windows)]
fn collect_ort_candidates(subpath: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            out.push(exe_dir.join(subpath));
        }
    }
    out.push(PathBuf::from(subpath));
    out
}

#[cfg(windows)]
fn commit_ort_from(path: &Path) -> Result<(), String> {
    let dll_str = path.to_string_lossy().into_owned();
    ort::init_from(&dll_str)
        .commit()
        .map_err(|e| format!("初始化 ONNX Runtime 环境失败 ({dll_str}): {e}"))?;
    Ok(())
}

#[cfg(windows)]
fn init_ort_once() -> Result<OcrRuntimeInfo, String> {
    if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            let abs = make_absolute(PathBuf::from(trimmed));
            if !abs.is_file() {
                return Err(format!("找不到指定的 onnxruntime.dll: {trimmed}"));
            }
            let has_dml = preload_ort_dll(&abs)?;
            commit_ort_from(&abs)?;
            return Ok(OcrRuntimeInfo {
                gpu_available: has_dml,
                gpu_unavailable_reason: if has_dml {
                    None
                } else {
                    Some("当前 ONNX Runtime 未包含 DirectML GPU 支持".to_string())
                },
                loaded_dll: Some(abs),
            });
        }
    }

    let mut gpu_reason: Option<String> = None;

    if let Some(gpu_dll) = collect_ort_candidates("ort-gpu/onnxruntime.dll")
        .into_iter()
        .find(|p| p.is_file())
    {
        let gpu_abs = make_absolute(gpu_dll);
        match preload_ort_dll(&gpu_abs) {
            Ok(true) => {
                commit_ort_from(&gpu_abs)?;
                return Ok(OcrRuntimeInfo {
                    gpu_available: true,
                    gpu_unavailable_reason: None,
                    loaded_dll: Some(gpu_abs),
                });
            }
            Ok(false) => {
                gpu_reason = Some("ort-gpu/onnxruntime.dll 未导出 DirectML GPU 接口".to_string());
            }
            Err(err) => {
                gpu_reason = Some(format!(
                    "当前系统不支持 DirectML GPU（可能为 Win10 1809/LTSC 2019 或缺少 DX12 组件），已自动回退 CPU: {err}"
                ));
            }
        }
    } else {
        gpu_reason = Some("未检测到 ort-gpu/onnxruntime.dll，当前仅可使用 CPU 识别".to_string());
    }

    let cpu_dll = collect_ort_candidates("onnxruntime.dll")
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| {
            "找不到 onnxruntime.dll，请将压缩包完整解压到同一目录后再运行".to_string()
        })?;
    let cpu_abs = make_absolute(cpu_dll);
    let has_dml = preload_ort_dll(&cpu_abs)?;
    commit_ort_from(&cpu_abs)?;

    Ok(OcrRuntimeInfo {
        gpu_available: has_dml,
        gpu_unavailable_reason: if has_dml { None } else { gpu_reason },
        loaded_dll: Some(cpu_abs),
    })
}
