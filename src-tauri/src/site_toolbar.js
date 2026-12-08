(() => {
  if (window.top !== window) return;
  if (window.__linuxdo_desktop_refresh_toolbar) {
    window.__linuxdo_desktop_refresh_toolbar();
    return;
  }
  const systemTheme = window.matchMedia('(prefers-color-scheme: dark)');
  const invoke = (command, args) =>
    window.__TAURI_INTERNALS__.invoke(command, args);
  let restoreUrl = window.__linuxdo_desktop_initial_scroll_url === location.href
    ? location.href : undefined;
  let restoreObserver;
  let restoreStarted = false;
  const cancelScrollRestore = () => {
    restoreUrl = undefined;
    restoreObserver?.disconnect();
    restoreObserver = undefined;
  };
  for (const event of ['wheel', 'touchmove', 'pointerdown']) {
    window.addEventListener(event, cancelScrollRestore, { passive: true, capture: true });
  }
  window.addEventListener('keydown', (event) => {
    const mod = event.metaKey || event.ctrlKey;
    if (mod && !event.shiftKey && !event.altKey) {
      const key = event.key.toLowerCase();
      if (key === 'l' && host) {
        event.preventDefault();
        host.focus();
        return;
      }
      if (key === 'r') {
        event.preventDefault();
        window.location.reload();
        return;
      }
      if (event.key === '[' || event.key === ']') {
        event.preventDefault();
        const forward = event.key === ']';
        if (window.__linuxdo_desktop_site_page) {
          invoke('navigate_history', { forward }).catch(console.error);
        } else if (forward) {
          window.history.forward();
        } else {
          window.history.back();
        }
        return;
      }
    }
    if (!mod &&
        [' ', 'ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End'].includes(event.key)) {
      cancelScrollRestore();
    }
  }, { capture: true });
  window.__linuxdo_desktop_restore_scroll = (url, y) => {
    if (restoreUrl !== url || location.href !== url) return;
    restoreStarted = true;
    const deadline = performance.now() + 2500;
    const restore = () => {
      if (restoreUrl !== url || location.href !== url) return;
      const root = document.scrollingElement;
      if (root && root.scrollHeight - root.clientHeight >= y) {
        cancelScrollRestore();
        window.scrollTo({ top: y, behavior: 'instant' });
      } else if (performance.now() < deadline) {
        requestAnimationFrame(restore);
      } else if (!restoreObserver && typeof ResizeObserver === 'function') {
        // Async content can make the offset reachable after the first layout.
        restoreObserver = new ResizeObserver(restore);
        if (root) restoreObserver.observe(root);
        if (document.body && document.body !== root) restoreObserver.observe(document.body);
      }
    };
    requestAnimationFrame(restore);
  };
  window.__linuxdo_desktop_release_initial_scroll = () => {
    if (!restoreStarted) cancelScrollRestore();
  };
  let host;
  let theme;
  let pageDark = false;
  let reportedPageDark;
  let pendingThemeReport;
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
      host.toggleAttribute('data-hidden', Boolean(window.__linuxdo_desktop_toolbar_hidden));
    }
  };
  // Sites can change their own palette without changing the OS preference.
  const isDarkColor = (color) => {
    const match = color.match(/^rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)$/);
    if (!match || (match[4] !== undefined && Number(match[4]) < 0.5)) return null;
    return .2126 * match[1] + .7152 * match[2] + .0722 * match[3] < 128;
  };
  const queuePageTheme = (force = false) => {
    if (force) {
      reportedPageDark = undefined;
      pendingThemeReport = undefined;
    }
    if (!window.__linuxdo_desktop_site_page || themeFrame !== undefined) return;
    themeFrame = requestAnimationFrame(() => {
      themeFrame = undefined;
      const body = document.body;
      const root = document.documentElement;
      if (!root || !body) return;
      pageDark = isDarkColor(getComputedStyle(body).backgroundColor) ??
        isDarkColor(getComputedStyle(root).backgroundColor) ?? false;
      applyTheme();
      if (pendingThemeReport ? pendingThemeReport.dark === pageDark : pageDark === reportedPageDark) return;
      const report = { dark: pageDark };
      pendingThemeReport = report;
      reportedPageDark = undefined;
      Promise.resolve().then(() => invoke('report_page_theme', report)).then(() => {
        if (pendingThemeReport !== report) return;
        reportedPageDark = report.dark;
        pendingThemeReport = undefined;
      }, () => {
        if (pendingThemeReport === report) pendingThemeReport = undefined;
      });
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
    host.style.setProperty('display', 'block', 'important');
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
        button:disabled { opacity: .4; cursor: default; background: transparent; }
        :host([data-hidden]) .bar { display: none; }
        #notice {
          position: absolute; right: 20px; bottom: 56px; max-width: min(36rem, 85vw);
          padding: 8px 12px; border-radius: 8px; border: 1px solid var(--glass-border);
          background: var(--surface); color: var(--fg, CanvasText); font: 13px system-ui, sans-serif;
        }
        #notice[hidden] { display: none; }
        #notice button { pointer-events: auto; margin-left: 8px; }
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
      <div id="notice" hidden>
        <span id="notice-text" role="status"></span>
        <button id="retry-load" type="button" hidden>重试</button>
        <button id="open-site-home" type="button" hidden>站点首页</button>
      </div>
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
            <button id="open-external" type="button" aria-label="在浏览器中打开" title="在浏览器中打开">
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M14 5h5v5m0-5-9 9M19 13v5a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1h5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>
            </button>
            <select id="site" aria-label="选择站点" title="选择站点">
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
    const notice = shadow.getElementById('notice');
    const noticeText = shadow.getElementById('notice-text');
    const retryLoad = shadow.getElementById('retry-load');
    const openHome = shadow.getElementById('open-site-home');
    retryLoad.addEventListener('click', () => window.location.reload());
    openHome.addEventListener('click', () => window.location.assign(window.__linuxdo_desktop_site));
    shadow.getElementById('open-external').addEventListener('click', () => {
      window.open(window.location.href, '_blank', 'noopener');
    });
    const messages = new Map();
    let noticeTimer;
    window.__linuxdo_desktop_notice = (kind, message) => {
      if (message) messages.set(kind, message);
      else messages.delete(kind);
      noticeText.textContent = [...messages.values()].join(' ');
      notice.hidden = messages.size === 0;
      retryLoad.hidden = !messages.has('load');
      openHome.hidden = retryLoad.hidden;
      if (kind === 'saved') {
        clearTimeout(noticeTimer);
        if (message) noticeTimer = setTimeout(() => window.__linuxdo_desktop_notice('saved', null), 2200);
      }
    };
    window.__linuxdo_desktop_history_controls = (canBack, canForward) => {
      back.disabled = !canBack;
      forward.disabled = !canForward;
    };
    const navigation = window.__linuxdo_desktop_native_history ? undefined : window.navigation;
    const syncBrowserHistory = () => {
      if (navigation) window.__linuxdo_desktop_history_controls(navigation.canGoBack, navigation.canGoForward);
    };
    navigation?.addEventListener('currententrychange', syncBrowserHistory);
    syncBrowserHistory();
    const refresh = shadow.getElementById('refresh');
    const site = shadow.getElementById('site');
    theme = shadow.getElementById('theme');
    theme.hidden = !window.__linuxdo_desktop_site_page;
    const address = shadow.getElementById('address');
    let selectedSite = '';
    window.__linuxdo_desktop_refresh_sites = () => {
      const placeholder = document.createElement('option');
      placeholder.value = '';
      placeholder.textContent = '选择站点';
      placeholder.disabled = true;
      placeholder.hidden = true;
      site.replaceChildren(placeholder);
      for (const { url, title } of window.__linuxdo_desktop_site_options ?? []) {
        const option = document.createElement('option');
        option.value = url;
        option.textContent = title;
        site.append(option);
      }
      selectedSite = window.__linuxdo_desktop_site_page ? window.__linuxdo_desktop_site : '';
      site.value = selectedSite;
    };
    window.__linuxdo_desktop_refresh_sites();

    let observedUrl = '';
    let scrollTimer;
    let pendingScroll;
    let observedScroll = false;
    let latestReport;
    let lastRevision = 0;
    const timeOrigin = Number.isFinite(performance.timeOrigin)
      ? performance.timeOrigin
      : Date.now() - performance.now();
    const nextRevision = () => {
      // Compare snapshots across documents in the same WebView, including cached pages.
      const now = Math.round((timeOrigin + performance.now()) * 1000);
      lastRevision = Math.max(now, lastRevision + 1);
      return lastRevision;
    };
    const captureScroll = () => ({
      url: location.href,
      scrollY: Math.max(0, Math.round(window.scrollY)),
    });
    window.__linuxdo_desktop_capture_reading = () => {
      if (!window.__linuxdo_desktop_site_page) return null;
      const { url, scrollY } = captureScroll();
      // The initial page may still be waiting to restore its saved offset.
      return {
        url,
        scrollY: restoreUrl !== url && (scrollY > 0 || observedScroll) ? scrollY : undefined,
        revision: nextRevision(),
      };
    };
    const reportReadingState = (snapshot) => {
      if (snapshot.url !== location.href) return;
      const report = { snapshot, acknowledged: false };
      latestReport = report;
      const payload = { ...snapshot, revision: nextRevision() };
      Promise.resolve().then(() => invoke('report_site_url', payload)).then(() => {
        report.acknowledged = true;
      }, (error) => {
        console.warn('Could not save reading position:', error);
      });
    };
    const retryReadingState = () => {
      if (pendingScroll) {
        reportScroll();
      } else if (latestReport && !latestReport.acknowledged) {
        const { snapshot } = latestReport;
        if (snapshot.url === location.href) {
          reportReadingState(snapshot.scrollY === undefined ? snapshot : captureScroll());
        }
      }
    };
    const reportUrl = (restored) => {
      const href = window.location.href;
      // A cached document retains its last reported URL even after another
      // document has become the site's saved page.
      if (!restored && href === observedUrl) return;
      reportScroll();
      const sameDocument = observedUrl !== '';
      if (href !== observedUrl) {
        observedScroll = false;
        if (restoreUrl !== href) cancelScrollRestore();
      }
      observedUrl = href;
      if (window.__linuxdo_desktop_site_page) {
        if (sameDocument || restored) {
          requestAnimationFrame(() => {
            if (location.href !== href) return;
            reportReadingState(restoreUrl === href ? { url: href } : captureScroll());
          });
        } else {
          reportReadingState({ url: href });
        }
      }
    };
    const reportScroll = () => {
      clearTimeout(scrollTimer);
      scrollTimer = undefined;
      if (!pendingScroll) return;
      pendingScroll = false;
      if (!window.__linuxdo_desktop_site_page || location.href !== observedUrl || restoreUrl === observedUrl) return;
      reportReadingState(captureScroll());
    };
    const queueScrollReport = () => {
      if (!window.__linuxdo_desktop_site_page || location.href !== observedUrl || restoreUrl === observedUrl) return;
      observedScroll = true;
      pendingScroll = true;
      if (scrollTimer === undefined) scrollTimer = setTimeout(reportScroll, 400);
    };
    window.addEventListener('scroll', queueScrollReport, { passive: true });
    window.addEventListener('pagehide', () => {
      if (scrollTimer !== undefined) reportScroll();
    });
    document.addEventListener('visibilitychange', () => {
      if (document.hidden && scrollTimer !== undefined) reportScroll();
      if (!document.hidden) retryReadingState();
    });
    window.addEventListener('focus', () => {
      retryReadingState();
      queuePageTheme(pendingThemeReport !== undefined);
    });
    const updateAddress = (event) => {
      syncBrowserHistory();
      address.value = window.location.href;
      address.title = window.location.href;
      selectedSite = window.__linuxdo_desktop_site_page ? window.__linuxdo_desktop_site : '';
      site.value = selectedSite;
      const restored = event?.type === 'pageshow' && event.persisted;
      reportUrl(restored);
      // History can gain or lose entries even when the address stays the same.
      if (window.__linuxdo_desktop_site_page) {
        Promise.resolve().then(() => invoke('refresh_site_controls', { restored })).catch((error) => {
          console.warn('Could not refresh site controls:', error);
        });
      }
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
    } else if (changes.some(({ target, type, addedNodes, removedNodes }) => {
      if (target === document.documentElement || target === document.body) return true;
      if (type === 'attributes') return target.tagName === 'LINK' || target.tagName === 'STYLE';
      for (const node of addedNodes) {
        if (node.tagName === 'LINK' || node.tagName === 'STYLE') return true;
      }
      for (const node of removedNodes) {
        if (node.tagName === 'LINK' || node.tagName === 'STYLE') return true;
      }
      return false;
    })) {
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
  window.addEventListener('pageshow', (event) => {
    if (event.persisted) queuePageTheme(true);
  });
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
