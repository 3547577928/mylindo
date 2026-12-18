use std::sync::{atomic::Ordering, Arc, Mutex};

use tauri::{AppHandle, Manager, RunEvent, Url, WebviewWindow, WindowEvent};

mod browser;
mod menu;
mod navigation;
mod reading_list;
mod settings;
mod settings_writer;
mod site;
mod site_settings;
mod theme;
mod windows;

use browser::open_current_page_in_browser;
use menu::{build_app_menu, handle_menu_event, sync_site_menu};
use navigation::sync_history_controls;
use settings::{
    decode_settings, default_settings, lock_app_data, record_reading_snapshot, settings_path,
};
use settings_writer::SettingsWriter;
use site::Site;
use theme::{apply_theme, sync_window_theme, ThemeMode};
use windows::{
    build_site_window, capture_reading_before_exit, log_site_window_count, refresh_site_options,
    EXIT_CAPTURE, EXIT_CAPTURE_RUNNING, FIRST_TOOLBAR_READY, STARTUP_TIMING,
};
#[cfg(target_os = "macos")]
use windows::{hide_site_window, install_macos_activation_observer, restore_active_site_window};

/// State shared between the window event handlers and the menu handlers.
pub(crate) struct AppState {
    pub(crate) sites: site_settings::SiteSettings,
    pub(crate) preloading: std::collections::BTreeSet<Site>,
    pub(crate) opened_sites: Vec<Site>,
    /// Session-only site recency, with the most recently used site last.
    pub(crate) recent_sites: Vec<Site>,
    /// Most recently focused site window; used by menu commands that act on
    /// "the" page (reload, back, open in browser). Site windows never both
    /// have focus, so this stays in sync with what the user sees.
    pub(crate) active: Site,
    /// Whether the floating toolbar is shown, remembered across restarts.
    pub(crate) show_toolbar: bool,
    pub(crate) compact_toolbar: bool,
    /// Theme preference remembered across restarts. System follows the OS.
    pub(crate) theme_mode: ThemeMode,
    /// Sites currently displaying their own dark palette, keyed by window.
    pub(crate) dark_pages: std::collections::BTreeSet<Site>,
    /// Last URL each site was left on, reported by the toolbar script;
    /// remembered across restarts so a site reopens where reading stopped.
    pub(crate) site_urls: std::collections::BTreeMap<Site, Url>,
    /// Independent reading offsets for recently visited URLs, keyed by site.
    /// Timestamps are recency metadata only; document generations determine
    /// snapshot order.
    pub(crate) reading_positions:
        std::collections::BTreeMap<Site, std::collections::BTreeMap<Url, ReadingPosition>>,
    /// Legacy projection of `reading_positions` for each site's last URL.
    pub(crate) scroll_positions: std::collections::BTreeMap<Site, u32>,
    /// The document currently allowed to report ordinary scroll snapshots.
    /// These generation maps are session-only and are never persisted.
    pub(crate) active_reading_documents: std::collections::BTreeMap<Site, String>,
    pub(crate) reading_sequences:
        std::collections::BTreeMap<Site, std::collections::BTreeMap<String, u64>>,
    /// Latest browser-timeline activation order accepted for each site.
    pub(crate) reading_activation_orders: std::collections::BTreeMap<Site, u64>,
    pub(crate) settings_dirty: bool,
    pub(crate) settings_warning: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ReadingPosition {
    pub(crate) scroll_y: u32,
    /// Wall-clock microseconds, used only for recency and capacity pruning.
    pub(crate) last_read_at: u64,
}

pub(crate) type SharedState = Arc<Mutex<AppState>>;

pub(crate) fn save_settings(app: &AppHandle, state: &mut AppState) -> Result<(), String> {
    app.state::<SettingsWriter>().schedule(state)
}

pub(crate) fn sync_settings_warning(window: &WebviewWindow) {
    let warning = window
        .app_handle()
        .state::<SharedState>()
        .lock()
        .unwrap()
        .settings_warning;
    let message = serde_json::to_string(&warning).expect("serializable settings warning");
    let _ = window.eval(format!(
        "window.__linuxdo_desktop_notice?.('settings', {message});"
    ));
}

pub(crate) fn update_settings_warning(app: &AppHandle, warning: Option<&'static str>) {
    app.state::<SharedState>().lock().unwrap().settings_warning = warning;
    site_settings::show_storage_warning(app, warning);
    for site in site_settings::all(app) {
        if let Some(window) = app.get_webview_window(&site.label()) {
            sync_settings_warning(&window);
        }
    }
}

/// Where `site` was last left, if the toolbar script reported it and it is
/// still a page of that site.
pub(crate) fn resume_url(app: &AppHandle, site: Site) -> Option<Url> {
    let state = app.try_state::<SharedState>()?;
    let url = state.lock().unwrap().site_urls.get(&site).cloned()?;
    if site_settings::locate(app, &url) == Some(site) {
        Some(url)
    } else {
        None
    }
}

/// Toolbar-script command: record the page a site is on so the next launch
/// reopens on that page.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReadingSnapshot {
    pub(crate) url: Url,
    pub(crate) scroll_y: Option<u32>,
    pub(crate) document_id: String,
    pub(crate) sequence: u64,
    pub(crate) activation_order: Option<u64>,
}

impl ReadingSnapshot {
    fn new(
        url: Url,
        scroll_y: Option<u32>,
        document_id: impl Into<String>,
        sequence: u64,
        activation_order: Option<u64>,
    ) -> Self {
        Self {
            url,
            scroll_y,
            document_id: document_id.into(),
            sequence,
            activation_order,
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
fn report_site_url(
    app: AppHandle,
    window: WebviewWindow,
    url: String,
    scroll_y: Option<u32>,
    document_id: String,
    sequence: u64,
    activation_order: Option<u64>,
    activate: bool,
) -> Result<(), String> {
    let Ok(url) = Url::parse(&url) else {
        return Ok(());
    };
    let snapshot = ReadingSnapshot::new(url, scroll_y, document_id, sequence, activation_order);
    accept_reading_snapshot(&app, window.label(), &snapshot, activate)
}

fn valid_document_id(document_id: &str) -> bool {
    let bytes = document_id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn apply_reading_snapshot(
    state: &mut AppState,
    site: Site,
    snapshot: &ReadingSnapshot,
    activate: bool,
    now: u64,
) -> bool {
    let document_id = snapshot.document_id.as_str();
    let sequence = snapshot.sequence;
    if !valid_document_id(document_id) || sequence == 0 {
        return false;
    }
    let last_sequence = state
        .reading_sequences
        .get(&site)
        .and_then(|sequences| sequences.get(document_id))
        .copied()
        .unwrap_or(0);
    if sequence <= last_sequence {
        return false;
    }
    if activate {
        let Some(activation_order) = snapshot.activation_order.filter(|order| *order > 0) else {
            return false;
        };
        if state
            .reading_activation_orders
            .get(&site)
            .is_some_and(|last| *last >= activation_order)
        {
            return false;
        }
    } else {
        if snapshot.activation_order.is_some()
            || state
                .active_reading_documents
                .get(&site)
                .map(String::as_str)
                != Some(document_id)
        {
            return false;
        }
    }

    if activate {
        if let Some(activation_order) = snapshot.activation_order {
            state
                .reading_activation_orders
                .insert(site, activation_order);
        }
        state
            .active_reading_documents
            .insert(site, document_id.to_owned());
    }
    state
        .reading_sequences
        .entry(site)
        .or_default()
        .insert(document_id.to_owned(), sequence);
    record_reading_snapshot(state, site, snapshot.url.clone(), snapshot.scroll_y, now)
}

pub(crate) fn accept_reading_snapshot(
    app: &AppHandle,
    label: &str,
    snapshot: &ReadingSnapshot,
    activate: bool,
) -> Result<(), String> {
    let Some(site) = Site::from_label(label) else {
        return Ok(());
    };
    if site_settings::locate(app, &snapshot.url) != Some(site) {
        return Ok(());
    }
    // Only trust snapshots that describe the page the WebView actually shows.
    // A compromised site could otherwise persist an arbitrary same-site URL,
    // or invent positions for another route.
    let shown = app
        .get_webview_window(label)
        .and_then(|window| window.url().ok());
    if shown.as_ref() != Some(&snapshot.url) {
        return Ok(());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_micros() as u64)
        .unwrap_or(0);
    if let Some(startup) = STARTUP_TIMING.get() {
        if !FIRST_TOOLBAR_READY.swap(true, Ordering::Relaxed) {
            eprintln!(
                "First site toolbar ready in {} ms",
                startup.elapsed().as_millis()
            );
        }
    }
    let Some(state) = app.try_state::<SharedState>() else {
        return Err("app state missing".into());
    };
    let mut state = state.lock().unwrap();
    if !state.sites.contains(site) {
        return Ok(());
    }
    let changed = apply_reading_snapshot(&mut state, site, snapshot, activate, now);
    if changed || state.settings_dirty {
        save_settings(app, &mut state)?;
    }
    Ok(())
}

#[tauri::command]
fn set_theme_mode(app: AppHandle, mode: String) -> Result<(), String> {
    theme::select_theme_mode(&app, ThemeMode::from_persisted(&mode))
}

#[tauri::command]
fn report_page_theme(app: AppHandle, window: WebviewWindow, dark: bool) -> Result<(), String> {
    let site = Site::from_label(window.label());
    if site.is_none()
        || window
            .url()
            .ok()
            .as_ref()
            .and_then(|url| site_settings::locate(&app, url))
            != site
    {
        return Ok(());
    }
    update_page_theme(&app, &window, dark)
}

pub(crate) fn update_page_theme(
    app: &AppHandle,
    window: &WebviewWindow,
    dark: bool,
) -> Result<(), String> {
    let Some(site) = Site::from_label(window.label()) else {
        return Ok(());
    };
    let state = app.state::<SharedState>();
    let (mode, changed) = {
        let mut state = state
            .lock()
            .map_err(|_| "app state unavailable".to_owned())?;
        let changed = if dark {
            state.dark_pages.insert(site)
        } else {
            state.dark_pages.remove(&site)
        };
        (state.theme_mode, changed)
    };
    if changed && mode == ThemeMode::System {
        sync_window_theme(window, mode, dark);
    }
    Ok(())
}

pub(crate) fn current_site_window(app: &AppHandle) -> Option<WebviewWindow> {
    let state = app.try_state::<SharedState>()?;
    let active = state.lock().unwrap().active;
    app.get_webview_window(&active.label())
}

/// Toggle the floating toolbar on every loaded site page by flipping the
/// host element's display style from outside the closed shadow root.
pub(crate) fn apply_toolbar_visibility(app: &AppHandle, visible: bool) {
    for site in site_settings::all(app) {
        let Some(window) = app.get_webview_window(&site.label()) else {
            continue;
        };
        let hidden = !visible;
        let _ = window.eval(format!(
            "(() => {{ \
               const host = document.getElementById('__linuxdo_desktop_toolbar'); \
               window.__linuxdo_desktop_toolbar_hidden = {hidden}; \
               host?.toggleAttribute('data-hidden', {hidden}); \
             }})();"
        ));
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if std::env::var_os("MYLINDO_STARTUP_TIMING").is_some() {
        let _ = STARTUP_TIMING.set(std::time::Instant::now());
    }
    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            site_settings::get_site_settings,
            site_settings::save_site_settings,
            site_settings::settings_backup_available,
            site_settings::restore_settings_backup,
            navigation::navigate_history,
            navigation::switch_site,
            open_current_page_in_browser,
            navigation::refresh_site_controls,
            report_site_url,
            set_theme_mode,
            report_page_theme,
            reading_list::list_entries,
            reading_list::update_entry,
            reading_list::open_entry
        ])
        .setup(move |app| {
            // Lock the data directory before reading state, starting writers
            // or creating windows, so a second instance exits without side
            // effects. The lock lives as long as the process.
            let data_lock = match app.path().app_data_dir() {
                Ok(directory) => match lock_app_data(&directory) {
                    Ok(lock) => Some(lock),
                    Err(error) => {
                        eprintln!(
                            "Could not lock LinuxDo data directory {}: {error}",
                            directory.display()
                        );
                        std::process::exit(0);
                    }
                },
                Err(_) => None,
            };
            app.manage(data_lock);
            let settings_file = settings_path(app.handle());
            let settings = settings_file.as_ref().map(|path| decode_settings(std::fs::read(path)));
            let mut saving_disabled = false;
            let mut settings = match settings {
                Some(Ok(settings)) => settings,
                Some(Err(error)) => {
                    eprintln!("Could not read settings; original file retained and saving disabled for this session: {error}");
                    saving_disabled = true;
                    default_settings()
                }
                None => {
                    eprintln!("Settings path unavailable; saving disabled for this session");
                    saving_disabled = true;
                    default_settings()
                }
            };
            if saving_disabled {
                settings.settings_warning = Some("阅读位置和偏好无法保存。可通过「显示 → 打开数据目录」检查设置文件。");
            }
            let show_toolbar = settings.show_toolbar;
            let theme_mode = settings.theme_mode;
            let active = settings.active;
            settings.opened_sites.push(active);
            settings.recent_sites.push(active);
            for custom in &settings.sites.custom {
                site_settings::allow_toolbar(app.handle(), custom)?;
            }

            // The page-load handler needs preferences as soon as it runs.
            let settings = Arc::new(Mutex::new(settings));
            let writer_app = app.handle().clone();
            let writer = SettingsWriter::start(settings_file, settings.clone(), move |failed| {
                let ui_app = writer_app.clone();
                let _ = writer_app.run_on_main_thread(move || {
                    update_settings_warning(&ui_app, failed.then_some(
                        "阅读位置暂时无法保存。可通过「显示 → 打开数据目录」检查设置文件。",
                    ));
                });
            })?;
            if saving_disabled {
                writer.disable_writes();
            }
            app.manage(writer);
            app.manage(settings);
            app.manage(reading_list::load(app.handle())?);
            apply_theme(app.handle(), theme_mode);

            // Create the remembered (or default) site's window first, reopening
            // the page that site was last left on.
            let resume = resume_url(app.handle(), active)
                .unwrap_or_else(|| site_settings::home(app.handle(), active));
            build_app_menu(app.handle(), active, theme_mode)?;
            let window = build_site_window(app.handle(), active, resume, None, true)?;
            window.show()?;
            if let Err(error) = window.set_focus() {
                eprintln!("Could not focus initial window: {error}");
            }
            if let Some(startup) = STARTUP_TIMING.get() {
                eprintln!(
                    "Initial window shown in {} ms (app PID {})",
                    startup.elapsed().as_millis(),
                    std::process::id()
                );
                log_site_window_count(app.handle());
            }

            if !show_toolbar {
                apply_toolbar_visibility(app.handle(), false);
            }
            #[cfg(target_os = "macos")]
            install_macos_activation_observer(app.handle());
            site_settings::preload(app.handle());

            Ok(())
        })
        .on_menu_event(|app, event| {
            handle_menu_event(app, event.id().as_ref());
        })
        .on_window_event(|window, event| {
            if Site::from_label(window.label()).is_none() {
                return;
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Keep visited site windows alive on macOS for Dock reopen.
                api.prevent_close();
                #[cfg(target_os = "macos")]
                {
                    if let Some(webview) = window.app_handle().get_webview_window(window.label()) {
                        hide_site_window(&webview);
                    } else {
                        let _ = window.hide();
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    window.app_handle().exit(0);
                }
                return;
            }
            if let WindowEvent::ThemeChanged(_) = event {
                let app = window.app_handle();
                if let (Some(webview), Some(site), Some(state)) = (
                    app.get_webview_window(window.label()),
                    Site::from_label(window.label()),
                    app.try_state::<SharedState>(),
                ) {
                    let (mode, dark) = {
                        let state = state.lock().unwrap();
                        (state.theme_mode, state.dark_pages.contains(&site))
                    };
                    if mode == ThemeMode::System {
                        sync_window_theme(&webview, mode, dark);
                    }
                }
                return;
            }
            if !matches!(event, WindowEvent::Focused(true)) {
                return;
            }
            // Track which site window the user is interacting with so menu
            // commands act on the right page.
            let app = window.app_handle();
            let Some(site) = Site::from_label(window.label()) else {
                return;
            };
            let Some(state) = app.try_state::<SharedState>() else {
                return;
            };
            let mut state = state.lock().unwrap();
            if !state.sites.contains(site) { return; }
            if state.active != site {
                state.active = site;
                let _ = save_settings(app, &mut state);
            }
            drop(state);
            sync_site_menu(app, site);
            if let Some(window) = app.get_webview_window(&site.label()) {
                sync_history_controls(&window);
                sync_settings_warning(&window);
            }
        })
        .build(tauri::generate_context!())
        .expect("error while running LinuxDo desktop application");

    app.run(|app, event| match event {
        RunEvent::ExitRequested { code, api, .. } if code != Some(tauri::RESTART_EXIT_CODE) => {
            match EXIT_CAPTURE.compare_exchange(
                0,
                EXIT_CAPTURE_RUNNING,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    api.prevent_exit();
                    capture_reading_before_exit(app, code.unwrap_or_default());
                }
                Err(EXIT_CAPTURE_RUNNING) => api.prevent_exit(),
                Err(_) => {}
            }
        }
        RunEvent::Exit => {
            app.state::<reading_list::ReadingList>().finish();
            app.state::<SettingsWriter>()
                .flush(&app.state::<SharedState>());
        }
        // Clicking the dock icon with every window hidden (or minimized)
        // reveals the remembered site again.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            restore_active_site_window(app);
        }
        // Fallback exit if every site window is ever destroyed programmatically.
        RunEvent::WindowEvent {
            event: WindowEvent::Destroyed,
            ..
        } => {
            let remaining = site_settings::all(app)
                .into_iter()
                .filter_map(|site| app.get_webview_window(&site.label()))
                .count();
            if remaining == 0 {
                app.exit(0);
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{reading_offset, record_reading_position_at, settings_from_json};
    use crate::site::site_for_url;

    #[test]
    fn data_directory_lock_rejects_a_second_writer_then_releases() {
        let directory =
            std::env::temp_dir().join(format!("mylindo-data-lock-{}", std::process::id()));
        let first = lock_app_data(&directory).unwrap();
        let second = lock_app_data(&directory).unwrap_err();
        assert_eq!(second.kind(), std::io::ErrorKind::WouldBlock);
        drop(first);
        drop(lock_app_data(&directory).unwrap());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reading_positions_are_independent_for_each_url() {
        let first = Url::parse("https://linux.do/t/topic/123").unwrap();
        let next = Url::parse("https://linux.do/t/topic/456").unwrap();
        let site = Site::LinuxDo;
        let mut state = settings_from_json(&serde_json::json!({
            "site_urls": { "linuxdo": first.as_str() }
        }))
        .unwrap();
        assert_eq!(state.site_urls.get(&site), Some(&first));
        assert!(!state.compact_toolbar);
        assert!(state.scroll_positions.is_empty());
        assert!(record_reading_position_at(
            &mut state,
            site,
            first.clone(),
            Some(800),
            1,
        ));
        assert!(record_reading_position_at(
            &mut state,
            site,
            first.clone(),
            None,
            2,
        ));
        assert_eq!(reading_offset(&state, site, &first), 800);
        assert_eq!(state.scroll_positions.get(&site), Some(&800));
        assert!(record_reading_position_at(
            &mut state,
            site,
            next.clone(),
            None,
            3,
        ));
        assert_eq!(state.site_urls.get(&site), Some(&next));
        assert!(state.scroll_positions.is_empty());
        assert_eq!(reading_offset(&state, site, &first), 800);
        assert!(record_reading_position_at(
            &mut state,
            site,
            next.clone(),
            Some(600),
            4,
        ));
        assert!(record_reading_position_at(
            &mut state,
            site,
            first.clone(),
            Some(900),
            5,
        ));
        assert_eq!(reading_offset(&state, site, &first), 900);
        assert_eq!(reading_offset(&state, site, &next), 600);
        assert!(record_reading_position_at(
            &mut state,
            site,
            first.clone(),
            Some(0),
            6,
        ));
        assert_eq!(reading_offset(&state, site, &first), 0);
        assert_eq!(reading_offset(&state, site, &next), 600);
        assert!(state.scroll_positions.is_empty());
    }

    #[test]
    fn recognizes_site_pages_without_intercepting_login_providers() {
        for url in ["https://linux.do/", "https://linux.do/t/topic/123"] {
            assert!(site_for_url(&url.parse().unwrap()) == Some(Site::LinuxDo));
        }
        for url in ["https://juejin.cn/", "https://juejin.cn/post/123"] {
            assert!(site_for_url(&url.parse().unwrap()) == Some(Site::Juejin));
        }
        for url in [
            "https://v2ex.com/",
            "https://www.v2ex.com/t/1092000",
            "https://www.nodeseek.com/",
            "https://segmentfault.com/q/1010000000000000",
        ] {
            assert!(site_for_url(&url.parse().unwrap()).is_some());
        }
        for url in [
            "https://github.com/login/oauth/authorize",
            "https://linux.do.example.com/",
            "http://juejin.cn/",
            "https://v2ex.com.example.org/",
        ] {
            assert_eq!(site_for_url(&url.parse().unwrap()), None);
        }
    }

    #[test]
    fn site_labels_and_titles_stay_paired() {
        assert_eq!(Site::LinuxDo.label(), "main");
        assert_eq!(Site::Juejin.label(), "juejin");
        assert_eq!(Site::V2ex.label(), "v2ex");
        assert_eq!(Site::NodeSeek.label(), "nodeseek");
        assert_eq!(Site::SegmentFault.label(), "segmentfault");
        // Every label and persist key must be unique within Site::all().
        let sites = Site::all();
        for (i, a) in sites.iter().enumerate() {
            for b in sites.iter().skip(i + 1) {
                assert_ne!(a.label(), b.label(), "duplicate label");
                assert_ne!(a.persist_key(), b.persist_key(), "duplicate persist key");
            }
        }
        // Round-trip persistence keys, including the pre-multi-site values.
        for site in sites {
            assert_eq!(Site::from_persisted(&site.persist_key()), Some(site));
            assert_eq!(Site::from_label(&site.label()), Some(site));
        }
        assert_eq!(Site::from_persisted("linuxdo"), Some(Site::LinuxDo));
        assert_eq!(Site::from_persisted("juejin"), Some(Site::Juejin));
        assert_eq!(Site::from_persisted("unknown"), None);
    }

    #[test]
    fn document_generations_control_same_url_navigation_and_restore() {
        let mut state = default_settings();
        let site = Site::LinuxDo;
        let url: Url = "https://linux.do/t/topic/123".parse().unwrap();
        let a = "00000000-0000-4000-8000-000000000001";
        let b = "00000000-0000-4000-8000-000000000002";
        let snapshot = |scroll_y, id, sequence, activation_order| {
            ReadingSnapshot::new(url.clone(), scroll_y, id, sequence, activation_order)
        };

        assert!(apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(800), a, 1, Some(1)),
            true,
            10_000,
        ));
        // B is a new generation, so its sequence starts at one. Its earlier
        // wall clock is irrelevant to acceptance and LRU metadata.
        assert!(apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(0), b, 1, Some(2)),
            true,
            5,
        ));
        assert_eq!(reading_offset(&state, site, &url), 0);

        // A has a much larger sequence and timestamp, but ordinary scroll
        // reports cannot take ownership back from the visible document B.
        assert!(!apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(900), a, 900, None),
            false,
            50_000,
        ));
        assert_eq!(state.active_reading_documents[&site], b);
        assert_eq!(state.reading_sequences[&site][a], 1);
        assert_eq!(reading_offset(&state, site, &url), 0);

        // BFCache restoration explicitly reactivates A and continues A's own
        // sequence rather than rebasing it above B's sequence.
        assert!(apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(250), a, 2, Some(3)),
            true,
            1,
        ));
        assert_eq!(state.active_reading_documents[&site], a);
        assert_eq!(reading_offset(&state, site, &url), 250);
        assert_eq!(
            state.reading_positions[&site][&url].last_read_at, 1,
            "time is stored as recency metadata, not an ordering key"
        );

        // B cannot overwrite A after restoration, even with a later sequence.
        assert!(!apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(0), b, 2, None),
            false,
            60_000,
        ));
        assert_eq!(reading_offset(&state, site, &url), 250);
        // A delayed activate from B is also rejected: its activation order
        // predates A's pageshow, even though B's document sequence is fresh.
        assert!(!apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(0), b, 2, Some(2)),
            true,
            60_001,
        ));
        assert_eq!(state.active_reading_documents[&site], a);
        assert_eq!(state.reading_sequences[&site][b], 1);
        assert_eq!(reading_offset(&state, site, &url), 250);
    }

    #[test]
    fn stale_activation_cannot_switch_documents_but_new_pageshow_can_restore() {
        let mut state = default_settings();
        let site = Site::LinuxDo;
        let url: Url = "https://linux.do/t/topic/123".parse().unwrap();
        let old = "00000000-0000-4000-8000-000000000001";
        let visible = "00000000-0000-4000-8000-000000000002";
        let snapshot = |scroll_y, id, sequence, activation_order| {
            ReadingSnapshot::new(url.clone(), scroll_y, id, sequence, activation_order)
        };

        assert!(apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(0), visible, 1, Some(102)),
            true,
            1,
        ));
        // The old document's initial activation arrived after the new one.
        assert!(!apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(900), old, 1, Some(101)),
            true,
            2,
        ));
        assert_eq!(state.active_reading_documents[&site], visible);
        assert_eq!(reading_offset(&state, site, &url), 0);

        // A genuinely newer BFCache pageshow may activate the old generation.
        assert!(apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(250), old, 2, Some(103)),
            true,
            3,
        ));
        assert_eq!(state.active_reading_documents[&site], old);
        assert_eq!(state.reading_sequences[&site][old], 2);
        assert_eq!(reading_offset(&state, site, &url), 250);
    }

    #[test]
    fn reading_snapshot_validation_and_sequences_have_no_rejection_side_effects() {
        let mut state = default_settings();
        let site = Site::LinuxDo;
        let url: Url = "https://linux.do/latest".parse().unwrap();
        let a = "00000000-0000-4000-8000-000000000001";
        let b = "00000000-0000-4000-8000-000000000002";
        let snapshot = |scroll_y, id, sequence, activation_order| {
            ReadingSnapshot::new(url.clone(), scroll_y, id, sequence, activation_order)
        };
        for invalid in [
            "",
            "not-a-uuid",
            "00000000-0000-4000-8000-00000000000100",
            "00000000_0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-00000000000g",
        ] {
            assert!(!apply_reading_snapshot(
                &mut state,
                site,
                &snapshot(Some(800), invalid, 1, Some(1)),
                true,
                1,
            ));
        }
        assert!(!apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(800), a, 0, Some(1)),
            true,
            1,
        ));
        assert!(state.active_reading_documents.is_empty());
        assert!(state.reading_sequences.is_empty());
        assert!(state.reading_activation_orders.is_empty());
        assert!(state.site_urls.is_empty());
        assert!(state.reading_positions.is_empty());

        assert!(apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(800), a, 1, Some(1)),
            true,
            1,
        ));
        for sequence in [1, 0] {
            assert!(!apply_reading_snapshot(
                &mut state,
                site,
                &snapshot(Some(1), a, sequence, Some(2)),
                true,
                2,
            ));
        }
        assert!(apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(700), a, 3, None),
            false,
            3,
        ));
        assert!(!apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(2), a, 2, Some(2)),
            true,
            4,
        ));
        assert!(!apply_reading_snapshot(
            &mut state,
            site,
            &snapshot(Some(2), b, 0, Some(2)),
            true,
            4,
        ));
        for activation_order in [None, Some(0), Some(1)] {
            assert!(!apply_reading_snapshot(
                &mut state,
                site,
                &snapshot(Some(2), b, 1, activation_order),
                true,
                4,
            ));
        }
        assert_eq!(state.active_reading_documents[&site], a);
        assert_eq!(state.reading_sequences[&site][a], 3);
        assert!(!state.reading_sequences[&site].contains_key(b));
        assert_eq!(state.reading_activation_orders[&site], 1);
        assert_eq!(reading_offset(&state, site, &url), 700);
    }

    #[test]
    fn settings_only_default_when_the_file_is_missing() {
        use std::io::ErrorKind;
        assert!(decode_settings(Err(ErrorKind::NotFound.into())).is_ok());
        assert!(decode_settings(Err(ErrorKind::PermissionDenied.into())).is_err());
        assert!(decode_settings(Ok(b"[".to_vec())).is_err());
        assert!(decode_settings(Ok(b"null".to_vec())).is_err());
        assert!(decode_settings(Ok(b"{}".to_vec())).is_ok());
    }

    #[test]
    fn theme_modes_have_stable_persistence_keys() {
        for (mode, key) in [
            (ThemeMode::System, "system"),
            (ThemeMode::Light, "light"),
            (ThemeMode::Dark, "dark"),
        ] {
            assert_eq!(mode.persist_key(), key);
            assert_eq!(ThemeMode::from_persisted(key), mode);
        }
        assert_eq!(ThemeMode::from_persisted("unknown"), ThemeMode::System);
    }
}
