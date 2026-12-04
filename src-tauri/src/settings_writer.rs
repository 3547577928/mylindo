use std::{
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::Duration,
};

use crate::{settings_json, write_app_data, AppState, SharedState};

const SAVE_INTERVAL: Duration = Duration::from_secs(1);

pub(super) struct SettingsWriter {
    wake: mpsc::SyncSender<()>,
    file: Arc<SettingsFile>,
}

struct SettingsFile {
    path: Option<PathBuf>,
    write_lock: Mutex<()>,
}

impl SettingsWriter {
    pub(super) fn start(path: Option<PathBuf>, state: SharedState) -> std::io::Result<Self> {
        let file = Arc::new(SettingsFile {
            path,
            write_lock: Mutex::new(()),
        });
        let (wake, receiver) = mpsc::sync_channel(1);
        let worker_file = file.clone();
        thread::Builder::new()
            .name("settings-writer".into())
            .spawn(move || {
                while receiver.recv().is_ok() {
                    thread::sleep(SAVE_INTERVAL);
                    // A single pending notification represents all changes during the interval.
                    let _ = receiver.try_recv();
                    log_result(worker_file.flush(&state));
                }
            })?;
        Ok(Self { wake, file })
    }

    pub(super) fn schedule(&self, state: &mut AppState) -> Result<(), String> {
        if self.file.path.is_none() {
            return Ok(());
        }
        state.settings_dirty = true;
        match self.wake.try_send(()) {
            Ok(()) | Err(mpsc::TrySendError::Full(())) => Ok(()),
            Err(mpsc::TrySendError::Disconnected(())) => Err("Settings writer unavailable".into()),
        }
    }

    pub(super) fn flush(&self, state: &SharedState) {
        log_result(self.file.flush(state));
    }
}

impl SettingsFile {
    fn flush(&self, state: &SharedState) -> std::io::Result<()> {
        // Take the snapshot under the write lock, so an exit flush cannot be
        // overwritten by an older snapshot from the worker.
        let _write = self.write_lock.lock().unwrap();
        let snapshot = {
            let mut state = state.lock().unwrap();
            if !state.settings_dirty {
                return Ok(());
            }
            state.settings_dirty = false;
            settings_json(&state)
        };
        let result = self
            .path
            .as_ref()
            .ok_or_else(|| std::io::Error::other("Settings path unavailable"))
            .and_then(|path| write_app_data(path, snapshot));
        if result.is_err() {
            state.lock().unwrap().settings_dirty = true;
        }
        result
    }
}

fn log_result(result: std::io::Result<()>) {
    if let Err(error) = result {
        eprintln!("Could not save settings: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{record_reading_position, settings_from_json, Site};

    #[test]
    fn flush_persists_the_latest_update_and_retries_a_failed_write() {
        let directory =
            std::env::temp_dir().join(format!("mylindo-settings-test-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let parent = directory.join("data");
        // A file in place of the data directory forces the first write to fail.
        std::fs::write(&parent, "").unwrap();
        let path = parent.join("settings.json");
        let (wake, receiver) = mpsc::sync_channel(1);
        let writer = SettingsWriter {
            wake,
            file: Arc::new(SettingsFile {
                path: Some(path.clone()),
                write_lock: Mutex::new(()),
            }),
        };
        let state = Arc::new(Mutex::new(settings_from_json(&serde_json::Value::Null)));
        let url = "https://linux.do/t/topic/123".parse().unwrap();
        {
            let mut state = state.lock().unwrap();
            assert!(record_reading_position(
                &mut state,
                Site::LinuxDo,
                url,
                None
            ));
            writer.schedule(&mut state).unwrap();
        }
        assert!(writer.file.flush(&state).is_err());
        assert!(state.lock().unwrap().settings_dirty);

        std::fs::remove_file(parent).unwrap();
        {
            let mut state = state.lock().unwrap();
            let url = state.site_urls[&Site::LinuxDo].clone();
            assert!(record_reading_position(
                &mut state,
                Site::LinuxDo,
                url,
                Some(850)
            ));
            writer.schedule(&mut state).unwrap();
        }
        assert_eq!(receiver.try_iter().count(), 1);
        writer.flush(&state);

        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(
            saved["site_urls"]["linuxdo"],
            "https://linux.do/t/topic/123"
        );
        assert_eq!(saved["scroll_positions"]["linuxdo"], 850);
        assert!(!state.lock().unwrap().settings_dirty);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
