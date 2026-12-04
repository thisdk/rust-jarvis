#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
pub mod window;

#[cfg(not(windows))]
pub mod window {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use crate::models::{PickerHoverInfo, WindowInfo};

    pub fn query_window_info(_hwnd_raw: isize) -> Option<WindowInfo> {
        None
    }

    pub fn enumerate_visible_windows(_exclude_hwnd: isize) -> Vec<WindowInfo> {
        Vec::new()
    }

    pub fn start_cursor_picker<F1, F2, F3>(
        _own_hwnd: isize,
        _picking_flag: Arc<AtomicBool>,
        _on_hover: F1,
        _on_complete: F2,
        on_cancel: F3,
    ) where
        F1: Fn(Option<PickerHoverInfo>) + Send + 'static,
        F2: Fn(isize) + Send + 'static,
        F3: Fn() + Send + 'static,
    {
        on_cancel();
    }
}

#[cfg(not(windows))]
pub mod capture {
    use image::RgbImage;

    pub struct WgcSession;

    impl WgcSession {
        pub fn start(_hwnd_raw: isize) -> Result<Self, String> {
            Err("WGC 仅支持 Windows 平台".to_string())
        }

        pub fn latest_frame(&self) -> Option<(u64, std::sync::Arc<RgbImage>)> {
            None
        }

        pub fn has_received_frame(&self) -> bool {
            false
        }

        pub fn elapsed_since_start(&self) -> std::time::Duration {
            std::time::Duration::ZERO
        }

        pub fn is_finished(&self) -> bool {
            true
        }

        pub fn stop(self) {}
    }

    pub fn capture_client_print_window(_hwnd_raw: isize) -> Result<RgbImage, String> {
        Err("PrintWindow 仅支持 Windows 平台".to_string())
    }
}
