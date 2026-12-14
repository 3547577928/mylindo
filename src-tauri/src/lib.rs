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
    build_site_window, capture_reading_before_exit, hide_site_window, log_site_window_count,
    refresh_site_options, EXIT_CAPTURE, EXIT_CAPTURE_RUNNING, FIRST_TOOLBAR_READY, STARTUP_TIMING,
};
// These two only exist on macOS; import them where their callers are gated.
#[cfg(target_os = "macos")]
use windows::{install_macos_activation_observer, restore_active_site_window};

/// State shared between the window event handlers and the menu handlers.
pub(crate) struct AppState {
    pub(crate) sites: site_settings::SiteSettings,
    pub(crate) preloading: std::collections::BTreeSet<Site>,
    pub(crate) opened_sites: Vec<Site>,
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
    pub(crate) scroll_positions: std::collections::BTreeMap<Site, u32>,
    pub(crate) reading_revisions: std::collections::BTreeMap<Site, u64>,
    pub(crate) settings_dirty: bool,
    pub(crate) settings_warning: Option<&'static str>,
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
#[tauri::command]
fn report_site_url(
    app: AppHandle,
    window: WebviewWindow,
    url: String,
    scroll_y: Option<u32>,
    revision: u64,
) -> Result<(), String> {
    accept_reading_snapshot(&app, window.label(), &url, scroll_y, revision)
}

pub(crate) fn accept_reading_snapshot(
    app: &AppHandle,
    label: &str,
    url: &str,
    scroll_y: Option<u32>,
    revision: u64,
) -> Result<(), String> {
    let (Some(site), Ok(url)) = (Site::from_label(label), Url::parse(url)) else {
        return Ok(());
    };
    if site_settings::locate(app, &url) != Some(site) {
        return Ok(());
    }
    // Only trust snapshots that describe the page the WebView actually shows.
    // A compromised site could otherwise persist an arbitrary same-site URL,
    // or claim a huge revision to block every later genuine report.
    let shown = app
        .get_webview_window(label)
        .and_then(|window| window.url().ok());
    if shown.as_ref() != Some(&url) {
        return Ok(());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_micros() as u64)
        .unwrap_or(0);
    if revision > now.saturating_add(60_000_000) {
        return Ok(());
    }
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
    if record_reading_snapshot(&mut state, site, url, scroll_y, revision) || state.settings_dirty {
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
            let mut settings_file = settings_path(app.handle());
            let settings = settings_file.as_ref().map(|path| decode_settings(std::fs::read(path)));
            let mut settings = match settings {
                Some(Ok(settings)) => settings,
                Some(Err(error)) => {
                    eprintln!("Could not read settings; original file retained and saving disabled for this session: {error}");
                    settings_file = None;
                    default_settings()
                }
                None => {
                    eprintln!("Settings path unavailable; saving disabled for this session");
                    default_settings()
                }
            };
            if settings_file.is_none() {
                settings.settings_warning = Some("阅读位置和偏好无法保存。可通过「显示 → 打开数据目录」检查设置文件。");
            }
            let show_toolbar = settings.show_toolbar;
            let theme_mode = settings.theme_mode;
            let active = settings.active;
            settings.opened_sites.push(active);
            for custom in &settings.sites.custom {
                site_settings::allow_toolbar(app.handle(), custom)?;
            }

            // The page-load handler needs preferences as soon as it runs.
            let settings = Arc::new(Mutex::new(settings));
            let writer_app = app.handle().clone();
            app.manage(SettingsWriter::start(settings_file, settings.clone(), move |failed| {
                let ui_app = writer_app.clone();
                let _ = writer_app.run_on_main_thread(move || {
                    update_settings_warning(&ui_app, failed.then_some(
                        "阅读位置暂时无法保存。可通过「显示 → 打开数据目录」检查设置文件。",
                    ));
                });
            })?);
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
    use crate::settings::{record_reading_position, settings_from_json};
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
    fn reading_positions_follow_the_current_url_and_accept_legacy_settings() {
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
        assert!(record_reading_position(
            &mut state,
            site,
            first.clone(),
            Some(800)
        ));
        assert!(!record_reading_position(
            &mut state,
            site,
            first.clone(),
            None
        ));
        assert_eq!(state.scroll_positions.get(&site), Some(&800));
        assert!(record_reading_position(
            &mut state,
            site,
            next.clone(),
            None
        ));
        assert!(!record_reading_position(&mut state, site, first, Some(900)));
        assert_eq!(state.site_urls.get(&site), Some(&next));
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
    fn newer_reading_snapshots_win_across_routes_and_on_exit() {
        let mut state = default_settings();
        let site = Site::LinuxDo;
        let list: Url = "https://linux.do/latest".parse().unwrap();
        let topic: Url = "https://linux.do/t/topic/123".parse().unwrap();

        assert!(record_reading_snapshot(
            &mut state,
            site,
            topic.clone(),
            Some(250),
            1
        ));
        assert!(record_reading_snapshot(
            &mut state,
            site,
            list.clone(),
            Some(800),
            3
        ));
        assert!(!record_reading_snapshot(
            &mut state,
            site,
            topic,
            Some(500),
            2
        ));
        assert!(!record_reading_snapshot(
            &mut state,
            site,
            list.clone(),
            None,
            4
        ));
        assert_eq!(state.site_urls[&site], list);
        assert_eq!(state.scroll_positions[&site], 800);
        assert!(record_reading_snapshot(&mut state, site, list, Some(0), 5));
        assert_eq!(state.scroll_positions[&site], 0);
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
