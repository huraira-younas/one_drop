//! Desktop updates. The app reads `latest.json` from the newest GitHub
//! release, and downloads the package for this platform only when the user
//! asks. The package must carry a signature from the project's update key
//! (its public half is in `tauri.conf.json`) that also names the version it
//! was built as, so a tampered `latest.json` can neither swap in other code
//! nor roll the app back to an older release. Phones update through their
//! stores or a new APK, so there these commands only say so.

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::engine::Engine;

type Res<T> = Result<T, String>;

/// Where the release notes are. Fixed here, not taken from `latest.json`.
const RELEASES_URL: &str = "https://github.com/huraira-younas/one_drop/releases/latest";

/// A newer version the UI can offer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current: String,
}

#[cfg(desktop)]
#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub done: u64,
    pub total: Option<u64>,
}

#[cfg(desktop)]
mod imp {
    use tauri::{Emitter, Manager};
    use tauri_plugin_updater::{Update, UpdaterExt};
    use tokio::sync::Mutex;

    use super::*;

    /// The update found by the last check, kept for `install`.
    #[derive(Default)]
    pub struct Found(Mutex<Option<Update>>);

    pub fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry, tauri_plugin_updater::Config> {
        tauri_plugin_updater::Builder::new().build()
    }

    pub async fn check(app: &AppHandle) -> Res<Option<UpdateInfo>> {
        let update = app
            .updater()
            .map_err(|e| e.to_string())?
            .check()
            .await
            .map_err(|e| match e {
                tauri_plugin_updater::Error::TargetsNotFound(_) | tauri_plugin_updater::Error::TargetNotFound(_) => {
                    "A new version is out, but this kind of install cannot update itself. Get it from the Releases page."
                        .to_string()
                }
                e => {
                    tracing::info!("update check failed: {e}");
                    "Could not check for updates. Check the internet connection and try again.".to_string()
                }
            })?;
        let info = update.as_ref().map(|u| UpdateInfo {
            version: u.version.clone(),
            current: u.current_version.clone(),
        });
        *app.state::<Found>().0.lock().await = update;
        Ok(info)
    }

    pub async fn install(app: &AppHandle) -> Res<()> {
        let Some(update) = app.state::<Found>().0.lock().await.clone() else {
            return Err("No update to install. Check for updates first.".into());
        };
        let mut done = 0u64;
        let mut shown = 0u64;
        update
            .download_and_install(
                |chunk, total| {
                    done += chunk as u64;
                    // About a hundred progress events, not one per packet.
                    let step = total.map_or(1 << 20, |t| (t / 100).max(1));
                    if done - shown >= step || Some(done) == total {
                        shown = done;
                        let _ = app.emit("update-progress", Progress { done, total });
                    }
                },
                || {},
            )
            .await
            .map_err(|e| {
                tracing::warn!("update failed: {e}");
                format!("The update could not be installed: {e}")
            })?;
        // Windows has already quit to run the installer; elsewhere the new
        // version is in place and starts on restart.
        app.restart();
    }
}

#[cfg(mobile)]
mod imp {
    use super::*;

    pub async fn check(_app: &AppHandle) -> Res<Option<UpdateInfo>> {
        Err("Phones get new versions from the Releases page or the app store.".into())
    }

    pub async fn install(app: &AppHandle) -> Res<()> {
        check(app).await.map(|_| ())
    }
}

#[cfg(desktop)]
pub use imp::{Found, plugin};

#[tauri::command]
pub async fn open_release_notes(app: AppHandle) -> Res<()> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(RELEASES_URL, None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> Res<Option<UpdateInfo>> {
    imp::check(&app).await
}

#[tauri::command]
pub async fn install_update(app: AppHandle, engine: State<'_, Arc<Engine>>) -> Res<()> {
    if engine.busy() {
        return Err("Wait for the transfers to finish, then install the update.".into());
    }
    imp::install(&app).await
}
