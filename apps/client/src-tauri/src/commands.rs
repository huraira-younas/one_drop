//! Commands the UI calls through `invoke`. Errors come back as plain
//! sentences the UI can show.

use std::path::PathBuf;
use std::sync::Arc;

use tauri::{AppHandle, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
#[cfg(not(target_os = "android"))]
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::engine::{Engine, Outgoing, PairInfo, SendStart};
use crate::model::{Appearance, Snapshot, Visibility};
use crate::websave::WebSources;

type Res<T> = Result<T, String>;
type Eng<'a> = State<'a, Arc<Engine>>;

fn msg(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// What a send to several devices did.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sent {
    /// One per device the app sent to.
    pub results: Vec<SentTo>,
    /// What was sent, for the UI to send on to browsers: the paths (empty
    /// for files a phone's picker opened) or the text.
    pub paths: Vec<String>,
    pub text: Option<String>,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SentTo {
    pub peer_id: String,
    /// The new transfer, or why it could not start.
    pub id: Option<String>,
    pub error: Option<String>,
}

impl Sent {
    fn new(results: Vec<SendStart>, what: &Outgoing) -> Self {
        let (paths, text) = match what {
            Outgoing::Paths(paths) => (
                paths.iter().map(|p| p.display().to_string()).collect(),
                None,
            ),
            Outgoing::Open(_) => (Vec::new(), None),
            Outgoing::Text(text) => (Vec::new(), Some(text.clone())),
        };
        let results = results
            .into_iter()
            .map(|(peer_id, r)| match r {
                Ok(id) => SentTo {
                    peer_id,
                    id: Some(id),
                    error: None,
                },
                Err(err) => SentTo {
                    peer_id,
                    id: None,
                    error: Some(err.to_string()),
                },
            })
            .collect();
        Self {
            results,
            paths,
            text,
        }
    }
}

/// Opens the system settings where One Drop gets local network access.
/// macOS 26 and later have no link straight to the Local Network page and
/// stop at Privacy & Security, one click away; the banner says where to go.
#[tauri::command]
pub async fn open_network_settings(app: AppHandle) -> Res<()> {
    #[cfg(target_os = "macos")]
    {
        app.opener()
            .open_url(
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_LocalNetwork",
                None::<&str>,
            )
            .map_err(msg)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("Open your system's network settings and allow One Drop.".into())
    }
}

#[tauri::command]
pub async fn get_state(engine: Eng<'_>) -> Res<Snapshot> {
    Ok(engine.snapshot())
}

#[tauri::command]
pub async fn send_paths(
    engine: Eng<'_>,
    chosen: State<'_, WebSources>,
    peer_id: String,
    paths: Vec<String>,
) -> Res<String> {
    chosen.check_chosen(&paths)?;
    let paths = paths.into_iter().map(PathBuf::from).collect();
    engine
        .send_to(&peer_id, Outgoing::Paths(paths))
        .map_err(msg)
}

/// Opens the system picker once, then sends what was picked to each
/// device. `None` if the user closed the picker.
#[tauri::command]
pub async fn pick_and_send(
    app: AppHandle,
    engine: Eng<'_>,
    chosen: State<'_, WebSources>,
    peer_ids: Vec<String>,
    folder: bool,
) -> Res<Option<Sent>> {
    let picked = tauri::async_runtime::spawn_blocking(move || pick(&app, folder))
        .await
        .map_err(msg)??;
    Ok(picked.map(|what| {
        let sent = Sent::new(engine.send_to_each(&peer_ids, &what), &what);
        chosen.choose(sent.paths.iter().cloned());
        sent
    }))
}

/// Android's picker hands out content:// links, not paths; the Android side
/// opens them and passes the open files. There is no folder picker.
#[cfg(target_os = "android")]
fn pick(app: &AppHandle, _folder: bool) -> Res<Option<Outgoing>> {
    let files = crate::android::pick_files(app).map_err(msg)?;
    Ok((!files.is_empty()).then_some(Outgoing::Open(files)))
}

#[cfg(not(target_os = "android"))]
fn pick(app: &AppHandle, folder: bool) -> Res<Option<Outgoing>> {
    #[cfg(desktop)]
    let _lowered = crate::panel::Lowered::new(app);
    let picked = if folder {
        pick_folder(app, "Choose a folder to send")?.map(|p| vec![p])
    } else {
        app.dialog()
            .file()
            .set_title("Choose files to send")
            .blocking_pick_files()
    };
    let Some(picked) = picked else {
        return Ok(None);
    };
    let paths: Vec<PathBuf> = picked
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .collect();
    if paths.is_empty() {
        return Err("One Drop cannot read these files.".into());
    }
    Ok(Some(Outgoing::Paths(paths)))
}

/// Sends what another app shared with One Drop to a device.
#[tauri::command]
pub async fn send_shared(
    engine: Eng<'_>,
    chosen: State<'_, WebSources>,
    peer_ids: Vec<String>,
    id: u32,
) -> Res<Sent> {
    let (results, what) = engine.send_shared(&peer_ids, id).map_err(msg)?;
    let sent = Sent::new(results, &what);
    chosen.choose(sent.paths.iter().cloned());
    Ok(sent)
}

#[tauri::command]
pub async fn drop_shared(engine: Eng<'_>) -> Res<()> {
    engine.drop_shared();
    Ok(())
}

#[tauri::command]
pub async fn send_text(engine: Eng<'_>, peer_id: String, text: String) -> Res<String> {
    engine.send_to(&peer_id, Outgoing::Text(text)).map_err(msg)
}

#[tauri::command]
pub async fn respond_offer(engine: Eng<'_>, id: String, accept: bool, trust: bool) -> Res<()> {
    engine.respond(&id, accept, trust).map_err(msg)
}

#[tauri::command]
pub async fn pause_transfer(engine: Eng<'_>, id: String) -> Res<()> {
    engine.pause(&id).map_err(msg)
}

#[tauri::command]
pub async fn resume_transfer(engine: Eng<'_>, id: String) -> Res<()> {
    engine.resume(&id).map_err(msg)
}

#[tauri::command]
pub async fn cancel_transfer(engine: Eng<'_>, id: String) -> Res<()> {
    engine.cancel(&id).map_err(msg)
}

#[tauri::command]
pub async fn remove_item(engine: Eng<'_>, id: String) -> Res<()> {
    engine.remove(&id);
    Ok(())
}

#[tauri::command]
pub async fn clear_history(engine: Eng<'_>) -> Res<()> {
    engine.clear_history();
    Ok(())
}

/// Opens a transfer's file or folder. Received files that could run code
/// are shown in their folder instead, so one click never runs something a
/// stranger sent. Returns false when it did that.
#[tauri::command]
pub async fn open_item(app: AppHandle, engine: Eng<'_>, id: String) -> Res<bool> {
    let path = engine.item_path(&id).map_err(msg)?;
    let risky = engine.is_incoming(&id) && crate::engine::runs_code(&path);
    open_path(&app, &path, risky)
}

/// Android has no folder view to show a file in. Its chooser lets the user
/// pick the app, and an installer still needs the system's own approval.
#[cfg(target_os = "android")]
pub(crate) fn open_path(app: &AppHandle, path: &std::path::Path, _risky: bool) -> Res<bool> {
    crate::android::open_file(app, path).map_err(msg)?;
    Ok(true)
}

#[cfg(not(target_os = "android"))]
pub(crate) fn open_path(app: &AppHandle, path: &std::path::Path, risky: bool) -> Res<bool> {
    if risky {
        app.opener().reveal_item_in_dir(path).map_err(msg)?;
        return Ok(false);
    }
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(msg)?;
    Ok(true)
}

#[tauri::command]
pub async fn reveal_item(app: AppHandle, engine: Eng<'_>, id: String) -> Res<()> {
    let path = engine.item_path(&id).map_err(msg)?;
    app.opener().reveal_item_in_dir(path).map_err(msg)
}

#[tauri::command]
pub async fn copy_text(app: AppHandle, engine: Eng<'_>, id: String) -> Res<()> {
    let text = engine.item_text(&id).map_err(msg)?;
    app.clipboard().write_text(text).map_err(msg)
}

#[tauri::command]
pub async fn set_name(engine: Eng<'_>, name: String) -> Res<()> {
    engine.set_name(&name);
    Ok(())
}

#[tauri::command]
pub async fn set_appearance(engine: Eng<'_>, appearance: Appearance) -> Res<()> {
    engine.set_appearance(appearance);
    Ok(())
}

/// The app left the screen for good (`away`, Android back) or is on screen
/// again. Returns whether it is now hidden from others: it stays visible
/// while files are moving.
#[tauri::command]
pub async fn set_away(engine: Eng<'_>, away: bool) -> Res<bool> {
    Ok(engine.set_away(away))
}

/// Android back on the first page: leaves the app, as Android itself does.
#[tauri::command]
pub async fn leave_app(app: AppHandle) -> Res<()> {
    #[cfg(target_os = "android")]
    tauri::async_runtime::spawn_blocking(move || crate::android::leave(&app))
        .await
        .map_err(msg)?
        .map_err(msg)?;
    #[cfg(not(target_os = "android"))]
    let _ = app;
    Ok(())
}

#[tauri::command]
pub async fn set_visibility(engine: Eng<'_>, visibility: Visibility) -> Res<()> {
    engine.set_visibility(visibility);
    Ok(())
}

/// The user compared the verification code before a send: `ok` when the
/// other screen shows the same one.
#[tauri::command]
pub async fn confirm_code(engine: Eng<'_>, id: String, ok: bool) -> Res<()> {
    engine.confirm_code(&id, ok).map_err(msg)
}

#[tauri::command]
pub async fn set_check_updates(engine: Eng<'_>, on: bool) -> Res<()> {
    engine.set_check_updates(on);
    Ok(())
}

#[tauri::command]
pub async fn set_auto_accept(engine: Eng<'_>, on: bool) -> Res<()> {
    engine.set_auto_accept(on);
    Ok(())
}

/// Lets the user pick where received files go. `false` if they closed the
/// picker.
#[tauri::command]
pub async fn choose_save_dir(app: AppHandle, engine: Eng<'_>) -> Res<bool> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        pick_folder(&app, "Where should received files go?")
    })
    .await
    .map_err(msg)??;
    let Some(dir) = picked.and_then(|p| p.into_path().ok()) else {
        return Ok(false);
    };
    engine.set_save_dir(dir).map_err(msg)?;
    Ok(true)
}

/// Asks for a folder. `None` if the user closed the picker.
#[cfg(desktop)]
fn pick_folder(app: &AppHandle, title: &str) -> Res<Option<tauri_plugin_dialog::FilePath>> {
    Ok(app.dialog().file().set_title(title).blocking_pick_folder())
}

/// Phones have no folder picker.
#[cfg(mobile)]
fn pick_folder(_app: &AppHandle, _title: &str) -> Res<Option<tauri_plugin_dialog::FilePath>> {
    Err("Folders cannot be chosen on this device yet.".into())
}

#[tauri::command]
pub async fn untrust(engine: Eng<'_>, id: String) -> Res<()> {
    engine.untrust(&id);
    Ok(())
}

#[tauri::command]
pub async fn pair_info(engine: Eng<'_>) -> Res<PairInfo> {
    engine.pair_info().map_err(msg)
}

#[tauri::command]
pub async fn add_address(engine: Eng<'_>, address: String) -> Res<String> {
    engine.add_address(&address).map_err(msg)
}
