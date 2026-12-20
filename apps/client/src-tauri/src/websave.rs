//! Files from browsers on the One Drop website. The web view receives them
//! over WebRTC (see `src/web/` in the UI) and passes the bytes here in
//! pieces; `onedrop_core::webinbox` writes them into the save folder with
//! the same rules as files from another app.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use onedrop_core::webinbox::{WebFile, WebInbox};
use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

use crate::engine::Engine;

type Res<T> = Result<T, String>;

/// Transfers from browsers that are being written, and where finished ones
/// went (only those can be opened from the UI).
#[derive(Default)]
pub struct WebSaves(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    next: u32,
    inboxes: HashMap<u32, WebInbox>,
    files: HashMap<u32, (u32, WebFile)>,
    done: HashSet<PathBuf>,
}

/// More than this many at once is not a browser sending normally.
const MAX_OPEN: usize = 64;

fn lock(saves: &WebSaves) -> std::sync::MutexGuard<'_, Inner> {
    saves.0.lock().unwrap_or_else(|e| e.into_inner())
}

fn msg(err: impl std::fmt::Display) -> String {
    err.to_string()
}

#[tauri::command]
pub async fn web_save_begin(
    engine: State<'_, Arc<Engine>>,
    saves: State<'_, WebSaves>,
    total: u64,
) -> Res<u32> {
    let dir = engine.current_save_dir();
    let inbox = tauri::async_runtime::spawn_blocking(move || WebInbox::new(&dir, total))
        .await
        .map_err(msg)?
        .map_err(msg)?;
    let mut s = lock(&saves);
    if s.inboxes.len() >= MAX_OPEN {
        return Err("Too many transfers from browsers at once".into());
    }
    s.next = s.next.wrapping_add(1);
    let id = s.next;
    s.inboxes.insert(id, inbox);
    Ok(id)
}

#[tauri::command]
pub async fn web_save_file(
    saves: State<'_, WebSaves>,
    transfer: u32,
    path: String,
    size: u64,
) -> Res<u32> {
    let mut s = lock(&saves);
    if s.files.len() >= MAX_OPEN {
        return Err("Too many files open at once".into());
    }
    let inbox = s
        .inboxes
        .get_mut(&transfer)
        .ok_or("That transfer is over")?;
    let file = inbox.file(&path, size).map_err(msg)?;
    s.next = s.next.wrapping_add(1);
    let id = s.next;
    s.files.insert(id, (transfer, file));
    Ok(id)
}

/// A piece of a file, base64 (it travels in JSON on every platform).
#[tauri::command]
pub async fn web_save_chunk(saves: State<'_, WebSaves>, file: u32, data: String) -> Res<()> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| "Broken data from the browser".to_string())?;
    let mut s = lock(&saves);
    let (_, f) = s.files.get_mut(&file).ok_or("That file is closed")?;
    f.write(&bytes).map_err(msg)
}

#[tauri::command]
pub async fn web_save_close(saves: State<'_, WebSaves>, file: u32) -> Res<()> {
    let mut s = lock(&saves);
    let (transfer, f) = s.files.remove(&file).ok_or("That file is closed")?;
    let at = f.close().map_err(msg)?;
    if let Some(inbox) = s.inboxes.get_mut(&transfer) {
        inbox.saved(&at);
    }
    Ok(())
}

/// All of it arrived. Returns the first file or folder it saved.
#[tauri::command]
pub async fn web_save_end(saves: State<'_, WebSaves>, transfer: u32) -> Res<String> {
    let mut s = lock(&saves);
    let open: Vec<u32> = s
        .files
        .iter()
        .filter(|(_, (t, _))| *t == transfer)
        .map(|(k, _)| *k)
        .collect();
    for k in open {
        if let Some((_, f)) = s.files.remove(&k) {
            f.abort();
        }
    }
    let inbox = s.inboxes.remove(&transfer).ok_or("That transfer is over")?;
    let at = inbox.finish().ok_or("Nothing was saved")?;
    s.done.insert(at.clone());
    Ok(at.display().to_string())
}

/// Stopped: removes the files still being written.
#[tauri::command]
pub async fn web_save_abort(saves: State<'_, WebSaves>, transfer: u32) -> Res<()> {
    let mut s = lock(&saves);
    let open: Vec<u32> = s
        .files
        .iter()
        .filter(|(_, (t, _))| *t == transfer)
        .map(|(k, _)| *k)
        .collect();
    for k in open {
        if let Some((_, f)) = s.files.remove(&k) {
            f.abort();
        }
    }
    s.inboxes.remove(&transfer);
    Ok(())
}

fn finished(saves: &WebSaves, path: &str) -> Res<PathBuf> {
    let path = PathBuf::from(path);
    if !lock(saves).done.contains(&path) {
        return Err("That file did not come from a browser in this session".into());
    }
    if !path.exists() {
        return Err(format!("{} is no longer there", path.display()));
    }
    Ok(path)
}

/// Opens a file from a browser; files that could run code are shown in
/// their folder instead (false), as with files from apps.
#[tauri::command]
pub async fn web_open(app: AppHandle, saves: State<'_, WebSaves>, path: String) -> Res<bool> {
    let path = finished(&saves, &path)?;
    let risky = crate::engine::runs_code(&path);
    crate::commands::open_path(&app, &path, risky)
}

#[tauri::command]
pub async fn web_reveal(app: AppHandle, saves: State<'_, WebSaves>, path: String) -> Res<()> {
    let path = finished(&saves, &path)?;
    app.opener().reveal_item_in_dir(path).map_err(msg)
}

// ---- sending to browsers ------------------------------------------------------

/// Files the app sends to browsers. The browser engine in the web view
/// streams them over WebRTC and reads them here, piece by piece, by handle;
/// only files listed through [`web_sources`] can be read.
///
/// Only paths the user chose can be listed, or sent by path at all: picked
/// in the system picker, dropped on the window, or shared with One Drop.
/// The web view cannot name any other file, so a script that went wrong in
/// it could not read or send the rest of the disk.
#[derive(Default)]
pub struct WebSources(Mutex<Sources>);

#[derive(Default)]
struct Sources {
    next: u32,
    files: HashMap<u32, (PathBuf, u64)>,
    /// Paths the user chose, as the UI was given them, oldest first.
    chosen: HashSet<String>,
    chosen_order: VecDeque<String>,
}

/// Chosen paths remembered; older ones must be chosen again.
const MAX_CHOSEN: usize = 20_000;

impl WebSources {
    fn lock(&self) -> std::sync::MutexGuard<'_, Sources> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records paths the user chose, so the UI may send them.
    pub fn choose(&self, paths: impl IntoIterator<Item = String>) {
        let mut s = self.lock();
        for path in paths {
            if s.chosen.insert(path.clone()) {
                s.chosen_order.push_back(path);
            }
        }
        while s.chosen_order.len() > MAX_CHOSEN {
            if let Some(old) = s.chosen_order.pop_front() {
                s.chosen.remove(&old);
            }
        }
    }

    /// Fails unless the user chose every one of `paths`.
    pub fn check_chosen(&self, paths: &[String]) -> Res<()> {
        let s = self.lock();
        if paths.iter().all(|p| s.chosen.contains(p)) {
            Ok(())
        } else {
            Err(
                "One Drop sends only files you picked, dropped or shared. Choose them again."
                    .into(),
            )
        }
    }
}

/// Plenty for many sends of large folders in one run of the app.
const MAX_SOURCES: usize = 1_000_000;
/// The browser engine reads 1 MB at a time.
const MAX_READ: u32 = 4 << 20;

/// One file to send to a browser.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSource {
    pub handle: u32,
    /// Its path in the transfer, such as `Photos/2026/a.jpg`.
    pub rel_path: String,
    pub size: u64,
}

/// Lists the files `paths` hold (folders are walked) for a send to a
/// browser, the same way a send to an app lists them.
#[tauri::command]
pub async fn web_sources(
    sources: State<'_, WebSources>,
    paths: Vec<String>,
) -> Res<Vec<WebSource>> {
    sources.check_chosen(&paths)?;
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let listed =
        tauri::async_runtime::spawn_blocking(move || onedrop_core::send::list_files(&paths))
            .await
            .map_err(msg)?
            .map_err(msg)?;
    let mut s = sources.0.lock().unwrap_or_else(|e| e.into_inner());
    if s.files.len() + listed.len() > MAX_SOURCES {
        return Err("Too many files for one run of One Drop. Restart it, then send again.".into());
    }
    Ok(listed
        .into_iter()
        .map(|f| {
            s.next = s.next.wrapping_add(1);
            let handle = s.next;
            s.files.insert(handle, (f.path, f.size));
            WebSource {
                handle,
                rel_path: f.rel_path,
                size: f.size,
            }
        })
        .collect())
}

/// Reads `len` bytes at `offset` of a listed file, as raw bytes.
#[tauri::command]
pub async fn web_read(
    sources: State<'_, WebSources>,
    handle: u32,
    offset: u64,
    len: u32,
) -> Res<tauri::ipc::Response> {
    let (path, size) = sources
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .files
        .get(&handle)
        .cloned()
        .ok_or("That file is no longer being sent")?;
    let len = len.min(MAX_READ) as u64;
    let end = offset.saturating_add(len).min(size);
    let want = end.saturating_sub(offset) as usize;
    let data = tauri::async_runtime::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(&path)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0; want];
        file.read_exact(&mut buf)?;
        Ok(buf)
    })
    .await
    .map_err(msg)?
    .map_err(|e| format!("Could not read the file: {e}"))?;
    Ok(tauri::ipc::Response::new(data))
}

/// Forgets files whose send ended.
#[tauri::command]
pub async fn web_sources_done(sources: State<'_, WebSources>, handles: Vec<u32>) -> Res<()> {
    let mut s = sources.0.lock().unwrap_or_else(|e| e.into_inner());
    for h in handles {
        s.files.remove(&h);
    }
    Ok(())
}
