//! A system-wide key that makes a quick note from any app (Eschaton,
//! 2026-11-24). Off until the person turns it on in Settings. The key is
//! registered from here; the page never registers keys, so the capability
//! grants it nothing for shortcuts.
//!
//! On a press, a note window opens on `/?posture=note&new=1`. The page makes
//! the note, in the graph the app last had open.

use crate::window_settings::{
    open_app_window, read_window_settings, write_window_settings, WindowKind,
};
use serde::Serialize;
use std::sync::Mutex;
use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};

const QUICK_NOTE_PATH: &str = "/?posture=note&new=1";

/// Why the saved key is not working, when it is not. Set at launch and on a
/// failed change.
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

fn set_last_error(error: Option<String>) {
    if let Ok(mut last) = LAST_ERROR.lock() {
        *last = error;
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuickNoteShortcutState {
    /// False where a system-wide key cannot work.
    supported: bool,
    /// The saved key, as Tauri writes it ("Control+Alt+N"), or null for off.
    accelerator: Option<String>,
    /// Set when the saved key could not be registered.
    error: Option<String>,
}

/// A system-wide key needs the X11 or the macOS or Windows key service. A
/// Wayland session gives an app no such service.
fn supported() -> bool {
    if cfg!(target_os = "linux") {
        let wayland = std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland")
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty());
        return !wayland;
    }
    true
}

/// A key the person may choose: it must parse, and it must hold a modifier,
/// or it would take a plain key away from every app.
fn parse_accelerator(accelerator: &str) -> Result<Shortcut, String> {
    let shortcut: Shortcut = accelerator
        .parse()
        .map_err(|error| format!("\"{accelerator}\" is not a key Mycl can read: {error}"))?;
    if shortcut.mods.is_empty() {
        return Err(format!("\"{accelerator}\" needs Control, Alt, Shift or Command with it"));
    }
    Ok(shortcut)
}

fn register(app: &AppHandle, accelerator: &str) -> Result<(), String> {
    let shortcut = parse_accelerator(accelerator)?;
    if app.global_shortcut().is_registered(shortcut) {
        return Ok(());
    }
    app.global_shortcut().register(shortcut).map_err(|error| {
        format!("{accelerator} could not be taken; another app may hold it ({error})")
    })
}

/// The plugin's one handler: every key registered here is the quick-note key.
pub(crate) fn on_shortcut(app: &AppHandle, _shortcut: &Shortcut, event: ShortcutEvent) {
    if event.state != ShortcutState::Pressed {
        return;
    }
    let app = app.clone();
    crate::app_runtime::async_runtime::spawn(async move {
        match open_app_window(&app, WindowKind::Note, QUICK_NOTE_PATH, None) {
            Ok(label) => {
                set_last_error(None);
                // The press came from another app: bring this window, and
                // only this window, to the front.
                if let Some(window) = tauri::Manager::get_webview_window(&app, &label) {
                    if let Err(error) = window.set_focus() {
                        log::warn!("quick note: {label} could not take focus: {error}");
                    }
                }
            }
            Err(error) => {
                log::warn!("quick note: no window opened: {error}");
                // A released build keeps no general log, so the failure is
                // put where the person will look: under the key in Settings.
                set_last_error(Some(format!(
                    "The key was pressed, but no note window could be opened: {error}"
                )));
            }
        }
    });
}

/// Register the saved key, if there is one. Called once at launch, off the
/// main thread: the plugin hands registration to the main thread and waits.
pub(crate) fn register_saved_shortcut(app: AppHandle) {
    crate::app_runtime::async_runtime::spawn(async move {
        let saved = match read_window_settings(&app) {
            Ok(settings) => settings.quick_note_shortcut,
            Err(error) => {
                log::warn!("quick note: settings not read: {error}");
                return;
            }
        };
        let Some(accelerator) = saved else { return };
        if !supported() {
            set_last_error(Some(
                "A system-wide key is not available on this system".to_string(),
            ));
            return;
        }
        match register(&app, &accelerator) {
            Ok(()) => log::info!("quick note: {accelerator} registered"),
            Err(error) => {
                log::warn!("quick note: {error}");
                set_last_error(Some(error));
            }
        }
    });
}

#[tauri::command]
pub(crate) fn quick_note_shortcut_get(app: AppHandle) -> Result<QuickNoteShortcutState, String> {
    Ok(QuickNoteShortcutState {
        supported: supported(),
        accelerator: read_window_settings(&app)?.quick_note_shortcut,
        error: LAST_ERROR.lock().ok().and_then(|last| last.clone()),
    })
}

/// One change of the key at a time: two at once could each register a key
/// and leave the loser's key live but unsaved.
static SET_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Write the key into the settings file. The file is read again here, just
/// before the write, so a window place or title-bar choice saved meanwhile
/// is kept.
fn save_shortcut(app: &AppHandle, accelerator: Option<&str>) -> Result<(), String> {
    let mut settings = read_window_settings(app)?;
    settings.quick_note_shortcut = accelerator.map(str::to_string);
    write_window_settings(app, &settings)
}

/// Change the key, or turn it off with null. Order: register the new key,
/// save it, then release the old one. If a step fails, the steps before it
/// are undone, so the key that works and the key that is saved stay the
/// same. The key is saved as the caller wrote it, so the page reads back
/// what it set; two spellings of one key are compared as keys, not as text.
/// Async: registration waits on the main thread.
#[tauri::command]
pub(crate) async fn quick_note_shortcut_set(
    app: AppHandle,
    accelerator: Option<String>,
) -> Result<(), String> {
    let _one_at_a_time = SET_LOCK.lock().await;
    let new_text = accelerator
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    let new = match new_text.as_deref() {
        Some(text) => Some(parse_accelerator(text)?),
        None => None,
    };
    if new.is_some() && !supported() {
        return Err("A system-wide key is not available on this system".to_string());
    }
    let previous_text = read_window_settings(&app)?.quick_note_shortcut;
    let previous = previous_text.as_deref().and_then(|text| parse_accelerator(text).ok());

    // The same key again (whatever its spelling): make sure it is live.
    if new.map(|shortcut| shortcut.id()) == previous.map(|shortcut| shortcut.id()) {
        if let Some(shortcut) = new {
            if !app.global_shortcut().is_registered(shortcut) {
                app.global_shortcut().register(shortcut).map_err(|error| {
                    format!("That key could not be taken; another app may hold it ({error})")
                })?;
            }
        }
        if new_text != previous_text {
            save_shortcut(&app, new_text.as_deref())?;
        }
        set_last_error(None);
        return Ok(());
    }

    if let Some(shortcut) = new {
        app.global_shortcut().register(shortcut).map_err(|error| {
            format!("That key could not be taken; another app may hold it ({error})")
        })?;
    }
    if let Err(error) = save_shortcut(&app, new_text.as_deref()) {
        if let Some(shortcut) = new {
            let _ = app.global_shortcut().unregister(shortcut);
        }
        return Err(format!("The key could not be saved, so it was not changed: {error}"));
    }
    if let Some(old) = previous {
        if app.global_shortcut().is_registered(old) {
            if let Err(error) = app.global_shortcut().unregister(old) {
                // Put it all back: the old key is still live, so it stays
                // the saved one, and the new key is given up.
                if let Some(shortcut) = new {
                    let _ = app.global_shortcut().unregister(shortcut);
                }
                let _ = save_shortcut(&app, previous_text.as_deref());
                return Err(format!("The old key could not be released, so the key was not changed: {error}"));
            }
        }
    }
    set_last_error(None);
    Ok(())
}
