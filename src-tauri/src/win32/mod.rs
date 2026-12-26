#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
pub mod input;
#[cfg(windows)]
pub mod window;

/// Geometry of a window's client area relative to its DWM window frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientFrameGeometry {
    pub frame_width: u32,
    pub frame_height: u32,
    pub offset_x: u32,
    pub offset_y: u32,
    pub client_width: u32,
    pub client_height: u32,
}

/// Resolves the `(x, y, width, height)` client crop rectangle inside a WGC frame buffer (`fb_w x fb_h`),
/// correcting DPI-virtualized `GetClientRect` dimensions when DWM/WGC captures physical frame pixels.
pub fn resolve_client_crop_in_frame(
    geom: Option<ClientFrameGeometry>,
    fb_w: u32,
    fb_h: u32,
) -> (u32, u32, u32, u32) {
    if fb_w == 0 || fb_h == 0 {
        return (0, 0, fb_w, fb_h);
    }
    let Some(g) = geom else {
        return (0, 0, fb_w, fb_h);
    };
    if g.frame_width == 0
        || g.frame_height == 0
        || g.client_width == 0
        || g.client_height == 0
        || g.offset_x >= g.frame_width / 3
        || g.offset_y >= g.frame_height / 2
    {
        return (0, 0, fb_w, fb_h);
    }

    let avail_w = g.frame_width.saturating_sub(g.offset_x);
    let avail_h = g.frame_height.saturating_sub(g.offset_y);
    if avail_w == 0 || avail_h == 0 {
        return (0, 0, fb_w, fb_h);
    }

    let expected_w = g.frame_width.saturating_sub(g.offset_x.saturating_mul(2));
    let expected_h = g
        .frame_height
        .saturating_sub(g.offset_y.saturating_add(g.offset_x));

    let (eff_cw, eff_ch) = if expected_w > 0 && expected_h > 0 {
        let ratio_x = expected_w as f32 / g.client_width as f32;
        let ratio_y = expected_h as f32 / g.client_height as f32;
        let max_ratio = ratio_x.max(ratio_y);
        if ratio_x > 1.05 && ratio_y > 1.05 && (ratio_x - ratio_y).abs() <= 0.08 * max_ratio {
            (expected_w, expected_h)
        } else {
            (g.client_width.min(avail_w), g.client_height.min(avail_h))
        }
    } else {
        (g.client_width.min(avail_w), g.client_height.min(avail_h))
    };

    let (mut ox, mut oy, mut cw, mut ch) = if (g.frame_width, g.frame_height) == (fb_w, fb_h) {
        (g.offset_x, g.offset_y, eff_cw, eff_ch)
    } else {
        let sx = fb_w as f32 / g.frame_width as f32;
        let sy = fb_h as f32 / g.frame_height as f32;
        (
            (g.offset_x as f32 * sx).round() as u32,
            (g.offset_y as f32 * sy).round() as u32,
            (eff_cw as f32 * sx).round().max(1.0) as u32,
            (eff_ch as f32 * sy).round().max(1.0) as u32,
        )
    };

    if ox >= fb_w || oy >= fb_h {
        return (0, 0, fb_w, fb_h);
    }
    ox = ox.min(fb_w - 1);
    oy = oy.min(fb_h - 1);
    cw = cw.max(1).min(fb_w - ox);
    ch = ch.max(1).min(fb_h - oy);
    (ox, oy, cw, ch)
}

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

#[cfg(not(windows))]
pub mod input {
    use crate::models::KeySendMode;

    pub fn is_window_foreground(_hwnd_raw: isize) -> bool {
        false
    }

    pub fn is_vk_pressed(_vk: u16) -> bool {
        false
    }

    pub fn send_key_event(
        _hwnd_raw: isize,
        _mode: KeySendMode,
        _vk: u16,
        _scan: u16,
        _extended: bool,
        _key_up: bool,
        _repeat: bool,
    ) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_normal_100_percent_dpi_client_crop() {
        let geom = ClientFrameGeometry {
            frame_width: 1296,
            frame_height: 759,
            offset_x: 8,
            offset_y: 31,
            client_width: 1280,
            client_height: 720,
        };
        assert_eq!(
            resolve_client_crop_in_frame(Some(geom), 1296, 759),
            (8, 31, 1280, 720)
        );
    }

    #[test]
    fn resolves_150_percent_dpi_virtualized_client_inside_physical_wgc_frame() {
        let geom = ClientFrameGeometry {
            frame_width: 1944,
            frame_height: 1138,
            offset_x: 12,
            offset_y: 46,
            client_width: 1280,
            client_height: 720,
        };
        assert_eq!(
            resolve_client_crop_in_frame(Some(geom), 1944, 1138),
            (12, 46, 1920, 1080)
        );
    }

    #[test]
    fn resolves_scaled_wgc_framebuffer_when_frame_and_buffer_sizes_differ() {
        let geom = ClientFrameGeometry {
            frame_width: 1944,
            frame_height: 1138,
            offset_x: 12,
            offset_y: 46,
            client_width: 1280,
            client_height: 720,
        };
        assert_eq!(
            resolve_client_crop_in_frame(Some(geom), 1296, 759),
            (8, 31, 1280, 720)
        );
    }

    #[test]
    fn resolves_borderless_fullscreen_window() {
        let geom = ClientFrameGeometry {
            frame_width: 1920,
            frame_height: 1080,
            offset_x: 0,
            offset_y: 0,
            client_width: 1920,
            client_height: 1080,
        };
        assert_eq!(
            resolve_client_crop_in_frame(Some(geom), 1920, 1080),
            (0, 0, 1920, 1080)
        );
    }

    #[test]
    fn ignores_dpi_expansion_for_asymmetric_custom_chrome() {
        let geom = ClientFrameGeometry {
            frame_width: 1220,
            frame_height: 940,
            offset_x: 10,
            offset_y: 30,
            client_width: 1000,
            client_height: 600,
        };
        assert_eq!(
            resolve_client_crop_in_frame(Some(geom), 1220, 940),
            (10, 30, 1000, 600)
        );
    }
}
