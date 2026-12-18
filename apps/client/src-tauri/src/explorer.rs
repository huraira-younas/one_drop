//! Windows: "Send with One Drop" in the Explorer menu of files and folders.
//!
//! Written for the current user at each start, so it follows the app when
//! it moves or updates. The NSIS uninstaller removes it
//! (`windows/hooks.nsh`). Explorer starts One Drop once per selected item;
//! the running copy gathers them into one share (`Engine::share_paths`).

use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// The menu entries, for every file and for folders.
pub const KEYS: [&str; 2] = [
    r"Software\Classes\*\shell\OneDrop",
    r"Software\Classes\Directory\shell\OneDrop",
];

pub fn register() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy();
    let user = RegKey::predef(HKEY_CURRENT_USER);
    for path in KEYS {
        let (key, _) = user.create_subkey(path)?;
        key.set_value("", &"Send with One Drop")?;
        key.set_value("Icon", &format!("\"{exe}\",0"))?;
        // Without it, Explorer hides the entry when more than 15 items are
        // selected.
        key.set_value("MultiSelectModel", &"Player")?;
        let (command, _) = key.create_subkey("command")?;
        command.set_value("", &format!("\"{exe}\" \"%1\""))?;
    }
    Ok(())
}
