import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const script = readFileSync(new URL('../src-tauri/src/site_toolbar.js', import.meta.url), 'utf8');

function createHarness() {
  let saved = { url: '', y: 0 };
  const reports = [];
  const readingReports = [];
  let failNextUrl = false;
  let activeReadingDocument;
  let lastActivationOrder = 0;
  const readingSequences = new Map();
  let now = 0;
  const scrollResponses = new Map();
  const activationResponses = [];
  const themeReports = [];
  const controlRefreshes = [];
  const historySteps = [];
  const siteSwitches = [];
  const browserOpens = [];
  let failNextTheme = false;
  function newPage(path, initialOffset, { navigation, nativeHistory, sitePage = true } = {}) {
    const window = new EventTarget();
    const document = new EventTarget();
    const location = { href: 'https://linux.do/' + path };
    const controls = new Map();
    const makeElement = () => Object.assign(new EventTarget(), {
      dataset: {}, children: [],
      append(...children) { this.children.push(...children); },
      replaceChildren(...children) { this.children = children; },
      attachShadow: () => ({
        getElementById(id) {
          if (!controls.has(id)) controls.set(id, makeElement());
          return controls.get(id);
        },
      }),
      attributes: {},
      setAttribute(name, value) { this.attributes[name] = value; },
      toggleAttribute() {}, style: { setProperty() {} },
    });
    Object.assign(document, {
      body: makeElement(), documentElement: makeElement(), createElement: makeElement, readyState: 'complete',
      hidden: false,
    });
    const frames = [];
    const timers = new Map();
    const resizeObservers = new Set();
    const fire = (type, fields = {}) => {
      if (type === 'pagehide') document.hidden = true;
      if (type === 'pageshow') document.hidden = false;
      return window.dispatchEvent(Object.assign(new Event(type, { cancelable: true }), fields));
    };
    Object.assign(window, {
      location, top: window, scrollY: 0, navigation, matchMedia: () => new EventTarget(),
      crypto: { randomUUID },
      open(url, target) { browserOpens.push({ url, target }); },
      history: {
        pushState(_state, _title, url) { location.href = url; },
        replaceState(_state, _title, url) { location.href = url; },
      },
      __linuxdo_desktop_site_page: sitePage,
      __linuxdo_desktop_native_history: nativeHistory,
      __linuxdo_desktop_initial_scroll_url: initialOffset === undefined ? undefined : location.href,
      __TAURI_INTERNALS__: {
        async invoke(command, { url, scrollY, documentId, sequence, activationOrder, activate, dark, forward } = {}) {
          if (command === 'navigate_history') historySteps.push(forward);
          if (command === 'switch_site') siteSwitches.push(url);
          if (command === 'open_current_page_in_browser') browserOpens.push({ url: location.href });
          if (command === 'refresh_site_controls') controlRefreshes.push(location.href);
          if (command === 'report_page_theme') {
            themeReports.push(dark);
            if (failNextTheme) {
              failNextTheme = false;
              throw Error('simulated rejected theme report');
            }
          }
          if (command !== 'report_site_url') return;
          reports.push({ url, scrollY });
          readingReports.push({ url, scrollY, documentId, sequence, activationOrder, activate });
          if (failNextUrl) {
            failNextUrl = false;
            throw Error('simulated rejected IPC');
          }
          if (activate && activationResponses.length) await activationResponses.shift()();
          if (scrollResponses.has(scrollY)) await scrollResponses.get(scrollY)();
          if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(documentId) ||
              !Number.isSafeInteger(sequence) || sequence < 1 ||
              sequence <= (readingSequences.get(documentId) ?? 0) ||
              (activate && (!Number.isSafeInteger(activationOrder) || activationOrder < 1 ||
                activationOrder <= lastActivationOrder)) ||
              (!activate && activationOrder !== undefined) ||
              (!activate && activeReadingDocument !== documentId)) return;
          if (activate) {
            activeReadingDocument = documentId;
            lastActivationOrder = activationOrder;
          }
          readingSequences.set(documentId, sequence);
          if (saved.url !== url) saved = { url, y: 0 };
          if (scrollY !== undefined) saved.y = scrollY;
        },
      },
    });
    vm.runInNewContext(script, {
      window, document, location, console: { warn() {} },
      getComputedStyle: () => ({ backgroundColor: 'rgb(20, 20, 20)' }),
      performance: { timeOrigin: 1000, now: () => ++now },
      requestAnimationFrame(callback) { frames.push(callback); return frames.length; },
      setTimeout(callback) { const id = Symbol(); timers.set(id, callback); return id; },
      clearTimeout(id) { timers.delete(id); },
      MutationObserver: class { observe() {} disconnect() {} },
      ResizeObserver: class {
        constructor(callback) { this.callback = callback; }
        observe() { resizeObservers.add(this.callback); }
        disconnect() { resizeObservers.delete(this.callback); }
      },
    });
    return {
      fire, location, window, document, controls,
      advanceClock(ms) { now += ms; },
      resize() { for (const callback of resizeObservers) callback(); },
      async flush() {
        for (const frame of frames.splice(0)) frame();
        for (const timer of [...timers.values()]) timer();
        await new Promise(resolve => setImmediate(resolve));
      },
      scroll(y) { window.scrollY = y; fire('scroll'); },
    };
  }
  return {
    newPage,
    get saved() { return saved; },
    reports,
    readingReports,
    scrollResponses,
    themeReports,
    controlRefreshes,
    historySteps,
    siteSwitches,
    browserOpens,
    rejectNextUrl() { failNextUrl = true; },
    rejectNextTheme() { failNextTheme = true; },
    delayNextActivation(response) { activationResponses.push(response); },
  };
}

test('cached back and forward save the restored URL and scroll position', async () => {
  const harness = createHarness();
  const list = harness.newPage('latest');
  list.fire('pageshow', { persisted: false });
  list.scroll(700);
  await list.flush();
  assert.deepEqual(harness.saved, { url: list.location.href, y: 700 });
  assert.equal(harness.reports.filter(report => report.scrollY === undefined).length, 0);
  list.fire('pagehide', { persisted: true });

  const topic = harness.newPage('t/topic/123');
  topic.scroll(1000);
  await topic.flush();
  assert.deepEqual(harness.saved, { url: topic.location.href, y: 1000 });
  topic.fire('pagehide', { persisted: true });

  // A cached page can resume without dispatching a scroll event.
  list.fire('pageshow', { persisted: true });
  await list.flush();
  assert.deepEqual(harness.saved, { url: list.location.href, y: 700 });
  list.fire('pagehide', { persisted: true });

  topic.fire('pageshow', { persisted: true });
  await topic.flush();
  assert.deepEqual(harness.saved, { url: topic.location.href, y: 1000 });
});

test('history controls reflect browser entries and native history updates', () => {
  const navigation = Object.assign(new EventTarget(), { canGoBack: false, canGoForward: false });
  const { controls, window } = createHarness().newPage('latest', undefined, { navigation });
  assert.equal(controls.get('back').disabled, true);
  assert.equal(controls.get('forward').disabled, true);
  navigation.canGoBack = true;
  navigation.dispatchEvent(new Event('currententrychange'));
  assert.equal(controls.get('back').disabled, false);
  window.__linuxdo_desktop_history_controls(false, true);
  assert.equal(controls.get('back').disabled, true);
  assert.equal(controls.get('forward').disabled, false);
});

test('same-URL history changes refresh native controls without saving another URL', async () => {
  const harness = createHarness();
  const page = harness.newPage('latest', undefined, { nativeHistory: true });
  await page.flush();
  assert.equal(harness.controlRefreshes.length, 1);
  const { href } = page.location;
  page.window.history.pushState({ page: 2 }, '', href);
  await page.flush();
  page.fire('popstate', { state: { page: 1 } });
  await page.flush();
  assert.deepEqual(harness.controlRefreshes, [href, href, href]);
  assert.deepEqual(harness.reports, [{ url: href, scrollY: 0 }]);
});

test('the toolbar leaves history shortcuts to the native menu and sends one step per button click', () => {
  const harness = createHarness();
  const { fire, controls } = harness.newPage('latest', undefined, { nativeHistory: true });

  assert.equal(fire('keydown', { key: '[', metaKey: true }), true);
  assert.equal(fire('keydown', { key: ']', ctrlKey: true }), true);
  assert.deepEqual(harness.historySteps, []);

  controls.get('back').dispatchEvent(new Event('click'));
  controls.get('forward').dispatchEvent(new Event('click'));
  assert.deepEqual(harness.historySteps, [false, true]);
});

test('site selector reflects saved custom site changes on an existing page', () => {
  const page = createHarness().newPage('latest');
  const select = page.controls.get('site');
  page.window.__linuxdo_desktop_site = 'https://linux.do/';
  const linuxdo = { title: 'LinuxDo', url: 'https://linux.do/' };
  const custom = { title: '自定义论坛', url: 'https://forum.example.org/start' };
  page.window.__linuxdo_desktop_site_options = [linuxdo, custom];
  page.window.__linuxdo_desktop_refresh_sites();
  assert.deepEqual(select.children.map(option => option.value), ['', linuxdo.url, custom.url]);
  assert.equal(select.value, linuxdo.url);
  page.window.__linuxdo_desktop_site_options = [linuxdo];
  page.window.__linuxdo_desktop_refresh_sites();
  assert.deepEqual(select.children.map(option => option.value), ['', linuxdo.url]);
});

test('opened sites stay visible in order and switching tabs leaves the current URL alone', () => {
  const harness = createHarness();
  const { controls, window, location } = harness.newPage('t/topic/123');
  const select = controls.get('site');
  const tabs = controls.get('site-tabs');
  const linuxdo = { title: 'LinuxDo', url: 'https://linux.do/' };
  const v2ex = { title: 'V2EX', url: 'https://www.v2ex.com/' };
  window.__linuxdo_desktop_site = linuxdo.url;
  window.__linuxdo_desktop_site_options = [linuxdo, v2ex];
  window.__linuxdo_desktop_opened_sites = [linuxdo];
  window.__linuxdo_desktop_refresh_sites();
  assert.deepEqual(tabs.children.map(tab => tab.textContent), ['LinuxDo']);

  select.value = v2ex.url;
  select.dispatchEvent(new Event('change'));
  window.__linuxdo_desktop_opened_sites = [linuxdo, v2ex];
  window.__linuxdo_desktop_refresh_sites();
  assert.deepEqual(tabs.children.map(tab => [tab.textContent, tab.attributes['aria-current']]), [
    ['LinuxDo', 'true'], ['V2EX', 'false'],
  ]);
  tabs.children[0].dispatchEvent(new Event('click'));
  tabs.children[1].dispatchEvent(new Event('click'));
  assert.deepEqual(harness.siteSwitches, [v2ex.url, v2ex.url]);
  assert.equal(location.href, 'https://linux.do/t/topic/123');
});

test('the external browser button uses the native command on configured site pages', () => {
  const harness = createHarness();
  const { controls, location } = harness.newPage('t/topic/123');
  controls.get('open-external').dispatchEvent(new Event('click'));
  assert.deepEqual(harness.browserOpens, [{ url: location.href }]);
  assert.deepEqual(harness.historySteps, []);
  assert.equal(location.href, 'https://linux.do/t/topic/123');
});

test('the external browser button keeps the new-window route for other origins', () => {
  const harness = createHarness();
  const { controls, location } = harness.newPage('latest', undefined, { sitePage: false });
  location.href = 'https://example.org/article';
  controls.get('open-external').dispatchEvent(new Event('click'));
  assert.deepEqual(harness.browserOpens, [{ url: location.href, target: '_blank' }]);
});

test('a missing site home shows a hint instead of navigating to undefined', () => {
  const page = createHarness().newPage('latest', undefined, { sitePage: false });
  let assigned = false;
  page.location.assign = () => { assigned = true; };
  page.controls.get('open-site-home').dispatchEvent(new Event('click'));
  assert.equal(assigned, false);
  assert.match(page.controls.get('notice-text').textContent, /应用菜单「站点」/);
});

test('save confirmation expires independently of settings and recovery notices', async () => {
  const page = createHarness().newPage('latest');
  const notify = page.window.__linuxdo_desktop_notice;
  notify('settings', '设置保存失败');
  notify('saved', '已添加到稍后读');
  assert.match(page.controls.get('notice-text').textContent, /已添加到稍后读/);
  await page.flush();
  assert.equal(page.controls.get('notice-text').textContent, '设置保存失败');
  notify('load', '加载超时');
  assert.equal(page.controls.get('retry-load').hidden, false);
  notify('load', null);
  assert.equal(page.controls.get('retry-load').hidden, true);
  assert.equal(page.controls.get('notice').hidden, false);
  notify('settings', null);
  assert.equal(page.controls.get('notice').hidden, true);
});

test('same-document URL updates preserve the offset without another scroll event', async () => {
  const harness = createHarness();
  const page = harness.newPage('t/topic/123');
  page.scroll(850);
  await page.flush();
  page.window.history.replaceState({}, '', 'https://linux.do/t/topic/123#reply');
  await page.flush();
  assert.deepEqual(harness.saved, { url: page.location.href, y: 850 });
});

test('partial layout cannot overwrite a saved offset and delayed growth restores it', async () => {
  const harness = createHarness();
  const first = harness.newPage('t/topic/123');
  first.scroll(8500);
  await first.flush();
  const page = harness.newPage('t/topic/123', 8500);
  // Layout clamp happens before the native restore callback.
  page.scroll(500);
  await page.flush();
  assert.equal(harness.saved.y, 8500);
  assert.equal(harness.reports.at(-1).scrollY, undefined);

  const root = page.document.scrollingElement = { scrollHeight: 1500, clientHeight: 500 };
  page.window.scrollTo = ({ top }) => page.scroll(Math.min(top, root.scrollHeight - root.clientHeight));
  page.window.__linuxdo_desktop_restore_scroll(page.location.href, 8500);
  page.advanceClock(2600);
  await page.flush();
  assert.equal(page.window.scrollY, 500);
  assert.equal(page.window.__linuxdo_desktop_capture_reading().scrollY, undefined);
  assert.equal(harness.saved.y, 8500);

  page.window.__linuxdo_desktop_release_initial_scroll();
  root.scrollHeight = 11000;
  page.resize();
  await page.flush();
  assert.equal(page.window.scrollY, 8500);
  assert.equal(page.window.__linuxdo_desktop_capture_reading().scrollY, 8500);
});

test('an explicit same-URL document clears the old offset even before scrolling', async () => {
  const harness = createHarness();
  const first = harness.newPage('t/topic/123');
  first.scroll(8500);
  await first.flush();
  assert.equal(harness.saved.y, 8500);

  const explicit = harness.newPage('t/topic/123');
  await explicit.flush();
  assert.deepEqual(harness.reports.at(-1), { url: explicit.location.href, scrollY: 0 });
  assert.deepEqual(harness.saved, { url: explicit.location.href, y: 0 });
  assert.equal(explicit.window.__linuxdo_desktop_capture_reading().scrollY, 0);
});

test('a later document at the initial URL releases the unused restore guard', async () => {
  const harness = createHarness();
  const page = harness.newPage('t/topic/123', 8500);
  page.window.__linuxdo_desktop_release_initial_scroll();
  page.scroll(200);
  await page.flush();
  assert.equal(harness.saved.y, 200);
});

test('user scrolling cancels a pending automatic restore', async () => {
  const harness = createHarness();
  const page = harness.newPage('t/topic/123', 8500);
  const root = page.document.scrollingElement = { scrollHeight: 1500, clientHeight: 500 };
  page.window.scrollTo = ({ top }) => page.scroll(top);
  page.window.__linuxdo_desktop_restore_scroll(page.location.href, 8500);
  page.fire('wheel');
  page.scroll(250);
  root.scrollHeight = 11000;
  await page.flush();
  assert.equal(harness.saved.y, 250);
});

test('failed theme reports retry on focus and cached pages report their theme again', async () => {
  const harness = createHarness();
  harness.rejectNextTheme();
  const page = harness.newPage('latest');
  await page.flush();
  assert.deepEqual(harness.themeReports, [true]);
  page.fire('focus');
  await page.flush();
  assert.deepEqual(harness.themeReports, [true, true]);
  page.fire('focus');
  await page.flush();
  assert.equal(harness.themeReports.length, 2);
  page.fire('pageshow', { persisted: true });
  await page.flush();
  assert.deepEqual(harness.themeReports, [true, true, true]);
});

test('scrolling retries a rejected SPA URL report before sending the offset', async () => {
  const harness = createHarness();
  const page = harness.newPage('latest');
  await page.flush();
  harness.rejectNextUrl();
  page.window.history.pushState({}, '', 'https://linux.do/t/topic/123');
  await page.flush();
  assert.equal(harness.saved.url, 'https://linux.do/latest');

  page.scroll(250);
  await page.flush();
  assert.deepEqual(harness.saved, { url: page.location.href, y: 250 });

  page.location.href = 'https://linux.do/latest';
  page.fire('popstate');
  page.scroll(700);
  await page.flush();
  assert.deepEqual(harness.saved, { url: page.location.href, y: 700 });
});

test('refocusing retries a rejected URL report without requiring a scroll', async () => {
  const harness = createHarness();
  harness.rejectNextUrl();
  const page = harness.newPage('latest');
  await page.flush();
  assert.equal(harness.saved.url, '');

  page.fire('focus');
  await page.flush();
  assert.deepEqual(harness.saved, { url: page.location.href, y: 0 });
  assert.equal(harness.readingReports.at(-1).activate, true);
  assert.ok(harness.readingReports.at(-1).activationOrder > harness.readingReports[0].activationOrder);
});

test('an unanswered scroll report does not block cached back navigation', async () => {
  const harness = createHarness();
  const page = harness.newPage('latest');
  await page.flush();
  let releaseOldScroll;
  const oldScroll = new Promise(resolve => { releaseOldScroll = resolve; });
  harness.scrollResponses.set(250, () => oldScroll);
  page.scroll(250);
  await page.flush();
  page.fire('pagehide', { persisted: true });

  const topic = harness.newPage('t/topic/123');
  await topic.flush();
  page.fire('pageshow', { persisted: true });
  page.scroll(800);
  await page.flush();
  assert.equal(harness.saved.url, page.location.href);
  assert.equal(harness.saved.y, 800);

  releaseOldScroll();
  await page.flush();
  assert.equal(harness.saved.y, 800);
});

test('refocus does not retry a failed position behind the latest position', async () => {
  const harness = createHarness();
  const page = harness.newPage('latest');
  await page.flush();
  harness.scrollResponses.set(250, () => Promise.reject(new Error('simulated failed scroll')));
  page.scroll(250);
  await page.flush();

  let releaseNewScroll;
  const newScroll = new Promise(resolve => { releaseNewScroll = resolve; });
  harness.scrollResponses.set(800, () => newScroll);
  page.scroll(800);
  await page.flush();
  harness.scrollResponses.delete(250);
  page.fire('focus');
  releaseNewScroll();
  await page.flush();
  assert.equal(harness.saved.y, 800);
  assert.equal(harness.reports.filter(report => report.scrollY === 250).length, 1);
});

test('document generations use independent sequences and browser activation orders', async () => {
  const harness = createHarness();
  const first = harness.newPage('latest');
  first.scroll(900);
  await first.flush();

  const nextPage = harness.newPage('t/topic/123');
  await nextPage.flush();
  const [initial, scroll, nextDocument] = harness.readingReports;
  assert.notEqual(initial.documentId, nextDocument.documentId);
  assert.deepEqual([initial.sequence, scroll.sequence, nextDocument.sequence], [1, 2, 1]);
  assert.deepEqual([initial.activate, scroll.activate, nextDocument.activate], [true, false, true]);
  assert.ok(nextDocument.activationOrder > initial.activationOrder);
  assert.equal(scroll.activationOrder, undefined);
  assert.deepEqual(harness.saved, { url: nextPage.location.href, y: 0 });

  nextPage.scroll(300);
  await nextPage.flush();
  assert.deepEqual(harness.saved, { url: nextPage.location.href, y: 300 });
});

test('a stale activation cannot replace a newer same-URL document but pageshow can restore it', async () => {
  const harness = createHarness();
  let releaseOldActivation;
  const oldActivation = new Promise(resolve => { releaseOldActivation = resolve; });
  const oldPage = harness.newPage('t/topic/123');
  harness.delayNextActivation(() => oldActivation);
  await oldPage.flush();
  oldPage.fire('pagehide', { persisted: true });

  const visible = harness.newPage('t/topic/123');
  await visible.flush();
  assert.ok(harness.readingReports[0].activationOrder < harness.readingReports[1].activationOrder);

  releaseOldActivation();
  await oldPage.flush();
  oldPage.scroll(900);
  await oldPage.flush();
  assert.deepEqual(harness.saved, { url: visible.location.href, y: 0 });

  oldPage.fire('pageshow', { persisted: true });
  await oldPage.flush();
  assert.equal(harness.saved.y, 900);
  assert.equal(harness.readingReports.at(-1).documentId, harness.readingReports[0].documentId);
  assert.equal(harness.readingReports.at(-1).sequence, 3);
  assert.ok(harness.readingReports.at(-1).activationOrder > harness.readingReports[1].activationOrder);
});

test('a delayed same-URL document request cannot restore its hidden snapshot', async () => {
  const harness = createHarness();
  const oldPage = harness.newPage('t/topic/123');
  await oldPage.flush();
  let releaseOldScroll;
  const oldScroll = new Promise(resolve => { releaseOldScroll = resolve; });
  harness.scrollResponses.set(900, () => oldScroll);
  oldPage.scroll(900);
  await oldPage.flush();
  oldPage.fire('pagehide', { persisted: true });

  const visible = harness.newPage('t/topic/123');
  await visible.flush();
  assert.equal(harness.saved.y, 0);
  assert.ok(harness.readingReports[1].sequence > harness.readingReports[2].sequence);

  releaseOldScroll();
  await oldPage.flush();
  assert.equal(harness.saved.y, 0);
  assert.equal(harness.reports.filter(report => report.scrollY === 900).length, 1);

  oldPage.fire('pageshow', { persisted: true });
  await oldPage.flush();
  assert.equal(harness.saved.y, 900);
  assert.equal(harness.readingReports.at(-1).documentId, harness.readingReports[0].documentId);
  assert.equal(harness.readingReports.at(-1).sequence, 3);
  assert.equal(harness.readingReports.at(-1).activate, true);
});

test('quit capture reads the current offset before the scroll timer runs', async () => {
  const harness = createHarness();
  const page = harness.newPage('latest');
  await page.flush();
  const initialCapture = page.window.__linuxdo_desktop_capture_reading();
  assert.equal(initialCapture.scrollY, 0);
  page.scroll(800);
  assert.equal(harness.saved.y, 0);
  const captured = page.window.__linuxdo_desktop_capture_reading();
  assert.equal(captured.url, page.location.href);
  assert.equal(captured.scrollY, 800);
  assert.equal(captured.documentId, harness.readingReports[0].documentId);
  assert.equal(captured.sequence, initialCapture.sequence + 1);
  assert.ok(captured.activationOrder > initialCapture.activationOrder);
  page.scroll(0);
  assert.equal(page.window.__linuxdo_desktop_capture_reading().scrollY, 0);
});
