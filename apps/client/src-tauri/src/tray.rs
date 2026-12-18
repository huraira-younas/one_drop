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
    let open = MenuItem::with_id(app, "open", "Open One Drop", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit One Drop", true, None::<&str>)?;
    let line = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &line, &quit])?;
    let tray = TrayIconBuilder::with_id("main")
        .tooltip("One Drop")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show(app),
            "quit" => app.exit(0),
            _ => {}
        });

    // macOS opens the menu on a click, like other menu bar icons, and draws
    // a one-colour icon that suits light and dark menu bars.
    #[cfg(target_os = "macos")]
    let tray = tray
        .show_menu_on_left_click(true)
        .icon(tauri::image::Image::from_bytes(include_bytes!(
            "../icons/tray-template.png"
        ))?)
        .icon_as_template(true);

    // Elsewhere a click opens the window and the menu is on right click.
    #[cfg(not(target_os = "macos"))]
    let tray = {
        use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
        let tray = tray
            .show_menu_on_left_click(false)
            .on_tray_icon_event(|icon, event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    show(icon.app_handle());
                }
            });
        match app.default_window_icon() {
            Some(icon) => tray.icon(icon.clone()),
            None => tray,
        }
    };

    tray.build(app)?;
    Ok(())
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
