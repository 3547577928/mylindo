use std::{path::PathBuf, sync::Mutex};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder};

use crate::{current_site_window, reveal_site_window, site_for_url};

const LABEL: &str = "reading-list";

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Entry {
    url: String,
    title: String,
    read: bool,
}

#[derive(Serialize)]
pub(crate) struct DisplayEntry {
    #[serde(flatten)]
    entry: Entry,
    site: &'static str,
}

pub(crate) struct ReadingList(Mutex<Result<Vec<Entry>, String>>);

fn path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("reading-list.json"))
        .map_err(|error| error.to_string())
}

pub(crate) fn load(app: &AppHandle) -> ReadingList {
    let entries = path(app).and_then(|path| decode_entries(std::fs::read(path)));
    if let Err(error) = &entries {
        eprintln!("Could not load reading list: {error}");
    }
    ReadingList(Mutex::new(entries))
}

fn decode_entries(bytes: std::io::Result<Vec<u8>>) -> Result<Vec<Entry>, String> {
    match bytes {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.to_string()),
    }
}

fn edit(app: &AppHandle, change: impl FnOnce(&mut Vec<Entry>)) -> Result<(), String> {
    let state = app.state::<ReadingList>();
    let mut entries = state.0.lock().unwrap();
    let mut updated = entries.as_ref().map_err(Clone::clone)?.clone();
    change(&mut updated);
    let path = path(app)?;
    let bytes = serde_json::to_vec_pretty(&updated).map_err(|error| error.to_string())?;
    crate::write_app_data(&path, bytes).map_err(|error| error.to_string())?;
    *entries = Ok(updated);
    Ok(())
}

pub(crate) fn save_current_page(app: &AppHandle) {
    let Some(window) = current_site_window(app) else {
        return;
    };
    let app = app.clone();
    let page_window = window.clone();
    if let Err(error) = window.eval_with_callback(
        "({ url: location.href, title: document.title })",
        move |result| {
            #[derive(Deserialize)]
            struct Page {
                url: String,
                title: String,
            }
            let Ok(page) = serde_json::from_str::<Page>(&result) else {
                let _ = page_window.eval("alert('当前页面尚未加载完成。');");
                return;
            };
            let Ok(url) = Url::parse(&page.url) else {
                return;
            };
            if site_for_url(&url).is_none() {
                let _ = page_window.eval("alert('请先打开支持站点上的页面。');");
                return;
            }
            let ui_app = app.clone();
            let window = page_window.clone();
            let _ = app.run_on_main_thread(move || {
                save_page(&ui_app, &window, url, page.title);
            });
        },
    ) {
        eprintln!("Could not capture current page: {error}");
    }
}

fn save_page(app: &AppHandle, window: &tauri::WebviewWindow, url: Url, title: String) {
    let title = if title.trim().is_empty() {
        url.to_string()
    } else {
        title
    };
    let result = edit(app, |entries| {
        let url = url.to_string();
        if !entries.iter().any(|entry| entry.url == url) {
            entries.insert(
                0,
                Entry {
                    url,
                    title,
                    read: false,
                },
            );
        }
    });
    match result {
        Ok(()) => {
            if let Err(error) = show(app) {
                eprintln!("Could not show reading list: {error}");
            }
        }
        Err(error) => {
            eprintln!("Could not save page: {error}");
            let _ = window.eval("alert('保存到稍后读失败。');");
        }
    }
}

pub(crate) fn show(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(LABEL) {
        if window.is_minimized()? {
            window.unminimize()?;
        }
        window.show()?;
        window.set_focus()?;
    } else {
        WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("reading-list.html".into()))
            .title("稍后读")
            .inner_size(640.0, 510.0)
            .min_inner_size(420.0, 320.0)
            .center()
            .build()?;
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn list_entries(
    state: tauri::State<'_, ReadingList>,
) -> Result<Vec<DisplayEntry>, String> {
    let entries = state.0.lock().unwrap();
    Ok(entries
        .as_ref()
        .map_err(Clone::clone)?
        .iter()
        .filter_map(|entry| {
            let url = Url::parse(&entry.url).ok()?;
            Some(DisplayEntry {
                entry: entry.clone(),
                site: site_for_url(&url)?.title(),
            })
        })
        .collect())
}

#[tauri::command]
pub(crate) fn update_entry(app: AppHandle, url: String, read: Option<bool>) -> Result<(), String> {
    edit(&app, |entries| {
        if let Some(read) = read {
            if let Some(entry) = entries.iter_mut().find(|entry| entry.url == url) {
                entry.read = read;
            }
        } else {
            entries.retain(|entry| entry.url != url);
        }
    })
}

#[tauri::command]
pub(crate) async fn open_entry(app: AppHandle, url: String) -> Result<(), String> {
    if !app
        .state::<ReadingList>()
        .0
        .lock()
        .unwrap()
        .as_ref()
        .map_err(Clone::clone)?
        .iter()
        .any(|entry| entry.url == url)
    {
        return Err("该页面已从稍后读移除".into());
    }
    let url = Url::parse(&url).map_err(|error| error.to_string())?;
    let site = site_for_url(&url).ok_or("该站点不可用")?;
    let (send, mut receive) = tauri::async_runtime::channel(1);
    let ui_app = app.clone();
    app.run_on_main_thread(move || {
        let result =
            reveal_site_window(&ui_app, site, Some(url)).map_err(|error| error.to_string());
        if result.is_ok() {
            if let Some(window) = ui_app.get_webview_window(LABEL) {
                let _ = window.close();
            }
        }
        let _ = send.try_send(result);
    })
    .map_err(|error| error.to_string())?;
    receive.recv().await.ok_or("窗口未响应")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    #[test]
    fn reading_list_only_defaults_to_empty_for_a_missing_file() {
        assert!(decode_entries(Err(ErrorKind::NotFound.into()))
            .unwrap()
            .is_empty());
        assert!(decode_entries(Err(ErrorKind::PermissionDenied.into())).is_err());
        assert!(decode_entries(Ok(b"[".to_vec())).is_err());
        assert!(decode_entries(Ok(b"[]".to_vec())).unwrap().is_empty());
    }
}
