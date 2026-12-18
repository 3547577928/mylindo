use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    thread,
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::oneshot;

use crate::{current_site_window, site_settings, windows::reveal_site_window};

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
    site: String,
}

type Entries = Mutex<Result<Vec<Entry>, String>>;
/// `Ok(true)` when the list changed. Duplicate saves and no-op updates report
/// `Ok(false)` so callers can show an accurate notice.
type EditResult = Result<bool, String>;

pub(crate) struct ReadingList {
    entries: Arc<Entries>,
    writer: Mutex<Option<Writer>>,
}

struct Writer {
    send: mpsc::Sender<(Edit, oneshot::Sender<EditResult>)>,
    thread: thread::JoinHandle<()>,
}

enum Edit {
    Save(Entry),
    Update { url: String, read: Option<bool> },
    Reload,
}

impl Edit {
    fn apply(self, entries: &mut Vec<Entry>) -> bool {
        match self {
            Self::Save(entry) => {
                if entries.iter().any(|saved| saved.url == entry.url) {
                    return false;
                }
                entries.insert(0, entry);
                true
            }
            Self::Update {
                url,
                read: Some(read),
            } => {
                let Some(entry) = entries.iter_mut().find(|entry| entry.url == url) else {
                    return false;
                };
                std::mem::replace(&mut entry.read, read) != read
            }
            Self::Update { url, read: None } => {
                let before = entries.len();
                entries.retain(|entry| entry.url != url);
                entries.len() != before
            }
            Self::Reload => false,
        }
    }
}

impl ReadingList {
    fn from_path(path: Result<PathBuf, String>) -> std::io::Result<Self> {
        let entries = path
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|path| decode_entries(std::fs::read(path)));
        if let Err(error) = &entries {
            eprintln!("Could not load reading list: {error}");
        }
        let entries = Arc::new(Mutex::new(entries));
        let worker_entries = entries.clone();
        let (send, receive) = mpsc::channel::<(Edit, oneshot::Sender<EditResult>)>();
        let thread = thread::Builder::new()
            .name("reading-list-writer".into())
            .spawn(move || {
                for (edit, completion) in receive {
                    let result = if matches!(&edit, Edit::Reload) {
                        path.as_ref()
                            .map_err(Clone::clone)
                            .and_then(|path| reload_entries(&worker_entries, path))
                    } else {
                        path.as_ref()
                            .map_err(Clone::clone)
                            .and_then(|path| write_edit(&worker_entries, path, edit))
                    };
                    let _ = completion.send(result);
                }
            })?;
        Ok(Self {
            entries,
            writer: Mutex::new(Some(Writer { send, thread })),
        })
    }

    fn enqueue(&self, edit: Edit) -> Result<oneshot::Receiver<EditResult>, String> {
        let (completion, receive) = oneshot::channel();
        let writer = self.writer.lock().unwrap();
        writer
            .as_ref()
            .ok_or("稍后读已停止写入")?
            .send
            .send((edit, completion))
            .map_err(|_| "稍后读写入失败".to_owned())?;
        Ok(receive)
    }

    pub(crate) fn finish(&self) {
        let writer = self.writer.lock().unwrap().take();
        if let Some(Writer { send, thread }) = writer {
            // The worker drains accepted edits before exiting and never waits on the UI.
            drop(send);
            if thread.join().is_err() {
                eprintln!("Reading list writer stopped unexpectedly");
            }
        }
    }
}

pub(crate) fn load(app: &AppHandle) -> std::io::Result<ReadingList> {
    let path = app
        .path()
        .app_data_dir()
        .map(|dir| dir.join("reading-list.json"))
        .map_err(|error| error.to_string());
    ReadingList::from_path(path)
}

fn decode_entries(bytes: std::io::Result<Vec<u8>>) -> Result<Vec<Entry>, String> {
    match bytes {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.to_string()),
    }
}

fn write_edit(entries: &Entries, path: &Path, edit: Edit) -> EditResult {
    let mut updated = entries
        .lock()
        .unwrap()
        .as_ref()
        .map_err(Clone::clone)?
        .clone();
    if !edit.apply(&mut updated) {
        return Ok(false);
    }
    let bytes = serde_json::to_vec_pretty(&updated).map_err(|error| error.to_string())?;
    crate::settings::write_app_data(path, bytes).map_err(|error| error.to_string())?;
    *entries.lock().unwrap() = Ok(updated);
    Ok(true)
}

fn reload_entries(entries: &Entries, path: &Path) -> EditResult {
    let updated = decode_entries(std::fs::read(path))?;
    *entries.lock().unwrap() = Ok(updated);
    Ok(true)
}

async fn edit_result(receive: Result<oneshot::Receiver<EditResult>, String>) -> EditResult {
    receive?.await.map_err(|_| "稍后读写入失败".to_owned())?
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
            if site_settings::locate(&app, &url).is_none() {
                let _ = page_window.eval("alert('请先打开支持站点上的页面。');");
                return;
            }
            let url = url.to_string();
            let title = if page.title.trim().is_empty() {
                url.clone()
            } else {
                page.title
            };
            let pending = app.state::<ReadingList>().enqueue(Edit::Save(Entry {
                url,
                title,
                read: false,
            }));
            let window = page_window.clone();
            tauri::async_runtime::spawn(async move {
                match edit_result(pending).await {
                    Ok(true) => {
                        let _ = window
                            .eval("window.__linuxdo_desktop_notice?.('saved', '已添加到稍后读')");
                    }
                    Ok(false) => {
                        let _ = window.eval(
                            "window.__linuxdo_desktop_notice?.('saved', '该页面已在稍后读中')",
                        );
                    }
                    Err(error) => {
                        eprintln!("Could not save page: {error}");
                        let _ = window.eval("alert('保存到稍后读失败。');");
                    }
                }
            });
        },
    ) {
        eprintln!("Could not capture current page: {error}");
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
pub(crate) async fn list_entries(
    app: AppHandle,
    state: tauri::State<'_, ReadingList>,
) -> Result<Vec<DisplayEntry>, String> {
    let needs_reload = state.entries.lock().unwrap().is_err();
    if needs_reload {
        // Retry through the writer so a reload cannot overtake an accepted edit.
        edit_result(state.enqueue(Edit::Reload)).await?;
    }
    let entries = state.entries.lock().unwrap();
    Ok(entries
        .as_ref()
        .map_err(Clone::clone)?
        .iter()
        .filter_map(|entry| {
            let url = Url::parse(&entry.url).ok()?;
            Some(DisplayEntry {
                entry: entry.clone(),
                site: site_settings::locate(&app, &url)
                    .map(|site| site_settings::title(&app, site))
                    .unwrap_or_else(|| url.host_str().unwrap_or("").to_owned()),
            })
        })
        .collect())
}

#[tauri::command]
pub(crate) async fn update_entry(
    app: AppHandle,
    url: String,
    read: Option<bool>,
) -> Result<(), String> {
    let pending = app
        .state::<ReadingList>()
        .enqueue(Edit::Update { url, read });
    edit_result(pending).await.map(|_| ())
}

#[tauri::command]
pub(crate) async fn open_entry(app: AppHandle, url: String) -> Result<(), String> {
    if !app
        .state::<ReadingList>()
        .entries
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
    let site = site_settings::locate(&app, &url).ok_or("该站点不可用")?;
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

    #[test]
    fn a_repaired_file_reloads_through_the_writer_without_restarting() {
        let directory = std::env::temp_dir().join(format!(
            "mylindo-reading-list-reload-{}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("reading-list.json");
        std::fs::write(&path, "[").unwrap();
        let list = ReadingList::from_path(Ok(path.clone())).unwrap();
        assert!(list.entries.lock().unwrap().is_err());

        let entry = Entry {
            url: "https://linux.do/t/topic/123".into(),
            title: "Recovered".into(),
            read: false,
        };
        std::fs::write(&path, serde_json::to_vec(&vec![entry]).unwrap()).unwrap();
        let pending = list.enqueue(Edit::Reload).unwrap();
        pending.blocking_recv().unwrap().unwrap();
        {
            let entries = list.entries.lock().unwrap();
            let entries = entries.as_ref().unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].title, "Recovered");
        }
        list.finish();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn writer_skips_unchanged_edits_and_drains_pending_changes_on_exit() {
        let directory =
            std::env::temp_dir().join(format!("mylindo-reading-list-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let parent = directory.join("data");
        let path = parent.join("reading-list.json");
        let list = ReadingList::from_path(Ok(path.clone())).unwrap();
        let entry = Entry {
            url: "https://linux.do/t/topic/123".into(),
            title: "A saved page".into(),
            read: false,
        };
        let submit = |edit| list.enqueue(edit).unwrap().blocking_recv().unwrap();
        assert!(submit(Edit::Save(entry.clone())).unwrap());

        // Prevent disk writes. Duplicate saves must still succeed and failed
        // edits must leave the committed in-memory list untouched.
        std::fs::remove_dir_all(&parent).unwrap();
        std::fs::write(&parent, "").unwrap();
        assert!(!submit(Edit::Save(entry.clone())).unwrap());
        let mark_read = || Edit::Update {
            url: entry.url.clone(),
            read: Some(true),
        };
        assert!(submit(mark_read()).is_err());
        assert!(!list.entries.lock().unwrap().as_ref().unwrap()[0].read);

        std::fs::remove_file(parent).unwrap();
        let pending = list.enqueue(mark_read()).unwrap();
        list.finish();
        pending.blocking_recv().unwrap().unwrap();
        let saved = decode_entries(std::fs::read(path)).unwrap();
        assert_eq!(saved.len(), 1);
        assert!(saved[0].read);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
