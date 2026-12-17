//! Reset on the next launch, before opening SQLite or subscribing to events.
//! Restarting drops all cached views and pending writes from the old profile.

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use raum_core::{ConfigStore, paths};
use tauri::{Manager, State};

use super::SchedulerLock;
use crate::state::AppHandleState;

const REQUEST: &str = "doppel-reset.pending";
const CONFIRMED: &[u8] = b"reset\n";

#[tauri::command]
pub async fn doppel_reset(app: tauri::AppHandle) -> Result<(), String> {
    if app.try_state::<SchedulerLock>().is_none() {
        return Err("Close other instances of raum and restart before resetting doppel.".into());
    }
    crate::commands::lifecycle::flush_frontend_writers(&app).await;
    raum_core::store::atomic_write(&paths::state_dir().join(REQUEST), CONFIRMED)
        .map_err(|e| e.to_string())?;
    app.restart();
}

pub(crate) struct ResetResult(Mutex<Result<bool, String>>);

/// Take the result once so remounting Settings never reopens a cancelled setup.
#[tauri::command]
pub fn doppel_reset_result(result: State<'_, ResetResult>) -> Result<bool, String> {
    let mut pending = result.0.lock().map_err(|e| e.to_string())?;
    std::mem::replace(&mut *pending, Ok(false))
}

/// Hold automatic work on a failed reset, including recovery of old jobs.
pub(crate) fn at_startup(app: &tauri::AppHandle, lock: Option<&SchedulerLock>) -> bool {
    let state = app.state::<AppHandleState>();
    let result = state
        .config_store
        .lock()
        .map_err(|e| e.to_string())
        .and_then(|store| apply_pending(&store, lock));
    let ready = result.is_ok();
    app.manage(ResetResult(Mutex::new(result)));
    ready
}

fn apply_pending(store: &ConfigStore, lock: Option<&SchedulerLock>) -> Result<bool, String> {
    let state = store.root.join("state");
    let request = state.join(REQUEST);
    match fs::symlink_metadata(&request) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.to_string()),
        Ok(meta) if !meta.is_file() || meta.len() != CONFIRMED.len() as u64 => {
            return Err("Invalid doppel reset request.".into());
        }
        Ok(_) => {}
    }
    // Consume before changing anything. A failed reset must never erase work
    // on a later launch.
    let contents = fs::read(&request).map_err(|e| e.to_string())?;
    fs::remove_file(request).map_err(|e| e.to_string())?;
    if contents != CONFIRMED {
        return Err("Invalid doppel reset request.".into());
    }
    if lock.is_none() {
        return Err("Another instance may still be using doppel. Close it and retry.".into());
    }
    let dir = state.join("doppel");
    if dir.is_symlink() {
        return Err("The doppel data directory is a symbolic link. Reset stopped.".into());
    }
    store.reset_doppel_settings().map_err(|e| e.to_string())?;
    clear_data(&dir).map_err(|e| e.to_string())?;
    Ok(true)
}

fn clear_data(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        // Never unlink the inode held by SchedulerLock.
        if entry.file_name() == "scheduler.lock" {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use raum_core::config::DoppelConfig;

    #[test]
    fn reset_once_before_opening_the_store_includes_hidden_and_removed_projects() {
        let root = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(root.path());
        let state = root.path().join("state");
        let dir = state.join("doppel");
        let lock = SchedulerLock::acquire(&dir).unwrap();
        let config = root.path().join("config.toml");
        let project = root.path().join("projects/hidden/project.toml");
        fs::create_dir_all(project.parent().unwrap()).unwrap();
        fs::write(&config, "onboarded = true\n[doppel]\nenabled = true\nfix = 'auto'\n[doppel.lifecycle]\nbuild = 'handle'\n").unwrap();
        assert!(store.read_config().unwrap().doppel.enabled);
        fs::write(&project, "# keep\nhidden = true\n[doppel]\npaused = true\n").unwrap();
        fs::create_dir(dir.join("removed")).unwrap();
        fs::write(dir.join("removed/sources.json"), "old consent").unwrap();
        fs::write(dir.join("doppel.db"), "old messages").unwrap();
        let sessions = state.join("sessions.toml");
        fs::write(&sessions, "keep").unwrap();
        std::os::unix::fs::symlink(&sessions, dir.join("link")).unwrap();
        assert_eq!(apply_pending(&store, Some(&lock)), Ok(false));
        assert!(dir.join("doppel.db").exists());
        fs::write(state.join(REQUEST), CONFIRMED).unwrap();
        assert_eq!(apply_pending(&store, Some(&lock)), Ok(true));
        let cfg = store.read_config().unwrap();
        assert!(cfg.onboarded);
        assert_eq!(cfg.doppel, DoppelConfig::default());
        assert_eq!(
            fs::read_to_string(project).unwrap(),
            "# keep\nhidden = true\n"
        );
        assert_eq!(fs::read_to_string(sessions).unwrap(), "keep");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert!(SchedulerLock::acquire(&dir).is_err());
        fs::write(dir.join("doppel.db"), "new").unwrap();
        assert_eq!(apply_pending(&store, Some(&lock)), Ok(false));
        assert!(dir.join("doppel.db").exists());
    }

    #[test]
    fn missing_lock_or_broken_project_leaves_the_profile_alone() {
        let root = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(root.path());
        let state = root.path().join("state");
        let dir = state.join("doppel");
        let lock = SchedulerLock::acquire(&dir).unwrap();
        let config = root.path().join("config.toml");
        fs::write(&config, "[doppel]\nenabled = true").unwrap();
        fs::write(dir.join("doppel.db"), "keep").unwrap();
        fs::write(state.join(REQUEST), "other\n").unwrap();
        assert!(apply_pending(&store, Some(&lock)).is_err());
        assert!(dir.join("doppel.db").exists());
        fs::write(state.join(REQUEST), CONFIRMED).unwrap();
        assert!(apply_pending(&store, None).is_err());
        assert!(!state.join(REQUEST).exists());
        fs::create_dir_all(root.path().join("projects/p")).unwrap();
        fs::write(root.path().join("projects/p/project.toml"), "[").unwrap();
        fs::write(state.join(REQUEST), CONFIRMED).unwrap();
        assert!(apply_pending(&store, Some(&lock)).is_err());
        assert!(store.read_config().unwrap().doppel.enabled);
        assert!(dir.join("doppel.db").exists());
        assert!(!state.join(REQUEST).exists());
    }
}
