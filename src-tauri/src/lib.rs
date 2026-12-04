use std::sync::{
    atomic::{AtomicBool, AtomicU8, Ordering},
    Arc, Mutex,
};

#[cfg(target_os = "macos")]
use block2::RcBlock;
#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSAppearance, NSAppearanceCustomization,
    NSAppearanceNameDarkAqua, NSApplication, NSApplicationDidBecomeActiveNotification, NSView,
    NSWindow, NSWorkspace,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};
#[cfg(target_os = "macos")]
use objc2_web_kit::WKWebView;
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use tauri::{
    menu::{CheckMenuItem, MenuBuilder, MenuItem, SubmenuBuilder},
    webview::{PageLoadEvent, WebviewWindowBuilder},
    window::Color,
    AppHandle, LogicalPosition, LogicalSize, Manager, RunEvent, Theme, Url, WebviewUrl,
    WebviewWindow, WindowEvent, Wry,
};

mod reading_list;
mod settings_writer;

use settings_writer::SettingsWriter;

// Windows are created on first use and kept alive for the session.
const LINUXDO_URL: &str = "https://linux.do/";
const JUEJIN_URL: &str = "https://juejin.cn/";
const V2EX_URL: &str = "https://v2ex.com/";
const NODESEEK_URL: &str = "https://www.nodeseek.com/";
const SEGMENTFAULT_URL: &str = "https://segmentfault.com/";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Site {
    LinuxDo,
    Juejin,
    V2ex,
    NodeSeek,
    SegmentFault,
}

impl Site {
    fn all() -> [Site; 5] {
        [
            Site::LinuxDo,
            Site::Juejin,
            Site::V2ex,
            Site::NodeSeek,
            Site::SegmentFault,
        ]
    }

    fn label(self) -> &'static str {
        match self {
            Site::LinuxDo => "main",
            Site::Juejin => "juejin",
            Site::V2ex => "v2ex",
            Site::NodeSeek => "nodeseek",
            Site::SegmentFault => "segmentfault",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Site::LinuxDo => "LinuxDo",
            Site::Juejin => "稀土掘金",
            Site::V2ex => "V2EX",
            Site::NodeSeek => "NodeSeek",
            Site::SegmentFault => "思否",
        }
    }

    fn home_url(self) -> &'static str {
        match self {
            Site::LinuxDo => LINUXDO_URL,
            Site::Juejin => JUEJIN_URL,
            Site::V2ex => V2EX_URL,
            Site::NodeSeek => NODESEEK_URL,
            Site::SegmentFault => SEGMENTFAULT_URL,
        }
    }

    /// Key used in settings.json; matches the pre-multi-site values so old
    /// settings files keep working.
    fn persist_key(self) -> &'static str {
        match self {
            Site::LinuxDo => "linuxdo",
            Site::Juejin => "juejin",
            Site::V2ex => "v2ex",
            Site::NodeSeek => "nodeseek",
            Site::SegmentFault => "segmentfault",
        }
    }

    fn from_persisted(key: &str) -> Option<Site> {
        Site::all()
            .into_iter()
            .find(|site| site.persist_key() == key)
    }

    fn from_label(label: &str) -> Option<Site> {
        Site::all().into_iter().find(|site| site.label() == label)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ThemeMode {
    System,
    Light,
    Dark,
}

impl ThemeMode {
    fn persist_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_persisted(key: &str) -> Self {
        match key {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    fn tauri_theme(self) -> Option<Theme> {
        match self {
            Self::System => None,
            Self::Light => Some(Theme::Light),
            Self::Dark => Some(Theme::Dark),
        }
    }

    fn is_dark(self, system_dark: bool, page_dark: bool) -> bool {
        match self {
            Self::System => system_dark || page_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

fn site_for_url(url: &Url) -> Option<Site> {
    if url.scheme() != "https" {
        return None;
    }
    match url.host_str()? {
        "linux.do" | "www.linux.do" => Some(Site::LinuxDo),
        "juejin.cn" | "www.juejin.cn" => Some(Site::Juejin),
        "v2ex.com" | "www.v2ex.com" => Some(Site::V2ex),
        "nodeseek.com" | "www.nodeseek.com" => Some(Site::NodeSeek),
        "segmentfault.com" | "www.segmentfault.com" => Some(Site::SegmentFault),
        _ => None,
    }
}

/// State shared between the window event handlers and the menu handlers.
struct AppState {
    /// Most recently focused site window; used by menu commands that act on
    /// "the" page (reload, back, open in browser). Site windows never both
    /// have focus, so this stays in sync with what the user sees.
    active: Site,
    /// Whether the floating toolbar is shown, remembered across restarts.
    show_toolbar: bool,
    compact_toolbar: bool,
    /// Theme preference remembered across restarts. System follows the OS.
    theme_mode: ThemeMode,
    /// Sites currently displaying their own dark palette, keyed by window.
    dark_pages: std::collections::BTreeSet<Site>,
    /// Last URL each site was left on, reported by the toolbar script;
    /// remembered across restarts so a site reopens where reading stopped.
    site_urls: std::collections::BTreeMap<Site, Url>,
    scroll_positions: std::collections::BTreeMap<Site, u32>,
    reading_revisions: std::collections::BTreeMap<Site, u64>,
    settings_dirty: bool,
}

type SharedState = Arc<Mutex<AppState>>;

/// Menu check items kept synchronized with `AppState.active` and `AppState.theme_mode`.
struct MenuState {
    theme_items: [(ThemeMode, CheckMenuItem<Wry>); 3],
    site_items: Vec<(Site, CheckMenuItem<Wry>)>,
    compact_toolbar: CheckMenuItem<Wry>,
}

fn sync_theme_menu(app: &AppHandle, mode: ThemeMode) {
    if let Some(menu) = app.try_state::<MenuState>() {
        for (item_mode, item) in &menu.theme_items {
            let _ = item.set_checked(*item_mode == mode);
        }
    }
}

fn sync_site_menu(app: &AppHandle, active: Site) {
    if let Some(menu) = app.try_state::<MenuState>() {
        for (site, item) in &menu.site_items {
            let _ = item.set_checked(*site == active);
        }
    }
}

// This UI lives in a Shadow DOM so the websites' own CSS cannot restyle the
// controls. The script is run again after each top-level navigation. The host
// element is left in the light DOM so Rust can reach it (focus the address
// bar, flip visibility) even though the shadow root itself is closed.
const TOOLBAR_SCRIPT: &str = include_str!("site_toolbar.js");

/// Geometry a new site window is born with, captured from another window.
struct WindowOrigin {
    size: LogicalSize<f64>,
    position: LogicalPosition<f64>,
    maximized: bool,
}

fn visible_window_origin(app: &AppHandle) -> Option<WindowOrigin> {
    let outgoing = Site::all()
        .into_iter()
        .filter_map(|site| app.get_webview_window(site.label()))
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

fn build_site_window(
    app: &AppHandle,
    site: Site,
    url: Url,
    origin: Option<WindowOrigin>,
    restore_reading: bool,
) -> tauri::Result<WebviewWindow> {
    let navigation_app = app.clone();
    let navigation_label = site.label().to_owned();
    let (theme_mode, show_toolbar, compact, scroll_y) = app
        .try_state::<SharedState>()
        .map(|state| {
            let state = state.lock().unwrap();
            let scroll_y = if restore_reading && state.site_urls.get(&site) == Some(&url) {
                state.scroll_positions.get(&site).copied().unwrap_or(0)
            } else {
                0
            };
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
    let mut builder = WebviewWindowBuilder::new(app, site.label(), WebviewUrl::External(url))
        .title(site.title())
        .inner_size(1280.0, 820.0)
        .min_inner_size(900.0, 600.0)
        .resizable(true)
        .accept_first_mouse(true)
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
    let home = Url::parse(site.home_url()).expect("valid site URL");
    let mut alias = home.clone();
    let host = home.host_str().expect("site host");
    let alias_host = host
        .strip_prefix("www.")
        .map(str::to_owned)
        .unwrap_or_else(|| format!("www.{host}"));
    alias.set_host(Some(&alias_host)).expect("valid alias");
    let mode = theme_mode.persist_key();
    let scroll_restore_url = serde_json::to_string(&(scroll_y > 0).then(|| initial_url.as_str()))
        .expect("serializable scroll restore URL");
    let toolbar_script = format!(
        "window.__linuxdo_desktop_site = '{}';\n\
         window.__linuxdo_desktop_site_page = ['{}', '{}'].includes(location.origin);\n\
         window.__linuxdo_desktop_theme = '{mode}';\n\
         window.__linuxdo_desktop_toolbar_hidden = {};\n\
         window.__linuxdo_desktop_toolbar_compact = {compact};\n\
         window.__linuxdo_desktop_initial_scroll_url = {scroll_restore_url};\n{TOOLBAR_SCRIPT}",
        site.home_url(),
        home.origin().ascii_serialization(),
        alias.origin().ascii_serialization(),
        !show_toolbar
    );
    let fallback_script = toolbar_script.clone();
    let window = builder
        .zoom_hotkeys_enabled(true)
        .initialization_script(toolbar_script)
        .on_page_load(move |window, payload| {
            if payload.event() != PageLoadEvent::Finished {
                return;
            }
            let app = window.app_handle();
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
                 {scroll_restore}"
            ));
            if site_for_url(payload.url()) != Some(site) {
                if let Err(error) = update_page_theme(app, &window, false) {
                    eprintln!("Could not update window appearance: {error}");
                }
            }
        })
        .on_navigation(move |target| {
            // Navigations to a different supported site reveal that site's
            // window instead of replacing this WebView. Everything else
            // (articles, OAuth redirects, third-party links) loads normally.
            let Some(target_site) = site_for_url(target) else {
                return true;
            };
            if target_site.label() == navigation_label {
                return true;
            }
            let deep_url = deep_navigation_url(target);
            let app = navigation_app.clone();
            // run_on_main_thread executes inline when already on the UI thread.
            // Queue from a worker so the navigation callback returns before
            // the current window is hidden.
            tauri::async_runtime::spawn(async move {
                let ui_app = app.clone();
                if let Err(error) = app.run_on_main_thread(move || {
                    if let Err(error) = reveal_site_window(&ui_app, target_site, deep_url) {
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
    if theme_mode == ThemeMode::System && window.theme().ok() == Some(Theme::Dark) {
        let _ = window.set_background_color(Some(window_background(true)));
    }
    Ok(window)
}

static FIRST_LOAD_FINISHED: AtomicBool = AtomicBool::new(false);
static FIRST_TOOLBAR_READY: AtomicBool = AtomicBool::new(false);
static STARTUP_TIMING: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn log_site_window_count(app: &AppHandle) {
    if let Some(startup) = STARTUP_TIMING.get() {
        let count = Site::all()
            .into_iter()
            .filter(|site| app.get_webview_window(site.label()).is_some())
            .count();
        eprintln!(
            "Site WebViews: {count} at {} ms",
            startup.elapsed().as_millis()
        );
    }
}

fn ensure_window_opaque(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    if let Ok(native) = window.ns_window() {
        let native = unsafe { &*native.cast::<NSWindow>() };
        native.setAlphaValue(1.0);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

fn hide_site_window(window: &WebviewWindow) {
    let _ = window.hide();
    // Reset alpha so an interrupted fade-in animation never leaves a hidden
    // window transparent when it is shown again later.
    ensure_window_opaque(window);
}

#[cfg(target_os = "macos")]
fn restore_active_site_window(app: &AppHandle) {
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
    if let Some(window) = app.get_webview_window(active.label()) {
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
fn install_macos_activation_observer(app: &AppHandle) {
    let observer_app = app.clone();
    let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
        let mut has_visible = false;
        for site in Site::all() {
            if let Some(window) = observer_app.get_webview_window(site.label()) {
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
fn reveal_site_window(app: &AppHandle, target: Site, url: Option<Url>) -> tauri::Result<()> {
    if let Some(incoming) = app.get_webview_window(target.label()) {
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
            .unwrap_or_else(|| target.home_url().parse().expect("valid site URL"));
        let origin = visible_window_origin(app);
        let incoming = build_site_window(app, target, resume, origin, restore_reading)?;
        show_site_window(&incoming)?;
        log_site_window_count(app);
    }
    for site in Site::all() {
        if site != target {
            if let Some(window) = app.get_webview_window(site.label()) {
                hide_site_window(&window);
            }
        }
    }
    if let Some(state) = app.try_state::<SharedState>() {
        let mut state = state.lock().unwrap();
        if state.active != target {
            state.active = target;
            let _ = save_settings(app, &mut state);
        }
    }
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

/// Deep URLs (a specific post or topic) load at the target; site-root
/// navigations keep the target window's current page, so switching sites
/// via the dropdown never resets the other site's reading position.
fn deep_navigation_url(url: &Url) -> Option<Url> {
    let is_root =
        matches!(url.path(), "/" | "") && url.query().is_none() && url.fragment().is_none();
    (!is_root).then(|| url.clone())
}

/// Decide where a `window.open` / `target=_blank` request goes. Links to
/// supported sites stay in the app — same-site links navigate the source
/// window, cross-site links load in the other site's window — and everything
/// else opens in the system browser.
fn route_new_window(app: &AppHandle, source: Site, url: Url) {
    let Some(target_site) = site_for_url(&url) else {
        // Ignore non-web schemes (about:blank, custom schemes) instead of
        // puzzling the user with an empty browser tab.
        open_in_browser(&url);
        return;
    };
    if target_site == source {
        if let Some(window) = app.get_webview_window(source.label()) {
            if let Err(error) = window.navigate(url) {
                eprintln!("Could not follow new-window link in-app: {error}");
            }
        }
        return;
    }
    if let Err(error) = reveal_site_window(app, target_site, deep_navigation_url(&url)) {
        eprintln!("Could not switch site for new-window link: {error}");
    }
}

fn is_web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// Open a web URL with the user's default browser.
fn open_in_browser(url: &Url) {
    if !is_web_url(url) {
        return;
    }
    let url = url.as_str().to_owned();
    let _ = std::thread::spawn(move || {
        if let Err(error) = launch_browser(&url) {
            eprintln!("Could not open URL in browser: {error}");
        }
    });
}

#[cfg(target_os = "windows")]
fn launch_browser(url: &str) -> Result<(), String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let url: Vec<u16> = url.encode_utf16().chain([0]).collect();
    // Initialize COM on the worker thread for handlers implemented as shell extensions.
    let result = unsafe {
        let hr = CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        if hr < 0 {
            return Err(format!("CoInitializeEx returned {hr:#x}"));
        }
        let result = ShellExecuteW(
            null_mut(),
            null(),
            url.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        ) as isize;
        CoUninitialize();
        result
    };
    if result <= 32 {
        return Err(format!("ShellExecuteW returned {result}"));
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn launch_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(not(target_os = "macos"))]
    let opener = "xdg-open";
    let status = std::process::Command::new(opener)
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err(format!("{opener} exited with {status}"));
    }
    Ok(())
}

/// Small JSON state file remembering the last site, per-site last URLs and
/// toolbar visibility.
fn settings_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("settings.json"))
}

fn lock_app_data(directory: &std::path::Path) -> std::io::Result<std::fs::File> {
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

fn decode_settings(bytes: std::io::Result<Vec<u8>>) -> Result<AppState, String> {
    let value: serde_json::Value = match bytes {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string())?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(settings_from_json(&serde_json::Value::Null));
        }
        Err(error) => return Err(error.to_string()),
    };
    if !value.is_object() {
        return Err("Settings must contain a JSON object".into());
    }
    Ok(settings_from_json(&value))
}

fn settings_from_json(value: &serde_json::Value) -> AppState {
    let site_urls: std::collections::BTreeMap<Site, Url> = value
        .get("site_urls")
        .and_then(|v| v.as_object())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|(key, url)| {
                    let site = Site::from_persisted(key)?;
                    let url = url.as_str()?.parse().ok()?;
                    (site_for_url(&url) == Some(site)).then_some((site, url))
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
    AppState {
        active: value
            .get("active")
            .and_then(|v| v.as_str())
            .and_then(Site::from_persisted)
            .unwrap_or(Site::LinuxDo),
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
        settings_dirty: false,
    }
}

fn save_settings(app: &AppHandle, state: &mut AppState) -> Result<(), String> {
    app.state::<SettingsWriter>().schedule(state)
}

fn settings_json(state: &AppState) -> String {
    let site_urls: serde_json::Map<String, serde_json::Value> = state
        .site_urls
        .iter()
        .map(|(site, url)| {
            (
                site.persist_key().to_owned(),
                serde_json::json!(url.as_str()),
            )
        })
        .collect();
    serde_json::json!({
        "active": state.active.persist_key(),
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

fn write_app_data(path: &std::path::Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(temporary, path)
}

/// Where `site` was last left, if the toolbar script reported it and it is
/// still a page of that site.
fn resume_url(app: &AppHandle, site: Site) -> Option<Url> {
    let state = app.try_state::<SharedState>()?;
    let url = state.lock().unwrap().site_urls.get(&site).cloned()?;
    if site_for_url(&url) == Some(site) {
        Some(url)
    } else {
        None
    }
}

#[tauri::command]
fn navigate_history(window: WebviewWindow, forward: bool) -> Result<(), String> {
    step_history(&window, forward).map_err(|error| error.to_string())
}

fn step_history(window: &WebviewWindow, forward: bool) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    return window.with_webview(move |webview| {
        // Tauri supplies a live WKWebView on the main thread for this callback.
        let webview = unsafe { &*webview.inner().cast::<WKWebView>() };
        // Select the adjacent entry explicitly, including same-document routes.
        unsafe {
            let list = webview.backForwardList();
            let item = if forward {
                list.forwardItem()
            } else {
                list.backItem()
            };
            if let Some(item) = item {
                webview.goToBackForwardListItem(&item);
            }
        }
    });

    #[cfg(not(target_os = "macos"))]
    window.eval(if forward {
        "window.history.forward();"
    } else {
        "window.history.back();"
    })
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

fn accept_reading_snapshot(
    app: &AppHandle,
    label: &str,
    url: &str,
    scroll_y: Option<u32>,
    revision: u64,
) -> Result<(), String> {
    let (Some(site), Ok(url)) = (Site::from_label(label), Url::parse(url)) else {
        return Ok(());
    };
    if site_for_url(&url) != Some(site) {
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
    if record_reading_snapshot(&mut state, site, url, scroll_y, revision) || state.settings_dirty {
        save_settings(app, &mut state)?;
    }
    Ok(())
}

fn record_reading_snapshot(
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

fn record_reading_position(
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

#[tauri::command]
fn set_theme_mode(app: AppHandle, mode: String) -> Result<(), String> {
    let mode = ThemeMode::from_persisted(&mode);
    let Some(state) = app.try_state::<SharedState>() else {
        return Err("app state missing".into());
    };
    let mut state = state
        .lock()
        .map_err(|_| "app state unavailable".to_owned())?;
    state.theme_mode = mode;
    let _ = save_settings(&app, &mut state);
    drop(state);
    apply_theme(&app, mode);
    Ok(())
}

#[tauri::command]
fn report_page_theme(app: AppHandle, window: WebviewWindow, dark: bool) -> Result<(), String> {
    let site = Site::from_label(window.label());
    if site.is_none() || window.url().ok().as_ref().and_then(site_for_url) != site {
        return Ok(());
    }
    update_page_theme(&app, &window, dark)
}

fn update_page_theme(app: &AppHandle, window: &WebviewWindow, dark: bool) -> Result<(), String> {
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

fn current_site_window(app: &AppHandle) -> Option<WebviewWindow> {
    let state = app.try_state::<SharedState>()?;
    let active = state.lock().unwrap().active;
    app.get_webview_window(active.label())
}

/// Toggle the floating toolbar on every loaded site page by flipping the
/// host element's display style from outside the closed shadow root.
fn apply_toolbar_visibility(app: &AppHandle, visible: bool) {
    for site in Site::all() {
        let Some(window) = app.get_webview_window(site.label()) else {
            continue;
        };
        let display = if visible { "'block'" } else { "'none'" };
        let hidden = !visible;
        let _ = window.eval(format!(
            "(() => {{ \
               const host = document.getElementById('__linuxdo_desktop_toolbar'); \
               window.__linuxdo_desktop_toolbar_hidden = {hidden}; \
               if (host) host.style.setProperty('display', {display}, 'important'); \
             }})();"
        ));
    }
}

fn window_background(dark: bool) -> Color {
    if dark {
        // 深色背景与 linux.do 暗色主题的深灰页面保持一致，避免纯黑与窗口边框割裂
        Color(26, 26, 26, 255)
    } else {
        Color(255, 255, 255, 255)
    }
}

fn sync_window_theme(window: &WebviewWindow, mode: ThemeMode, page_dark: bool) {
    let system_dark = window.theme().ok() == Some(Theme::Dark);
    let dark = mode.is_dark(system_dark, page_dark);
    let _ = window.set_background_color(Some(window_background(dark)));
    #[cfg(target_os = "macos")]
    if let Ok(native) = window.ns_window() {
        // Keep WebKit on the application's appearance when only the native
        // frame follows the page, so this cannot change the page's media query.
        let override_frame = mode == ThemeMode::System && page_dark && !system_dark;
        let native = unsafe { &*native.cast::<NSWindow>() };
        let appearance = override_frame
            .then(|| NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }))
            .flatten();
        let _ = window.with_webview(move |platform| {
            let view = unsafe { &*platform.inner().cast::<NSView>() };
            let appearance = MainThreadMarker::new()
                .filter(|_| override_frame)
                .map(|mtm| NSApplication::sharedApplication(mtm).effectiveAppearance());
            view.setAppearance(appearance.as_deref());
        });
        native.setAppearance(appearance.as_deref());
    }
    let mode = mode.persist_key();
    let _ = window.eval(format!(
        "window.__linuxdo_desktop_theme = '{mode}'; \
         window.__linuxdo_desktop_system_dark = {system_dark}; \
         window.dispatchEvent(new Event('desktop-theme-changed'));"
    ));
}

fn apply_theme(app: &AppHandle, mode: ThemeMode) {
    app.set_theme(mode.tauri_theme());
    sync_theme_menu(app, mode);
    let dark_pages = app
        .state::<SharedState>()
        .lock()
        .unwrap()
        .dark_pages
        .clone();
    for site in Site::all() {
        let Some(window) = app.get_webview_window(site.label()) else {
            continue;
        };
        sync_window_theme(&window, mode, dark_pages.contains(&site));
    }
}

fn build_app_menu(app: &AppHandle, active: Site, theme_mode: ThemeMode) -> tauri::Result<()> {
    let quit = MenuItem::with_id(app, "quit", "退出 LinuxDo", true, Some("CmdOrCtrl+Q"))?;
    // On macOS the first submenu becomes the system app menu; its standard
    // items (services, hide, hide_others) only exist there.
    #[cfg(target_os = "macos")]
    let app_menu = SubmenuBuilder::new(app, "LinuxDo")
        .about(Some(tauri::menu::AboutMetadata {
            name: Some("LinuxDo Desktop".into()),
            version: Some("0.1.0".into()),
            ..Default::default()
        }))
        .separator()
        .services()
        .separator()
        .hide()
        .hide_others()
        .separator()
        .item(&quit)
        .build()?;

    #[cfg(not(target_os = "macos"))]
    let app_menu = SubmenuBuilder::new(app, "文件").item(&quit).build()?;

    let edit_menu = SubmenuBuilder::new(app, "编辑")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;

    // Standard macOS navigation shortcuts, driven through menu accelerators
    // so they work everywhere in the page, and the system Edit menu provides
    // Cmd+C/X/V/A with real pasteboard behavior.
    let reload = MenuItem::with_id(app, "reload", "刷新页面", true, Some("CmdOrCtrl+R"))?;
    let back = MenuItem::with_id(app, "back", "返回", true, Some("CmdOrCtrl+["))?;
    let forward = MenuItem::with_id(app, "forward", "前进", true, Some("CmdOrCtrl+]"))?;
    let focus_address = MenuItem::with_id(
        app,
        "focus-address",
        "聚焦地址栏",
        true,
        Some("CmdOrCtrl+L"),
    )?;
    let open_external = MenuItem::with_id(
        app,
        "open-external",
        "在浏览器中打开当前页面",
        true,
        Some("CmdOrCtrl+Shift+E"),
    )?;
    let toggle_toolbar = MenuItem::with_id(
        app,
        "toggle-toolbar",
        "切换浮动工具栏",
        true,
        Some("CmdOrCtrl+Shift+B"),
    )?;
    let compact = CheckMenuItem::with_id(
        app,
        "compact-toolbar",
        "紧凑工具栏",
        true,
        app.state::<SharedState>().lock().unwrap().compact_toolbar,
        None::<&str>,
    )?;
    let theme_system = CheckMenuItem::with_id(
        app,
        "theme-system",
        "跟随系统",
        true,
        theme_mode == ThemeMode::System,
        None::<&str>,
    )?;
    let theme_light = CheckMenuItem::with_id(
        app,
        "theme-light",
        "浅色模式",
        true,
        theme_mode == ThemeMode::Light,
        None::<&str>,
    )?;
    let theme_dark = CheckMenuItem::with_id(
        app,
        "theme-dark",
        "深色模式",
        true,
        theme_mode == ThemeMode::Dark,
        None::<&str>,
    )?;
    let theme_menu = SubmenuBuilder::new(app, "主题")
        .item(&theme_system)
        .item(&theme_light)
        .item(&theme_dark)
        .build()?;

    let view_menu = SubmenuBuilder::new(app, "显示")
        .item(&reload)
        .separator()
        .item(&back)
        .item(&forward)
        .separator()
        .item(&focus_address)
        .item(&open_external)
        .item(&toggle_toolbar)
        .item(&compact)
        .item(&theme_menu)
        .separator()
        .fullscreen()
        .build()?;

    // One menu entry per site with Cmd+1..5 accelerators, mirroring the
    // toolbar dropdown for keyboard switching.
    let mut site_menu = SubmenuBuilder::new(app, "站点");
    let mut site_items = Vec::with_capacity(Site::all().len());
    for (index, site) in Site::all().into_iter().enumerate() {
        let item = CheckMenuItem::with_id(
            app,
            format!("site-{}", site.persist_key()),
            site.title(),
            true,
            site == active,
            Some(format!("CmdOrCtrl+{}", index + 1)),
        )?;
        site_menu = site_menu.item(&item);
        site_items.push((site, item));
    }
    let site_menu = site_menu.build()?;

    let save_for_later = MenuItem::with_id(
        app,
        "save-for-later",
        "保存当前页面",
        true,
        Some("CmdOrCtrl+Shift+D"),
    )?;
    let open_reading_list = MenuItem::with_id(
        app,
        "show-reading-list",
        "打开稍后读",
        true,
        Some("CmdOrCtrl+Shift+L"),
    )?;
    let reading_menu = SubmenuBuilder::new(app, "稍后读")
        .item(&save_for_later)
        .item(&open_reading_list)
        .build()?;

    let window_menu = SubmenuBuilder::new(app, "窗口")
        .minimize()
        .separator()
        .close_window()
        .build()?;

    let menu = MenuBuilder::new(app)
        .item(&app_menu)
        .item(&edit_menu)
        .item(&view_menu)
        .item(&site_menu)
        .item(&reading_menu)
        .item(&window_menu)
        .build()?;

    app.set_menu(menu)?;
    app.manage(MenuState {
        theme_items: [
            (ThemeMode::System, theme_system),
            (ThemeMode::Light, theme_light),
            (ThemeMode::Dark, theme_dark),
        ],
        site_items,
        compact_toolbar: compact,
    });
    Ok(())
}

fn handle_menu_event(app: &AppHandle, id: &str) {
    match id {
        "quit" => app.exit(0),
        "reload" => {
            if let Some(window) = current_site_window(app) {
                let retry = match Site::from_label(window.label()) {
                    Some(site) if window.url().ok().is_none_or(|url| !is_web_url(&url)) => {
                        let url = resume_url(app, site)
                            .unwrap_or_else(|| site.home_url().parse().expect("valid site URL"));
                        window.navigate(url)
                    }
                    _ => window.reload(),
                };
                if let Err(error) = retry {
                    eprintln!("Could not reload current site: {error}");
                }
            }
        }
        "back" | "forward" => {
            if let Some(window) = current_site_window(app) {
                if let Err(error) = step_history(&window, id == "forward") {
                    eprintln!("Could not navigate history: {error}");
                }
            }
        }
        "focus-address" => {
            if let Some(window) = current_site_window(app) {
                // The shadow root is closed, but focusing the host element
                // forwards focus to the address input, which selects the URL.
                let _ = window.eval(
                    "(() => { \
                       const host = document.getElementById('__linuxdo_desktop_toolbar'); \
                       if (host) host.focus(); \
                     })();",
                );
            }
        }
        "open-external" => {
            if let Some(window) = current_site_window(app) {
                if let Ok(url) = window.url() {
                    open_in_browser(&url);
                }
            }
        }
        "toggle-toolbar" => {
            let Some(state) = app.try_state::<SharedState>() else {
                return;
            };
            let mut state = state.lock().unwrap();
            state.show_toolbar = !state.show_toolbar;
            let visible = state.show_toolbar;
            let _ = save_settings(app, &mut state);
            drop(state);
            apply_toolbar_visibility(app, visible);
        }
        "compact-toolbar" => {
            let shared = app.state::<SharedState>();
            let mut state = shared.lock().unwrap();
            state.compact_toolbar = !state.compact_toolbar;
            let compact = state.compact_toolbar;
            let _ = save_settings(app, &mut state);
            drop(state);
            let _ = app
                .state::<MenuState>()
                .compact_toolbar
                .set_checked(compact);
            for site in Site::all() {
                if let Some(window) = app.get_webview_window(site.label()) {
                    let _ = window.eval(format!(
                        "window.__linuxdo_desktop_toolbar_compact = {compact}; \
                         window.__linuxdo_desktop_refresh_toolbar?.();"
                    ));
                }
            }
        }
        "save-for-later" => reading_list::save_current_page(app),
        "show-reading-list" => {
            if let Err(error) = reading_list::show(app) {
                eprintln!("Could not show reading list: {error}");
            }
        }
        "theme-system" | "theme-light" | "theme-dark" => {
            if let Err(error) =
                set_theme_mode(app.clone(), id.trim_start_matches("theme-").to_owned())
            {
                eprintln!("Could not change theme: {error}");
            }
        }
        id if id.starts_with("site-") => {
            let Some(site) = Site::from_persisted(id.trim_start_matches("site-")) else {
                return;
            };
            // Menu-driven switching is a site-root reveal: keep that site's
            // current page (or its home page on first open).
            if let Err(error) = reveal_site_window(app, site, None) {
                eprintln!("Could not switch site from menu: {error}");
            }
        }
        _ => {}
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if std::env::var_os("MYLINDO_STARTUP_TIMING").is_some() {
        let _ = STARTUP_TIMING.set(std::time::Instant::now());
    }
    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            navigate_history,
            report_site_url,
            set_theme_mode,
            report_page_theme,
            reading_list::list_entries,
            reading_list::update_entry,
            reading_list::open_entry
        ])
        .setup(move |app| {
            let mut settings_file = settings_path(app.handle());
            let settings = settings_file.as_ref().map(|path| decode_settings(std::fs::read(path)));
            let settings = match settings {
                Some(Ok(settings)) => settings,
                Some(Err(error)) => {
                    eprintln!("Could not read settings; original file retained and saving disabled for this session: {error}");
                    settings_file = None;
                    settings_from_json(&serde_json::Value::Null)
                }
                None => {
                    eprintln!("Settings path unavailable; saving disabled for this session");
                    settings_from_json(&serde_json::Value::Null)
                }
            };
            let show_toolbar = settings.show_toolbar;
            let theme_mode = settings.theme_mode;
            let active = settings.active;

            // The page-load handler needs preferences as soon as it runs.
            let settings = Arc::new(Mutex::new(settings));
            app.manage(SettingsWriter::start(settings_file, settings.clone())?);
            app.manage(settings);
            app.manage(reading_list::load(app.handle()));
            apply_theme(app.handle(), theme_mode);

            // Create the remembered (or default) site's window first, reopening
            // the page that site was last left on.
            let resume = resume_url(app.handle(), active)
                .unwrap_or_else(|| active.home_url().parse().expect("valid site URL"));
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
            if state.active != site {
                state.active = site;
                let _ = save_settings(app, &mut state);
            }
            drop(state);
            sync_site_menu(app, site);
        })
        .build(tauri::generate_context!())
        .expect("error while running LinuxDo desktop application");

    let _data_lock = match app.path().app_data_dir() {
        Ok(directory) => match lock_app_data(&directory) {
            Ok(lock) => Some(lock),
            Err(error) => {
                eprintln!(
                    "Could not lock LinuxDo data directory {}: {error}",
                    directory.display()
                );
                return;
            }
        },
        Err(_) => None,
    };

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
            let remaining = Site::all()
                .into_iter()
                .filter_map(|site| app.get_webview_window(site.label()))
                .count();
            if remaining == 0 {
                app.exit(0);
            }
        }
        _ => {}
    });
}

const EXIT_CAPTURE_RUNNING: u8 = 1;
const EXIT_CAPTURE_COMPLETE: u8 = 2;
static EXIT_CAPTURE: AtomicU8 = AtomicU8::new(0);

fn capture_reading_before_exit(app: &AppHandle, code: i32) {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Snapshot {
        url: String,
        scroll_y: Option<u32>,
        revision: u64,
    }

    let (send, receive) = std::sync::mpsc::channel();
    for site in Site::all() {
        let Some(window) = app.get_webview_window(site.label()) else {
            continue;
        };
        let send = send.clone();
        let _ = window.eval_with_callback(
            "window.__linuxdo_desktop_capture_reading?.() ?? null",
            move |result| {
                let snapshot = serde_json::from_str::<Snapshot>(&result).ok();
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
                    site.label(),
                    &snapshot.url,
                    snapshot.scroll_y,
                    snapshot.revision,
                );
            }
        }
        EXIT_CAPTURE.store(EXIT_CAPTURE_COMPLETE, Ordering::Release);
        app.exit(code);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
        }));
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
            assert_eq!(Site::from_persisted(site.persist_key()), Some(site));
            assert_eq!(Site::from_label(site.label()), Some(site));
        }
        assert_eq!(Site::from_persisted("linuxdo"), Some(Site::LinuxDo));
        assert_eq!(Site::from_persisted("juejin"), Some(Site::Juejin));
        assert_eq!(Site::from_persisted("unknown"), None);
    }

    #[test]
    fn site_roots_reveal_only_but_deep_links_navigate() {
        for url in [
            "https://juejin.cn/",
            "https://linux.do/",
            "https://www.nodeseek.com/",
            "https://v2ex.com/",
        ] {
            assert!(
                deep_navigation_url(&url.parse().unwrap()).is_none(),
                "site root should reveal without navigating: {url}"
            );
        }
        for url in [
            "https://linux.do/?page=2",
            "https://linux.do/#latest",
            "https://juejin.cn/post/7360000000000000000",
            "https://linux.do/t/topic/123/5",
            "https://v2ex.com/t/1092000",
            "https://www.nodeseek.com/post-1280000-1",
            "https://segmentfault.com/q/1010000000000000",
        ] {
            assert!(
                deep_navigation_url(&url.parse().unwrap()).is_some(),
                "deep link should navigate the target window: {url}"
            );
        }
    }

    #[test]
    fn newer_reading_snapshots_win_across_routes_and_on_exit() {
        let mut state = settings_from_json(&serde_json::Value::Null);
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
