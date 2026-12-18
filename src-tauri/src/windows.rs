//! Site window lifecycle: creation, switching, routing and reading state.
use std::sync::{
    atomic::{AtomicBool, AtomicU8, Ordering},
    Arc,
};

#[cfg(target_os = "macos")]
use block2::RcBlock;
#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSApplication, NSWindow, NSWorkspace,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use tauri::{
    webview::{PageLoadEvent, WebviewWindowBuilder},
    AppHandle, LogicalPosition, LogicalSize, Manager, Theme, Url, WebviewUrl, WebviewWindow,
};

use crate::browser::open_in_browser;
use crate::menu::sync_site_menu;
use crate::navigation::{sync_history_controls, LoadWatch};
use crate::settings::reading_offset;
use crate::theme::window_background;
use crate::{
    accept_reading_snapshot, current_site_window, resume_url, save_settings, site_settings,
    sync_settings_warning, update_page_theme, AppState, ReadingSnapshot, SharedState, Site,
    ThemeMode,
};
#[cfg(target_os = "macos")]
use objc2_app_kit::NSApplicationDidBecomeActiveNotification;

// This UI lives in a Shadow DOM so the websites' own CSS cannot restyle the
// controls. The script is run again after each top-level navigation. The host
// element is left in the light DOM so Rust can reach it (focus the address
// bar, flip visibility) even though the shadow root itself is closed.
pub(crate) const TOOLBAR_SCRIPT: &str = include_str!("site_toolbar.js");

pub(crate) struct WindowOrigin {
    pub(crate) size: LogicalSize<f64>,
    pub(crate) position: LogicalPosition<f64>,
    pub(crate) maximized: bool,
}

pub(crate) fn visible_window_origin(app: &AppHandle) -> Option<WindowOrigin> {
    let sites = app
        .try_state::<SharedState>()
        .map(|state| window_site_candidates(&state.lock().unwrap()))?;
    let outgoing = sites
        .into_iter()
        .filter_map(|site| app.get_webview_window(&site.label()))
        .find(|window| window.is_visible().unwrap_or(false))?;
    let scale = outgoing.scale_factor().ok()?;
    let size = outgoing.inner_size().ok()?.to_logical::<f64>(scale);
    let position = outgoing.outer_position().ok()?.to_logical::<f64>(scale);
    Some(WindowOrigin {
        size,
        position,
        maximized: outgoing.is_maximized().ok()?,
    })
}

fn window_site_candidates(state: &AppState) -> std::collections::BTreeSet<Site> {
    // During settings replacement the incoming configuration is staged before
    // the new window is built. Keep outgoing, already-opened sites in the
    // candidate set so the replacement still inherits their geometry.
    state
        .opened_sites
        .iter()
        .copied()
        .chain(state.sites.all())
        .collect()
}

pub(crate) fn build_site_window(
    app: &AppHandle,
    site: Site,
    url: Url,
    origin: Option<WindowOrigin>,
    restore_reading: bool,
) -> tauri::Result<WebviewWindow> {
    let navigation_app = app.clone();
    let label = site.label();
    let title = site_settings::title(app, site);
    let (theme_mode, show_toolbar, compact, scroll_y) = app
        .try_state::<SharedState>()
        .map(|state| {
            let state = state.lock().unwrap();
            let scroll_y = restored_scroll_y(&state, site, &url, restore_reading);
            (
                state.theme_mode,
                state.show_toolbar,
                state.compact_toolbar,
                scroll_y,
            )
        })
        .unwrap_or((ThemeMode::System, true, false, 0));
    let initial_url = url.clone();
    let restore_pending = AtomicBool::new(scroll_y > 0);
    let mut builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
        .title(title.clone())
        .inner_size(1280.0, 820.0)
        .min_inner_size(900.0, 600.0)
        .resizable(true)
        .accept_first_mouse(true)
        .focused(false)
        .visible(false);
    builder = builder.background_color(window_background(theme_mode == ThemeMode::Dark));
    // New windows inherit the visible window's geometry at construction:
    // resizing a never-shown window is unreliable on macOS. First launch (no
    // origin) centers instead.
    match origin {
        Some(origin) => {
            builder = builder
                .inner_size(origin.size.width, origin.size.height)
                .position(origin.position.x, origin.position.y);
            if origin.maximized {
                builder = builder.maximized(true);
            }
        }
        None => builder = builder.center(),
    }
    let (site_url, origins, site_options, opened_sites) = {
        let shared = app.state::<SharedState>();
        let state = shared.lock().unwrap();
        let home = state.sites.home(site);
        let origins = if matches!(site, Site::Custom(_)) {
            vec![home.origin().ascii_serialization()]
        } else {
            site.origins().to_vec()
        };
        (
            serde_json::to_string(home.as_str()).unwrap(),
            serde_json::to_string(&origins).unwrap(),
            state.sites.toolbar_options(),
            state.sites.toolbar_tabs(&state.opened_sites),
        )
    };
    let mode = theme_mode.persist_key();
    let scroll_restore_url = serde_json::to_string(&(scroll_y > 0).then(|| initial_url.as_str()))
        .expect("serializable scroll restore URL");
    let toolbar_script = format!(
        "window.__linuxdo_desktop_site_page = {origins}.includes(location.origin);\n\
         if (window.__linuxdo_desktop_site_page) {{\n\
           window.__linuxdo_desktop_site = {site_url};\n\
           window.__linuxdo_desktop_site_options = {site_options};\n\
           window.__linuxdo_desktop_opened_sites = {opened_sites};\n\
           window.__linuxdo_desktop_initial_scroll_url = {scroll_restore_url};\n\
         }}\n\
         window.__linuxdo_desktop_theme = '{mode}';\n\
         window.__linuxdo_desktop_toolbar_hidden = {};\n\
         window.__linuxdo_desktop_toolbar_compact = {compact};\n\
         window.__linuxdo_desktop_native_history = {};\n{TOOLBAR_SCRIPT}",
        !show_toolbar,
        cfg!(target_os = "macos"),
    );
    let fallback_script = toolbar_script.clone();
    let load_watch = Arc::new(LoadWatch::default());
    let page_load_watch = load_watch.clone();
    let window = builder
        .zoom_hotkeys_enabled(true)
        .initialization_script(toolbar_script)
        .on_page_load(move |window, payload| {
            if payload.event() == PageLoadEvent::Started {
                page_load_watch.start(&window, title.clone(), false);
                return;
            }
            page_load_watch.finish();
            let app = window.app_handle();
            finish_preloading(app, site);
            if !app
                .state::<SharedState>()
                .lock()
                .unwrap()
                .sites
                .contains(site)
            {
                return;
            }
            let (show_toolbar, theme_mode, compact) = app
                .try_state::<SharedState>()
                .map(|state| {
                    let state = state.lock().unwrap();
                    (state.show_toolbar, state.theme_mode, state.compact_toolbar)
                })
                .unwrap_or((true, ThemeMode::System, false));
            if let Some(startup) = STARTUP_TIMING.get() {
                if !FIRST_LOAD_FINISHED.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "First site load finished in {} ms",
                        startup.elapsed().as_millis()
                    );
                }
            }
            // Recover on documents where the initialization script was skipped.
            let mode = theme_mode.persist_key();
            let hidden = !show_toolbar;
            let system_dark = window.theme().ok() == Some(Theme::Dark);
            let scroll_restore = if restore_pending.swap(false, Ordering::Relaxed)
                && payload.url() == &initial_url
            {
                let url = serde_json::to_string(initial_url.as_str()).expect("serializable URL");
                format!("window.__linuxdo_desktop_restore_scroll?.({url}, {scroll_y});")
            } else {
                "window.__linuxdo_desktop_release_initial_scroll?.();".into()
            };
            let _ = window.eval(format!(
                "if (!window.__linuxdo_desktop_refresh_toolbar) {{ {fallback_script} }}\n\
                 window.__linuxdo_desktop_toolbar_hidden = {hidden};\n\
                 window.__linuxdo_desktop_toolbar_compact = {compact};\n\
                 window.__linuxdo_desktop_theme = '{mode}';\n\
                 window.__linuxdo_desktop_system_dark = {system_dark};\n\
                 window.__linuxdo_desktop_refresh_toolbar?.();\n\
                 window.__linuxdo_desktop_notice?.('load', null);\n\
                 {scroll_restore}"
            ));
            refresh_window_site_options(&window);
            sync_history_controls(&window);
            sync_settings_warning(&window);
            if site_settings::locate(app, payload.url()) != Some(site) {
                if let Err(error) = update_page_theme(app, &window, false) {
                    eprintln!("Could not update window appearance: {error}");
                }
            }
        })
        .on_navigation(move |target| {
            // Navigations to a different supported site reveal that site's
            // window instead of replacing this WebView. Everything else
            // (articles, OAuth redirects, third-party links) loads normally.
            let Some(target_site) = site_settings::locate(&navigation_app, target) else {
                return true;
            };
            if is_preloading(&navigation_app, site) {
                // Never commit another site's document into a preloaded window.
                return target_site == site;
            }
            if target_site == site {
                return true;
            }
            // Hidden site WebViews stay alive, but must not steal the foreground.
            if !is_active_site_window(&navigation_app, site) {
                return false;
            }
            let url = target.clone();
            let app = navigation_app.clone();
            // run_on_main_thread executes inline when already on the UI thread.
            // Queue from a worker so the navigation callback returns before
            // the current window is hidden.
            tauri::async_runtime::spawn(async move {
                let ui_app = app.clone();
                if let Err(error) = app.run_on_main_thread(move || {
                    if !is_active_site_window(&ui_app, site) {
                        return;
                    }
                    if let Err(error) = reveal_site_window(&ui_app, target_site, Some(url)) {
                        eprintln!("Could not switch site: {error}");
                        if let Some(window) = current_site_window(&ui_app) {
                            let _ = window.eval("window.alert('站点切换失败，请重试。');");
                        }
                    }
                }) {
                    eprintln!("Could not schedule site switch: {error}");
                }
            });
            false
        })
        .on_new_window({
            let new_window_app = app.clone();
            move |url, _features| {
                if is_preloading(&new_window_app, site)
                    || !is_active_site_window(&new_window_app, site)
                {
                    return tauri::webview::NewWindowResponse::Deny;
                }
                // target=_blank / window.open never spawns an app window:
                // juejin opens every post with target=_blank, so supported
                // site URLs are routed back into the shell and the rest go
                // to the system browser. Queue the work so this delegate
                // callback returns before we touch any webview.
                let app = new_window_app.clone();
                tauri::async_runtime::spawn(async move {
                    let ui_app = app.clone();
                    let _ = app.run_on_main_thread(move || route_new_window(&ui_app, site, url));
                });
                tauri::webview::NewWindowResponse::Deny
            }
        })
        .build()?;
    load_watch.start(&window, site_settings::title(app, site), true);
    if theme_mode == ThemeMode::System && window.theme().ok() == Some(Theme::Dark) {
        let _ = window.set_background_color(Some(window_background(true)));
    }
    Ok(window)
}

fn restored_scroll_y(state: &AppState, site: Site, url: &Url, restore: bool) -> u32 {
    if restore {
        reading_offset(state, site, url)
    } else {
        0
    }
}

pub(crate) static FIRST_LOAD_FINISHED: AtomicBool = AtomicBool::new(false);
pub(crate) static FIRST_TOOLBAR_READY: AtomicBool = AtomicBool::new(false);
pub(crate) static STARTUP_TIMING: std::sync::OnceLock<std::time::Instant> =
    std::sync::OnceLock::new();

pub(crate) fn log_site_window_count(app: &AppHandle) {
    if let Some(startup) = STARTUP_TIMING.get() {
        let count = site_settings::all(app)
            .into_iter()
            .filter(|site| app.get_webview_window(&site.label()).is_some())
            .count();
        eprintln!(
            "Site WebViews: {count} at {} ms",
            startup.elapsed().as_millis()
        );
    }
}

pub(crate) fn ensure_window_opaque(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    if let Ok(native) = window.ns_window() {
        let native = unsafe { &*native.cast::<NSWindow>() };
        native.setAlphaValue(1.0);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

pub(crate) fn hide_site_window(window: &WebviewWindow) {
    let _ = window.hide();
    // Reset alpha so an interrupted fade-in animation never leaves a hidden
    // window transparent when it is shown again later.
    ensure_window_opaque(window);
}

#[cfg(target_os = "macos")]
pub(crate) fn restore_active_site_window(app: &AppHandle) {
    let active = app
        .try_state::<SharedState>()
        .map(|state| state.lock().unwrap().active)
        .unwrap_or(Site::LinuxDo);
    if let Some(mtm) = MainThreadMarker::new() {
        let ns_app = NSApplication::sharedApplication(mtm);
        if ns_app.isHidden() {
            ns_app.unhide(None);
        }
        #[allow(deprecated)]
        ns_app.activateIgnoringOtherApps(true);
    }
    if let Some(window) = app.get_webview_window(&active.label()) {
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        ensure_window_opaque(&window);
        let _ = window.show();
        let _ = window.set_focus();
    } else {
        let _ = reveal_site_window(app, active, None);
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn install_macos_activation_observer(app: &AppHandle) {
    let observer_app = app.clone();
    let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
        let mut has_visible = false;
        for site in site_settings::all(&observer_app) {
            if let Some(window) = observer_app.get_webview_window(&site.label()) {
                if window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false) {
                    ensure_window_opaque(&window);
                    has_visible = true;
                }
            }
        }
        if !has_visible {
            restore_active_site_window(&observer_app);
        }
    });
    let center = NSNotificationCenter::defaultCenter();
    let main_queue = NSOperationQueue::mainQueue();
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidBecomeActiveNotification),
            None,
            Some(&main_queue),
            &block,
        )
    };
    // Keep the observer token alive for the lifetime of the application.
    std::mem::forget(observer);
}

/// Show `target`'s window and hide every other site window. The window is
/// created on first use — loading `url`, else the page that site was last
/// left on, else its home page — and then stays alive, keeping its scroll
/// position, history and login state. New windows are born with the visible
/// window's geometry so the switch does not move anything; a deep `url` (a
/// specific post or topic) loads in the incoming window; a site-root switch
/// keeps whatever page that window already shows.
pub(crate) fn reveal_site_window(
    app: &AppHandle,
    target: Site,
    url: Option<Url>,
) -> tauri::Result<()> {
    if !app
        .state::<SharedState>()
        .lock()
        .unwrap()
        .sites
        .contains(target)
    {
        return Ok(());
    }
    app.state::<SharedState>()
        .lock()
        .unwrap()
        .preloading
        .remove(&target);
    if let Some(incoming) = app.get_webview_window(&target.label()) {
        if let Some(url) = url {
            if incoming.url().ok().as_ref() != Some(&url) {
                incoming.navigate(url)?;
            }
        }
        if incoming.is_visible().unwrap_or(false) {
            // Already the visible site (e.g. Cmd+1 while on LinuxDo); ensure
            // it is unminimized and opaque before focusing.
            if incoming.is_minimized().unwrap_or(false) {
                let _ = incoming.unminimize();
            }
            ensure_window_opaque(&incoming);
            incoming.set_focus()?;
            return Ok(());
        }
        sync_visible_geometry(app, &incoming)?;
        show_site_window(&incoming)?;
    } else {
        let restore_reading = url.is_none();
        let resume = url
            .or_else(|| resume_url(app, target))
            .unwrap_or_else(|| site_settings::home(app, target));
        let origin = visible_window_origin(app);
        let incoming = build_site_window(app, target, resume, origin, restore_reading)?;
        show_site_window(&incoming)?;
        log_site_window_count(app);
    }
    for site in site_settings::all(app) {
        if site != target {
            if let Some(window) = app.get_webview_window(&site.label()) {
                hide_site_window(&window);
            }
        }
    }
    let added_tab = if let Some(state) = app.try_state::<SharedState>() {
        let mut state = state.lock().unwrap();
        if state.active != target {
            state.active = target;
            let _ = save_settings(app, &mut state);
        }
        let added_tab = if state.opened_sites.contains(&target) {
            false
        } else {
            state.opened_sites.push(target);
            true
        };
        state.recent_sites.retain(|site| *site != target);
        state.recent_sites.push(target);
        added_tab
    } else {
        false
    };
    if added_tab {
        refresh_site_options(app);
    }
    enforce_background_limit(app, target);
    sync_site_menu(app, target);
    Ok(())
}

fn show_site_window(window: &WebviewWindow) -> tauri::Result<()> {
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    #[cfg(target_os = "macos")]
    {
        let should_animate = MainThreadMarker::new()
            .is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive())
            && !NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        if should_animate {
            if let Ok(native) = window.ns_window() {
                // Site switching runs on the main thread. Tauri returns a pointer
                // to this window's NSWindow, which stays alive during the call.
                let native = unsafe { &*native.cast::<NSWindow>() };
                native.setAlphaValue(0.0);
                let shown = window.show().and_then(|()| window.set_focus());
                if shown.is_ok() {
                    NSAnimationContext::beginGrouping();
                    NSAnimationContext::currentContext().setDuration(0.26);
                    native.animator().setAlphaValue(1.0);
                    NSAnimationContext::endGrouping();
                } else {
                    native.setAlphaValue(1.0);
                }
                return shown;
            }
        }
        ensure_window_opaque(window);
    }
    window.show()?;
    window.set_focus()
}

/// Carry the visible window's geometry over to `incoming` before it is
/// shown. `visible_window_origin` only picks currently visible windows, and
/// `incoming` is not visible yet, so the origin is always the other window.
fn sync_visible_geometry(app: &AppHandle, incoming: &WebviewWindow) -> tauri::Result<()> {
    let Some(origin) = visible_window_origin(app) else {
        return Ok(());
    };
    incoming.set_size(tauri::Size::Logical(origin.size))?;
    incoming.set_position(tauri::Position::Logical(origin.position))?;
    if origin.maximized {
        let _ = incoming.maximize();
    }
    Ok(())
}

/// Decide where a `window.open` / `target=_blank` request goes. Links to
/// supported sites stay in the app — same-site links navigate the source
/// window, cross-site links load in the other site's window — and everything
/// else opens in the system browser.
pub(crate) fn route_new_window(app: &AppHandle, source: Site, url: Url) {
    if !is_active_site_window(app, source) {
        return;
    }
    let Some(target_site) = site_settings::locate(app, &url) else {
        // Ignore non-web schemes (about:blank, custom schemes) instead of
        // puzzling the user with an empty browser tab.
        open_in_browser(&url);
        return;
    };
    if target_site == source {
        if let Some(window) = app.get_webview_window(&source.label()) {
            if let Err(error) = window.navigate(url) {
                eprintln!("Could not follow new-window link in-app: {error}");
            }
        }
        return;
    }
    if let Err(error) = reveal_site_window(app, target_site, Some(url)) {
        eprintln!("Could not switch site for new-window link: {error}");
    }
}

pub(crate) const EXIT_CAPTURE_RUNNING: u8 = 1;
pub(crate) const EXIT_CAPTURE_COMPLETE: u8 = 2;
pub(crate) static EXIT_CAPTURE: AtomicU8 = AtomicU8::new(0);

pub(crate) fn parse_reading_snapshot(result: &str) -> Option<ReadingSnapshot> {
    serde_json::from_str(result).ok()
}

pub(crate) fn capture_reading_before_exit(app: &AppHandle, code: i32) {
    let (send, receive) = std::sync::mpsc::channel();
    for site in site_settings::all(app) {
        let Some(window) = app.get_webview_window(&site.label()) else {
            continue;
        };
        let send = send.clone();
        let _ = window.eval_with_callback(
            "window.__linuxdo_desktop_capture_reading?.() ?? null",
            move |result| {
                let snapshot = parse_reading_snapshot(&result);
                let _ = send.send((site, snapshot));
            },
        );
    }
    drop(send);
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        // A suspended or unavailable WebView must not block normal exit.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
        while let Ok((site, snapshot)) =
            receive.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        {
            if let Some(snapshot) = snapshot {
                let _ = accept_reading_snapshot(
                    &app,
                    &site.label(),
                    &snapshot,
                    // This is a fresh capture of the document currently in the
                    // WebView, so it may reactivate that document on exit.
                    true,
                );
            }
        }
        EXIT_CAPTURE.store(EXIT_CAPTURE_COMPLETE, Ordering::Release);
        app.exit(code);
    });
}

pub(crate) fn is_preloading(app: &AppHandle, site: Site) -> bool {
    app.state::<SharedState>()
        .lock()
        .unwrap()
        .preloading
        .contains(&site)
}

pub(crate) fn finish_preloading(app: &AppHandle, site: Site) -> bool {
    let finished = app
        .state::<SharedState>()
        .lock()
        .unwrap()
        .preloading
        .remove(&site);
    if finished {
        let active = app.state::<SharedState>().lock().unwrap().active;
        enforce_background_limit(app, active);
    }
    finished
}

fn is_active_site_window(app: &AppHandle, site: Site) -> bool {
    let active = app
        .try_state::<SharedState>()
        .is_some_and(|state| state.lock().unwrap().active == site);
    active
        && app
            .get_webview_window(&site.label())
            .is_some_and(|window| window.is_visible().unwrap_or(false))
}

pub(crate) fn enforce_background_limit(app: &AppHandle, target: Site) {
    for site in current_background_victims(app, target) {
        let active = app
            .try_state::<SharedState>()
            .is_some_and(|state| state.lock().unwrap().active == site);
        let Some(window) = app.get_webview_window(&site.label()) else {
            continue;
        };
        if active || window.is_visible().unwrap_or(false) {
            continue;
        }
        let callback_app = app.clone();
        let callback_window = window.clone();
        if let Err(error) = window.eval_with_callback(
            "window.__linuxdo_desktop_capture_reading?.() ?? null",
            move |result| {
                if let Some(snapshot) = parse_reading_snapshot(&result) {
                    let _ = accept_reading_snapshot(&callback_app, &site.label(), &snapshot, true);
                }
                // Re-check both visibility and the latest configured victim set
                // before acting on an asynchronously scheduled eviction.
                let active_site = callback_app
                    .try_state::<SharedState>()
                    .map(|state| state.lock().unwrap().active);
                let is_active = active_site == Some(site);
                if is_active
                    || callback_window.is_visible().unwrap_or(false)
                    || !current_background_victims(&callback_app, active_site.unwrap_or(site))
                        .contains(&site)
                {
                    return;
                }
                if let Err(error) = callback_window.destroy() {
                    eprintln!("Could not suspend background site: {error}");
                    return;
                }
                callback_app
                    .state::<SharedState>()
                    .lock()
                    .unwrap()
                    .recent_sites
                    .retain(|recent| *recent != site);
            },
        ) {
            eprintln!("Could not capture background reading position: {error}");
        }
    }
}

fn current_background_victims(app: &AppHandle, target: Site) -> Vec<Site> {
    let (recent, configured, preloading, limit) = {
        let shared = app.state::<SharedState>();
        let state = shared.lock().unwrap();
        (
            state.recent_sites.clone(),
            state.sites.all().collect::<Vec<_>>(),
            state.preloading.clone(),
            state.sites.background_limit,
        )
    };
    if limit == 0 {
        return Vec::new();
    }
    let hidden = configured
        .iter()
        .copied()
        .filter(|site| *site != target && !preloading.contains(site))
        .filter(|site| {
            app.get_webview_window(&site.label())
                .is_some_and(|window| !window.is_visible().unwrap_or(false))
        })
        .collect::<Vec<_>>();
    background_victims(&recent, &configured, &hidden, target, limit)
}

fn background_victims(
    recent: &[Site],
    configured: &[Site],
    hidden: &[Site],
    target: Site,
    limit: usize,
) -> Vec<Site> {
    let hidden = hidden
        .iter()
        .copied()
        .filter(|site| *site != target)
        .collect::<Vec<_>>();
    if limit == 0 || hidden.len() <= limit {
        return Vec::new();
    }
    let excess = hidden.len() - limit;
    recent
        .iter()
        .copied()
        .chain(
            configured
                .iter()
                .copied()
                .filter(|site| !recent.contains(site)),
        )
        .filter(|site| hidden.contains(site))
        .take(excess)
        .collect()
}

pub(crate) fn refresh_window_site_options(window: &WebviewWindow) {
    let shared = window.app_handle().state::<SharedState>();
    let state = shared.lock().unwrap();
    let Some(site) = Site::from_label(window.label()).filter(|&site| state.sites.contains(site))
    else {
        return;
    };
    let home = state.sites.home(site);
    let options = state.sites.toolbar_options();
    let tabs = state.sites.toolbar_tabs(&state.opened_sites);
    let title = state.sites.title(site);
    drop(state);
    let _ = window.set_title(&title);
    let site_page = window
        .url()
        .ok()
        .as_ref()
        .and_then(|url| site_settings::locate(window.app_handle(), url))
        == Some(site);
    if !site_page {
        let _ = window.eval(
            "window.__linuxdo_desktop_site_page = false; \
             delete window.__linuxdo_desktop_site; \
             delete window.__linuxdo_desktop_site_options; \
             delete window.__linuxdo_desktop_opened_sites; \
             delete window.__linuxdo_desktop_initial_scroll_url; \
             window.__linuxdo_desktop_refresh_sites?.();",
        );
        return;
    }
    let _ = window.eval("window.__linuxdo_desktop_site_page = true;");
    let home = serde_json::to_string(home.as_str()).unwrap();
    let _ = window.eval(format!(
        "window.__linuxdo_desktop_site = {home}; window.__linuxdo_desktop_site_options = {options}; window.__linuxdo_desktop_opened_sites = {tabs}; window.__linuxdo_desktop_refresh_sites?.();"
    ));
}

pub(crate) fn refresh_site_options(app: &AppHandle) {
    for site in site_settings::all(app) {
        if let Some(window) = app.get_webview_window(&site.label()) {
            refresh_window_site_options(&window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_candidates_keep_the_outgoing_site_during_replacement() {
        let mut state = crate::settings::default_settings();
        state.opened_sites.push(Site::LinuxDo);
        state.sites = crate::site_settings::SiteSettings::from_saved(Some(&serde_json::json!({
            "custom": [{"id": 1, "title": "New", "url": "https://new.example.org"}],
            "removed_built_in": ["linuxdo", "juejin", "v2ex", "nodeseek", "segmentfault"]
        })))
        .unwrap();

        let candidates = window_site_candidates(&state);
        assert!(candidates.contains(&Site::LinuxDo));
        assert!(candidates.contains(&Site::Custom(1)));
    }

    #[test]
    fn startup_scroll_restore_uses_the_requested_urls_own_position() {
        let mut state = crate::settings::default_settings();
        let first = "https://linux.do/t/topic/123".parse().unwrap();
        let next = "https://linux.do/t/topic/456".parse().unwrap();
        crate::settings::record_reading_position_at(&mut state, Site::LinuxDo, first, Some(800), 1);
        crate::settings::record_reading_position_at(&mut state, Site::LinuxDo, next, Some(600), 2);
        let first = "https://linux.do/t/topic/123".parse().unwrap();
        let next = "https://linux.do/t/topic/456".parse().unwrap();

        assert_eq!(restored_scroll_y(&state, Site::LinuxDo, &first, true), 800);
        assert_eq!(restored_scroll_y(&state, Site::LinuxDo, &next, true), 600);
        assert_eq!(restored_scroll_y(&state, Site::LinuxDo, &first, false), 0);
    }

    #[test]
    fn background_limit_evicts_the_least_recent_hidden_windows() {
        let recent = [Site::LinuxDo, Site::Juejin];
        let configured = [Site::LinuxDo, Site::Juejin, Site::V2ex, Site::NodeSeek];
        let hidden = [Site::LinuxDo, Site::Juejin, Site::V2ex];
        assert_eq!(
            background_victims(&recent, &configured, &hidden, Site::NodeSeek, 1),
            vec![Site::LinuxDo, Site::Juejin]
        );
        assert!(background_victims(&recent, &configured, &hidden, Site::NodeSeek, 0).is_empty());
        assert_eq!(
            background_victims(&recent, &configured, &hidden, Site::LinuxDo, 1),
            vec![Site::Juejin]
        );
    }
}
