use tauri::{AppHandle, Manager, Url};

use crate::{site_settings::SiteSettings, AppState, Site, ThemeMode};

/// Small JSON state file remembering the last site, per-site last URLs and
/// toolbar visibility.
pub(super) fn settings_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("settings.json"))
}

pub(super) fn lock_app_data(directory: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(directory)?;
    // Keep the lock file in place. The OS releases the lock when the app exits.
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("instance.lock"))?;
    file.try_lock()?;
    Ok(file)
}

pub(super) fn decode_settings(bytes: std::io::Result<Vec<u8>>) -> Result<AppState, String> {
    let value: serde_json::Value = match bytes {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string())?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(default_settings());
        }
        Err(error) => return Err(error.to_string()),
    };
    if !value.is_object() {
        return Err("Settings must contain a JSON object".into());
    }
    settings_from_json(&value)
}

pub(super) fn default_settings() -> AppState {
    settings_from_json(&serde_json::Value::Null).expect("default settings are valid")
}

/// Decode persisted state. A malformed `sites` value is an error rather than a
/// silent reset, so the caller keeps the file and disables saving.
pub(super) fn settings_from_json(value: &serde_json::Value) -> Result<AppState, String> {
    let sites = SiteSettings::from_saved(value.get("sites"))?;
    let site_urls: std::collections::BTreeMap<Site, Url> = value
        .get("site_urls")
        .and_then(|v| v.as_object())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|(key, url)| {
                    let site = Site::from_persisted(key)?;
                    let url = url.as_str()?.parse().ok()?;
                    (sites.locate(&url) == Some(site)).then_some((site, url))
                })
                .collect()
        })
        .unwrap_or_default();
    let scroll_positions = site_urls
        .keys()
        .filter_map(|site| {
            let y = value
                .get("scroll_positions")?
                .get(site.persist_key())?
                .as_u64()?;
            Some((*site, u32::try_from(y).ok()?))
        })
        .collect();
    Ok(AppState {
        active: value
            .get("active")
            .and_then(|v| v.as_str())
            .and_then(Site::from_persisted)
            .filter(|&site| sites.contains(site))
            .unwrap_or_else(|| sites.all().next().expect("at least one site")),
        show_toolbar: value
            .get("show_toolbar")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        compact_toolbar: value
            .get("compact_toolbar")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        theme_mode: value
            .get("theme_mode")
            .and_then(|v| v.as_str())
            .map(ThemeMode::from_persisted)
            .unwrap_or(ThemeMode::System),
        dark_pages: Default::default(),
        site_urls,
        scroll_positions,
        reading_revisions: Default::default(),
        sites,
        preloading: Default::default(),
        opened_sites: Vec::new(),
        settings_dirty: false,
        settings_warning: None,
    })
}

pub(super) fn settings_json(state: &AppState) -> String {
    let site_urls: serde_json::Map<String, serde_json::Value> = state
        .site_urls
        .iter()
        .map(|(site, url)| (site.persist_key(), serde_json::json!(url.as_str())))
        .collect();
    serde_json::json!({
        "active": state.active.persist_key(),
        "sites": state.sites,
        "show_toolbar": state.show_toolbar,
        "compact_toolbar": state.compact_toolbar,
        "theme_mode": state.theme_mode.persist_key(),
        "site_urls": site_urls,
        "scroll_positions": state.scroll_positions.iter()
            .map(|(site, y)| (site.persist_key(), *y))
            .collect::<std::collections::BTreeMap<_, _>>(),
    })
    .to_string()
}

pub(super) fn write_app_data(
    path: &std::path::Path,
    bytes: impl AsRef<[u8]>,
) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, bytes)?;
    #[cfg(not(target_os = "windows"))]
    {
        std::fs::rename(temporary, path)
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };

        // std::fs::rename does not replace an existing destination on Windows.
        let temporary: Vec<u16> = temporary.as_os_str().encode_wide().chain([0]).collect();
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let result = unsafe {
            MoveFileExW(
                temporary.as_ptr(),
                path.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if result == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

pub(super) fn record_reading_snapshot(
    state: &mut AppState,
    site: Site,
    url: Url,
    scroll_y: Option<u32>,
    revision: u64,
) -> bool {
    if state
        .reading_revisions
        .get(&site)
        .is_some_and(|last| *last >= revision)
    {
        return false;
    }
    state.reading_revisions.insert(site, revision);
    let url_changed = record_reading_position(state, site, url.clone(), None);
    let scroll_changed = scroll_y.is_some() && record_reading_position(state, site, url, scroll_y);
    url_changed || scroll_changed
}

pub(super) fn record_reading_position(
    state: &mut AppState,
    site: Site,
    url: Url,
    scroll_y: Option<u32>,
) -> bool {
    let same_page = state.site_urls.get(&site) == Some(&url);
    if let Some(y) = scroll_y {
        if same_page && state.scroll_positions.get(&site).copied().unwrap_or(0) != y {
            state.scroll_positions.insert(site, y);
            return true;
        }
    } else if !same_page {
        state.site_urls.insert(site, url);
        state.scroll_positions.remove(&site);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::write_app_data;

    #[test]
    fn write_app_data_replaces_an_existing_file() {
        let directory =
            std::env::temp_dir().join(format!("mylindo-write-app-data-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("settings.json");
        write_app_data(&path, b"first").unwrap();
        write_app_data(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        std::fs::remove_dir_all(directory).unwrap();
    }
}
