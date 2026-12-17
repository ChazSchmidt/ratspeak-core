//! Fitting the desktop window to small screens (issue #73).

use std::sync::atomic::{AtomicU32, Ordering};

use tauri::Manager;

/// Fits a 640×480 screen with its panel and title bar.
pub const MIN_INNER_SIZE: (f64, f64) = (600.0, 360.0);

/// The dashboard's desktop breakpoint, in CSS pixels.
const DESKTOP_MIN_WIDTH: f64 = 769.0;

/// The 1200×800 first window would overflow small screens; fill the work area instead.
pub fn maximize_if_larger_than_screen(window: &tauri::WebviewWindow) {
    let (Ok(Some(monitor)), Ok(size)) = (window.current_monitor(), window.outer_size()) else {
        return;
    };
    let area = monitor.work_area().size;
    if size.width > area.width || size.height > area.height {
        let _ = window.maximize();
    }
}

/// Narrower windows zoom the desktop layout out instead of falling into the phone
/// layout, which drops navigation on short screens. Call on build, resize and
/// scale changes of the `main` window.
pub fn fit_desktop_layout(app: &tauri::AppHandle) {
    static ZOOM_PERMILLE: AtomicU32 = AtomicU32::new(1000);
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let (Ok(size), Ok(scale)) = (window.inner_size(), window.scale_factor()) else {
        return;
    };
    let Some(permille) = zoom_permille(size.to_logical::<f64>(scale).width) else {
        return;
    };
    if ZOOM_PERMILLE.swap(permille, Ordering::Relaxed) != permille {
        let _ = window.set_zoom(f64::from(permille) / 1000.0);
    }
}

/// `None` while minimized. The floor keeps the zoomed CSS width at or above the breakpoint.
fn zoom_permille(logical_width: f64) -> Option<u32> {
    if logical_width < 1.0 {
        return None;
    }
    Some(((logical_width / DESKTOP_MIN_WIDTH).min(1.0) * 1000.0).floor() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_windows_zoom_to_keep_the_desktop_layout() {
        assert_eq!(zoom_permille(1200.0), Some(1000));
        assert_eq!(zoom_permille(769.0), Some(1000));
        assert_eq!(zoom_permille(600.0), Some(780));
        assert_eq!(zoom_permille(0.0), None);
        // The zoomed width never drops below the breakpoint.
        for width in [600.0, 640.0, 700.0, 768.0] {
            let zoom = f64::from(zoom_permille(width).unwrap()) / 1000.0;
            assert!(width / zoom >= DESKTOP_MIN_WIDTH, "{width}");
        }
    }
}
