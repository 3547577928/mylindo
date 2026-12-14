//! Native menu bar construction and dispatch.
use std::sync::Mutex;

use tauri::{
    menu::{CheckMenuItem, MenuBuilder, MenuItem, SubmenuBuilder},
    AppHandle, Manager, Wry,
};

use crate::{
    apply_toolbar_visibility,
    browser::{is_web_url, launch_browser, open_in_browser},
    current_site_window,
    navigation::step_history,
    reading_list, resume_url, save_settings, site_settings,
    theme::{select_theme_mode, ThemeMode},
    windows::reveal_site_window,
    SharedState, Site,
};

/// Menu check items kept synchronized with `AppState.active` and `AppState.theme_mode`.
pub(crate) struct MenuState {
    pub(crate) theme_items: [(ThemeMode, CheckMenuItem<Wry>); 3],
    pub(crate) site_items: Vec<(Site, CheckMenuItem<Wry>)>,
    pub(crate) compact_toolbar: CheckMenuItem<Wry>,
}

pub(crate) fn sync_theme_menu(app: &AppHandle, mode: ThemeMode) {
    if let Some(menu) = app.try_state::<Mutex<MenuState>>() {
        for (item_mode, item) in &menu.lock().unwrap().theme_items {
            let _ = item.set_checked(*item_mode == mode);
        }
    }
}

pub(crate) fn sync_site_menu(app: &AppHandle, active: Site) {
    if let Some(menu) = app.try_state::<Mutex<MenuState>>() {
        for (site, item) in &menu.lock().unwrap().site_items {
            let _ = item.set_checked(*site == active);
        }
    }
}

pub(crate) fn build_app_menu(
    app: &AppHandle,
    active: Site,
    theme_mode: ThemeMode,
) -> tauri::Result<()> {
    let quit = MenuItem::with_id(app, "quit", "退出 LinuxDo", true, Some("CmdOrCtrl+Q"))?;
    // On macOS the first submenu becomes the system app menu; its standard
    // items (services, hide, hide_others) only exist there.
    #[cfg(target_os = "macos")]
    let app_menu = SubmenuBuilder::new(app, "LinuxDo")
        .about(Some(tauri::menu::AboutMetadata {
            name: Some("LinuxDo Desktop".into()),
            version: app.config().version.clone(),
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
    let home = MenuItem::with_id(app, "site-home", "打开当前站点首页", true, None::<&str>)?;
    let data_dir = MenuItem::with_id(app, "open-data-dir", "打开数据目录", true, None::<&str>)?;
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
        .item(&home)
        .item(&data_dir)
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
    let manage_sites =
        MenuItem::with_id(app, "manage-sites", "站点设置…", true, Some("CmdOrCtrl+,"))?;
    let mut site_menu = SubmenuBuilder::new(app, "站点")
        .item(&manage_sites)
        .separator();
    let mut site_items = Vec::with_capacity(site_settings::all(app).len());
    for (index, site) in site_settings::all(app).into_iter().enumerate() {
        let item = CheckMenuItem::with_id(
            app,
            format!("site-{}", site.persist_key()),
            site_settings::title(app, site),
            true,
            site == active,
            (index < 9).then(|| format!("CmdOrCtrl+{}", index + 1)),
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
    let state = MenuState {
        theme_items: [
            (ThemeMode::System, theme_system),
            (ThemeMode::Light, theme_light),
            (ThemeMode::Dark, theme_dark),
        ],
        site_items,
        compact_toolbar: compact,
    };
    if let Some(menu_state) = app.try_state::<Mutex<MenuState>>() {
        *menu_state.lock().unwrap() = state;
    } else {
        app.manage(Mutex::new(state));
    }
    Ok(())
}

pub(crate) fn handle_menu_event(app: &AppHandle, id: &str) {
    match id {
        "quit" => app.exit(0),
        "manage-sites" => {
            if let Err(error) = site_settings::show(app) {
                eprintln!("Could not show site settings: {error}");
            }
        }
        "site-home" => {
            if let Some(window) = current_site_window(app) {
                if let Some(site) = Site::from_label(window.label()) {
                    if let Err(error) = window.navigate(site_settings::home(app, site)) {
                        eprintln!("Could not open site home: {error}");
                    }
                }
            }
        }
        "open-data-dir" => {
            if let Ok(directory) = app.path().app_data_dir() {
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(error) = launch_browser(&directory.to_string_lossy()) {
                        eprintln!("Could not open data directory: {error}");
                    }
                });
            }
        }
        "reload" => {
            if let Some(window) = current_site_window(app) {
                let retry = match Site::from_label(window.label()) {
                    Some(site) if window.url().ok().is_none_or(|url| !is_web_url(&url)) => {
                        let url =
                            resume_url(app, site).unwrap_or_else(|| site_settings::home(app, site));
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
                match window.url() {
                    Ok(url) => open_in_browser(&url),
                    Err(error) => eprintln!("Could not get the current page URL: {error}"),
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
                .state::<Mutex<MenuState>>()
                .lock()
                .unwrap()
                .compact_toolbar
                .set_checked(compact);
            for site in site_settings::all(app) {
                if let Some(window) = app.get_webview_window(&site.label()) {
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
            if let Err(error) = select_theme_mode(
                app,
                ThemeMode::from_persisted(id.trim_start_matches("theme-")),
            ) {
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
