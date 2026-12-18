use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use tauri::{async_runtime, AppHandle, Manager, Url, WebviewWindow};

use crate::{site_settings, sync_settings_warning, Site};

#[tauri::command]
pub(super) async fn switch_site(app: AppHandle, url: Url) -> Result<(), String> {
    let ui = app.clone();
    let (send, receive) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let result = site_settings::locate(&ui, &url)
            .ok_or_else(|| "该站点不可用".to_owned())
            .and_then(|site| {
                crate::windows::reveal_site_window(&ui, site, None)
                    .map_err(|error| error.to_string())
            });
        let _ = send.send(result);
    })
    .map_err(|error| error.to_string())?;
    receive.await.map_err(|_| "窗口未响应".to_owned())?
}

#[tauri::command]
pub(super) fn navigate_history(window: WebviewWindow, forward: bool) -> Result<(), String> {
    step_history(&window, forward).map_err(|error| error.to_string())
}

pub(super) fn step_history(window: &WebviewWindow, forward: bool) -> tauri::Result<()> {
    // Use HTML session-history semantics on every platform. WKWebView's native
    // backItem/forwardItem can skip several JS-created entries that have no
    // recent user gesture, which is wrong for SPA routes.
    window.eval(if forward {
        "window.history.forward();"
    } else {
        "window.history.back();"
    })
}

pub(super) fn sync_history_controls(window: &WebviewWindow) {
    // Native WKWebView availability uses the same filtered history as backItem.
    // Read the page's session history instead; without the Navigation API it is
    // safer to leave the controls enabled than to hide valid SPA entries.
    let _ = window.eval(
        "(() => { \
           const navigation = window.navigation; \
           window.__linuxdo_desktop_history_controls?.( \
             navigation ? navigation.canGoBack : true, \
             navigation ? navigation.canGoForward : true \
           ); \
         })();",
    );
}

#[tauri::command]
pub(super) fn refresh_site_controls(window: WebviewWindow, restored: Option<bool>) {
    let site = Site::from_label(window.label());
    if site.is_some()
        && window
            .url()
            .ok()
            .as_ref()
            .and_then(|url| site_settings::locate(window.app_handle(), url))
            == site
    {
        if restored == Some(true) {
            crate::windows::refresh_window_site_options(&window);
        }
        sync_history_controls(&window);
        sync_settings_warning(&window);
    }
}

#[derive(Default)]
pub(super) struct LoadWatch(Mutex<LoadWatchState>);

#[derive(Default)]
struct LoadWatchState {
    generation: usize,
    task: Option<async_runtime::JoinHandle<()>>,
}

impl LoadWatchState {
    fn invalidate(&mut self) {
        self.generation += 1;
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl LoadWatch {
    pub(super) fn start(self: &Arc<Self>, window: &WebviewWindow, title: String, initial: bool) {
        let mut state = self.0.lock().unwrap();
        // The platform may already have delivered Started before build returned.
        if initial && state.generation != 0 {
            return;
        }
        state.invalidate();
        let generation = state.generation;
        let watch = Arc::downgrade(self);
        let window = window.clone();
        let app = window.app_handle().clone();
        state.task = Some(async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(12)).await;
            let _ = app.run_on_main_thread(move || {
                let Some(watch) = watch.upgrade() else {
                    return;
                };
                {
                    let mut state = watch.0.lock().unwrap();
                    // A previous timer may already have queued its UI callback.
                    if state.generation != generation {
                        return;
                    }
                    state.task = None;
                }
                if let Some(site) = Site::from_label(window.label()) {
                    let timed_out_preload =
                        crate::windows::finish_preloading(window.app_handle(), site);
                    if timed_out_preload && !window.is_visible().unwrap_or(false) {
                        // An unresponsive page cannot answer the capture callback.
                        // It is safe to discard only this still-hidden preload.
                        let _ = window.destroy();
                    }
                }
                let _ = window.set_title(&format!(
                    "{} · 加载超时，请通过「显示」重试或打开站点首页",
                    title
                ));
                let _ = window.eval(
                    "window.__linuxdo_desktop_notice?.('load', '页面仍未加载完成。可通过「显示」重试或打开站点首页，也可通过「站点」切换。');"
                );
            });
        }));
    }

    pub(super) fn finish(&self) {
        self.0.lock().unwrap().invalidate();
    }
}
