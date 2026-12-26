//! OCR 公共运行时与模型路径解析。
//!
//! 关键兼容性设计：
//! 1. 通过 `diag::windows_version()` 检查系统真实内部版本，若低于 Win10 1903（Build 18362，
//!    例如 Win10 LTSC 2019 Build 17763），启动阶段**彻底跳过 `ort-gpu/`**，避免触发
//!    `dxcore.dll` 缺失或 `ort` 全局 `G_ORT_DYLIB_PATH` 锁死及原生 SEH 闪退；
//! 2. 在 1903+ 系统先探测 `DirectML.dll` 与导出符号再调用 `ort::init_from`，
//!    确保仅在 100% 验证通过时锁定 DirectML 运行时，否则干净 `FreeLibrary` 并回退根目录 CPU 版。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::diag;

const DET_MODEL_FILE: &str = "ch_PP-OCRv5_mobile_det.onnx";
const CLS_MODEL_FILE: &str = "ch_ppocr_mobile_v2.0_cls_infer.onnx";
const REC_MODEL_FILE: &str = "ch_PP-OCRv5_rec_mobile_infer.onnx";
/// Windows 10 Version 1903（WDDM 2.6 / dxcore.dll 最低要求版本）。
const MIN_DIRECTML_WIN10_BUILD: u32 = 18362;

/// 三个 PaddleOCR v5 ONNX 模型文件的解析路径。
#[derive(Debug, Clone)]
pub struct ModelPaths {
    pub det: PathBuf,
    pub cls: PathBuf,
    pub rec: PathBuf,
}

/// 进程级 ONNX Runtime 初始化完成后的能力与路径元信息。
#[derive(Debug, Clone)]
pub struct OcrRuntimeInfo {
    pub gpu_available: bool,
    pub gpu_unavailable_reason: Option<String>,
    pub loaded_dll: Option<PathBuf>,
}

/// 按环境变量 -> 可执行文件同级目录 -> 开发工作目录的顺序查找 PaddleOCR 模型目录。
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

/// 进程内幂等初始化 ONNX Runtime（由 `OnceLock` 保证全局仅执行一次）。
pub fn ensure_ort_initialized() -> Result<OcrRuntimeInfo, String> {
    static INIT: OnceLock<Result<OcrRuntimeInfo, String>> = OnceLock::new();
    INIT.get_or_init(init_ort_once).clone()
}

#[cfg(not(windows))]
fn init_ort_once() -> Result<OcrRuntimeInfo, String> {
    diag::log_step("非 Windows 平台，跳过 DirectML 运行时初始化");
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
fn load_dll_isolated(path: &Path) -> Result<windows::Win32::Foundation::HMODULE, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::LibraryLoader::{
        LoadLibraryExW, LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // 显式指定三重搜索顺序：
    // 1. DLL 自身所在目录（确保 `ort-gpu/onnxruntime.dll` 优先找到同目录 DirectML.dll）
    // 2. 应用程序根目录（找到随包分发的 VC++ 2015-2022 CRT 运行库）
    // 3. 系统默认目录（System32 下的 dxcore.dll / d3d12.dll）
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
        | LOAD_LIBRARY_SEARCH_APPLICATION_DIR
        | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;

    match unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, flags) } {
        Ok(m) => Ok(m),
        Err(err) => {
            let raw_code = err.code().0 as u32;
            let win32_code = ((raw_code >> 16) == 0x8007).then_some(raw_code & 0xFFFF);
            let hint = match win32_code {
                Some(126) => "缺少依赖 DLL（如 dxcore.dll / DirectML.dll / VC++ 运行库）",
                Some(127) => "系统运行库或 DirectX 12 组件版本过旧，缺少所需入口点",
                Some(193) => "DLL 位数与程序不匹配或文件已损坏（需 64 位 x64 版本）",
                _ => "系统不支持或组件加载失败",
            };
            Err(format!("加载 {} 失败: {hint} ({err})", path.display()))
        }
    }
}

/// 预加载指定路径的 `onnxruntime.dll`，并校验基础 `OrtGetApiBase` 与 DirectML 导出符号。
#[cfg(windows)]
fn preload_ort_dll(
    path: &Path,
) -> Result<(windows::Win32::Foundation::HMODULE, bool), String> {
    use windows::core::PCSTR;
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::GetProcAddress;

    let hmodule = load_dll_isolated(path)?;

    let has_base =
        unsafe { GetProcAddress(hmodule, PCSTR(b"OrtGetApiBase\0".as_ptr())) }.is_some();
    if !has_base {
        let _ = unsafe { FreeLibrary(hmodule) };
        return Err(format!("{} 缺少 OrtGetApiBase 导出", path.display()));
    }

    let has_dml = unsafe {
        GetProcAddress(
            hmodule,
            PCSTR(b"OrtSessionOptionsAppendExecutionProvider_DML\0".as_ptr()),
        )
    }
    .is_some();

    Ok((hmodule, has_dml))
}

/// 在真正调用 `ort::init_from` 之前预先验证 `ort-gpu/DirectML.dll` 在当前 OS 可独立装载。
#[cfg(windows)]
fn probe_directml_sibling(ort_gpu_dll: &Path) -> Result<(), String> {
    use windows::Win32::Foundation::FreeLibrary;

    let Some(dir) = ort_gpu_dll.parent() else {
        return Ok(());
    };
    let dml_path = dir.join("DirectML.dll");
    if !dml_path.is_file() {
        return Err("ort-gpu 目录缺少 DirectML.dll".to_string());
    }
    let hmod = load_dll_isolated(&dml_path)?;
    let _ = unsafe { FreeLibrary(hmod) };
    Ok(())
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
fn force_cpu_env_enabled() -> bool {
    std::env::var("JARVIS_FORCE_CPU_RUNTIME")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false)
}

#[cfg(windows)]
fn init_ort_once() -> Result<OcrRuntimeInfo, String> {
    use windows::Win32::Foundation::FreeLibrary;

    diag::log_step("开始初始化 ONNX Runtime...");

    if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            let abs = make_absolute(PathBuf::from(trimmed));
            if !abs.is_file() {
                return Err(format!("找不到指定的 onnxruntime.dll: {trimmed}"));
            }
            let (hmod, has_dml) = preload_ort_dll(&abs)?;
            if let Err(err) = commit_ort_from(&abs) {
                let _ = unsafe { FreeLibrary(hmod) };
                return Err(err);
            }
            diag::log_step(&format!(
                "已从 ORT_DYLIB_PATH 初始化 ONNX Runtime: {} (has_dml={has_dml})",
                abs.display()
            ));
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

    let os_gpu_block_reason = if force_cpu_env_enabled() {
        Some("已通过 JARVIS_FORCE_CPU_RUNTIME 强制启用纯 CPU 运行时".to_string())
    } else if let Some((maj, min, build)) = diag::windows_version() {
        if maj < 10 || (maj == 10 && build < MIN_DIRECTML_WIN10_BUILD) {
            Some(format!(
                "当前系统 Windows {maj}.{min} (Build {build}) 低于 Win10 1903 (Build {MIN_DIRECTML_WIN10_BUILD})，已自动跳过 GPU DirectML 并使用纯 CPU 模式"
            ))
        } else {
            None
        }
    } else {
        None
    };

    let gpu_reason: Option<String> = if let Some(reason) = os_gpu_block_reason {
        diag::log_step(&reason);
        Some(reason)
    } else if let Some(gpu_dll) = collect_ort_candidates("ort-gpu/onnxruntime.dll")
        .into_iter()
        .find(|p| p.is_file())
    {
        let gpu_abs = make_absolute(gpu_dll);
        if let Err(dml_err) = probe_directml_sibling(&gpu_abs) {
            let reason = format!("DirectML 探测失败，已自动回退 CPU: {dml_err}");
            diag::log_step(&reason);
            Some(reason)
        } else {
            match preload_ort_dll(&gpu_abs) {
                Ok((hmod, true)) => match commit_ort_from(&gpu_abs) {
                    Ok(()) => {
                        diag::log_step(&format!(
                            "已加载 DirectML GPU 运行时: {}",
                            gpu_abs.display()
                        ));
                        return Ok(OcrRuntimeInfo {
                            gpu_available: true,
                            gpu_unavailable_reason: None,
                            loaded_dll: Some(gpu_abs),
                        });
                    }
                    Err(err) => {
                        let _ = unsafe { FreeLibrary(hmod) };
                        let reason = format!(
                            "初始化 DirectML GPU 运行时失败，已自动回退 CPU: {err}"
                        );
                        diag::log_step(&reason);
                        Some(reason)
                    }
                },
                Ok((hmod, false)) => {
                    let _ = unsafe { FreeLibrary(hmod) };
                    let reason = "ort-gpu/onnxruntime.dll 未导出 DirectML GPU 接口".to_string();
                    diag::log_step(&reason);
                    Some(reason)
                }
                Err(err) => {
                    let reason = format!(
                        "当前系统不支持 DirectML GPU，已自动回退 CPU: {err}"
                    );
                    diag::log_step(&reason);
                    Some(reason)
                }
            }
        }
    } else {
        let reason = "未检测到 ort-gpu/onnxruntime.dll，当前仅可使用 CPU 识别".to_string();
        diag::log_step(&reason);
        Some(reason)
    };

    let cpu_dll = collect_ort_candidates("onnxruntime.dll")
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| {
            "找不到 onnxruntime.dll，请将压缩包完整解压到同一目录后再运行".to_string()
        })?;
    let cpu_abs = make_absolute(cpu_dll);
    diag::log_step(&format!("加载纯 CPU ONNX Runtime: {}", cpu_abs.display()));
    let (hmod, has_dml) = preload_ort_dll(&cpu_abs)?;
    if let Err(err) = commit_ort_from(&cpu_abs) {
        let _ = unsafe { FreeLibrary(hmod) };
        return Err(err);
    }

    Ok(OcrRuntimeInfo {
        gpu_available: has_dml,
        gpu_unavailable_reason: if has_dml { None } else { gpu_reason },
        loaded_dll: Some(cpu_abs),
    })
}
