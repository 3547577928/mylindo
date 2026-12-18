use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::Duration,
};

use crate::{
    settings::{settings_json, write_app_data},
    AppState, SharedState,
};

const SAVE_INTERVAL: Duration = Duration::from_secs(1);
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];

pub(super) struct SettingsWriter {
    wake: mpsc::SyncSender<()>,
    file: Arc<SettingsFile>,
}

struct SettingsFile {
    path: Option<PathBuf>,
    write_lock: Mutex<()>,
    writes_disabled: AtomicBool,
}

fn backup_path(path: &std::path::Path) -> PathBuf {
    path.with_extension("backup.json")
}

impl SettingsWriter {
    pub(super) fn start(
        path: Option<PathBuf>,
        state: SharedState,
        notify: impl Fn(bool) + Send + 'static,
    ) -> std::io::Result<Self> {
        let file = Arc::new(SettingsFile {
            path,
            write_lock: Mutex::new(()),
            writes_disabled: AtomicBool::new(false),
        });
        let (wake, receiver) = mpsc::sync_channel(1);
        let worker_file = file.clone();
        thread::Builder::new()
            .name("settings-writer".into())
            .spawn(move || {
                let mut failed = false;
                while receiver.recv().is_ok() {
                    for delay in std::iter::once(SAVE_INTERVAL).chain(RETRY_DELAYS) {
                        thread::sleep(delay);
                        // Each attempt snapshots the latest changes, including those made
                        // while a retry was waiting.
                        if receiver.try_recv() == Err(mpsc::TryRecvError::Disconnected) {
                            return;
                        }
                        let result = worker_file.flush(&state);
                        let write_failed = result.is_err();
                        if write_failed != failed {
                            failed = write_failed;
                            notify(failed);
                        }
                        log_result(result);
                        if !write_failed {
                            break;
                        }
                    }
                }
            })?;
        Ok(Self { wake, file })
    }

    pub(super) fn available(&self) -> bool {
        self.file.path.is_some() && !self.file.writes_disabled.load(Ordering::Acquire)
    }

    pub(super) fn disable_writes(&self) {
        self.file.writes_disabled.store(true, Ordering::Release);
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

    pub(super) fn backup_available(&self) -> bool {
        self.file
            .path
            .as_ref()
            .is_some_and(|path| backup_path(path).is_file())
    }

    pub(super) fn restore_backup(&self, state: &SharedState) -> Result<(), String> {
        let _write = self.file.write_lock.lock().unwrap();
        let path = self
            .file
            .path
            .as_ref()
            .ok_or_else(|| "设置文件当前不可用。".to_owned())?;
        let bytes =
            std::fs::read(backup_path(path)).map_err(|_| "没有可恢复的设置备份。".to_owned())?;
        crate::settings::decode_settings(Ok(bytes.clone()))
            .map_err(|error| format!("设置备份无法读取：{error}"))?;
        crate::settings::write_app_data(path, bytes).map_err(|error| error.to_string())?;
        self.file.writes_disabled.store(true, Ordering::Release);
        state.lock().unwrap().settings_dirty = false;
        Ok(())
    }
}

impl SettingsFile {
    fn flush(&self, state: &SharedState) -> std::io::Result<()> {
        // Take the snapshot under the write lock, so an exit flush cannot be
        // overwritten by an older snapshot from the worker. Check the restore
        // guard only after acquiring the lock: a worker may have been waiting
        // while restore_backup disabled writes.
        let _write = self.write_lock.lock().unwrap();
        if self.writes_disabled.load(Ordering::Acquire) {
            return Ok(());
        }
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
            .and_then(|path| {
                if path.is_file() {
                    let previous = std::fs::read(path)?;
                    write_app_data(&backup_path(path), previous)?;
                }
                write_app_data(path, snapshot)
            });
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
    use crate::{
        settings::{default_settings, record_reading_position},
        Site,
    };

    #[test]
    fn worker_recovers_after_the_directory_is_fixed_without_another_update() {
        let directory =
            std::env::temp_dir().join(format!("mylindo-settings-retry-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let parent = directory.join("data");
        std::fs::write(&parent, "").unwrap();
        let path = parent.join("settings.json");
        let state = Arc::new(Mutex::new(default_settings()));
        let (send, receive) = mpsc::channel();
        let writer = SettingsWriter::start(Some(path.clone()), state.clone(), move |failed| {
            let _ = send.send(failed);
        })
        .unwrap();
        {
            let mut state = state.lock().unwrap();
            state.show_toolbar = false;
            writer.schedule(&mut state).unwrap();
        }

        let timeout = Duration::from_secs(10);
        assert!(receive.recv_timeout(timeout).unwrap());
        std::fs::remove_file(parent).unwrap();
        assert!(!receive.recv_timeout(timeout).unwrap());
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["show_toolbar"], false);
        assert!(!state.lock().unwrap().settings_dirty);
        std::fs::remove_dir_all(directory).unwrap();
    }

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
                writes_disabled: AtomicBool::new(false),
            }),
        };
        let state = Arc::new(Mutex::new(default_settings()));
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

    #[test]
    fn backup_can_be_restored_without_a_late_writer_overwriting_it() {
        let directory =
            std::env::temp_dir().join(format!("mylindo-settings-backup-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("settings.json");
        let (wake, _receiver) = mpsc::sync_channel(1);
        let writer = SettingsWriter {
            wake,
            file: Arc::new(SettingsFile {
                path: Some(path.clone()),
                write_lock: Mutex::new(()),
                writes_disabled: AtomicBool::new(false),
            }),
        };
        let state = Arc::new(Mutex::new(default_settings()));
        state.lock().unwrap().show_toolbar = false;
        writer.schedule(&mut state.lock().unwrap()).unwrap();
        writer.flush(&state);

        state.lock().unwrap().compact_toolbar = true;
        writer.schedule(&mut state.lock().unwrap()).unwrap();
        writer.flush(&state);
        assert!(writer.backup_available());
        let backup: serde_json::Value =
            serde_json::from_slice(&std::fs::read(backup_path(&path)).unwrap()).unwrap();
        assert_eq!(backup["show_toolbar"], false);
        assert_eq!(backup["compact_toolbar"], false);

        writer.restore_backup(&state).unwrap();
        assert!(!writer.available());
        assert!(writer.backup_available());
        assert!(!state.lock().unwrap().settings_dirty);
        state.lock().unwrap().theme_mode = crate::ThemeMode::Dark;
        state.lock().unwrap().settings_dirty = true;
        writer.flush(&state);
        let restored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(restored["compact_toolbar"], false);
        assert_eq!(restored["theme_mode"], "system");
        std::fs::remove_dir_all(directory).unwrap();
    }
}
