//! One Drop app: a Tauri shell around `onedrop-core`. The React UI in
//! `apps/client/src` talks to [`engine::Engine`] through [`commands`] and
//! hears back through the `state` event.

#[cfg(target_os = "android")]
mod android;
mod background;
mod commands;
mod engine;
#[cfg(windows)]
mod explorer;
#[cfg(target_os = "macos")]
mod localnet;
mod model;
mod store;
#[cfg(desktop)]
mod tray;
mod update;
mod websave;

#[cfg(desktop)]
use std::path::{Path, PathBuf};

use tauri::Manager;

/// Most paths taken from one command line.
#[cfg(desktop)]
const MAX_ARG_PATHS: usize = 10_000;

/// Files and folders named on a command line (`one-drop a.jpg b/`, or the
/// Explorer menu): plain paths and `file://` URLs that exist, relative ones
/// taken from `cwd`. Flags and other links are left out.
#[cfg(desktop)]
fn arg_paths<I, S>(args: I, cwd: &Path) -> Vec<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    args.into_iter()
        .filter_map(|arg| {
            let arg: std::ffi::OsString = arg.into();
            let text = arg.to_string_lossy();
            let path = if text.starts_with('-') {
                return None;
            } else if text.starts_with("file://") {
                tauri::Url::parse(&text).ok()?.to_file_path().ok()?
            } else if text.contains("://") {
                return None;
            } else {
                cwd.join(arg)
            };
            path.symlink_metadata().is_ok().then_some(path)
        })
        .take(MAX_ARG_PATHS)
        .collect()
}

/// Offers files opened with One Drop to send, and shows the window.
#[cfg(desktop)]
fn open_paths(app: &tauri::AppHandle, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    app.state::<std::sync::Arc<engine::Engine>>()
        .share_paths(paths);
    tray::show(app);
}

/// `onedrop://` links: from the camera app reading another device's QR
/// code, on start or while running. On a Mac, files opened with One Drop
/// (Open With, or dropped on its Dock icon) arrive here too, as `file://`
/// URLs.
fn links(app: &tauri::App) {
    use tauri_plugin_deep_link::DeepLinkExt;
    // Installers register the scheme; an AppImage or a copied .exe
    // registers it here.
    #[cfg(any(windows, target_os = "linux"))]
    if let Err(err) = app.deep_link().register_all() {
        tracing::warn!("registering onedrop:// links: {err}");
    }
    let open = |app: &tauri::AppHandle, urls: &[tauri::Url]| {
        let (files, links): (Vec<_>, Vec<_>) = urls.iter().partition(|u| u.scheme() == "file");
        #[cfg(desktop)]
        open_paths(
            app,
            files.iter().filter_map(|u| u.to_file_path().ok()).collect(),
        );
        #[cfg(mobile)]
        let _ = files;
        if links.is_empty() {
            return;
        }
        let engine = app.state::<std::sync::Arc<engine::Engine>>();
        for url in links {
            engine.open_link(url.as_str());
        }
        #[cfg(desktop)]
        tray::show(app);
    };
    let handle = app.handle().clone();
    app.deep_link()
        .on_open_url(move |event| open(&handle, &event.urls()));
    if let Ok(Some(urls)) = app.deep_link().get_current() {
        open(app.handle(), &urls);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let builder = tauri::Builder::default();
    // Opening One Drop again, while it runs in the tray, shows its window
    // instead of starting a second copy on the same identity.
    // With its `deep-link` feature, a second copy opened by an `onedrop://`
    // link hands the link to this one.
    // A second copy started with files (the Explorer menu, a command line)
    // hands them over too.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
        tray::show(app);
        open_paths(app, arg_paths(args.into_iter().skip(1), Path::new(&cwd)));
    }));
    let builder = builder
        .plugin(tauri_plugin_deep_link::init())
        .manage(websave::WebSaves::default())
        .manage(websave::WebSources::default())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init());
    #[cfg(target_os = "android")]
    let builder = builder.plugin(android::init());
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_notification::init())
        .plugin(update::plugin())
        .manage(update::Found::default())
        // Closing the window keeps One Drop receiving in the tray.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window.try_state::<tray::Installed>().is_some()
            {
                api.prevent_close();
                tray::hide(window);
            }
        });

    builder
        .setup(|app| {
            let engine = engine::Engine::new(app.handle().clone())?;
            engine.apply_theme();
            engine.start();
            app.manage(engine);
            #[cfg(desktop)]
            tray::install(app.handle());
            links(app);
            #[cfg(desktop)]
            if let Ok(cwd) = std::env::current_dir() {
                open_paths(app.handle(), arg_paths(std::env::args_os().skip(1), &cwd));
            }
            #[cfg(windows)]
            if let Err(err) = explorer::register() {
                tracing::warn!("adding Send with One Drop to the Explorer menu: {err}");
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::open_network_settings,
            commands::send_paths,
            commands::pick_and_send,
            commands::send_text,
            commands::send_shared,
            commands::drop_shared,
            commands::respond_offer,
            commands::pause_transfer,
            commands::resume_transfer,
            commands::cancel_transfer,
            commands::remove_item,
            commands::clear_history,
            commands::open_item,
            commands::reveal_item,
            commands::copy_text,
            commands::set_name,
            commands::set_appearance,
            commands::set_visibility,
            commands::set_auto_accept,
            commands::set_check_updates,
            commands::confirm_code,
            update::check_update,
            update::install_update,
            update::open_release_notes,
            commands::choose_save_dir,
            commands::untrust,
            commands::pair_info,
            commands::add_address,
            websave::web_save_begin,
            websave::web_save_file,
            websave::web_save_chunk,
            websave::web_save_close,
            websave::web_save_end,
            websave::web_save_abort,
            websave::web_open,
            websave::web_reveal,
            websave::web_sources,
            websave::web_read,
            websave::web_sources_done,
        ])
        .build(tauri::generate_context!())
        .expect("error while starting One Drop")
        .run(|_app, _event| {
            // macOS: clicking the Dock icon brings the hidden window back.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                tray::show(_app);
            }
            // Android: something shared from another app arrives on start,
            // or when One Drop comes back to the front.
            #[cfg(target_os = "android")]
            if matches!(
                _event,
                tauri::RunEvent::Ready
                    | tauri::RunEvent::WindowEvent {
                        event: tauri::WindowEvent::Resumed,
                        ..
                    }
            ) {
                let app = _app.clone();
                tauri::async_runtime::spawn_blocking(move || match android::take_shared(&app) {
                    Ok(Some(what)) => app
                        .state::<std::sync::Arc<engine::Engine>>()
                        .set_shared(what),
                    Ok(None) => {}
                    Err(err) => tracing::warn!("reading a share: {err}"),
                });
            }
        });
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;

    #[test]
    fn command_line_paths() {
        let dir = std::env::temp_dir().join(format!("onedrop-args-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        let url = tauri::Url::from_file_path(dir.join("a.txt")).unwrap();
        let got = arg_paths(
            [
                "a.txt",
                "-psn_0_1",
                "--flag",
                "missing.txt",
                "sub",
                "onedrop://192.168.1.2:47820?fp=00",
                url.as_str(),
            ],
            &dir,
        );
        assert_eq!(
            got,
            vec![dir.join("a.txt"), dir.join("sub"), dir.join("a.txt")]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
