//! Settings and history on disk, as JSON in the app's data folder. Writes go
//! to a temporary file first and are renamed into place, so a crash never
//! leaves half a file. History holds received text, so on Unix only the
//! user can read these files.

use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::model::{Item, Settings, Status};

const SETTINGS_FILE: &str = "settings.json";
const HISTORY_FILE: &str = "history.json";

/// History entries kept on disk.
pub const HISTORY_LIMIT: usize = 500;

pub fn load_settings(dir: &Path) -> Settings {
    load(&dir.join(SETTINGS_FILE)).unwrap_or_default()
}

pub fn save_settings(dir: &Path, settings: &Settings) -> Result<()> {
    save(dir, SETTINGS_FILE, settings)
}

/// Transfers from the last run. Anything that was still moving when the app
/// stopped comes back as interrupted, so it can be resumed or dismissed.
pub fn load_history(dir: &Path) -> Vec<Item> {
    let mut items: Vec<Item> = load(&dir.join(HISTORY_FILE)).unwrap_or_default();
    for item in &mut items {
        item.speed = 0.0;
        item.peer_fingerprint = None;
        if item.status.is_running() {
            item.status = Status::Interrupted;
            item.code = None;
        }
    }
    items.truncate(HISTORY_LIMIT);
    items
}

pub fn save_history(dir: &Path, items: &[Item]) -> Result<()> {
    save(dir, HISTORY_FILE, &items[..items.len().min(HISTORY_LIMIT)])
}

fn load<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::warn!("ignoring unreadable {}: {err}", path.display());
            None
        }
    }
}

fn save<T: Serialize + ?Sized>(dir: &Path, name: &str, value: &T) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = dir.join(format!("{name}.tmp"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        // An older version may have left the file readable by others.
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    file.write_all(&serde_json::to_vec_pretty(value)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    drop(file);
    fs::rename(&tmp, dir.join(name)).with_context(|| format!("saving {name}"))?;
    Ok(())
}
