//! The menu bar icon (macOS) or tray icon (Windows, Linux). Closing the
//! window keeps One Drop running there, so other devices can still send.

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager};

/// Present once the icon is up; without it, closing the window quits.
pub struct Installed;

/// Puts the icon up, unless this system has no place for one.
pub fn install(app: &AppHandle) {
    #[cfg(target_os = "linux")]
    if !indicator_library() {
        tracing::warn!("no tray: install libayatana-appindicator3 to keep One Drop in the tray");
        return;
    }
    match build(app) {
        Ok(()) => {
            app.manage(Installed);
        }
        Err(err) => tracing::warn!("no tray icon: {err}"),
    }
}

/// The library Linux tray icons need. Without it, making the icon panics.
#[cfg(target_os = "linux")]
fn indicator_library() -> bool {
    [
        "libayatana-appindicator3.so.1",
        "libappindicator3.so.1",
        "libayatana-appindicator3.so",
        "libappindicator3.so",
    ]
    .iter()
    // SAFETY: these are the libraries the tray loads next anyway; loading
    // them runs only their own initialisers.
    .any(|name| unsafe { libloading::Library::new(name) }.is_ok())
}

fn build(app: &AppHandle) -> tauri::Result<()> {
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};

    let quick = MenuItem::with_id(app, "quick", "Quick Drop", true, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Open One Drop", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit One Drop", true, None::<&str>)?;
    let line = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&quick, &open, &line, &quit])?;
    // A click opens Quick Drop under the icon; the menu is on right click.
    // Linux reports no clicks, so there Quick Drop is in the menu.
    let tray = TrayIconBuilder::with_id("main")
        .tooltip("One Drop")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "quick" => crate::panel::toggle(app, None),
            "open" => show(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|icon, event| match event {
            // On press on a Mac, like other menu bar icons; on release
            // elsewhere, like other tray icons.
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state,
                rect,
                ..
            } if (button_state == MouseButtonState::Down) == cfg!(target_os = "macos")
                && !just_double_clicked() =>
            {
                crate::panel::toggle(icon.app_handle(), Some(rect));
            }
            // Windows: a double-click opens the main window. Its first click
            // already opened Quick Drop, and its last release would open it
            // again; both are undone.
            TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => {
                *last_double_click() = Some(std::time::Instant::now());
                crate::panel::hide(icon.app_handle());
                show(icon.app_handle());
            }
            _ => {}
        });

    // A one-colour icon that suits light and dark menu bars.
    #[cfg(target_os = "macos")]
    let tray = tray
        .icon(tauri::image::Image::from_bytes(include_bytes!(
            "../icons/tray-template.png"
        ))?)
        .icon_as_template(true);

    #[cfg(not(target_os = "macos"))]
    let tray = match app.default_window_icon() {
        Some(icon) => tray.icon(icon.clone()),
        None => tray,
    };

    tray.build(app)?;
    Ok(())
}

fn last_double_click() -> std::sync::MutexGuard<'static, Option<std::time::Instant>> {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    LAST.lock().unwrap_or_else(|e| e.into_inner())
}

/// The release that ends a double-click is not a click of its own.
fn just_double_clicked() -> bool {
    last_double_click().is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(600))
}

/// Brings the window back.
pub fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Hides the window instead of quitting. The first time, a notification
/// says where One Drop went.
pub fn hide(window: &tauri::Window) {
    let _ = window.hide();
    let Ok(data_dir) = window.app_handle().path().app_data_dir() else {
        return;
    };
    let told = data_dir.join("told-about-tray");
    if !told.exists() && std::fs::write(&told, b"").is_ok() {
        use tauri_plugin_notification::NotificationExt;
        let place = if cfg!(target_os = "macos") {
            "the menu bar"
        } else {
            "the system tray"
        };
        let _ = window
            .app_handle()
            .notification()
            .builder()
            .title("One Drop is still on")
            .body(format!("It keeps receiving from {place}. Quit it there."))
            .show();
    }
}
