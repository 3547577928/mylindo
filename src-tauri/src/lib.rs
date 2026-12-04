use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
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
    menu::{AboutMetadata, CheckMenuItem, MenuBuilder, MenuItem, SubmenuBuilder},
    webview::{PageLoadEvent, WebviewWindowBuilder},
    window::Color,
    AppHandle, LogicalPosition, LogicalSize, Manager, RunEvent, Theme, Url, WebviewUrl,
    WebviewWindow, WindowEvent, Wry,
};

mod reading_list;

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
}

type SharedState = Mutex<AppState>;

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
const TOOLBAR_SCRIPT: &str = r#"
(() => {
  if (window.top !== window) return;
  if (window.__linuxdo_desktop_refresh_toolbar) {
    window.__linuxdo_desktop_refresh_toolbar();
    return;
  }
  const systemTheme = window.matchMedia('(prefers-color-scheme: dark)');
  const invoke = (command, args) =>
    window.__TAURI_INTERNALS__.invoke(command, args);
  window.__linuxdo_desktop_restore_scroll = (url, y) => {
    const controller = new AbortController();
    const { signal } = controller;
    for (const event of ['wheel', 'touchstart', 'pointerdown', 'keydown', 'pagehide']) {
      window.addEventListener(event, () => controller.abort(), { once: true, passive: true, signal });
    }
    const deadline = performance.now() + 2500;
    const restore = () => {
      if (signal.aborted) return;
      if (location.href !== url) {
        controller.abort();
        return;
      }
      const root = document.scrollingElement;
      if (root && (root.scrollHeight - root.clientHeight >= y || performance.now() >= deadline)) {
        window.scrollTo({ top: y, behavior: 'instant' });
        controller.abort();
      } else if (performance.now() < deadline) {
        requestAnimationFrame(restore);
      } else {
        controller.abort();
      }
    };
    requestAnimationFrame(restore);
  };
  let host;
  let theme;
  let pageDark = false;
  let reportedPageDark;
  let themeFrame;
  const applyTheme = () => {
    const mode = window.__linuxdo_desktop_theme || 'system';
    const dark = mode === 'dark' || (mode === 'system' &&
      (pageDark || (window.__linuxdo_desktop_system_dark ?? systemTheme.matches)));
    if (host && host.dataset.theme !== (dark ? 'dark' : 'light')) {
      host.dataset.theme = dark ? 'dark' : 'light';
    }
    if (theme && theme.value !== mode) theme.value = mode;
    document.documentElement?.toggleAttribute('data-linuxdo-desktop-dark', dark);
    if (host) {
      host.toggleAttribute('data-compact', window.__linuxdo_desktop_toolbar_compact);
      host.style.setProperty('display',
        window.__linuxdo_desktop_toolbar_hidden ? 'none' : 'block', 'important');
    }
  };
  // Sites can change their own palette without changing the OS preference.
  const isDarkColor = (color) => {
    const match = color.match(/^rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)$/);
    if (!match || (match[4] !== undefined && Number(match[4]) < 0.5)) return null;
    return .2126 * match[1] + .7152 * match[2] + .0722 * match[3] < 128;
  };
  const queuePageTheme = () => {
    if (!window.__linuxdo_desktop_site_page || themeFrame !== undefined) return;
    themeFrame = requestAnimationFrame(() => {
      themeFrame = undefined;
      const body = document.body;
      const root = document.documentElement;
      if (!root || !body) return;
      pageDark = isDarkColor(getComputedStyle(body).backgroundColor) ??
        isDarkColor(getComputedStyle(root).backgroundColor) ?? false;
      applyTheme();
      if (pageDark === reportedPageDark) return;
      reportedPageDark = pageDark;
      invoke('report_page_theme', { dark: pageDark }).catch(() => {});
    });
  };
  const chromeStyles = document.createElement('style');
  chromeStyles.textContent = `
    :root[data-linuxdo-desktop-dark]::-webkit-scrollbar { background: #1a1a1a; }
    :root[data-linuxdo-desktop-dark]::-webkit-scrollbar-thumb {
      background: #575757;
      border: 3px solid #1a1a1a;
      border-radius: 8px;
    }
    :root[data-linuxdo-desktop-dark]::-webkit-scrollbar-corner { background: #1a1a1a; }
  `;
  const mount = () => {
    const root = document.documentElement;
    if (!root || host?.parentNode === root) return;
    if (host) {
      root.append(chromeStyles, host);
      return;
    }

    host = document.createElement('div');
    host.id = '__linuxdo_desktop_toolbar';
    // Anchored to the bottom so the sites' own top navigation bars stay
    // visible and clickable; both child pills position within this host.
    host.style.cssText = 'position:fixed !important;bottom:16px !important;left:0 !important;right:0 !important;height:46px !important;z-index:2147483647 !important;pointer-events:none !important;visibility:visible !important;opacity:1 !important;';
    if (window.__linuxdo_desktop_toolbar_hidden) {
      host.style.setProperty('display', 'none', 'important');
    } else {
      host.style.setProperty('display', 'block', 'important');
    }
    host.tabIndex = -1;
    const shadow = host.attachShadow({ mode: 'closed' });
    shadow.innerHTML = `
      <style>
        :host {
          all: initial;
          color-scheme: light;
          --surface: #fff;
          --glass-tint: rgba(255, 255, 255, .52);
          --glass-border: rgba(53, 65, 85, .16);
          --glass-highlight: rgba(255, 255, 255, .72);
          --glass-shadow: rgba(20, 28, 40, .16);
          --control-fill: rgba(255, 255, 255, .28);
          --foreground: #273142;
          --muted: #4e5b6e;
          --hover-fill: rgba(40, 77, 120, .10);
          --active-fill: rgba(40, 77, 120, .18);
        }
        :host([data-theme="dark"]) {
          color-scheme: dark;
          --surface: #1a1a1a;
          --glass-tint: rgba(25, 26, 30, .56);
          --glass-border: rgba(255, 255, 255, .19);
          --glass-highlight: rgba(255, 255, 255, .14);
          --glass-shadow: rgba(0, 0, 0, .36);
          --control-fill: rgba(255, 255, 255, .07);
          --foreground: #f0f2f6;
          --muted: #c4ccd8;
          --hover-fill: rgba(255, 255, 255, .11);
          --active-fill: rgba(255, 255, 255, .19);
        }
        .address, .toolbar {
          border: 1px solid var(--glass-border);
          border-radius: 14px;
          background: var(--surface);
          box-shadow: inset 0 1px 0 var(--glass-highlight), 0 3px 12px var(--glass-shadow);
        }
        @supports ((-webkit-backdrop-filter: blur(1px)) or (backdrop-filter: blur(1px))) {
          .address, .toolbar {
            background: var(--glass-tint);
            -webkit-backdrop-filter: blur(12px) saturate(145%);
            backdrop-filter: blur(12px) saturate(145%);
          }
        }
        .bar {
          box-sizing: border-box;
          width: 100%;
          height: 46px;
          padding: 0 18px;
          display: flex;
          align-items: center;
          gap: 12px;
          pointer-events: none;
        }
        .spacer {
          flex: 1 1 0;
          min-width: 0;
        }
        .address {
          box-sizing: border-box;
          flex: 0 1 480px;
          min-width: 140px;
          height: 46px;
          display: flex;
          align-items: center;
          gap: 10px;
          padding: 0 14px;
          color: var(--muted);
          pointer-events: auto;
        }
        .address:focus-within {
          outline: 2px solid #3274d9;
          outline-offset: 1px;
        }
        :host([data-compact]:not([data-address-open])) .address {
          display: none;
        }
        :host([data-compact][data-address-open]) .address {
          position: absolute;
          top: -54px;
          left: 50%;
          transform: translateX(-50%);
          width: min(480px, calc(100% - 36px));
        }
        .address svg { flex: 0 0 16px; width: 16px; height: 16px; }
        .address input {
          box-sizing: border-box;
          width: 100%;
          min-width: 0;
          margin: 0;
          padding: 0;
          border: 0;
          outline: none;
          background: transparent;
          color: var(--foreground);
          text-align: center;
          text-overflow: ellipsis;
          font: 13px -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif;
        }
        .toolbar-wrap {
          flex: 1 1 0;
          min-width: max-content;
          display: flex;
          justify-content: flex-end;
          pointer-events: none;
        }
        .toolbar {
          pointer-events: auto;
          display: flex;
          align-items: center;
          gap: 6px;
          width: max-content;
          padding: 5px;
          font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif;
        }
        button {
          flex: 0 0 34px;
          width: 34px;
          height: 34px;
          display: grid;
          place-items: center;
          padding: 0;
          border: 0;
          border-radius: 8px;
          color: var(--foreground);
          background: transparent;
          cursor: pointer;
          font: 20px/1 -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif;
        }
        button:hover { background: var(--hover-fill); }
        button:active { background: var(--active-fill); }
        button:focus-visible { outline: 2px solid #3274d9; outline-offset: 1px; }
        select {
          box-sizing: border-box;
          width: 114px;
          height: 34px;
          margin: 0;
          padding: 0 8px;
          border: 1px solid var(--glass-border);
          border-radius: 8px;
          color: var(--foreground);
          background: var(--control-fill);
          cursor: pointer;
          font: 13px -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif;
        }
        select:focus-visible { outline: 2px solid #3274d9; outline-offset: 1px; }
        svg { width: 20px; height: 20px; display: block; }
      </style>
      <div class="bar">
        <div class="spacer" aria-hidden="true"></div>
        <div class="address">
          <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M3 12h18M12 3c5 5 5 13 0 18-5-5-5-13 0-18Z" fill="none" stroke="currentColor" stroke-width="1.6"/></svg>
          <input id="address" type="text" readonly aria-label="当前网页网址" spellcheck="false" />
        </div>
        <div class="toolbar-wrap">
          <div class="toolbar" role="toolbar" aria-label="网页导航">
            <button id="back" type="button" aria-label="返回" title="返回">
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M14.5 5.5 8 12l6.5 6.5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>
            </button>
            <button id="forward" type="button" aria-label="前进" title="前进">
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9.5 5.5 16 12l-6.5 6.5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>
            </button>
            <button id="refresh" type="button" aria-label="刷新" title="刷新">
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M19 8.5A7.5 7.5 0 1 0 20 13" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/><path d="M19 4.5v4h-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>
            </button>
            <select id="site" aria-label="选择站点" title="选择站点">
              <option value="" disabled hidden>选择站点</option>
              <option value="https://linux.do/">LinuxDo</option>
              <option value="https://juejin.cn/">稀土掘金</option>
              <option value="https://v2ex.com/">V2EX</option>
              <option value="https://www.nodeseek.com/">NodeSeek</option>
              <option value="https://segmentfault.com/">思否</option>
            </select>
            <select id="theme" aria-label="主题模式" title="主题模式">
              <option value="system">跟随系统</option>
              <option value="light">浅色模式</option>
              <option value="dark">深色模式</option>
            </select>
          </div>
        </div>
      </div>
    `;

    const stop = (event) => event.stopPropagation();
    const back = shadow.getElementById('back');
    const forward = shadow.getElementById('forward');
    const refresh = shadow.getElementById('refresh');
    const site = shadow.getElementById('site');
    theme = shadow.getElementById('theme');
    theme.hidden = !window.__linuxdo_desktop_site_page;
    const address = shadow.getElementById('address');
    let selectedSite = '';
    let reportedUrl = '';
    let scrollTimer;
    let pendingScroll;
    let readingState = Promise.resolve();
    const reportReadingState = (snapshot) => {
      readingState = readingState.then(() => invoke('report_site_url', snapshot)).catch(() => {});
    };
    const reportUrl = (restored) => {
      const href = window.location.href;
      // A cached document retains its last reported URL even after another
      // document has become the site's saved page.
      if (!restored && href === reportedUrl) return;
      reportScroll();
      reportedUrl = href;
      if (window.__linuxdo_desktop_site_page) {
        reportReadingState({ url: href });
      }
    };
    const reportScroll = () => {
      clearTimeout(scrollTimer);
      scrollTimer = undefined;
      if (!pendingScroll) return;
      reportReadingState(pendingScroll);
      pendingScroll = undefined;
    };
    const queueScrollReport = () => {
      if (!window.__linuxdo_desktop_site_page || location.href !== reportedUrl) return;
      pendingScroll = { url: reportedUrl, scrollY: Math.max(0, Math.round(window.scrollY)) };
      if (scrollTimer === undefined) scrollTimer = setTimeout(reportScroll, 400);
    };
    window.addEventListener('scroll', queueScrollReport, { passive: true });
    window.addEventListener('pagehide', () => {
      if (scrollTimer !== undefined) reportScroll();
    });
    document.addEventListener('visibilitychange', () => {
      if (document.hidden && scrollTimer !== undefined) reportScroll();
    });
    const updateAddress = (event) => {
      address.value = window.location.href;
      address.title = window.location.href;
      selectedSite = window.__linuxdo_desktop_site_page ? window.__linuxdo_desktop_site : '';
      site.value = selectedSite;
      const restored = event?.type === 'pageshow' && event.persisted;
      reportUrl(restored);
      // WebKit can restore the scroll offset without firing a scroll event.
      if (restored) requestAnimationFrame(queueScrollReport);
      queuePageTheme();
    };
    updateAddress();
    // SPA routes do not reload the document. Update on history changes rather
    // than polling, and retain the original return values and receiver.
    for (const method of ['pushState', 'replaceState']) {
      const original = window.history[method];
      window.history[method] = function (...args) {
        const result = original.apply(this, args);
        updateAddress();
        return result;
      };
    }
    for (const event of ['popstate', 'hashchange', 'pageshow']) {
      window.addEventListener(event, updateAddress);
    }
    address.addEventListener('focus', () => address.select());
    address.addEventListener('blur', () => host.removeAttribute('data-address-open'));
    address.addEventListener('keydown', (event) => {
      event.stopPropagation();
      if (event.key === 'Escape') address.blur();
    });
    for (const control of [back, forward, refresh, site, theme, address]) {
      control.addEventListener('mousedown', stop);
      control.addEventListener('click', stop);
    }
    const navigateHistory = (forward) => {
      if (window.__linuxdo_desktop_site_page) {
        invoke('navigate_history', { forward }).catch(console.error);
      } else if (forward) {
        window.history.forward();
      } else {
        window.history.back();
      }
    };
    back.addEventListener('click', () => navigateHistory(false));
    forward.addEventListener('click', () => navigateHistory(true));
    refresh.addEventListener('click', () => window.location.reload());
    site.addEventListener('change', (event) => {
      event.stopPropagation();
      const target = site.value;
      // Rust cancels cross-site navigations and reveals another window. This
      // document is kept alive, so restore the selection immediately.
      site.value = selectedSite;
      if (target !== selectedSite) window.location.assign(target);
    });
    theme.addEventListener('change', async (event) => {
      event.stopPropagation();
      const previous = window.__linuxdo_desktop_theme || 'system';
      const next = theme.value;
      if (next === previous) return;
      theme.disabled = true;
      try {
        await invoke('set_theme_mode', { mode: next });
      } catch (_) {
        theme.value = previous;
        window.alert('主题切换失败，请通过“显示 → 主题”重试。');
      } finally {
        theme.disabled = false;
      }
    });
    // Focusing the host focuses the address input inside the closed shadow
    // root; the input's focus handler selects the URL for copying.
    host.addEventListener('focus', () => {
      host.setAttribute('data-address-open', '');
      address.focus();
    });
    root.append(chromeStyles, host);
    applyTheme();
  };

  // Theme changes affect the document roots or stylesheets, and the toolbar
  // itself is attached directly to <html>. Ignore mutations in the feed.
  const observer = new MutationObserver((changes) => {
    if (changes.some(({ target, type }) => type === 'childList' &&
        (target === document || target === document.documentElement))) {
      refresh();
    } else {
      queuePageTheme();
    }
  });
  const refresh = () => {
    mount();
    applyTheme();
    observer.disconnect();
    observer.observe(document, { childList: true });
    const attributes = { attributes: true, attributeFilter: ['class', 'style', 'data-theme', 'data-color-scheme'] };
    if (document.documentElement) {
      observer.observe(document.documentElement, { ...attributes, childList: true });
    }
    if (document.body) observer.observe(document.body, attributes);
    if (document.head) {
      observer.observe(document.head, { childList: true, subtree: true, attributes: true, characterData: true,
        attributeFilter: ['href', 'media', 'disabled'] });
    }
    queuePageTheme();
  };
  window.__linuxdo_desktop_refresh_toolbar = refresh;
  window.addEventListener('desktop-theme-changed', applyTheme);
  systemTheme.addEventListener('change', () => {
    applyTheme();
    queuePageTheme();
  });
  document.addEventListener('load', (event) => {
    if (event.target.rel === 'stylesheet') queuePageTheme();
  }, true);

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', refresh, { once: true });
  } else {
    refresh();
  }
})();
"#;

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
    let toolbar_script = format!(
        "window.__linuxdo_desktop_site = '{}';\n\
         window.__linuxdo_desktop_site_page = ['{}', '{}'].includes(location.origin);\n\
         window.__linuxdo_desktop_theme = '{mode}';\n\
         window.__linuxdo_desktop_toolbar_hidden = {};\n\
         window.__linuxdo_desktop_toolbar_compact = {compact};\n{TOOLBAR_SCRIPT}",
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
            let (active, show_toolbar, theme_mode, compact) = app
                .try_state::<SharedState>()
                .map(|state| {
                    let state = state.lock().unwrap();
                    (
                        state.active,
                        state.show_toolbar,
                        state.theme_mode,
                        state.compact_toolbar,
                    )
                })
                .unwrap_or((Site::LinuxDo, true, ThemeMode::System, false));
            // First paint: show only the window that is supposed to be the
            // active site; the hidden one stays hidden until a site switch.
            if active.label() == window.label()
                && !WINDOW_SHOWN_ONCE.swap(true, Ordering::Relaxed)
                && !window.is_visible().unwrap_or(true)
            {
                ensure_window_opaque(&window);
                let _ = window.show();
                let _ = window.set_focus();
                if let Some(startup) = STARTUP_TIMING.get() {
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
            let _ = window.eval(format!(
                "if (!window.__linuxdo_desktop_refresh_toolbar) {{ {fallback_script} }}\n\
                 window.__linuxdo_desktop_toolbar_hidden = {hidden};\n\
                 window.__linuxdo_desktop_toolbar_compact = {compact};\n\
                 window.__linuxdo_desktop_theme = '{mode}';\n\
                 window.__linuxdo_desktop_system_dark = {system_dark};\n\
                 window.__linuxdo_desktop_refresh_toolbar?.();"
            ));
            if restore_pending.swap(false, Ordering::Relaxed) && payload.url() == &initial_url {
                let url = serde_json::to_string(initial_url.as_str()).expect("serializable URL");
                let _ = window.eval(format!(
                    "window.__linuxdo_desktop_restore_scroll?.({url}, {scroll_y});"
                ));
            }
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

static WINDOW_SHOWN_ONCE: AtomicBool = AtomicBool::new(false);
static STARTUP_TIMING: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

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
        if !WINDOW_SHOWN_ONCE.load(Ordering::Relaxed) {
            return;
        }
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
            save_settings(app, &state);
        }
    }
    sync_site_menu(app, target);
    Ok(())
}

fn show_site_window(window: &WebviewWindow) -> tauri::Result<()> {
    WINDOW_SHOWN_ONCE.store(true, Ordering::Relaxed);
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
    let is_root = matches!(url.path(), "/" | "");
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
        if matches!(url.scheme(), "http" | "https") {
            open_in_browser(&url);
        }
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

/// Open `url` with the user's default browser. Uses each platform's native
/// "open this URL" command instead of the opener plugin dependency.
fn open_in_browser(url: &Url) {
    let url = url.as_str().to_owned();
    let _ = std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = std::process::Command::new("open");
            command.arg(&url);
            command
        };
        #[cfg(target_os = "windows")]
        let mut command = {
            // cmd starts the URL with its default handler; /c waits for it.
            let mut command = std::process::Command::new("cmd");
            command.args(["/c", "start", "", &url]);
            command
        };
        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        let mut command = {
            let mut command = std::process::Command::new("xdg-open");
            command.arg(&url);
            command
        };
        let _ = command
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

/// Small JSON state file remembering the last site, per-site last URLs and
/// toolbar visibility.
fn settings_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("settings.json"))
}

fn load_settings(app: &AppHandle) -> AppState {
    let value = settings_path(app)
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(serde_json::Value::Null);
    settings_from_json(&value)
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
    }
}

fn save_settings(app: &AppHandle, state: &AppState) {
    let Some(path) = settings_path(app) else {
        return;
    };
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
    let text = serde_json::json!({
        "active": state.active.persist_key(),
        "show_toolbar": state.show_toolbar,
        "compact_toolbar": state.compact_toolbar,
        "theme_mode": state.theme_mode.persist_key(),
        "site_urls": site_urls,
        "scroll_positions": state.scroll_positions.iter()
            .map(|(site, y)| (site.persist_key(), *y))
            .collect::<std::collections::BTreeMap<_, _>>(),
    })
    .to_string();
    if let Err(error) = write_app_data(&path, text) {
        eprintln!("Could not save settings: {error}");
    }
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
) -> Result<(), String> {
    let Ok(url) = Url::parse(&url) else {
        return Ok(());
    };
    let Some(site) = site_for_url(&url) else {
        return Ok(());
    };
    if Site::from_label(window.label()) != Some(site) {
        return Ok(());
    }
    let Some(state) = app.try_state::<SharedState>() else {
        return Err("app state missing".into());
    };
    let mut state = state.lock().unwrap();
    if record_reading_position(&mut state, site, url, scroll_y) {
        save_settings(&app, &state);
    }
    Ok(())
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
    save_settings(&app, &state);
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
    // On macOS the first submenu becomes the system app menu; its standard
    // items (services, hide, hide_others) only exist there.
    #[cfg(target_os = "macos")]
    let app_menu = SubmenuBuilder::new(app, "LinuxDo")
        .about(Some(AboutMetadata {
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
        .quit()
        .build()?;

    #[cfg(not(target_os = "macos"))]
    let app_menu = SubmenuBuilder::new(app, "文件").quit().build()?;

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
        "reload" => {
            if let Some(window) = current_site_window(app) {
                let _ = window.eval("window.location.reload();");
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
            save_settings(app, &state);
            drop(state);
            apply_toolbar_visibility(app, visible);
        }
        "compact-toolbar" => {
            let shared = app.state::<SharedState>();
            let mut state = shared.lock().unwrap();
            state.compact_toolbar = !state.compact_toolbar;
            let compact = state.compact_toolbar;
            save_settings(app, &state);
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
            let settings = load_settings(app.handle());
            let show_toolbar = settings.show_toolbar;
            let theme_mode = settings.theme_mode;
            let active = settings.active;

            // Manage state before building windows: the page-load handler
            // reads it to decide which site's window may show itself.
            app.manage(Mutex::new(settings));
            app.manage(reading_list::load(app.handle()));
            apply_theme(app.handle(), theme_mode);

            // Create the remembered (or default) site's window first, reopening
            // the page that site was last left on.
            let resume = resume_url(app.handle(), active)
                .unwrap_or_else(|| active.home_url().parse().expect("valid site URL"));
            build_site_window(app.handle(), active, resume, None, true)?;
            if let Some(startup) = STARTUP_TIMING.get() {
                eprintln!(
                    "Initial WebViews: {} in {} ms",
                    app.webview_windows().len(),
                    startup.elapsed().as_millis()
                );
            }

            build_app_menu(app.handle(), active, theme_mode)?;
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
                save_settings(app, &state);
            }
            drop(state);
            sync_site_menu(app, site);
        })
        .build(tauri::generate_context!())
        .expect("error while running LinuxDo desktop application");

    app.run(|app, event| match event {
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

#[cfg(test)]
mod tests {
    use super::*;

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
            "https://linux.do/?page=2",
            "https://www.nodeseek.com/",
            "https://v2ex.com/",
        ] {
            assert!(
                deep_navigation_url(&url.parse().unwrap()).is_none(),
                "site root should reveal without navigating: {url}"
            );
        }
        for url in [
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
