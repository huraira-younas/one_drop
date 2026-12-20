//! Keeps the device working while files move. Computers are kept from
//! going to sleep (the screen may still turn off). Android runs a
//! foreground service with a notification, so the system does not stop the
//! app when it leaves the screen. iOS allows only a short while (about 30
//! seconds) after the app leaves the screen; transfers that need longer
//! pause and resume when the app is opened again.

use std::sync::{Arc, Mutex, MutexGuard};

use tauri::AppHandle;

#[derive(Default)]
pub struct Busy {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    /// What was asked for last. A hold that failed to start is not tried
    /// again until the device has been idle once.
    wanted: Mutex<bool>,
    held: Mutex<Option<Hold>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Busy {
    /// Holds the device awake while `busy`, and lets go once it is not.
    /// Returns at once: starting and stopping can wait on other processes
    /// or, on Android, on the UI thread.
    pub fn set(&self, app: &AppHandle, busy: bool) {
        {
            let mut wanted = lock(&self.inner.wanted);
            if *wanted == busy {
                return;
            }
            *wanted = busy;
        }
        let inner = self.inner.clone();
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let mut held = lock(&inner.held);
            // Changes can queue up; only the latest one counts.
            let busy = *lock(&inner.wanted);
            if busy == held.is_some() {
                return;
            }
            *held = if busy {
                match Hold::start(&app) {
                    Ok(hold) => Some(hold),
                    Err(err) => {
                        tracing::warn!("cannot keep the device awake: {err}");
                        None
                    }
                }
            } else {
                None
            };
        });
    }
}

/// Lets the device rest again when dropped.
struct Hold {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    child: std::process::Child,
    #[cfg(windows)]
    _stop: std::sync::mpsc::Sender<()>,
    #[cfg(any(target_os = "android", target_os = "ios"))]
    app: AppHandle,
    #[cfg(target_os = "ios")]
    task: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Hold {
    /// `caffeinate` holds an assertion until it is stopped, and stops by
    /// itself if One Drop quits without saying so.
    #[cfg(target_os = "macos")]
    fn start(_app: &AppHandle) -> std::io::Result<Self> {
        let child = std::process::Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &std::process::id().to_string()])
            .spawn()?;
        Ok(Self { child })
    }

    /// `systemd-inhibit` holds a lock while `cat` runs; `cat` ends when its
    /// input closes, which also happens if One Drop quits without saying so.
    #[cfg(target_os = "linux")]
    fn start(_app: &AppHandle) -> std::io::Result<Self> {
        let child = std::process::Command::new("systemd-inhibit")
            .args([
                "--what=idle:sleep",
                "--who=One Drop",
                "--why=Sending or receiving files",
                "--mode=block",
                "cat",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(Self { child })
    }

    /// Windows keeps the request for as long as the thread that made it
    /// asks, so a thread waits until the hold is dropped.
    #[cfg(windows)]
    fn start(_app: &AppHandle) -> std::io::Result<Self> {
        use windows_sys::Win32::System::Power::{
            ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
        };
        let (stop, wait) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("keep-awake".into())
            .spawn(move || {
                // SAFETY: plain flag calls with no pointers.
                unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                let _ = wait.recv();
                unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            })?;
        Ok(Self { _stop: stop })
    }

    #[cfg(target_os = "android")]
    fn start(app: &AppHandle) -> std::io::Result<Self> {
        crate::android::keep_running(app, true).map_err(std::io::Error::other)?;
        Ok(Self { app: app.clone() })
    }

    /// Asks iOS for time to finish if the app leaves the screen. UIKit
    /// wants this on the main thread; calls run there in order, so a hold
    /// dropped at once still ends the task it began.
    #[cfg(target_os = "ios")]
    fn start(app: &AppHandle) -> std::io::Result<Self> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let task = std::sync::Arc::new(AtomicUsize::new(0));
        let shared = task.clone();
        app.run_on_main_thread(move || {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                return;
            };
            let expired = shared.clone();
            // Time is up: hand the task back, or iOS ends the app.
            let handler = block2::RcBlock::new(move || ios_end(&expired));
            let name = objc2_foundation::NSString::from_str("Moving files");
            let id = objc2_ui_kit::UIApplication::sharedApplication(mtm)
                .beginBackgroundTaskWithName_expirationHandler(Some(&name), Some(&handler));
            // SAFETY: a constant UIKit exports.
            if id != unsafe { objc2_ui_kit::UIBackgroundTaskInvalid } {
                shared.store(id, Ordering::SeqCst);
            }
        })
        .map_err(std::io::Error::other)?;
        Ok(Self {
            app: app.clone(),
            task,
        })
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            // Linux: closing `cat`'s input ends it; macOS: stop caffeinate.
            drop(self.child.stdin.take());
            #[cfg(target_os = "macos")]
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        #[cfg(target_os = "android")]
        if let Err(err) = crate::android::keep_running(&self.app, false) {
            tracing::warn!("stopping the transfer service: {err}");
        }
        #[cfg(target_os = "ios")]
        {
            let task = self.task.clone();
            let _ = self.app.run_on_main_thread(move || ios_end(&task));
        }
    }
}

/// Ends the background task in `task`, if one is still running. Main
/// thread only.
#[cfg(target_os = "ios")]
fn ios_end(task: &std::sync::atomic::AtomicUsize) {
    let id = task.swap(0, std::sync::atomic::Ordering::SeqCst);
    if let (true, Some(mtm)) = (id != 0, objc2::MainThreadMarker::new()) {
        objc2_ui_kit::UIApplication::sharedApplication(mtm).endBackgroundTask(id);
    }
}
