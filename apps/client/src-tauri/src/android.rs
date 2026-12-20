//! Android parts that need Java, through `OneDropPlugin.kt` in the Android
//! project: the system file picker, whose files come as content:// links
//! rather than paths, and opening received files in other apps.

use std::fs::File;
use std::os::fd::FromRawFd;
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use onedrop_core::send::OpenFile;
use serde::{Deserialize, Serialize};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};

struct Native(PluginHandle<Wry>);

pub fn init() -> TauriPlugin<Wry> {
    Builder::new("onedrop-android")
        .setup(|app, api| {
            let handle = api.register_android_plugin("com.onedrop.client", "OneDropPlugin")?;
            app.manage(Native(handle));
            Ok(())
        })
        .build()
}

#[derive(Deserialize)]
struct Picked {
    #[serde(default)]
    files: Vec<PickedFile>,
    /// Text shared from another app, when no files were.
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct PickedFile {
    fd: i32,
    name: String,
}

/// Shows the system file picker and returns the chosen files, open for
/// reading. Empty if the user closed the picker. Blocks until then, so call
/// it off the async runtime.
pub fn pick_files(app: &AppHandle) -> Result<Vec<OpenFile>> {
    let picked: Picked = app.state::<Native>().0.run_mobile_plugin("pickFiles", ())?;
    Ok(adopt(picked.files))
}

/// Takes over descriptors the plugin opened.
fn adopt(files: Vec<PickedFile>) -> Vec<OpenFile> {
    files
        .into_iter()
        .filter(|f| f.fd >= 0)
        .map(|f| OpenFile {
            // SAFETY: the plugin detached this descriptor from its
            // ParcelFileDescriptor and hands it over; nothing else closes it.
            file: Arc::new(unsafe { File::from_raw_fd(f.fd) }),
            name: f.name,
        })
        .collect()
}

/// What another app shared with One Drop since the last call, if anything.
pub fn take_shared(app: &AppHandle) -> Result<Option<crate::engine::Outgoing>> {
    use crate::engine::Outgoing;
    let shared: Picked = app
        .state::<Native>()
        .0
        .run_mobile_plugin("takeShared", ())?;
    let files = adopt(shared.files);
    Ok(if !files.is_empty() {
        Some(Outgoing::Open(files))
    } else {
        shared
            .text
            .filter(|t| !t.trim().is_empty())
            .map(Outgoing::Text)
    })
}

#[derive(Serialize)]
struct OpenArgs<'a> {
    path: &'a str,
}

/// Opens a received file in an app the user chooses.
pub fn open_file(app: &AppHandle, path: &Path) -> Result<()> {
    let path = path.to_string_lossy();
    app.state::<Native>()
        .0
        .run_mobile_plugin::<serde::de::IgnoredAny>("openFile", OpenArgs { path: &path })?;
    Ok(())
}

#[derive(Deserialize)]
struct Dirs {
    path: std::path::PathBuf,
    fallback: Option<std::path::PathBuf>,
}

/// Where received files go: `One Drop` in the shared Downloads folder when
/// this app may add files there (Android 11 and later), else this app's own
/// Downloads folder on shared storage, which other apps can't list.
pub fn downloads_dir(app: &AppHandle) -> Option<std::path::PathBuf> {
    let dirs: Dirs = app
        .state::<Native>()
        .0
        .run_mobile_plugin("sharedDownloads", ())
        .ok()?;
    std::iter::once(dirs.path.join("One Drop"))
        .chain(dirs.fallback)
        .find(|dir| writable(dir))
}

/// Creating a folder is not proof of being allowed to write files in it.
fn writable(dir: &std::path::Path) -> bool {
    let probe = dir.join(".onedrop-probe");
    let ok = std::fs::create_dir_all(dir).is_ok() && std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

#[derive(Serialize)]
struct Keep {
    on: bool,
}

/// Starts or stops the foreground service that keeps transfers going.
pub fn keep_running(app: &AppHandle, on: bool) -> Result<()> {
    app.state::<Native>()
        .0
        .run_mobile_plugin::<serde::de::IgnoredAny>("keepRunning", Keep { on })?;
    Ok(())
}

/// Sends the app to the background, as Android's own back button does on
/// the first page. The task stays in Recents and opens where it was.
pub fn leave(app: &AppHandle) -> Result<()> {
    app.state::<Native>()
        .0
        .run_mobile_plugin::<serde::de::IgnoredAny>("leave", ())?;
    Ok(())
}
