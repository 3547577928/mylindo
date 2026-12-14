//! Open URLs or directories in the system default browser.
use tauri::{Url, WebviewWindow};

pub(crate) fn is_web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

#[tauri::command(async)]
pub(crate) fn open_current_page_in_browser(window: WebviewWindow) -> Result<(), String> {
    let url = window.url().map_err(|error| error.to_string())?;
    if !is_web_url(&url) {
        return Err("Only HTTP and HTTPS URLs can be opened externally".into());
    }
    launch_browser(url.as_str())
}

/// Open a web URL with the user's default browser.
pub(crate) fn open_in_browser(url: &Url) {
    if !is_web_url(url) {
        return;
    }
    let url = url.as_str().to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = launch_browser(&url) {
            eprintln!("Could not open URL in browser: {error}");
        }
    });
}

#[cfg(target_os = "windows")]
pub(crate) fn launch_browser(url: &str) -> Result<(), String> {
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
pub(crate) fn launch_browser(url: &str) -> Result<(), String> {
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
