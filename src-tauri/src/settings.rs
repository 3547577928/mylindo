use tauri::{AppHandle, Manager, Url};

use crate::{site_settings::SiteSettings, AppState, ReadingPosition, Site, ThemeMode};

const MAX_READING_POSITIONS_PER_SITE: usize = 200;
const SETTINGS_VERSION: u64 = 2;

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

/// Decode persisted state. Missing fields keep their defaults, but a malformed
/// field is an error so the caller keeps the file and disables saving.
pub(super) fn settings_from_json(value: &serde_json::Value) -> Result<AppState, String> {
    if !value.is_null() && !value.is_object() {
        return Err("Settings must contain a JSON object".into());
    }
    if let Some(value) = value.get("settings_version") {
        let version = value
            .as_u64()
            .ok_or_else(|| "settings_version must be an unsigned integer".to_owned())?;
        if version == 0 || version > SETTINGS_VERSION {
            return Err(format!(
                "settings_version {version} is not supported (expected 1..={SETTINGS_VERSION})"
            ));
        }
    }
    let sites = SiteSettings::from_saved(value.get("sites"))?;
    let mut site_urls = std::collections::BTreeMap::new();
    if let Some(value) = value.get("site_urls") {
        let entries = value
            .as_object()
            .ok_or_else(|| "site_urls must contain a JSON object".to_owned())?;
        for (key, value) in entries {
            let site = Site::from_persisted(key)
                .ok_or_else(|| format!("site_urls contains an invalid site key: {key}"))?;
            let url = value
                .as_str()
                .ok_or_else(|| format!("site_urls.{key} must be a string"))?
                .parse::<Url>()
                .map_err(|error| format!("site_urls.{key} is not a valid URL: {error}"))?;
            if sites.locate(&url) != Some(site) {
                return Err(format!("site_urls.{key} does not belong to that site"));
            }
            site_urls.insert(site, url);
        }
    }
    let mut saved_scroll_positions = std::collections::BTreeMap::new();
    if let Some(value) = value.get("scroll_positions") {
        let entries = value
            .as_object()
            .ok_or_else(|| "scroll_positions must contain a JSON object".to_owned())?;
        for (key, value) in entries {
            let site = Site::from_persisted(key)
                .ok_or_else(|| format!("scroll_positions contains an invalid site key: {key}"))?;
            let y = value
                .as_u64()
                .ok_or_else(|| format!("scroll_positions.{key} must be an unsigned integer"))?;
            let y = u32::try_from(y)
                .map_err(|_| format!("scroll_positions.{key} exceeds the u32 range"))?;
            saved_scroll_positions.insert(site, y);
        }
    }
    let mut reading_positions = std::collections::BTreeMap::new();
    if let Some(value) = value.get("reading_positions") {
        let entries = value
            .as_object()
            .ok_or_else(|| "reading_positions must contain a JSON object".to_owned())?;
        for (key, value) in entries {
            let site = Site::from_persisted(key)
                .ok_or_else(|| format!("reading_positions contains an invalid site key: {key}"))?;
            let saved_urls = value
                .as_object()
                .ok_or_else(|| format!("reading_positions.{key} must contain a JSON object"))?;
            let mut positions = std::collections::BTreeMap::new();
            for (url, value) in saved_urls {
                let url = url.parse::<Url>().map_err(|error| {
                    format!("reading_positions.{key} contains an invalid URL: {error}")
                })?;
                if sites.locate(&url) != Some(site) {
                    return Err(format!(
                        "reading_positions.{key} contains a URL from another site"
                    ));
                }
                let position = value.as_object().ok_or_else(|| {
                    format!("reading_positions.{key}.{url} must contain a JSON object")
                })?;
                let scroll_y = position
                    .get("scroll_y")
                    .map(|value| {
                        let y = value.as_u64().ok_or_else(|| {
                            format!("reading_positions.{key}.{url}.scroll_y must be an unsigned integer")
                        })?;
                        u32::try_from(y).map_err(|_| {
                            format!("reading_positions.{key}.{url}.scroll_y exceeds the u32 range")
                        })
                    })
                    .transpose()?
                    .unwrap_or(0);
                let last_read_at = position
                    .get("last_read_at")
                    .map(|value| {
                        value.as_u64().ok_or_else(|| {
                            format!("reading_positions.{key}.{url}.last_read_at must be an unsigned integer")
                        })
                    })
                    .transpose()?
                    .unwrap_or(0);
                // Zero is the absence of a restorable offset. Accept it for
                // compatibility, but do not spend LRU capacity on it.
                if scroll_y > 0 {
                    positions.insert(
                        url,
                        ReadingPosition {
                            scroll_y,
                            last_read_at,
                        },
                    );
                }
            }
            prune_reading_positions(&mut positions);
            if !positions.is_empty() {
                reading_positions.insert(site, positions);
            }
        }
    } else {
        // Migrate the legacy single offset only for the site's last URL. When
        // `reading_positions` exists it is complete, even if it is empty.
        for (&site, url) in &site_urls {
            if let Some(&scroll_y) = saved_scroll_positions.get(&site) {
                if scroll_y > 0 {
                    reading_positions.insert(
                        site,
                        [(
                            url.clone(),
                            ReadingPosition {
                                scroll_y,
                                last_read_at: 0,
                            },
                        )]
                        .into(),
                    );
                }
            }
        }
    }
    let scroll_positions = legacy_scroll_positions(&site_urls, &reading_positions);
    let active = value
        .get("active")
        .map(|value| {
            let key = value
                .as_str()
                .ok_or_else(|| "active must be a string".to_owned())?;
            Site::from_persisted(key)
                .ok_or_else(|| format!("active contains an invalid site key: {key}"))
        })
        .transpose()?;
    let show_toolbar = value
        .get("show_toolbar")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| "show_toolbar must be a boolean".to_owned())
        })
        .transpose()?
        .unwrap_or(true);
    let compact_toolbar = value
        .get("compact_toolbar")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| "compact_toolbar must be a boolean".to_owned())
        })
        .transpose()?
        .unwrap_or(false);
    let theme_mode = value
        .get("theme_mode")
        .map(|value| {
            let key = value
                .as_str()
                .ok_or_else(|| "theme_mode must be a string".to_owned())?;
            if !matches!(key, "system" | "light" | "dark") {
                return Err(format!("theme_mode contains an unknown mode: {key}"));
            }
            Ok(ThemeMode::from_persisted(key))
        })
        .transpose()?
        .unwrap_or(ThemeMode::System);
    Ok(AppState {
        active: active
            .filter(|&site| sites.contains(site))
            .unwrap_or_else(|| sites.all().next().expect("at least one site")),
        show_toolbar,
        compact_toolbar,
        theme_mode,
        dark_pages: Default::default(),
        site_urls,
        reading_positions,
        scroll_positions,
        active_reading_documents: Default::default(),
        reading_sequences: Default::default(),
        reading_activation_orders: Default::default(),
        sites,
        preloading: Default::default(),
        opened_sites: Vec::new(),
        recent_sites: Vec::new(),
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
    let reading_positions: serde_json::Map<String, serde_json::Value> = state
        .reading_positions
        .iter()
        .map(|(site, positions)| {
            let positions = positions
                .iter()
                .map(|(url, position)| {
                    (
                        url.as_str().to_owned(),
                        serde_json::json!({
                            "scroll_y": position.scroll_y,
                            "last_read_at": position.last_read_at,
                        }),
                    )
                })
                .collect::<serde_json::Map<_, _>>();
            (site.persist_key(), serde_json::Value::Object(positions))
        })
        .collect();
    let scroll_positions = legacy_scroll_positions(&state.site_urls, &state.reading_positions);
    serde_json::json!({
        "settings_version": SETTINGS_VERSION,
        "active": state.active.persist_key(),
        "sites": state.sites,
        "show_toolbar": state.show_toolbar,
        "compact_toolbar": state.compact_toolbar,
        "theme_mode": state.theme_mode.persist_key(),
        "site_urls": site_urls,
        "reading_positions": reading_positions,
        "scroll_positions": scroll_positions.iter()
            .map(|(site, y)| (site.persist_key(), *y))
            .collect::<std::collections::BTreeMap<_, _>>(),
    })
    .to_string()
}

fn legacy_scroll_positions(
    site_urls: &std::collections::BTreeMap<Site, Url>,
    reading_positions: &std::collections::BTreeMap<
        Site,
        std::collections::BTreeMap<Url, ReadingPosition>,
    >,
) -> std::collections::BTreeMap<Site, u32> {
    site_urls
        .iter()
        .filter_map(|(&site, url)| {
            let scroll_y = reading_positions.get(&site)?.get(url)?.scroll_y;
            (scroll_y > 0).then_some((site, scroll_y))
        })
        .collect()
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
    last_read_at: u64,
) -> bool {
    record_reading_position_at(state, site, url, scroll_y, last_read_at)
}

#[cfg(test)]
pub(super) fn record_reading_position(
    state: &mut AppState,
    site: Site,
    url: Url,
    scroll_y: Option<u32>,
) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_micros() as u64)
        .unwrap_or(0);
    record_reading_position_at(state, site, url, scroll_y, now)
}

pub(crate) fn reading_offset(state: &AppState, site: Site, url: &Url) -> u32 {
    state
        .reading_positions
        .get(&site)
        .and_then(|positions| positions.get(url))
        .map(|position| position.scroll_y)
        .unwrap_or(0)
}

/// Clear every saved URL offset for a removed site and its legacy projection.
pub(crate) fn clear_site_reading_position(state: &mut AppState, site: Site) {
    state.reading_positions.remove(&site);
    state.scroll_positions.remove(&site);
}

pub(super) fn record_reading_position_at(
    state: &mut AppState,
    site: Site,
    url: Url,
    scroll_y: Option<u32>,
    now: u64,
) -> bool {
    let mut changed = state.site_urls.get(&site) != Some(&url);
    if changed {
        state.site_urls.insert(site, url.clone());
    }
    match scroll_y {
        Some(0) => {
            if let Some(positions) = state.reading_positions.get_mut(&site) {
                changed |= positions.remove(&url).is_some();
                if positions.is_empty() {
                    state.reading_positions.remove(&site);
                }
            }
        }
        Some(scroll_y) => {
            let positions = state.reading_positions.entry(site).or_default();
            let position = ReadingPosition {
                scroll_y,
                last_read_at: now,
            };
            if positions.get(&url) != Some(&position) {
                positions.insert(url.clone(), position);
                changed = true;
            }
            prune_reading_positions(positions);
        }
        None => {
            // Reopening a URL refreshes recency without replacing its offset.
            if let Some(position) = state
                .reading_positions
                .get_mut(&site)
                .and_then(|positions| positions.get_mut(&url))
            {
                if position.last_read_at != now {
                    position.last_read_at = now;
                    changed = true;
                }
            }
        }
    }
    sync_legacy_scroll_position(state, site);
    changed
}

fn prune_reading_positions(positions: &mut std::collections::BTreeMap<Url, ReadingPosition>) {
    while positions.len() > MAX_READING_POSITIONS_PER_SITE {
        let oldest = positions
            .iter()
            .min_by(|(url_a, a), (url_b, b)| {
                a.last_read_at
                    .cmp(&b.last_read_at)
                    .then_with(|| url_a.as_str().cmp(url_b.as_str()))
            })
            .map(|(url, _)| url.clone())
            .expect("an over-capacity map has an oldest entry");
        positions.remove(&oldest);
    }
}

fn sync_legacy_scroll_position(state: &mut AppState, site: Site) {
    let scroll_y = state
        .site_urls
        .get(&site)
        .map(|url| reading_offset(state, site, url))
        .unwrap_or(0);
    if scroll_y > 0 {
        state.scroll_positions.insert(site, scroll_y);
    } else {
        state.scroll_positions.remove(&site);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        decode_settings, settings_from_json, settings_json, write_app_data,
        MAX_READING_POSITIONS_PER_SITE, SETTINGS_VERSION,
    };
    use crate::{Site, ThemeMode};
    use tauri::Url;

    #[test]
    fn missing_fields_keep_their_defaults() {
        for value in [serde_json::Value::Null, serde_json::json!({})] {
            let state = settings_from_json(&value).unwrap();
            assert_eq!(state.active, Site::LinuxDo);
            assert!(state.show_toolbar);
            assert!(!state.compact_toolbar);
            assert_eq!(state.theme_mode, ThemeMode::System);
            assert!(state.site_urls.is_empty());
            assert!(state.reading_positions.is_empty());
            assert!(state.scroll_positions.is_empty());
            assert!(state.recent_sites.is_empty());
        }
        assert!(decode_settings(Ok(b"{}".to_vec())).is_ok());
    }

    #[test]
    fn malformed_persisted_fields_are_errors() {
        let invalid = [
            serde_json::json!({"site_urls": null}),
            serde_json::json!({"site_urls": []}),
            serde_json::json!({"site_urls": {"unknown": "https://linux.do/"}}),
            serde_json::json!({"site_urls": {"linuxdo": 7}}),
            serde_json::json!({"site_urls": {"linuxdo": "not a URL"}}),
            serde_json::json!({"site_urls": {"linuxdo": "https://juejin.cn/"}}),
            serde_json::json!({"scroll_positions": null}),
            serde_json::json!({"scroll_positions": []}),
            serde_json::json!({"scroll_positions": {"unknown": 1}}),
            serde_json::json!({"scroll_positions": {"linuxdo": -1}}),
            serde_json::json!({"scroll_positions": {"linuxdo": 1.5}}),
            serde_json::json!({"scroll_positions": {"linuxdo": "1"}}),
            serde_json::json!({"scroll_positions": {"linuxdo": u64::from(u32::MAX) + 1}}),
            serde_json::json!({"reading_positions": null}),
            serde_json::json!({"reading_positions": []}),
            serde_json::json!({"reading_positions": {"unknown": {}}}),
            serde_json::json!({"reading_positions": {"linuxdo": []}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"not a URL": {"scroll_y": 1}}}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"https://juejin.cn/": {"scroll_y": 1}}}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"https://linux.do/": 1}}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"https://linux.do/": {"scroll_y": -1}}}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"https://linux.do/": {"scroll_y": 1.5}}}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"https://linux.do/": {"scroll_y": "1"}}}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"https://linux.do/": {"scroll_y": u64::from(u32::MAX) + 1}}}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"https://linux.do/": {"scroll_y": 1, "last_read_at": -1}}}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"https://linux.do/": {"scroll_y": 1, "last_read_at": 1.5}}}}),
            serde_json::json!({"reading_positions": {"linuxdo": {"https://linux.do/": {"scroll_y": 1, "last_read_at": "1"}}}}),
            serde_json::json!({"active": null}),
            serde_json::json!({"active": 7}),
            serde_json::json!({"active": "unknown"}),
            serde_json::json!({"show_toolbar": "true"}),
            serde_json::json!({"compact_toolbar": 0}),
            serde_json::json!({"theme_mode": null}),
            serde_json::json!({"theme_mode": 7}),
            serde_json::json!({"theme_mode": "unknown"}),
            serde_json::json!({"settings_version": null}),
            serde_json::json!({"settings_version": -1}),
            serde_json::json!({"settings_version": 1.5}),
            serde_json::json!({"settings_version": "2"}),
            serde_json::json!({"settings_version": 0}),
            serde_json::json!({"settings_version": SETTINGS_VERSION + 1}),
        ];
        for value in invalid {
            assert!(
                settings_from_json(&value).is_err(),
                "malformed settings were accepted: {value}"
            );
        }
    }

    #[test]
    fn valid_settings_survive_a_persistence_round_trip() {
        let value = serde_json::json!({
            "active": "juejin",
            "show_toolbar": false,
            "compact_toolbar": true,
            "theme_mode": "dark",
            "site_urls": {
                "linuxdo": "https://linux.do/t/topic/123",
                "juejin": "https://juejin.cn/post/456"
            },
            "scroll_positions": {
                "linuxdo": u32::MAX,
                "juejin": 480
            }
        });
        let state = settings_from_json(&value).unwrap();
        assert_eq!(state.active, Site::Juejin);
        assert!(!state.show_toolbar);
        assert!(state.compact_toolbar);
        assert_eq!(state.theme_mode, ThemeMode::Dark);
        assert_eq!(state.site_urls.len(), 2);
        assert_eq!(state.scroll_positions[&Site::LinuxDo], u32::MAX);
        assert_eq!(state.scroll_positions[&Site::Juejin], 480);
        assert_eq!(state.reading_positions[&Site::LinuxDo].len(), 1);
        assert_eq!(state.reading_positions[&Site::Juejin].len(), 1);

        let round_trip = decode_settings(Ok(settings_json(&state).into_bytes())).unwrap();
        assert_eq!(round_trip.active, state.active);
        assert_eq!(round_trip.show_toolbar, state.show_toolbar);
        assert_eq!(round_trip.compact_toolbar, state.compact_toolbar);
        assert_eq!(round_trip.theme_mode, state.theme_mode);
        assert_eq!(round_trip.site_urls, state.site_urls);
        assert_eq!(round_trip.reading_positions, state.reading_positions);
        assert_eq!(round_trip.scroll_positions, state.scroll_positions);
    }

    #[test]
    fn settings_version_is_written_and_only_supported_versions_are_read() {
        for version in [1, SETTINGS_VERSION] {
            let state = settings_from_json(&serde_json::json!({
                "settings_version": version,
                "site_urls": {"linuxdo": "https://linux.do/t/topic/123"},
                "scroll_positions": {"linuxdo": 800}
            }))
            .unwrap();
            assert_eq!(
                super::reading_offset(
                    &state,
                    Site::LinuxDo,
                    &"https://linux.do/t/topic/123".parse().unwrap()
                ),
                800
            );
        }
        let state = super::default_settings();
        let saved: serde_json::Value = serde_json::from_str(&settings_json(&state)).unwrap();
        assert_eq!(saved["settings_version"], SETTINGS_VERSION);
        assert_eq!(
            settings_from_json(&saved).unwrap().reading_positions,
            state.reading_positions
        );
    }

    #[test]
    fn reading_positions_round_trip_multiple_urls_and_ignore_legacy_when_present() {
        let first = "https://linux.do/t/topic/123";
        let next = "https://linux.do/t/topic/456";
        let state = settings_from_json(&serde_json::json!({
            "site_urls": {"linuxdo": next},
            "scroll_positions": {"linuxdo": 999},
            "reading_positions": {
                "linuxdo": {
                    first: {"scroll_y": 800, "last_read_at": 10},
                    next: {"scroll_y": 600, "last_read_at": 20}
                }
            }
        }))
        .unwrap();
        assert_eq!(
            super::reading_offset(&state, Site::LinuxDo, &first.parse().unwrap()),
            800
        );
        assert_eq!(
            super::reading_offset(&state, Site::LinuxDo, &next.parse().unwrap()),
            600
        );
        assert_eq!(state.scroll_positions[&Site::LinuxDo], 600);

        let saved: serde_json::Value = serde_json::from_str(&settings_json(&state)).unwrap();
        assert_eq!(
            saved["reading_positions"]["linuxdo"][first]["scroll_y"],
            800
        );
        assert_eq!(
            saved["reading_positions"]["linuxdo"][next]["last_read_at"],
            20
        );
        assert_eq!(saved["scroll_positions"]["linuxdo"], 600);
        let round_trip = settings_from_json(&saved).unwrap();
        assert_eq!(round_trip.reading_positions, state.reading_positions);

        let complete_empty = settings_from_json(&serde_json::json!({
            "site_urls": {"linuxdo": first},
            "scroll_positions": {"linuxdo": 800},
            "reading_positions": {}
        }))
        .unwrap();
        assert!(complete_empty.reading_positions.is_empty());
        assert!(complete_empty.scroll_positions.is_empty());
    }

    #[test]
    fn missing_reading_position_fields_remain_compatible() {
        let url = "https://linux.do/t/topic/123";
        let state = settings_from_json(&serde_json::json!({
            "reading_positions": {"linuxdo": {
                url: {"scroll_y": 800},
                "https://linux.do/latest": {}
            }}
        }))
        .unwrap();
        let position = state.reading_positions[&Site::LinuxDo][&url.parse().unwrap()];
        assert_eq!(position.scroll_y, 800);
        assert_eq!(position.last_read_at, 0);
        assert_eq!(state.reading_positions[&Site::LinuxDo].len(), 1);
    }

    #[test]
    fn reading_positions_evict_the_least_recently_read_url_over_capacity() {
        let mut state = super::default_settings();
        let site = Site::LinuxDo;
        let url = |index: usize| Url::parse(&format!("https://linux.do/t/topic/{index}")).unwrap();
        for index in 0..=MAX_READING_POSITIONS_PER_SITE {
            assert!(super::record_reading_position_at(
                &mut state,
                site,
                url(index),
                Some((index + 1) as u32),
                (index + 1) as u64,
            ));
        }
        assert_eq!(
            state.reading_positions[&site].len(),
            MAX_READING_POSITIONS_PER_SITE
        );
        assert_eq!(super::reading_offset(&state, site, &url(0)), 0);
        assert_eq!(super::reading_offset(&state, site, &url(1)), 2);

        // None refreshes recency but preserves the independent offset.
        assert!(super::record_reading_position_at(
            &mut state,
            site,
            url(1),
            None,
            1_000,
        ));
        assert_eq!(super::reading_offset(&state, site, &url(1)), 2);
        assert!(super::record_reading_position_at(
            &mut state,
            site,
            url(MAX_READING_POSITIONS_PER_SITE + 1),
            Some(999),
            1_001,
        ));
        assert_eq!(
            state.reading_positions[&site].len(),
            MAX_READING_POSITIONS_PER_SITE
        );
        assert_eq!(super::reading_offset(&state, site, &url(1)), 2);
        assert_eq!(super::reading_offset(&state, site, &url(2)), 0);

        let mut saved: serde_json::Value = serde_json::from_str(&settings_json(&state)).unwrap();
        let round_trip = settings_from_json(&saved).unwrap();
        assert_eq!(round_trip.reading_positions, state.reading_positions);

        // Loading an over-capacity file applies the same oldest-first rule.
        saved["reading_positions"]["linuxdo"][url(0).as_str()] = serde_json::json!({
            "scroll_y": 1,
            "last_read_at": 0
        });
        let pruned = settings_from_json(&saved).unwrap();
        assert_eq!(
            pruned.reading_positions[&site].len(),
            MAX_READING_POSITIONS_PER_SITE
        );
        assert_eq!(super::reading_offset(&pruned, site, &url(0)), 0);
        assert_eq!(super::reading_offset(&pruned, site, &url(1)), 2);
    }

    #[test]
    fn clearing_a_site_removes_all_of_its_url_positions_only() {
        let mut state = super::default_settings();
        let linux: Url = "https://linux.do/t/topic/123".parse().unwrap();
        let juejin: Url = "https://juejin.cn/post/123".parse().unwrap();
        super::record_reading_position_at(&mut state, Site::LinuxDo, linux, Some(800), 1);
        super::record_reading_position_at(&mut state, Site::Juejin, juejin, Some(600), 2);

        super::clear_site_reading_position(&mut state, Site::LinuxDo);
        assert!(!state.reading_positions.contains_key(&Site::LinuxDo));
        assert!(!state.scroll_positions.contains_key(&Site::LinuxDo));
        assert_eq!(state.reading_positions[&Site::Juejin].len(), 1);
        assert_eq!(state.scroll_positions[&Site::Juejin], 600);
    }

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
