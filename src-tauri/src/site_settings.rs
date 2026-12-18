use std::collections::BTreeSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder};

use crate::{site::site_for_url, AppState, SharedState, Site};

const LABEL: &str = "site-settings";

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct CustomSite {
    pub id: u64,
    pub title: String,
    pub url: Url,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct SiteSettings {
    pub custom: Vec<CustomSite>,
    removed_built_in: BTreeSet<String>,
    pub preload: BTreeSet<String>,
    pub preload_enabled: bool,
    /// Hidden site windows to keep alive; zero keeps the existing unlimited behavior.
    pub background_limit: usize,
    next_id: u64,
}

#[derive(Deserialize)]
pub(super) struct SiteInput {
    id: Option<u64>,
    title: String,
    url: String,
    preload: bool,
}

#[derive(Serialize)]
pub(super) struct SiteSettingsView<'a> {
    custom: &'a [CustomSite],
    built_in: Vec<(String, &'static str)>,
    removed_built_in: Vec<(String, &'static str)>,
    preload: &'a BTreeSet<String>,
    preload_enabled: bool,
    background_limit: usize,
}

impl SiteSettings {
    pub fn all(&self) -> impl Iterator<Item = Site> + '_ {
        Site::all()
            .into_iter()
            .filter(|&site| self.contains(site))
            .chain(self.custom.iter().map(|site| Site::Custom(site.id)))
    }

    pub fn custom_site(&self, site: Site) -> Option<&CustomSite> {
        let Site::Custom(id) = site else { return None };
        self.custom.iter().find(|site| site.id == id)
    }

    pub fn locate(&self, url: &Url) -> Option<Site> {
        site_for_url(url)
            .filter(|&site| self.contains(site))
            .or_else(|| {
                self.custom
                    .iter()
                    .find(|site| site.url.origin() == url.origin())
                    .map(|site| Site::Custom(site.id))
            })
    }

    pub fn contains(&self, site: Site) -> bool {
        match site {
            Site::Custom(_) => self.custom_site(site).is_some(),
            _ => !self.removed_built_in.contains(&site.persist_key()),
        }
    }

    pub fn home(&self, site: Site) -> Url {
        self.custom_site(site)
            .map(|custom| custom.url.clone())
            .unwrap_or_else(|| site.home_url().parse().expect("valid site URL"))
    }

    pub fn title(&self, site: Site) -> String {
        self.custom_site(site)
            .map(|custom| custom.title.clone())
            .unwrap_or_else(|| site.title().to_owned())
    }

    pub fn toolbar_options(&self) -> String {
        self.toolbar_items(self.all())
    }

    pub fn toolbar_tabs(&self, opened: &[Site]) -> String {
        self.toolbar_items(opened.iter().copied().filter(|&site| self.contains(site)))
    }

    fn toolbar_items(&self, sites: impl Iterator<Item = Site>) -> String {
        let items: Vec<_> = sites
            .map(|site| serde_json::json!({"title": self.title(site), "url": self.home(site)}))
            .collect();
        serde_json::to_string(&items).expect("serializable site options")
    }

    pub fn from_saved(value: Option<&serde_json::Value>) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        // A malformed value must not fall back to defaults: the caller keeps
        // the original file and disables saving for this session instead.
        let mut settings: Self =
            serde_json::from_value(value.clone()).map_err(|error| format!("sites: {error}"))?;
        if settings.background_limit > 20 {
            return Err("sites.background_limit must be between 0 and 20".into());
        }
        let mut ids = BTreeSet::new();
        let mut origins = BTreeSet::new();
        for site in &settings.custom {
            if !valid_url(&site.url)
                || site.title.trim().is_empty()
                || !ids.insert(site.id)
                || !origins.insert(site.url.origin().ascii_serialization())
            {
                return Err("sites.custom contains an invalid or duplicate site".into());
            }
        }
        settings.next_id = settings
            .custom
            .iter()
            .fold(settings.next_id, |last, site| last.max(site.id));
        if settings.all().next().is_none() {
            return Err("sites must contain at least one site".into());
        }
        Ok(settings)
    }

    fn configure(
        &self,
        input: Vec<SiteInput>,
        removed_built_in: BTreeSet<String>,
        preload: BTreeSet<String>,
        enabled: bool,
    ) -> Result<Self, String> {
        let mut updated = Self {
            next_id: self.next_id,
            // The editor submits the complete set, so saving without a key
            // restores that built-in site.
            removed_built_in: removed_built_in
                .into_iter()
                .filter(|key| {
                    Site::all()
                        .into_iter()
                        .any(|site| site.persist_key() == *key)
                })
                .collect(),
            preload_enabled: enabled,
            ..Self::default()
        };
        let mut origins = BTreeSet::new();
        for row in input {
            let title = row.title.trim().to_owned();
            if title.is_empty() {
                return Err("请输入站点名称。".into());
            }
            let url: Url = row
                .url
                .trim()
                .parse()
                .map_err(|_| "请输入完整的 HTTPS 网址。")?;
            if !valid_url(&url) {
                return Err("请输入有效的非内置 HTTPS 网址，且网址不能包含登录凭据。".into());
            }
            if !origins.insert(url.origin().ascii_serialization()) {
                return Err("同一网站来源只能添加一次。".into());
            }
            let existing = row.id.and_then(|id| self.custom_site(Site::Custom(id)));
            let id = if let Some(existing) = existing.filter(|old| old.url.origin() == url.origin())
            {
                existing.id
            } else {
                updated.next_id = updated.next_id.checked_add(1).ok_or("无法分配站点编号。")?;
                updated.next_id
            };
            if row.preload {
                updated.preload.insert(Site::Custom(id).persist_key());
            }
            updated.custom.push(CustomSite { id, title, url });
        }
        if updated.all().next().is_none() {
            return Err("请至少保留一个站点。".into());
        }
        for site in Site::all() {
            let key = site.persist_key();
            if updated.contains(site) && preload.contains(&key) {
                updated.preload.insert(key);
            }
        }
        Ok(updated)
    }
}

fn valid_url(url: &Url) -> bool {
    let safe_host = url.host_str().is_some_and(|host| {
        host.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'[' | b']' | b':')
        })
    });
    // HTTPS only: a plain-HTTP origin would receive the same remote IPC
    // permissions, so a man-in-the-middle could drive the toolbar commands.
    url.scheme() == "https"
        && safe_host
        && url.username().is_empty()
        && url.password().is_none()
        && site_for_url(url).is_none()
}

pub(super) fn all(app: &AppHandle) -> Vec<Site> {
    app.state::<SharedState>()
        .lock()
        .unwrap()
        .sites
        .all()
        .collect()
}

pub(super) fn locate(app: &AppHandle, url: &Url) -> Option<Site> {
    app.state::<SharedState>().lock().unwrap().sites.locate(url)
}

pub(super) fn home(app: &AppHandle, site: Site) -> Url {
    app.state::<SharedState>().lock().unwrap().sites.home(site)
}

pub(super) fn title(app: &AppHandle, site: Site) -> String {
    app.state::<SharedState>().lock().unwrap().sites.title(site)
}

pub(super) fn allow_toolbar(app: &AppHandle, custom: &CustomSite) -> tauri::Result<()> {
    let label = Site::Custom(custom.id).label();
    app.add_capability(serde_json::json!({
        "identifier": label,
        "local": false,
        "windows": [label],
        "remote": {"urls": [format!("{}/*", custom.url.origin().ascii_serialization())]},
        "permissions": ["allow-navigate-history", "allow-switch-site", "allow-open-current-page-in-browser", "allow-set-theme-mode", "allow-report-page-theme", "allow-report-site-url"]
    }).to_string())
}

pub(super) fn show(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(LABEL) {
        window.unminimize()?;
        window.show()?;
        return window.set_focus();
    }
    WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("site-settings.html".into()))
        .title("站点设置")
        .inner_size(760.0, 580.0)
        .min_inner_size(520.0, 420.0)
        .build()?;
    Ok(())
}

#[tauri::command]
pub(super) fn get_site_settings(app: AppHandle) -> serde_json::Value {
    let state = app.state::<SharedState>();
    let state = state.lock().unwrap();
    serde_json::to_value(view(&state)).expect("serializable site settings")
}

#[tauri::command]
pub(super) fn settings_backup_available(app: AppHandle) -> bool {
    app.state::<crate::SettingsWriter>().backup_available()
}

#[tauri::command]
pub(super) fn restore_settings_backup(app: AppHandle) -> Result<(), String> {
    app.state::<crate::SettingsWriter>()
        .restore_backup(&app.state::<SharedState>())?;
    app.restart();
}

fn view(state: &AppState) -> SiteSettingsView<'_> {
    SiteSettingsView {
        custom: &state.sites.custom,
        built_in: Site::all()
            .into_iter()
            .filter(|&site| state.sites.contains(site))
            .map(|site| (site.persist_key(), site.title()))
            .collect(),
        removed_built_in: Site::all()
            .into_iter()
            .filter(|&site| !state.sites.contains(site))
            .map(|site| (site.persist_key(), site.title()))
            .collect(),
        preload: &state.sites.preload,
        preload_enabled: state.sites.preload_enabled,
        background_limit: state.sites.background_limit,
    }
}

#[tauri::command]
pub(super) async fn save_site_settings(
    app: AppHandle,
    custom: Vec<SiteInput>,
    removed_built_in: BTreeSet<String>,
    preload: BTreeSet<String>,
    preload_enabled: bool,
    background_limit: usize,
) -> Result<serde_json::Value, String> {
    let ui = app.clone();
    let (send, receive) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = send.send(apply_site_settings(
            ui,
            custom,
            removed_built_in,
            preload,
            preload_enabled,
            background_limit,
        ));
    })
    .map_err(|error| error.to_string())?;
    receive
        .await
        .map_err(|_| "站点设置窗口未响应。".to_owned())?
}

fn apply_site_settings(
    app: AppHandle,
    custom: Vec<SiteInput>,
    removed_built_in: BTreeSet<String>,
    preload: BTreeSet<String>,
    preload_enabled: bool,
    background_limit: usize,
) -> Result<serde_json::Value, String> {
    if !app.state::<crate::SettingsWriter>().available() {
        return Err("设置文件当前无法保存，请先检查应用数据目录。".into());
    }
    let shared = app.state::<SharedState>();
    // Phase 1 - validate and compute the next configuration without touching
    // shared state. Nothing below can leave the app half-updated.
    let (updated, added, removed, active) = {
        let state = shared.lock().unwrap();
        if background_limit > 20 {
            return Err("后台保活数量必须在 0 到 20 之间。".into());
        }
        let mut updated =
            state
                .sites
                .configure(custom, removed_built_in, preload, preload_enabled)?;
        updated.background_limit = background_limit;
        let added: Vec<_> = updated
            .custom
            .iter()
            .filter(|item| state.sites.custom_site(Site::Custom(item.id)).is_none())
            .cloned()
            .collect();
        let removed: Vec<_> = state
            .sites
            .all()
            .filter(|&site| !updated.contains(site))
            .collect();
        (updated, added, removed, state.active)
    };
    // Phase 2 - grant runtime permissions for new sites. Capabilities cannot
    // be revoked, so an id that was granted must never be reused by a failed
    // edit; bump next_id up front even if a later step fails.
    shared.lock().unwrap().sites.next_id = updated.next_id;
    for item in &added {
        allow_toolbar(&app, item).map_err(|error| error.to_string())?;
    }
    let next_active = if updated.contains(active) {
        active
    } else {
        updated.all().next().expect("at least one site")
    };
    // Phase 3 - make the incoming configuration visible to the window builder
    // while revealing the replacement. Roll back the configuration if window
    // creation fails, retaining the bumped id and the old active window.
    if next_active != active {
        let previous = stage_replacement_sites(&shared, &updated);
        let replacement_existed = app.get_webview_window(&next_active.label()).is_some();
        if let Err(error) = crate::windows::reveal_site_window(&app, next_active, None) {
            rollback_replacement_sites(&shared, previous, updated.next_id);
            if !replacement_existed {
                if let Some(window) = app.get_webview_window(&next_active.label()) {
                    let _ = window.destroy();
                }
            }
            return Err(error.to_string());
        }
    }
    // Phase 4 - commit. Only infallible in-memory assignments remain.
    shared.lock().unwrap().sites = updated;
    let mode = {
        let mut state = shared.lock().unwrap();
        state.active = next_active;
        let mode = state.theme_mode;
        state.opened_sites.retain(|site| !removed.contains(site));
        for site in &removed {
            crate::settings::clear_site_reading_position(&mut state, *site);
            state.site_urls.remove(site);
            state.active_reading_documents.remove(site);
            state.reading_sequences.remove(site);
            state.reading_activation_orders.remove(site);
            state.dark_pages.remove(site);
            state.preloading.remove(site);
            state.recent_sites.retain(|recent| recent != site);
        }
        // A failed schedule only means the write is retried later or on exit;
        // the in-memory settings are already authoritative.
        let _ = crate::save_settings(&app, &mut state);
        mode
    };
    for site in removed {
        if let Some(window) = app.get_webview_window(&site.label()) {
            let _ = window.destroy();
        }
    }
    // The menu is a projection of state; a failure to rebuild it must not
    // report the whole save as failed.
    if let Err(error) = crate::menu::build_app_menu(&app, next_active, mode) {
        eprintln!("Could not rebuild app menu: {error}");
    }
    if next_active != active {
        if let Some(window) = app.get_webview_window(LABEL) {
            let _ = window.set_focus();
        }
    }
    crate::refresh_site_options(&app);
    crate::windows::enforce_background_limit(&app, next_active);
    Ok(get_site_settings(app))
}

fn stage_replacement_sites(shared: &SharedState, updated: &SiteSettings) -> SiteSettings {
    let mut state = shared.lock().unwrap();
    std::mem::replace(&mut state.sites, updated.clone())
}

fn rollback_replacement_sites(shared: &SharedState, previous: SiteSettings, reserved_next_id: u64) {
    let mut state = shared.lock().unwrap();
    state.sites = previous;
    state.sites.next_id = reserved_next_id;
}

pub(super) fn preload(app: &AppHandle) {
    let app = app.clone();
    const MAX_PRELOAD_SITES: usize = 2;
    let sites: Vec<_> = {
        let shared = app.state::<SharedState>();
        let state = shared.lock().unwrap();
        if !state.sites.preload_enabled {
            return;
        }
        let limit = if state.sites.background_limit == 0 {
            MAX_PRELOAD_SITES
        } else {
            MAX_PRELOAD_SITES.min(state.sites.background_limit)
        };
        state
            .sites
            .all()
            .filter(|&site| {
                state.active != site && state.sites.preload.contains(&site.persist_key())
            })
            .take(limit)
            .collect()
    };
    tauri::async_runtime::spawn(async move {
        for site in sites {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let ui = app.clone();
            let (ready, wait) = tokio::sync::oneshot::channel();
            if app
                .run_on_main_thread(move || {
                    if crate::windows::EXIT_CAPTURE.load(std::sync::atomic::Ordering::Acquire) == 0
                    {
                        let enabled = {
                            let shared = ui.state::<SharedState>();
                            let state = shared.lock().unwrap();
                            state.sites.contains(site)
                                && state.sites.preload_enabled
                                && state.sites.preload.contains(&site.persist_key())
                        };
                        if enabled && ui.get_webview_window(&site.label()).is_none() {
                            ui.state::<SharedState>()
                                .lock()
                                .unwrap()
                                .preloading
                                .insert(site);
                            let url =
                                crate::resume_url(&ui, site).unwrap_or_else(|| home(&ui, site));
                            match crate::windows::build_site_window(
                                &ui,
                                site,
                                url,
                                crate::windows::visible_window_origin(&ui),
                                true,
                            ) {
                                Ok(_) => crate::windows::log_site_window_count(&ui),
                                Err(error) => {
                                    crate::windows::finish_preloading(&ui, site);
                                    eprintln!("Could not preload site: {error}");
                                }
                            }
                        }
                    }
                    let _ = ready.send(());
                })
                .is_err()
                || wait.await.is_err()
            {
                break;
            }
        }
    });
}

pub(super) fn show_storage_warning(app: &AppHandle, warning: Option<&str>) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let message = serde_json::to_string(&warning).unwrap();
        let _ = window.eval(format!("window.showStorageWarning?.({message})"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(id: Option<u64>, url: &str) -> SiteInput {
        SiteInput {
            id,
            title: "论坛".into(),
            url: url.into(),
            preload: true,
        }
    }

    #[test]
    fn removed_built_in_stays_removed_and_startup_selects_a_remaining_site() {
        let key = Site::LinuxDo.persist_key();
        let sites = SiteSettings::default()
            .configure(
                Vec::new(),
                BTreeSet::from([key.clone()]),
                BTreeSet::from([key.clone()]),
                true,
            )
            .unwrap();
        let saved = serde_json::json!({ "sites": sites, "active": key });
        let state = crate::settings::settings_from_json(&saved).unwrap();
        assert_eq!(state.active, Site::Juejin);
        assert!(!state.sites.contains(Site::LinuxDo));
        assert!(!state.sites.preload.contains(&key));
        assert_eq!(
            state.sites.locate(&"https://linux.do/".parse().unwrap()),
            None
        );
        assert!(!state.sites.toolbar_options().contains("https://linux.do/"));

        let updated = state
            .sites
            .configure(Vec::new(), BTreeSet::new(), BTreeSet::new(), false)
            .unwrap();
        // Saving without the key restores the built-in site.
        assert!(updated.contains(Site::LinuxDo));
        assert!(updated.removed_built_in.is_empty());
        assert!(updated
            .configure(
                Vec::new(),
                Site::all().map(Site::persist_key).into(),
                BTreeSet::new(),
                false
            )
            .is_err());
    }

    #[test]
    fn persists_custom_origin_and_preload_choice_with_reading_position() {
        let mut sites = SiteSettings::default()
            .configure(
                vec![input(None, "https://example.org/forum")],
                BTreeSet::new(),
                BTreeSet::new(),
                true,
            )
            .unwrap();
        sites.background_limit = 3;
        let id = sites.custom[0].id;
        let key = Site::Custom(id).persist_key();
        let saved = serde_json::json!({
            "sites": sites, "active": key,
            "site_urls": { (key.clone()): "https://example.org/forum/topic" },
            "scroll_positions": { (key.clone()): 480 }
        });
        let state = crate::settings::settings_from_json(&saved).unwrap();
        assert_eq!(state.active, Site::Custom(id));
        assert_eq!(state.scroll_positions[&state.active], 480);
        assert!(state.sites.preload_enabled && state.sites.preload.contains(&key));
        assert_eq!(state.sites.background_limit, 3);
        assert!(state
            .sites
            .locate(&"https://other.example.org/forum".parse().unwrap())
            .is_none());
        let round_trip = crate::settings::decode_settings(Ok(crate::settings::settings_json(
            &state,
        )
        .into_bytes()))
        .unwrap();
        assert_eq!(round_trip.active, state.active);
    }

    #[test]
    fn editing_an_origin_allocates_a_fresh_window_and_rejects_ambiguous_urls() {
        let initial = SiteSettings::default()
            .configure(
                vec![input(None, "https://one.example.org")],
                BTreeSet::new(),
                BTreeSet::new(),
                false,
            )
            .unwrap();
        let id = initial.custom[0].id;
        let edit = |url| {
            initial.configure(
                vec![input(Some(id), url)],
                BTreeSet::new(),
                BTreeSet::new(),
                false,
            )
        };
        assert_eq!(
            edit("https://one.example.org/forum").unwrap().custom[0].id,
            id
        );
        assert_ne!(edit("https://two.example.org").unwrap().custom[0].id, id);
        assert!(edit("https://linux.do").is_err());
        assert!(edit("https://*.example.org").is_err());
        assert!(edit("https://alice:secret@example.org").is_err());
        assert!(edit("http://plain.example.org").is_err());
        assert!(edit("file:///tmp/index.html").is_err());
        assert!(initial
            .configure(
                vec![
                    input(None, "https://example.org/a"),
                    input(None, "https://example.org/b")
                ],
                BTreeSet::new(),
                BTreeSet::new(),
                false
            )
            .is_err());
    }

    #[test]
    fn replacement_configuration_is_staged_before_reveal_and_rolls_back_cleanly() {
        let shared: crate::SharedState =
            std::sync::Arc::new(std::sync::Mutex::new(crate::settings::default_settings()));
        let updated = shared
            .lock()
            .unwrap()
            .sites
            .configure(
                vec![input(None, "https://new.example.org")],
                Site::all().map(Site::persist_key).into_iter().collect(),
                BTreeSet::new(),
                false,
            )
            .unwrap();
        let replacement = updated.all().next().unwrap();
        let reserved_next_id = updated.next_id;

        let previous = stage_replacement_sites(&shared, &updated);
        assert!(shared.lock().unwrap().sites.contains(replacement));
        assert!(!shared.lock().unwrap().sites.contains(Site::LinuxDo));

        rollback_replacement_sites(&shared, previous, reserved_next_id);
        let state = shared.lock().unwrap();
        assert!(state.sites.contains(Site::LinuxDo));
        assert!(!state.sites.contains(replacement));
        assert_eq!(state.sites.next_id, reserved_next_id);
    }

    #[test]
    fn malformed_sites_are_reported_instead_of_resetting_to_defaults() {
        let saved = serde_json::json!({ "sites": { "custom": "not a list" } });
        assert!(crate::settings::settings_from_json(&saved).is_err());
        assert!(
            crate::settings::decode_settings(Ok(br#"{"sites":{"preload":7}}"#.to_vec())).is_err()
        );
        for sites in [
            serde_json::json!({
                "custom": [{"id": 1, "title": "", "url": "https://example.org"}]
            }),
            serde_json::json!({
                "custom": [{"id": 1, "title": "Bad", "url": "http://example.org"}]
            }),
            serde_json::json!({
                "custom": [
                    {"id": 1, "title": "One", "url": "https://one.example.org"},
                    {"id": 1, "title": "Two", "url": "https://two.example.org"}
                ]
            }),
            serde_json::json!({
                "custom": [
                    {"id": 1, "title": "One", "url": "https://one.example.org/a"},
                    {"id": 2, "title": "Two", "url": "https://one.example.org/b"}
                ]
            }),
            serde_json::json!({"removed_built_in": ["linuxdo", "juejin", "v2ex", "nodeseek", "segmentfault"]}),
            serde_json::json!({"background_limit": 21}),
        ] {
            assert!(SiteSettings::from_saved(Some(&sites)).is_err());
        }
        // Missing or partial sites objects still fall back to defaults.
        assert!(crate::settings::decode_settings(Ok(b"{}".to_vec()))
            .unwrap()
            .sites
            .all()
            .next()
            .is_some());
    }
}
