use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use image::RgbImage;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindow};
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

use crate::win32::resolve_client_crop_in_frame;
use crate::win32::window::get_client_frame_geometry;

struct WindowDcGuard(HWND, HDC);
impl Drop for WindowDcGuard {
    fn drop(&mut self) {
        if !self.1.is_invalid() {
            unsafe {
                ReleaseDC(Some(self.0), self.1);
            }
        }
    }
}

struct MemDcGuard(HDC);
impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct BitmapGuard(HBITMAP);
impl Drop for BitmapGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0 .0));
            }
        }
    }
}

/// Captures the client area of a window using GDI `PrintWindow`.
pub fn capture_client_print_window(hwnd_raw: isize) -> Result<RgbImage, String> {
    if hwnd_raw == 0 {
        return Err("无效窗口句柄".to_string());
    }
    let hwnd = HWND(hwnd_raw as *mut c_void);
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return Err("目标窗口已关闭".to_string());
    }
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return Err("目标窗口已最小化".to_string());
    }

    let mut client_rect = RECT::default();
    unsafe { GetClientRect(hwnd, &mut client_rect) }
        .map_err(|e| format!("获取客户区尺寸失败: {e}"))?;
    let w = client_rect.right - client_rect.left;
    let h = client_rect.bottom - client_rect.top;
    if w <= 0 || h <= 0 {
        return Err("客户区尺寸无效".to_string());
    }

    let hdc_win = unsafe { GetDC(Some(hwnd)) };
    if hdc_win.is_invalid() {
        return Err("获取窗口 DC 失败".to_string());
    }
    let _win_dc_guard = WindowDcGuard(hwnd, hdc_win);

    let hdc_mem = unsafe { CreateCompatibleDC(Some(hdc_win)) };
    if hdc_mem.is_invalid() {
        return Err("创建兼容 DC 失败".to_string());
    }
    let _mem_dc_guard = MemDcGuard(hdc_mem);

    let hbm = unsafe { CreateCompatibleBitmap(hdc_win, w, h) };
    if hbm.is_invalid() {
        return Err("创建兼容位图失败".to_string());
    }
    let _bmp_guard = BitmapGuard(hbm);

    let old_obj = unsafe { SelectObject(hdc_mem, HGDIOBJ(hbm.0)) };

    // 3 = PW_CLIENTONLY (1) | PW_RENDERFULLCONTENT (2)
    let printed = unsafe { PrintWindow(hwnd, hdc_mem, PRINT_WINDOW_FLAGS(3)) }.as_bool()
        || unsafe { PrintWindow(hwnd, hdc_mem, PRINT_WINDOW_FLAGS(1)) }.as_bool();

    // Deselect before calling GetDIBits as recommended by MSDN.
    unsafe {
        SelectObject(hdc_mem, old_obj);
    }

    if !printed {
        return Err("PrintWindow 捕获返回失败".to_string());
    }

    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // top-down DIB
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };

    let pixel_count = (w as usize) * (h as usize);
    let mut bgra = vec![0u8; pixel_count * 4];
    let lines = unsafe {
        GetDIBits(
            hdc_mem,
            hbm,
            0,
            h as u32,
            Some(bgra.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return Err("GetDIBits 读取像素失败".to_string());
    }

    // 使用预分配固定切片 + chunks_exact 写入，消除逐像素 extend_from_slice 的边界检查与容量判断。
    let mut rgb = vec![0u8; pixel_count * 3];
    for (dst, px) in rgb.chunks_exact_mut(3).zip(bgra.chunks_exact(4)) {
        dst[0] = px[2];
        dst[1] = px[1];
        dst[2] = px[0];
    }

    RgbImage::from_raw(w as u32, h as u32, rgb)
        .ok_or_else(|| "构建 RGB 图像缓冲失败".to_string())
}

struct WgcFlags {
    hwnd: isize,
    latest: Arc<Mutex<Option<(u64, Arc<RgbImage>)>>>,
    stop_flag: Arc<AtomicBool>,
}

struct WgcHandler {
    hwnd: isize,
    latest: Arc<Mutex<Option<(u64, Arc<RgbImage>)>>>,
    stop_flag: Arc<AtomicBool>,
    last_grab: Option<Instant>,
    frame_seq: u64,
    scratch: Vec<u8>,
}

impl GraphicsCaptureApiHandler for WgcHandler {
    type Flags = WgcFlags;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            hwnd: ctx.flags.hwnd,
            latest: ctx.flags.latest,
            stop_flag: ctx.flags.stop_flag,
            last_grab: None,
            frame_seq: 0,
            scratch: Vec::new(),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        if self.stop_flag.load(Ordering::Relaxed) {
            capture_control.stop();
            return Ok(());
        }

        // 将像素解包频率限制在约 2 FPS（450ms 间隔），避免在 60FPS 游戏画面下做无谓拷贝。
        if let Some(prev) = self.last_grab {
            if prev.elapsed() < Duration::from_millis(450) {
                return Ok(());
            }
        }

        let fb = frame.buffer()?;
        let fw = fb.width();
        let fh = fb.height();
        if fw == 0 || fh == 0 {
            return Ok(());
        }

        let rgba = fb.as_nopadding_buffer(&mut self.scratch);
        let (cx, cy, cw, ch) =
            resolve_client_crop_in_frame(get_client_frame_geometry(self.hwnd), fw, fh);

        let cw_usize = cw as usize;
        let ch_usize = ch as usize;
        if cw_usize == 0 || ch_usize == 0 {
            return Ok(());
        }
        let frame_stride = (fw as usize) * 4;
        let dst_row_bytes = cw_usize * 3;
        let last_row_end =
            (cy as usize + ch_usize - 1) * frame_stride + (cx as usize + cw_usize) * 4;
        if last_row_end > rgba.len() {
            return Ok(());
        }

        let mut rgb = vec![0u8; dst_row_bytes * ch_usize];
        for (row_idx, dst_row) in rgb.chunks_exact_mut(dst_row_bytes).enumerate() {
            let src_start = (cy as usize + row_idx) * frame_stride + (cx as usize) * 4;
            let src_end = src_start + cw_usize * 4;
            for (dst_px, src_px) in dst_row
                .chunks_exact_mut(3)
                .zip(rgba[src_start..src_end].chunks_exact(4))
            {
                dst_px[0] = src_px[0];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[2];
            }
        }

        if let Some(img) = RgbImage::from_raw(cw, ch, rgb) {
            self.frame_seq = self.frame_seq.wrapping_add(1);
            let shared = Arc::new(img);
            if let Ok(mut guard) = self.latest.lock() {
                *guard = Some((self.frame_seq, shared));
            }
            self.last_grab = Some(Instant::now());
        }

        Ok(())
    }
}

/// Manages a background Windows Graphics Capture session for a single HWND.
pub struct WgcSession {
    latest: Arc<Mutex<Option<(u64, Arc<RgbImage>)>>>,
    stop_flag: Arc<AtomicBool>,
    control: Option<CaptureControl<WgcHandler, Box<dyn std::error::Error + Send + Sync>>>,
    started_at: Instant,
}

impl WgcSession {
    pub fn start(hwnd_raw: isize) -> Result<Self, String> {
        if !GraphicsCaptureApi::is_supported().unwrap_or(false) {
            return Err("当前系统不支持 Windows Graphics Capture".to_string());
        }

        let cursor_settings = if GraphicsCaptureApi::is_cursor_settings_supported().unwrap_or(false) {
            CursorCaptureSettings::WithoutCursor
        } else {
            CursorCaptureSettings::Default
        };

        let border_settings = if GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
            DrawBorderSettings::WithoutBorder
        } else {
            DrawBorderSettings::Default
        };

        let interval_settings =
            if GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false) {
                MinimumUpdateIntervalSettings::Custom(Duration::from_millis(450))
            } else {
                MinimumUpdateIntervalSettings::Default
            };

        let latest = Arc::new(Mutex::new(None));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let flags = WgcFlags {
            hwnd: hwnd_raw,
            latest: latest.clone(),
            stop_flag: stop_flag.clone(),
        };

        let window = Window::from_raw_hwnd(hwnd_raw as *mut c_void);
        let settings = Settings::new(
            window,
            cursor_settings,
            border_settings,
            SecondaryWindowSettings::Default,
            interval_settings,
            DirtyRegionSettings::Default,
            ColorFormat::Rgba8,
            flags,
        );

        let control = WgcHandler::start_free_threaded(settings)
            .map_err(|e| format!("启动 WGC 捕获失败: {e}"))?;

        Ok(Self {
            latest,
            stop_flag,
            control: Some(control),
            started_at: Instant::now(),
        })
    }

    pub fn latest_frame(&self) -> Option<(u64, Arc<RgbImage>)> {
        self.latest
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|(seq, img)| (*seq, Arc::clone(img))))
    }

    pub fn has_received_frame(&self) -> bool {
        self.latest
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    pub fn elapsed_since_start(&self) -> Duration {
        self.started_at.elapsed()
    }

    pub fn is_finished(&self) -> bool {
        self.control
            .as_ref()
            .is_none_or(|c| c.is_finished())
    }

    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(ctrl) = self.control.take() {
            let _ = ctrl.stop();
        }
    }
}
