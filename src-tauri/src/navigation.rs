use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[cfg(target_os = "macos")]
use objc2_web_kit::WKWebView;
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

pub(super) fn sync_history_controls(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let target = window.clone();
        let _ = window.with_webview(move |platform| {
            // Tauri supplies a live WKWebView on the main thread.
            let view = unsafe { &*platform.inner().cast::<WKWebView>() };
            let (back, forward) = unsafe { (view.canGoBack(), view.canGoForward()) };
            let _ = target.eval(format!(
                "window.__linuxdo_desktop_history_controls?.({back}, {forward});"
            ));
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = window;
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
