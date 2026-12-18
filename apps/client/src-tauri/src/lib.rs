//! One Drop app: a Tauri shell around `onedrop-core`. The React UI in
//! `apps/client/src` talks to [`engine::Engine`] through [`commands`] and
//! hears back through the `state` event.

#[cfg(target_os = "android")]
mod android;
mod commands;
mod engine;
#[cfg(target_os = "macos")]
mod localnet;
mod model;
mod store;
mod update;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init());
    #[cfg(target_os = "android")]
    let builder = builder.plugin(android::init());
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    #[cfg(desktop)]
    let builder = builder
        .plugin(update::plugin())
        .manage(update::Found::default());

    builder
        .setup(|app| {
            let engine = engine::Engine::new(app.handle().clone())?;
            engine.apply_theme();
            engine.start();
            app.manage(engine);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::open_network_settings,
            commands::send_paths,
            commands::pick_and_send,
            commands::send_text,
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running One Drop");
}
