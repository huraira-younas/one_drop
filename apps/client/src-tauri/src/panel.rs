//! Quick Drop: a small panel that opens from the menu bar icon (macOS) or
//! the tray icon (Windows, Linux). Files dropped on a device in it are sent
//! at once, without opening the main window. The panel's page
//! (`panel.html`) gets its state from the main window's page, which also
//! runs the browser engine, so browsers on the website are there too.
//!
//! It floats above other windows and stays open when another app gets the
//! focus, so files can be dragged to it from Finder or Explorer. A click on
//! the icon, Escape, or moving the mouse away after a drop closes it.

use tauri::{AppHandle, Emitter, Manager};

#[cfg(desktop)]
pub use desktop::*;

/// The panel window's label.
pub const LABEL: &str = "panel";

/// Hides the panel, if it is open. Phones have none.
pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.hide();
        // The main window's page stops sending it snapshots until it is
        // shown again.
        let _ = app.emit_to("main", "panel-hidden", ());
    }
}

/// Hides the panel (Escape, or after sending).
#[tauri::command]
pub fn panel_hide(app: AppHandle) {
    hide(&app);
}

/// Opens the main window and closes the panel.
#[tauri::command]
pub fn panel_open_main(app: AppHandle) {
    hide(&app);
    #[cfg(desktop)]
    crate::tray::show(&app);
}

#[cfg(desktop)]
mod desktop {
    use super::{LABEL, hide};
    #[cfg(any(target_os = "macos", windows))]
    use tauri::window::{Effect, EffectState, EffectsBuilder};
    use tauri::{
        AppHandle, Emitter, Manager, PhysicalPosition, Rect, WebviewUrl, WebviewWindow,
        WebviewWindowBuilder,
    };

    /// The panel's size in points, and its gap from the icon.
    const WIDTH: f64 = 340.0;
    const HEIGHT: f64 = 480.0;
    const GAP: f64 = 6.0;

    /// Opens the panel next to `icon` (the tray icon's place on screen, if
    /// the system tells), or closes it if it is open.
    pub fn toggle(app: &AppHandle, icon: Option<Rect>) {
        let window = match app.get_webview_window(LABEL) {
            Some(window) => window,
            None => match build(app) {
                Ok(window) => window,
                Err(err) => {
                    tracing::warn!("opening Quick Drop: {err}");
                    crate::tray::show(app);
                    return;
                }
            },
        };
        if window.is_visible().unwrap_or(false) {
            hide(app);
            return;
        }
        place(app, &window, icon);
        show(&window);
    }

    /// Makes the panel ahead of time, hidden, so the first click shows a
    /// page that has already loaded and drawn.
    pub fn prepare(app: &AppHandle) {
        if app.try_state::<crate::tray::Installed>().is_none()
            || app.get_webview_window(LABEL).is_some()
        {
            return;
        }
        if let Err(err) = build(app) {
            tracing::warn!("preparing Quick Drop: {err}");
        }
    }

    pub fn show(window: &WebviewWindow) {
        #[cfg(target_os = "macos")]
        let fading = fade::begin(window);
        let _ = window.show();
        let _ = window.set_focus();
        #[cfg(target_os = "macos")]
        if fading {
            fade::end(window);
        }
        // The page keeps what it showed last; the main window's page sends
        // it the latest at once.
        let _ = window.emit_to(LABEL, "panel-shown", ());
        let _ = window.emit_to("main", "panel-open", ());
    }

    /// On macOS the panel fades in, as system panels do, so its glass and
    /// shadow do not pop onto the screen.
    #[cfg(target_os = "macos")]
    mod fade {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSAnimatablePropertyContainer, NSAnimationContext, NSWindow};
        use tauri::WebviewWindow;

        fn with(window: &WebviewWindow, f: impl FnOnce(&NSWindow)) -> bool {
            if MainThreadMarker::new().is_none() {
                return false;
            }
            let Ok(ptr) = window.ns_window() else {
                return false;
            };
            // SAFETY: the pointer is the panel's own NSWindow, alive while
            // `window` is, and this is the main thread.
            f(unsafe { &*ptr.cast::<NSWindow>() });
            true
        }

        /// Clear before it is shown.
        pub fn begin(window: &WebviewWindow) -> bool {
            with(window, |w| w.setAlphaValue(0.0))
        }

        /// Then fully there, quickly.
        pub fn end(window: &WebviewWindow) {
            with(window, |w| {
                NSAnimationContext::beginGrouping();
                NSAnimationContext::currentContext().setDuration(0.14);
                w.animator().setAlphaValue(1.0);
                NSAnimationContext::endGrouping();
            });
        }
    }

    /// While a system dialog (the file picker) is open the panel stops
    /// floating, so the dialog is never behind it.
    pub struct Lowered(Option<WebviewWindow>);

    impl Lowered {
        pub fn new(app: &AppHandle) -> Self {
            let window = app
                .get_webview_window(LABEL)
                .filter(|w| w.is_visible().unwrap_or(false));
            if let Some(w) = &window {
                let _ = w.set_always_on_top(false);
            }
            Self(window)
        }
    }

    impl Drop for Lowered {
        fn drop(&mut self) {
            if let Some(w) = &self.0 {
                let _ = w.set_always_on_top(true);
            }
        }
    }

    fn build(app: &AppHandle) -> tauri::Result<WebviewWindow> {
        let builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("panel.html".into()))
            .title("Quick Drop")
            .inner_size(WIDTH, HEIGHT)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .decorations(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .shadow(true)
            .visible(false)
            .focused(false);
        // The system's own frosted material behind the page: Liquid Glass on
        // macOS 26 and later, the popover material before; acrylic on
        // Windows. Linux draws the page's own background.
        #[cfg(any(target_os = "macos", windows))]
        let builder = builder.transparent(true).effects(
            EffectsBuilder::new()
                .effect(Effect::LiquidGlassRegular)
                .effect(Effect::Popover)
                .effect(Effect::Acrylic)
                .state(EffectState::Active)
                .radius(16.0)
                .build(),
        );
        let window = builder.build()?;
        if let Some(engine) = app.try_state::<std::sync::Arc<crate::engine::Engine>>() {
            engine.apply_theme();
        }
        Ok(window)
    }

    /// Puts the panel under the icon (menu bar at the top) or above it
    /// (taskbar at the bottom), inside the screen's free area. Without an
    /// icon place, next to the mouse.
    ///
    /// The icon's place, the screens and their free areas all come in
    /// physical pixels, each screen at its own scale, so the screen is
    /// found here rather than with `monitor_from_point` (which macOS answers
    /// in points).
    fn place(app: &AppHandle, window: &WebviewWindow, icon: Option<Rect>) {
        let (anchor_x, anchor_top, anchor_bottom) = match icon {
            Some(rect) => {
                let scale = window.scale_factor().unwrap_or(1.0);
                let pos: PhysicalPosition<f64> = rect.position.to_physical(scale);
                let size: tauri::PhysicalSize<f64> = rect.size.to_physical(scale);
                (pos.x + size.width / 2.0, pos.y, pos.y + size.height)
            }
            None => match app.cursor_position() {
                Ok(p) => (p.x, p.y, p.y),
                Err(_) => return,
            },
        };
        let contains = |m: &tauri::Monitor| {
            let (p, s) = (m.position(), m.size());
            let (x, y) = (f64::from(p.x), f64::from(p.y));
            (x..x + f64::from(s.width)).contains(&anchor_x)
                && (y..y + f64::from(s.height)).contains(&anchor_top)
        };
        let monitor = app
            .available_monitors()
            .ok()
            .and_then(|all| all.into_iter().find(contains))
            .or_else(|| app.primary_monitor().ok().flatten());
        let Some(monitor) = monitor else {
            return;
        };
        let scale = monitor.scale_factor();
        let area = monitor.work_area();
        let (w, h, gap) = (WIDTH * scale, HEIGHT * scale, GAP * scale);
        let (left, top) = (f64::from(area.position.x), f64::from(area.position.y));
        let right = left + f64::from(area.size.width);
        let bottom = top + f64::from(area.size.height);
        let x = (anchor_x - w / 2.0).clamp(left + gap, (right - w - gap).max(left + gap));
        // Below the icon in the top half of the screen, above it otherwise.
        let middle = top + (bottom - top) / 2.0;
        let y = if anchor_top < middle {
            (anchor_bottom + gap).max(top + gap)
        } else {
            (anchor_top - h - gap).min(bottom - h - gap)
        };
        // macOS turns a physical place into points with the scale of the
        // screen the window is on now, which may not be this one.
        #[cfg(target_os = "macos")]
        let _ = window.set_position(tauri::LogicalPosition::new(x / scale, y / scale));
        #[cfg(not(target_os = "macos"))]
        let _ = window.set_position(PhysicalPosition::new(x.round(), y.round()));
    }
}
