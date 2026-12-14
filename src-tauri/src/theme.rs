//! Appearance: theme preference, window background and per-window sync.
use tauri::{window::Color, AppHandle, Manager, Theme, WebviewWindow};

#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication, NSView,
    NSWindow,
};

use crate::{menu::sync_theme_menu, site_settings, SharedState};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ThemeMode {
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub(crate) fn persist_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub(crate) fn from_persisted(key: &str) -> Self {
        match key {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub(crate) fn tauri_theme(self) -> Option<Theme> {
        match self {
            Self::System => None,
            Self::Light => Some(Theme::Light),
            Self::Dark => Some(Theme::Dark),
        }
    }

    pub(crate) fn is_dark(self, system_dark: bool, page_dark: bool) -> bool {
        match self {
            Self::System => system_dark || page_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

/// Persist the preference and repaint every open site window.
pub(crate) fn select_theme_mode(app: &AppHandle, mode: ThemeMode) -> Result<(), String> {
    let state = app
        .try_state::<SharedState>()
        .ok_or_else(|| "app state missing".to_owned())?;
    let mut state = state
        .lock()
        .map_err(|_| "app state unavailable".to_owned())?;
    state.theme_mode = mode;
    let _ = crate::save_settings(app, &mut state);
    drop(state);
    apply_theme(app, mode);
    Ok(())
}

pub(crate) fn window_background(dark: bool) -> Color {
    if dark {
        // 深色背景与 linux.do 暗色主题的深灰页面保持一致，避免纯黑与窗口边框割裂
        Color(26, 26, 26, 255)
    } else {
        Color(255, 255, 255, 255)
    }
}

pub(crate) fn sync_window_theme(window: &WebviewWindow, mode: ThemeMode, page_dark: bool) {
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

pub(crate) fn apply_theme(app: &AppHandle, mode: ThemeMode) {
    app.set_theme(mode.tauri_theme());
    sync_theme_menu(app, mode);
    let dark_pages = app
        .state::<SharedState>()
        .lock()
        .unwrap()
        .dark_pages
        .clone();
    for site in site_settings::all(app) {
        let Some(window) = app.get_webview_window(&site.label()) else {
            continue;
        };
        sync_window_theme(&window, mode, dark_pages.contains(&site));
    }
}
