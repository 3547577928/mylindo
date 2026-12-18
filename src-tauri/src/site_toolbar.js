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
  // The native menu owns the back and forward shortcuts.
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
    host.style.cssText = 'position:fixed !important;bottom:14px !important;left:0 !important;right:0 !important;height:48px !important;z-index:2147483647 !important;pointer-events:none !important;visibility:visible !important;opacity:1 !important;';
    host.style.setProperty('display', 'block', 'important');
    host.tabIndex = -1;
    const shadow = host.attachShadow({ mode: 'closed' });
    shadow.innerHTML = `
      <style>
        :host {
          all: initial;
          color-scheme: light;
          --font: -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Helvetica Neue", system-ui, sans-serif;
          --r-pill: 14px;
          --r-ctl: 9px;
          --ease: cubic-bezier(.2, .8, .2, 1);
          --dur: 140ms;
          --accent: #0b6fd4;
          --accent-soft: rgba(11, 111, 212, .14);
          --focus: rgba(11, 111, 212, .34);

          --surface: #ffffff;
          --glass: rgba(255, 255, 255, .72);
          --glass-border: rgba(15, 23, 42, .10);
          --glass-highlight: rgba(255, 255, 255, .85);
          --glass-shadow: rgba(15, 23, 42, .16);
          --control-fill: rgba(15, 23, 42, .05);
          --foreground: #1d1d1f;
          --muted: #5d6168;
          --hover-fill: rgba(15, 23, 42, .07);
          --active-fill: rgba(15, 23, 42, .12);
          --chevron: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 12 12'%3E%3Cpath d='M3 4.75 6 7.75 9 4.75' fill='none' stroke='%235d6168' stroke-width='1.6' stroke-linecap='round' stroke-linejoin='round'/%3E%3C/svg%3E");
        }
        :host([data-theme="dark"]) {
          color-scheme: dark;
          --accent: #3d8bfd;
          --accent-soft: rgba(61, 139, 253, .22);
          --focus: rgba(61, 139, 253, .42);

          --surface: #1f2023;
          --glass: rgba(31, 32, 35, .72);
          --glass-border: rgba(255, 255, 255, .12);
          --glass-highlight: rgba(255, 255, 255, .10);
          --glass-shadow: rgba(0, 0, 0, .45);
          --control-fill: rgba(255, 255, 255, .08);
          --foreground: #f2f3f5;
          --muted: #b4b8c0;
          --hover-fill: rgba(255, 255, 255, .10);
          --active-fill: rgba(255, 255, 255, .17);
          --chevron: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 12 12'%3E%3Cpath d='M3 4.75 6 7.75 9 4.75' fill='none' stroke='%23b4b8c0' stroke-width='1.6' stroke-linecap='round' stroke-linejoin='round'/%3E%3C/svg%3E");
        }

        /* ---------- Glass surfaces ---------- */
        .address, .toolbar, .site-tabs:not(:empty) {
          border: 1px solid var(--glass-border);
          border-radius: var(--r-pill);
          background: var(--glass);
          -webkit-backdrop-filter: blur(22px) saturate(180%);
          backdrop-filter: blur(22px) saturate(180%);
          box-shadow: inset 0 1px 0 var(--glass-highlight),
            0 8px 24px var(--glass-shadow),
            0 1px 2px rgba(15, 23, 42, .08);
        }

        .bar {
          box-sizing: border-box;
          width: 100%;
          height: 48px;
          padding: 0 16px;
          display: flex;
          align-items: center;
          gap: 12px;
          pointer-events: none;
          font-family: var(--font);
        }

        /* ---------- Site tabs ---------- */
        .site-tabs {
          flex: 1 1 0;
          min-width: 0;
          display: flex;
          align-items: center;
          gap: 2px;
          overflow-x: auto;
          padding: 5px;
          pointer-events: auto;
          scrollbar-width: none;
        }
        .site-tabs::-webkit-scrollbar { display: none; }
        .site-tabs:empty { pointer-events: none; }
        .site-tabs button {
          display: block;
          flex: 0 0 auto;
          width: auto;
          max-width: 148px;
          height: 34px;
          padding: 0 12px;
          overflow: hidden;
          text-overflow: ellipsis;
          white-space: nowrap;
          border: 0;
          border-radius: var(--r-ctl);
          background: transparent;
          color: var(--muted);
          font: 500 13px/1 var(--font);
          transition: background var(--dur) var(--ease), color var(--dur) var(--ease);
        }
        .site-tabs button:hover { background: var(--hover-fill); color: var(--foreground); }
        .site-tabs button:active { background: var(--active-fill); }
        .site-tabs button[aria-current="true"] {
          background: var(--accent-soft);
          color: var(--accent);
          font-weight: 600;
        }

        /* ---------- Address pill ---------- */
        .address {
          box-sizing: border-box;
          flex: 0 1 500px;
          min-width: 150px;
          height: 44px;
          display: flex;
          align-items: center;
          gap: 9px;
          padding: 0 14px;
          color: var(--muted);
          pointer-events: auto;
          transition: border-color var(--dur) var(--ease), box-shadow var(--dur) var(--ease);
        }
        .address:hover { border-color: rgba(15, 23, 42, .18); }
        :host([data-theme="dark"]) .address:hover { border-color: rgba(255, 255, 255, .22); }
        .address:focus-within {
          border-color: var(--accent);
          box-shadow: inset 0 1px 0 var(--glass-highlight),
            0 0 0 3px var(--focus),
            0 8px 24px var(--glass-shadow);
        }
        :host([data-compact]:not([data-address-open])) .address { display: none; }
        :host([data-compact][data-address-open]) .address {
          position: absolute;
          top: -54px;
          left: 50%;
          transform: translateX(-50%);
          width: min(500px, calc(100% - 36px));
        }
        .address svg { flex: 0 0 16px; width: 16px; height: 16px; opacity: .8; }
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
          font: 500 13px/1 var(--font);
          font-variant-numeric: tabular-nums;
        }
        .address input::selection { background: var(--accent-soft); }

        /* ---------- Navigation cluster ---------- */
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
          gap: 2px;
          width: max-content;
          padding: 5px;
        }
        .divider {
          flex: none;
          width: 1px;
          height: 20px;
          margin: 0 5px;
          background: var(--glass-border);
        }
        button {
          flex: 0 0 34px;
          width: 34px;
          height: 34px;
          display: grid;
          place-items: center;
          padding: 0;
          border: 0;
          border-radius: var(--r-ctl);
          color: var(--foreground);
          background: transparent;
          cursor: pointer;
          font: 20px/1 var(--font);
          transition: background var(--dur) var(--ease), transform var(--dur) var(--ease),
            opacity var(--dur) var(--ease);
        }
        button:hover { background: var(--hover-fill); }
        button:active { background: var(--active-fill); transform: scale(.93); }
        button:disabled { opacity: .34; cursor: default; background: transparent; transform: none; }
        button:focus-visible { outline: none; box-shadow: 0 0 0 3px var(--focus); }
        :host([data-hidden]) .bar { display: none; }
        svg { width: 19px; height: 19px; display: block; }

        select {
          box-sizing: border-box;
          appearance: none;
          -webkit-appearance: none;
          height: 34px;
          margin: 0;
          padding: 0 26px 0 10px;
          border: 0;
          border-radius: var(--r-ctl);
          color: var(--foreground);
          background-color: transparent;
          background-image: var(--chevron);
          background-repeat: no-repeat;
          background-position: right 8px center;
          background-size: 12px 12px;
          cursor: pointer;
          font: 500 13px/1 var(--font);
          transition: background-color var(--dur) var(--ease);
        }
        select:hover { background-color: var(--hover-fill); }
        select:focus-visible { outline: none; box-shadow: 0 0 0 3px var(--focus); }
        #site { width: 118px; }
        #theme { width: 104px; }
        select[hidden] { display: none; }

        /* ---------- Notice toast ---------- */
        #notice {
          position: absolute;
          right: 18px;
          bottom: 60px;
          max-width: min(36rem, 85vw);
          display: flex;
          align-items: center;
          gap: 8px;
          padding: 9px 10px 9px 14px;
          border: 1px solid var(--glass-border);
          border-radius: 12px;
          background: var(--glass);
          -webkit-backdrop-filter: blur(22px) saturate(180%);
          backdrop-filter: blur(22px) saturate(180%);
          box-shadow: 0 10px 30px var(--glass-shadow);
          color: var(--foreground);
          font: 500 13px/1.4 var(--font);
          pointer-events: auto;
          animation: rise var(--dur) var(--ease);
        }
        #notice[hidden] { display: none; }
        #notice button {
          flex: none;
          width: auto;
          height: 26px;
          padding: 0 10px;
          border-radius: 7px;
          background: var(--control-fill);
          color: var(--foreground);
          font: 500 12px/1 var(--font);
        }
        #notice button:hover { background: var(--hover-fill); }
        #notice button[hidden] { display: none; }

        @keyframes rise {
          from { opacity: 0; transform: translateY(6px); }
          to { opacity: 1; transform: none; }
        }
        @media (prefers-reduced-motion: reduce) {
          * { transition-duration: 1ms !important; animation-duration: 1ms !important; }
        }
      </style>
      <div id="notice" hidden>
        <span id="notice-text" role="status"></span>
        <button id="retry-load" type="button" hidden>重试</button>
        <button id="open-site-home" type="button" hidden>站点首页</button>
      </div>
      <div class="bar">
        <div id="site-tabs" class="site-tabs" role="group" aria-label="已打开的站点"></div>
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
            <span class="divider" aria-hidden="true"></span>
            <button id="open-external" type="button" aria-label="在浏览器中打开" title="在浏览器中打开">
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M14 5h5v5m0-5-9 9M19 13v5a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1h5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>
            </button>
            <span class="divider" aria-hidden="true"></span>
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
    const openExternal = shadow.getElementById('open-external');
    retryLoad.addEventListener('click', () => window.location.reload());
    openHome.addEventListener('click', () => {
      const home = window.__linuxdo_desktop_site;
      if (!home) {
        window.__linuxdo_desktop_notice('site', '请通过应用菜单「站点」切换站点。');
        return;
      }
      window.location.assign(home);
    });
    openExternal.addEventListener('click', () => {
      if (window.__linuxdo_desktop_site_page) {
        window.__linuxdo_desktop_notice('external', null);
        invoke('open_current_page_in_browser').catch(() => {
          window.__linuxdo_desktop_notice('external', '无法打开当前页面，请重试。');
        });
      } else {
        window.open(window.location.href, '_blank', 'noopener');
      }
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
    const siteTabs = shadow.getElementById('site-tabs');
    theme = shadow.getElementById('theme');
    theme.hidden = !window.__linuxdo_desktop_site_page;
    const address = shadow.getElementById('address');
    let selectedSite = '';
    const switchSite = (url) => {
      if (!url || url === window.__linuxdo_desktop_site) return;
      if (window.__linuxdo_desktop_site_page) {
        invoke('switch_site', { url }).catch(() => {
          window.__linuxdo_desktop_notice('site', '站点切换失败，请重试。');
        });
      } else {
        window.__linuxdo_desktop_notice('site', '请通过应用菜单「站点」切换站点。');
      }
    };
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
      siteTabs.replaceChildren();
      for (const { url, title } of window.__linuxdo_desktop_opened_sites ?? []) {
        const tab = document.createElement('button');
        tab.type = 'button';
        tab.title = title;
        tab.textContent = title;
        tab.setAttribute('aria-current', String(url === window.__linuxdo_desktop_site));
        tab.addEventListener('click', () => switchSite(url));
        siteTabs.append(tab);
      }
    };
    window.__linuxdo_desktop_refresh_sites();

    let observedUrl = '';
    let scrollTimer;
    let pendingScroll;
    const documentId = (() => {
      if (typeof window.crypto?.randomUUID === 'function') return window.crypto.randomUUID();
      // UUID v4 fallback for WebViews without randomUUID. Never substitute
      // Math.random: generation identity must not be predictable or reusable.
      const bytes = new Uint8Array(16);
      window.crypto.getRandomValues(bytes);
      bytes[6] = (bytes[6] & 0x0f) | 0x40;
      bytes[8] = (bytes[8] & 0x3f) | 0x80;
      const hex = [...bytes].map(byte => byte.toString(16).padStart(2, '0')).join('');
      return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
    })();
    let readingSequence = 0;
    const nextReadingSequence = () => ++readingSequence;
    const timeOrigin = Number.isFinite(performance.timeOrigin)
      ? performance.timeOrigin
      : Date.now() - performance.now();
    let lastActivationOrder = 0;
    const nextActivationOrder = () => {
      const browserNow = Math.max(1, Math.round((timeOrigin + performance.now()) * 1000));
      lastActivationOrder = Math.max(browserNow, lastActivationOrder + 1);
      return lastActivationOrder;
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
        scrollY: restoreUrl === url ? undefined : scrollY,
        documentId,
        sequence: nextReadingSequence(),
        activationOrder: nextActivationOrder(),
      };
    };
    const reportReadingState = (snapshot, activate = false) => {
      if (snapshot.url !== location.href) return;
      const payload = {
        ...snapshot,
        documentId,
        sequence: nextReadingSequence(),
        activationOrder: activate ? nextActivationOrder() : undefined,
        activate,
      };
      Promise.resolve().then(() => invoke('report_site_url', payload)).catch((error) => {
        console.warn('Could not save reading position:', error);
      });
    };
    const activateReadingState = () => {
      clearTimeout(scrollTimer);
      scrollTimer = undefined;
      pendingScroll = false;
      if (!window.__linuxdo_desktop_site_page) return;
      const href = location.href;
      reportReadingState(restoreUrl === href ? { url: href } : captureScroll(), true);
    };
    const reportUrl = (restored = false) => {
      const href = window.location.href;
      const initial = observedUrl === '';
      // Same-URL history entries only change native navigation controls. The
      // current document is already active; BFCache pageshow is the exception
      // because another document may have owned the site meanwhile.
      if (!initial && !restored && href === observedUrl) return;
      reportScroll();
      if (href !== observedUrl) {
        if (restoreUrl !== href) cancelScrollRestore();
      }
      observedUrl = href;
      if (window.__linuxdo_desktop_site_page) {
        if (!initial) {
          requestAnimationFrame(() => {
            if (location.href !== href) return;
            reportReadingState(restoreUrl === href ? { url: href } : captureScroll(), true);
          });
        } else {
          reportReadingState(restoreUrl === href
            ? { url: href }
            : { url: href, scrollY: 0 }, true);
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
      pendingScroll = true;
      if (scrollTimer === undefined) scrollTimer = setTimeout(reportScroll, 400);
    };
    window.addEventListener('scroll', queueScrollReport, { passive: true });
    window.addEventListener('pagehide', () => {
      if (scrollTimer !== undefined) reportScroll();
    });
    document.addEventListener('visibilitychange', () => {
      if (document.hidden && scrollTimer !== undefined) reportScroll();
      if (!document.hidden) activateReadingState();
    });
    window.addEventListener('focus', () => {
      // A focus retry is also an explicit visibility activation. Async
      // completion handlers never activate their document themselves.
      activateReadingState();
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
    for (const control of [back, forward, refresh, openExternal, site, siteTabs, theme, address]) {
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
      site.value = selectedSite;
      switchSite(target);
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
