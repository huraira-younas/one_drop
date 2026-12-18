//! One Drop app: a Tauri shell around `onedrop-core`. The React UI in
//! `apps/client/src` talks to [`engine::Engine`] through [`commands`] and
//! hears back through the `state` event.

#[cfg(target_os = "android")]
mod android;
mod background;
mod commands;
mod engine;
#[cfg(target_os = "macos")]
mod localnet;
mod model;
mod store;
#[cfg(desktop)]
mod tray;
mod update;
mod websave;

use tauri::Manager;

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
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        tray::show(app);
    }));
    let builder = builder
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
        .manage(websave::WebSaves::default())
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
