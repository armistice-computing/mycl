//! Opens the licence and the notices that a built Mycl carries.
//!
//! The files are bundle resources (`bundle.resources` in `tauri.conf.json`):
//! `LICENSE.txt` (the repository's `LICENSE`, with an ending so that every
//! system knows what opens it), `NOTICE.md` and `THIRD-PARTY-NOTICES.txt`.
//! The third is 1.7 MB,
//! too much to draw in the window, so the system opens each file in the
//! person's own application for text (Delta, 2026-11-30). No path crosses to
//! the window in either direction: the command takes no argument and the
//! answer names no folder.

use crate::app_runtime::AppHandle;
use serde::Serialize;
use tauri::Manager;
use tauri_plugin_opener::OpenerExt;

#[derive(Serialize)]
pub(crate) struct Opened {
    opened: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct NoticeError {
    /// `missing`: this build does not carry the file. `open_failed`: the
    /// system could not open it.
    code: &'static str,
    message: String,
}

fn open_bundled(app: &AppHandle, names: &[&str]) -> Result<Opened, NoticeError> {
    let resources = app.path().resource_dir().map_err(|_| NoticeError {
        code: "missing",
        message: "This copy of Mycl has no folder of resources.".to_string(),
    })?;
    // Look first, open after: either every file opens or none does.
    for name in names {
        if !resources.join(name).is_file() {
            return Err(NoticeError {
                code: "missing",
                message: format!("This copy of Mycl does not carry {name}."),
            });
        }
    }
    for name in names {
        let path = resources.join(name);
        app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|_| NoticeError {
            code: "open_failed",
            message: format!("The system could not open {name}."),
        })?;
    }
    Ok(Opened { opened: true })
}

/// The licences and copyright notices of the software and fonts inside Mycl.
#[tauri::command]
pub(crate) fn open_third_party_notices(app: AppHandle) -> Result<Opened, NoticeError> {
    open_bundled(&app, &["THIRD-PARTY-NOTICES.txt"])
}

/// Mycl's own licence and its required notice.
#[tauri::command]
pub(crate) fn open_license_notice(app: AppHandle) -> Result<Opened, NoticeError> {
    open_bundled(&app, &["LICENSE.txt", "NOTICE.md"])
}
