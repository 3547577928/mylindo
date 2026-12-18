//! Real Tauri/WKWebView integration tests for the navigation shell.
//!
//! This is a separate executable so AppKit and WKWebView always run on the
//! process main thread. It uses no mocked IPC and never contacts the public
//! internet: three HTTP servers on ephemeral loopback ports provide two
//! supported-site origins and one third-party origin.

#![allow(dead_code)] // Path-imported production modules are intentionally partial.

use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicI32, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use tauri::{
    webview::{NewWindowResponse, PageLoadEvent, WebviewWindowBuilder},
    AppHandle, Manager, Url, WebviewUrl, WebviewWindow,
};

// Compile the application's actual history implementation and site metadata
// into this harness. The small adapters below replace only settings/window
// dependencies that are unrelated to the behavior under test.
#[path = "../../src-tauri/src/navigation.rs"]
mod navigation;
#[path = "../../src-tauri/src/site.rs"]
mod site;

use site::Site;

const A: Site = Site::Custom(901);
const B: Site = Site::Custom(902);
const STEP_TIMEOUT: Duration = Duration::from_secs(12);
static EXIT_CODE: AtomicI32 = AtomicI32::new(2);

struct HarnessConfig {
    a_origin: Url,
    b_origin: Url,
    third_origin: Url,
    requests: Arc<Mutex<Vec<String>>>,
}

impl HarnessConfig {
    fn origin(&self, site: Site) -> &Url {
        match site {
            A => &self.a_origin,
            B => &self.b_origin,
            _ => panic!("unknown harness site"),
        }
    }

    fn url(&self, site: Site, path: &str) -> Url {
        self.origin(site).join(path).expect("valid harness URL")
    }
}

#[derive(Default)]
struct HarnessState {
    active: Option<Site>,
    preloading: BTreeSet<Site>,
    decisions: Vec<String>,
}

// Adapter required by the production navigation.rs module. Unlike the
// production HTTPS catalog, tests intentionally classify loopback origins.
mod site_settings {
    use super::*;

    pub(crate) fn locate(app: &AppHandle, url: &Url) -> Option<Site> {
        let config = app.state::<HarnessConfig>();
        [A, B].into_iter().find(|&site| {
            url.origin().ascii_serialization() == config.origin(site).origin().ascii_serialization()
        })
    }
}

fn sync_settings_warning(_window: &WebviewWindow) {}

// Adapter required by production navigation.rs's switch_site command.
mod windows {
    use super::*;

    pub(crate) fn reveal_site_window(
        app: &AppHandle,
        site: Site,
        url: Option<Url>,
    ) -> tauri::Result<()> {
        super::reveal_site_window(app, site, url)
    }

    pub(crate) fn refresh_window_site_options(_window: &WebviewWindow) {}

    pub(crate) fn finish_preloading(app: &AppHandle, site: Site) -> bool {
        app.state::<Mutex<HarnessState>>()
            .lock()
            .unwrap()
            .preloading
            .remove(&site)
    }
}

fn main() {
    if !cfg!(target_os = "macos") {
        eprintln!("This harness currently requires macOS/WKWebView.");
        std::process::exit(2);
    }

    let servers = TestServers::start();
    println!(
        "Harness origins: A={} B={} third={}",
        servers.config.a_origin, servers.config.b_origin, servers.config.third_origin
    );
    let config = servers.config;
    let initial_a = config.url(A, "/a/home");
    let initial_b = config.url(B, "/b/home");

    let app = tauri::Builder::default()
        .manage(config)
        .manage(Mutex::new(HarnessState {
            active: Some(A),
            ..HarnessState::default()
        }))
        .setup(move |app| {
            let a = build_site_window(app.handle(), A, initial_a.clone(), true)?;
            a.set_focus()?;
            build_site_window(app.handle(), B, initial_b.clone(), false)?;

            let ui = Ui {
                app: app.handle().clone(),
            };
            thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe({
                    let ui = ui.clone();
                    move || run_tests(&ui)
                }))
                .map_err(|_| "test thread panicked".to_owned())
                .and_then(|result| result);
                let code = match &result {
                    Ok(()) => 0,
                    Err(error) => {
                        eprintln!("[FAIL] harness aborted: {error}");
                        1
                    }
                };
                EXIT_CODE.store(code, Ordering::Release);
                let app = ui.app.clone();
                let _ = ui.app.run_on_main_thread(move || app.exit(code));
            });

            // A broken navigation delegate must produce a finite test run.
            let watchdog = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(120)).await;
                eprintln!("[FAIL] global watchdog expired after 120 seconds");
                EXIT_CODE.store(2, Ordering::Release);
                watchdog.exit(2);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("build WebView integration harness");

    app.run(|_, _| {});
    std::process::exit(EXIT_CODE.load(Ordering::Acquire));
}

fn build_site_window(
    app: &AppHandle,
    site: Site,
    initial: Url,
    visible: bool,
) -> tauri::Result<WebviewWindow> {
    let navigation_app = app.clone();
    let new_window_app = app.clone();
    let initialization = capability_script(app, site, false);
    WebviewWindowBuilder::new(app, site.label(), WebviewUrl::External(initial))
        .title(format!("WebView test {}", site.label()))
        .inner_size(900.0, 650.0)
        .position(60.0, 60.0)
        .visible(visible)
        .focused(false)
        .incognito(true)
        .initialization_script(initialization)
        .on_page_load(move |window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                let script = capability_script(window.app_handle(), site, true);
                let _ = window.eval(script);
            }
        })
        .on_navigation(move |target| {
            let Some(target_site) = site_settings::locate(&navigation_app, target) else {
                record_decision(
                    &navigation_app,
                    format!("allow-third-party {} {}", site.label(), target),
                );
                return true;
            };
            if target_site == site {
                record_decision(
                    &navigation_app,
                    format!("allow-same-site {} {}", site.label(), target),
                );
                return true;
            }
            if is_preloading(&navigation_app, site) {
                record_decision(
                    &navigation_app,
                    format!("block-preloading {} {}", site.label(), target),
                );
                return false;
            }
            if !is_active_site_window(&navigation_app, site) {
                record_decision(
                    &navigation_app,
                    format!("block-background {} {}", site.label(), target),
                );
                return false;
            }

            record_decision(
                &navigation_app,
                format!("route-top-level {} {}", site.label(), target),
            );
            let url = target.clone();
            let app = navigation_app.clone();
            // Match the application: return from the native policy delegate
            // before hiding the source window or navigating the destination.
            tauri::async_runtime::spawn(async move {
                let ui_app = app.clone();
                if let Err(error) = app.run_on_main_thread(move || {
                    if !is_active_site_window(&ui_app, site) {
                        return;
                    }
                    if let Err(error) = reveal_site_window(&ui_app, target_site, Some(url)) {
                        eprintln!("Could not switch harness site: {error}");
                    }
                }) {
                    eprintln!("Could not schedule harness site switch: {error}");
                }
            });
            false
        })
        .on_new_window(move |url, _features| {
            if is_preloading(&new_window_app, site) || !is_active_site_window(&new_window_app, site)
            {
                return NewWindowResponse::Deny;
            }
            record_decision(
                &new_window_app,
                format!("new-window {} {}", site.label(), url),
            );
            let app = new_window_app.clone();
            tauri::async_runtime::spawn(async move {
                let ui_app = app.clone();
                let _ = app.run_on_main_thread(move || route_new_window(&ui_app, site, url));
            });
            NewWindowResponse::Deny
        })
        .build()
}

fn route_new_window(app: &AppHandle, source: Site, url: Url) {
    if !is_active_site_window(app, source) {
        return;
    }
    let Some(target) = site_settings::locate(app, &url) else {
        // Do not open the user's real browser during unattended tests.
        record_decision(app, format!("external-browser-sink {url}"));
        return;
    };
    if target == source {
        if let Some(window) = app.get_webview_window(&source.label()) {
            let _ = window.navigate(url);
        }
    } else if let Err(error) = reveal_site_window(app, target, Some(url)) {
        eprintln!("Could not route harness new window: {error}");
    }
}

fn reveal_site_window(app: &AppHandle, target: Site, url: Option<Url>) -> tauri::Result<()> {
    if let Some(incoming) = app.get_webview_window(&target.label()) {
        if let Some(url) = url {
            if incoming.url().ok().as_ref() != Some(&url) {
                incoming.navigate(url)?;
            }
        }
        incoming.show()?;
        incoming.set_focus()?;
    } else {
        let home = app.state::<HarnessConfig>().url(target, "/");
        let incoming = build_site_window(app, target, url.unwrap_or(home), true)?;
        incoming.set_focus()?;
    }
    for site in [A, B] {
        if site != target {
            if let Some(window) = app.get_webview_window(&site.label()) {
                window.hide()?;
            }
        }
    }
    app.state::<Mutex<HarnessState>>().lock().unwrap().active = Some(target);
    app.state::<Mutex<HarnessState>>()
        .lock()
        .unwrap()
        .preloading
        .remove(&target);
    Ok(())
}

fn is_preloading(app: &AppHandle, site: Site) -> bool {
    app.state::<Mutex<HarnessState>>()
        .lock()
        .unwrap()
        .preloading
        .contains(&site)
}

fn is_active_site_window(app: &AppHandle, site: Site) -> bool {
    app.state::<Mutex<HarnessState>>().lock().unwrap().active == Some(site)
        && app
            .get_webview_window(&site.label())
            .is_some_and(|window| window.is_visible().unwrap_or(false))
}

fn record_decision(app: &AppHandle, decision: String) {
    println!("  decision: {decision}");
    app.state::<Mutex<HarnessState>>()
        .lock()
        .unwrap()
        .decisions
        .push(decision);
}

/// Mirror the application's capability boundary on arbitrary main-frame
/// documents. Site-only data is never installed on third-party pages.
fn capability_script(app: &AppHandle, site: Site, synced: bool) -> String {
    let config = app.state::<HarnessConfig>();
    let origins =
        serde_json::to_string(&[config.origin(site).origin().ascii_serialization()]).unwrap();
    let home = serde_json::to_string(config.origin(site).as_str()).unwrap();
    format!(
        "window.__linuxdo_desktop_site_page = {origins}.includes(location.origin);\n\
         if (window.__linuxdo_desktop_site_page) {{\n\
           window.__linuxdo_desktop_site = {home};\n\
           window.__linuxdo_desktop_site_options = ['A', 'B'];\n\
           window.__linuxdo_desktop_opened_sites = ['A', 'B'];\n\
           window.__linuxdo_desktop_initial_scroll_url = location.href;\n\
         }} else {{\n\
           delete window.__linuxdo_desktop_site;\n\
           delete window.__linuxdo_desktop_site_options;\n\
           delete window.__linuxdo_desktop_opened_sites;\n\
           delete window.__linuxdo_desktop_initial_scroll_url;\n\
         }}\n\
         window.__harness_capabilities_synced = {synced};"
    )
}

#[derive(Clone)]
struct Ui {
    app: AppHandle,
}

impl Ui {
    fn window(&self, site: Site) -> Result<WebviewWindow, String> {
        self.app
            .get_webview_window(&site.label())
            .ok_or_else(|| format!("missing window {}", site.label()))
    }

    fn main<T>(
        &self,
        operation: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String>
    where
        T: Send + 'static,
    {
        let (send, receive) = std::sync::mpsc::channel();
        self.app
            .run_on_main_thread(move || {
                let _ = send.send(operation());
            })
            .map_err(|error| error.to_string())?;
        receive
            .recv_timeout(STEP_TIMEOUT)
            .map_err(|error| format!("main-thread operation timed out: {error}"))?
    }

    fn navigate(&self, site: Site, url: Url) -> Result<(), String> {
        let window = self.window(site)?;
        self.main(move || window.navigate(url).map_err(|error| error.to_string()))
    }

    fn history(&self, site: Site, forward: bool) -> Result<(), String> {
        let window = self.window(site)?;
        self.main(move || {
            // This is the production function, not a test-side reimplementation.
            navigation::step_history(&window, forward).map_err(|error| error.to_string())
        })
    }

    fn reveal(&self, site: Site, url: Option<Url>) -> Result<(), String> {
        let app = self.app.clone();
        self.main(move || reveal_site_window(&app, site, url).map_err(|error| error.to_string()))
    }

    fn set_preloading(&self, site: Site, enabled: bool) -> Result<(), String> {
        let app = self.app.clone();
        self.main(move || {
            let state = app.state::<Mutex<HarnessState>>();
            let mut state = state.lock().unwrap();
            if enabled {
                state.preloading.insert(site);
            } else {
                state.preloading.remove(&site);
            }
            Ok(())
        })
    }

    fn eval(&self, site: Site, script: impl Into<String>) -> Result<serde_json::Value, String> {
        let window = self.window(site)?;
        let script = script.into();
        let callback_script = script.clone();
        let (send, receive) = std::sync::mpsc::channel();
        self.app
            .run_on_main_thread(move || {
                let _ = window.eval_with_callback(&callback_script, move |result| {
                    let _ = send.send(result);
                });
            })
            .map_err(|error| error.to_string())?;
        let result = receive
            .recv_timeout(STEP_TIMEOUT)
            .map_err(|error| format!("JavaScript evaluation timed out: {error}"))?;
        serde_json::from_str(&result).map_err(|error| {
            format!("invalid JavaScript result {result:?} for {script:?}: {error}")
        })
    }

    fn wait_value(
        &self,
        site: Site,
        expression: &str,
        expected: serde_json::Value,
    ) -> Result<(), String> {
        let deadline = Instant::now() + STEP_TIMEOUT;
        let last = loop {
            let value = match self.eval(site, expression) {
                Ok(value) if value == expected => return Ok(()),
                Ok(value) => value,
                Err(error) => serde_json::Value::String(error),
            };
            if Instant::now() >= deadline {
                break value;
            }
            thread::sleep(Duration::from_millis(50));
        };
        Err(format!(
            "waiting for {expression} == {expected} timed out; last={last:?}"
        ))
    }

    fn wait_url(&self, site: Site, expected: &Url) -> Result<(), String> {
        self.wait_value(
            site,
            "location.href",
            serde_json::Value::String(expected.as_str().to_owned()),
        )
    }

    fn wait_decision(&self, needle: &str) -> Result<(), String> {
        let deadline = Instant::now() + STEP_TIMEOUT;
        loop {
            if self
                .app
                .state::<Mutex<HarnessState>>()
                .lock()
                .unwrap()
                .decisions
                .iter()
                .any(|decision| decision.contains(needle))
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "waiting for navigation decision {needle:?} timed out"
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn decisions_containing(&self, needle: &str) -> Vec<String> {
        self.app
            .state::<Mutex<HarnessState>>()
            .lock()
            .unwrap()
            .decisions
            .iter()
            .filter(|decision| decision.contains(needle))
            .cloned()
            .collect()
    }

    fn assert_active(&self, active: Site, hidden: Site) -> Result<(), String> {
        let app = self.app.clone();
        self.main(move || {
            let actual = app.state::<Mutex<HarnessState>>().lock().unwrap().active;
            check(
                actual == Some(active),
                format!("active state is {actual:?}"),
            )?;
            let shown = app
                .get_webview_window(&active.label())
                .unwrap()
                .is_visible()
                .map_err(|error| error.to_string())?;
            let other_hidden = !app
                .get_webview_window(&hidden.label())
                .unwrap()
                .is_visible()
                .map_err(|error| error.to_string())?;
            check(
                shown && other_hidden,
                format!(
                    "visibility mismatch: {active:?} shown={shown}, other hidden={other_hidden}"
                ),
            )
        })
    }

    fn request_count(&self, needle: &str) -> usize {
        self.app
            .state::<HarnessConfig>()
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.contains(needle))
            .count()
    }
}

fn run_tests(ui: &Ui) -> Result<(), String> {
    let tests: [(&str, fn(&Ui) -> Result<(), String>); 9] = [
        ("real WKWebView boots only from loopback", test_bootstrap),
        (
            "SPA pushState/back/forward uses adjacent entries",
            test_spa_history,
        ),
        (
            "cross-site iframe loads without top-level routing",
            test_iframe,
        ),
        (
            "foreground cross-site navigation switches windows",
            test_foreground_route,
        ),
        (
            "hidden supported-site navigation is blocked",
            test_background_supported,
        ),
        (
            "hidden third-party navigation cannot steal focus",
            test_background_third_party,
        ),
        (
            "third-party top-level pages lose site capabilities",
            test_third_party_capabilities,
        ),
        (
            "preloading cross-site navigation never commits",
            test_preloading,
        ),
        (
            "target=_blank routes without creating app windows",
            test_new_windows,
        ),
    ];
    let mut failures = 0;
    for (name, test) in tests {
        println!("[RUN ] {name}");
        match test(ui) {
            Ok(()) => println!("[PASS] {name}"),
            Err(error) => {
                failures += 1;
                eprintln!("[FAIL] {name}: {error}");
            }
        }
    }
    println!(
        "WebView integration summary: {} passed, {} failed, {} total",
        tests.len() - failures,
        failures,
        tests.len()
    );
    if failures == 0 {
        Ok(())
    } else {
        Err(format!("{failures} integration test(s) failed"))
    }
}

fn test_bootstrap(ui: &Ui) -> Result<(), String> {
    ui.wait_value(
        A,
        "document.readyState",
        serde_json::Value::String("complete".into()),
    )?;
    ui.wait_value(A, "window.__harness_capabilities_synced", true.into())?;
    ui.wait_value(B, "window.__harness_capabilities_synced", true.into())?;
    ui.wait_url(A, &test_url(ui, A, "/a/home"))?;
    ui.wait_url(B, &test_url(ui, B, "/b/home"))?;
    let agent = ui.eval(A, "navigator.userAgent")?;
    let agent = agent.as_str().ok_or("user agent was not a string")?;
    check(
        agent.contains("AppleWebKit"),
        format!("unexpected WebView user agent: {agent}"),
    )?;
    ui.wait_value(A, "window.webkit?.messageHandlers != null", true.into())?;
    println!("  WKWebView user agent: {agent}");
    ui.assert_active(A, B)
}

fn test_spa_history(ui: &Ui) -> Result<(), String> {
    ui.reveal(A, None)?;
    let spa = test_url(ui, A, "/a/spa");
    let list = test_url(ui, A, "/a/list");
    let topic = test_url(ui, A, "/a/topic/1");
    let next = test_url(ui, A, "/a/topic/2");
    ui.navigate(A, spa.clone())?;
    ui.wait_url(A, &spa)?;
    ui.eval(
        A,
        "history.pushState({}, '', '/a/list'); history.pushState({}, '', '/a/topic/1'); location.href",
    )?;
    ui.wait_url(A, &topic)?;

    ui.history(A, false)?;
    ui.wait_url(A, &list)?;
    ui.history(A, false)?;
    ui.wait_url(A, &spa)?;
    ui.history(A, true)?;
    ui.wait_url(A, &list)?;
    ui.history(A, true)?;
    ui.wait_url(A, &topic)?;

    // Regression: a back requested immediately after a JS-created entry must
    // not skip over the previous SPA route.
    ui.eval(A, "history.pushState({}, '', '/a/topic/2'); location.href")?;
    ui.wait_url(A, &next)?;
    ui.history(A, false)?;
    ui.wait_url(A, &topic)?;
    ui.history(A, true)?;
    ui.wait_url(A, &next)
}

fn test_iframe(ui: &Ui) -> Result<(), String> {
    ui.reveal(A, None)?;
    let host = test_url(ui, A, "/a/frame-host");
    ui.navigate(A, host.clone())?;
    ui.wait_url(A, &host)?;
    ui.wait_value(A, "window.__frameLoads", 1.into())?;
    check(
        ui.request_count("B /b/frame-child") == 1,
        "site B iframe document was not requested exactly once",
    )?;
    check(
        ui.decisions_containing("/b/frame-child").is_empty(),
        format!(
            "iframe escaped the Wry main-frame filter: {:?}",
            ui.decisions_containing("/b/frame-child")
        ),
    )?;
    ui.assert_active(A, B)?;
    ui.wait_url(B, &test_url(ui, B, "/b/home"))
}

fn test_foreground_route(ui: &Ui) -> Result<(), String> {
    ui.reveal(A, None)?;
    let target = test_url(ui, B, "/b/from-top");
    ui.navigate(A, target.clone())?;
    ui.wait_decision(&format!("route-top-level {} {target}", A.label()))?;
    ui.wait_url(B, &target)?;
    ui.assert_active(B, A)
}

fn test_background_supported(ui: &Ui) -> Result<(), String> {
    ui.assert_active(B, A)?;
    let old_a = test_url(ui, A, "/a/frame-host");
    let old_b = test_url(ui, B, "/b/from-top");
    let blocked = test_url(ui, B, "/b/background-target");
    ui.navigate(A, blocked.clone())?;
    ui.wait_decision(&format!("block-background {} {blocked}", A.label()))?;
    ui.wait_url(A, &old_a)?;
    ui.wait_url(B, &old_b)?;
    ui.assert_active(B, A)
}

fn test_background_third_party(ui: &Ui) -> Result<(), String> {
    ui.assert_active(B, A)?;
    let target = third_url(ui, "/third/background");
    ui.navigate(A, target.clone())?;
    ui.wait_decision(&format!("allow-third-party {} {target}", A.label()))?;
    ui.wait_url(A, &target)?;
    ui.assert_active(B, A)
}

fn test_third_party_capabilities(ui: &Ui) -> Result<(), String> {
    ui.reveal(B, None)?;
    let third = third_url(ui, "/third/start");
    ui.navigate(B, third.clone())?;
    ui.wait_url(B, &third)?;
    ui.wait_value(B, "window.__harness_capabilities_synced", true.into())?;
    let actual = ui.eval(
        B,
        "({sitePage: window.__linuxdo_desktop_site_page, site: typeof window.__linuxdo_desktop_site, options: typeof window.__linuxdo_desktop_site_options, opened: typeof window.__linuxdo_desktop_opened_sites, scroll: typeof window.__linuxdo_desktop_initial_scroll_url})",
    )?;
    check(
        actual
            == serde_json::json!({
                "sitePage": false,
                "site": "undefined",
                "options": "undefined",
                "opened": "undefined",
                "scroll": "undefined"
            }),
        format!("third-party capabilities were not removed: {actual}"),
    )?;

    let returned = test_url(ui, B, "/b/returned");
    ui.navigate(B, returned.clone())?;
    ui.wait_url(B, &returned)?;
    ui.wait_value(B, "window.__harness_capabilities_synced", true.into())?;
    ui.wait_value(B, "window.__linuxdo_desktop_site_page", true.into())?;
    let home = ui.eval(B, "window.__linuxdo_desktop_site")?;
    check(
        home.as_str() == Some(ui.app.state::<HarnessConfig>().b_origin.as_str()),
        format!("site capabilities did not return: {home}"),
    )
}

fn test_preloading(ui: &Ui) -> Result<(), String> {
    ui.assert_active(B, A)?;
    let original = third_url(ui, "/third/background");
    let target = test_url(ui, B, "/b/preloading-target");
    ui.set_preloading(A, true)?;
    ui.navigate(A, target.clone())?;
    let decision = ui.wait_decision(&format!("block-preloading {} {target}", A.label()));
    ui.set_preloading(A, false)?;
    decision?;
    ui.wait_url(A, &original)?;
    ui.assert_active(B, A)
}

fn test_new_windows(ui: &Ui) -> Result<(), String> {
    ui.reveal(B, None)?;
    let same = test_url(ui, B, "/b/blank-target");
    ui.eval(
        B,
        "(() => { const a = document.createElement('a'); a.target = '_blank'; a.href = '/b/blank-target'; document.body.append(a); a.click(); return true; })()",
    )?;
    ui.wait_decision(&format!("new-window {} {same}", B.label()))?;
    ui.wait_url(B, &same)?;

    let cross = test_url(ui, A, "/a/blank-cross");
    ui.eval(
        B,
        format!(
            "(() => {{ const a = document.createElement('a'); a.target = '_blank'; a.href = {}; document.body.append(a); a.click(); return true; }})()",
            serde_json::to_string(cross.as_str()).unwrap()
        ),
    )?;
    // WKWebView reports a cross-site target=_blank to the top-level policy
    // delegate first (targetFrame is nil), so it is intentionally routed there
    // rather than reaching createWebView's new-window callback.
    ui.wait_decision(&format!("route-top-level {} {cross}", B.label()))?;
    ui.wait_url(A, &cross)?;
    ui.assert_active(A, B)?;
    let app = ui.app.clone();
    ui.main(move || {
        let count = app.webview_windows().len();
        check(
            count == 2,
            format!("target=_blank created a window: count={count}"),
        )
    })
}

fn test_url(ui: &Ui, site: Site, path: &str) -> Url {
    ui.app.state::<HarnessConfig>().url(site, path)
}

fn third_url(ui: &Ui, path: &str) -> Url {
    ui.app
        .state::<HarnessConfig>()
        .third_origin
        .join(path)
        .unwrap()
}

fn check(condition: bool, message: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

struct TestServers {
    config: HarnessConfig,
}

impl TestServers {
    fn start() -> Self {
        let a = TcpListener::bind("127.0.0.1:0").expect("bind site A server");
        let b = TcpListener::bind("127.0.0.1:0").expect("bind site B server");
        let third = TcpListener::bind("127.0.0.1:0").expect("bind third-party server");
        let origin = |listener: &TcpListener| {
            Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap()
        };
        let requests = Arc::new(Mutex::new(Vec::new()));
        let config = HarnessConfig {
            a_origin: origin(&a),
            b_origin: origin(&b),
            third_origin: origin(&third),
            requests: requests.clone(),
        };
        let b_origin = config.b_origin.as_str().to_owned();
        for (listener, name) in [(a, "A"), (b, "B"), (third, "THIRD")] {
            let requests = requests.clone();
            let b_origin = b_origin.clone();
            thread::spawn(move || serve(listener, name, &b_origin, requests));
        }
        Self { config }
    }
}

fn serve(
    listener: TcpListener,
    name: &'static str,
    b_origin: &str,
    requests: Arc<Mutex<Vec<String>>>,
) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let requests = requests.clone();
        let b_origin = b_origin.to_owned();
        thread::spawn(move || {
            if let Err(error) = respond(stream, name, &b_origin, requests) {
                eprintln!("local HTTP {name} connection failed: {error}");
            }
        });
    }
}

fn respond(
    mut stream: TcpStream,
    name: &'static str,
    b_origin: &str,
    requests: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if let Err(error) = reader.read_line(&mut request_line) {
        if error.kind() == std::io::ErrorKind::WouldBlock && request_line.is_empty() {
            return Ok(()); // WebKit may open a speculative connection without a request.
        }
        return Err(error);
    }
    loop {
        let mut header = String::new();
        reader.read_line(&mut header)?;
        if header == "\r\n" || header == "\n" || header.is_empty() {
            break;
        }
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .split('?')
        .next()
        .unwrap_or("/")
        .to_owned();
    requests.lock().unwrap().push(format!("{name} {path}"));

    let body = if path == "/a/frame-host" {
        format!(
            "<!doctype html><script>window.__frameLoads=0</script><body><h1>frame host</h1><iframe src=\"{b_origin}b/frame-child\" onload=\"window.__frameLoads++\"></iframe></body>"
        )
    } else {
        format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>{name} {path}</title></head><body data-server=\"{name}\" data-path=\"{path}\"><h1>{name} {path}</h1><script>window.__testDocument={{server:{name:?},path:{path:?}}};</script></body></html>"
        )
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}
