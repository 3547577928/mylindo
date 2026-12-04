import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const script = readFileSync(new URL('../src-tauri/src/site_toolbar.js', import.meta.url), 'utf8');

function createHarness() {
  let saved = { url: '', y: 0 };
  const reports = [];
  let failNextUrl = false;
  function newPage(path) {
    const window = new EventTarget();
    const document = new EventTarget();
    const location = { href: 'https://linux.do/' + path };
    const makeElement = () => Object.assign(new EventTarget(), {
      dataset: {}, append() {}, attachShadow: () => ({ getElementById: makeElement }),
      toggleAttribute() {}, style: { setProperty() {} },
    });
    Object.assign(document, {
      documentElement: makeElement(), createElement: makeElement, readyState: 'complete',
    });
    const frames = [];
    const timers = new Map();
    const fire = (type, fields = {}) => window.dispatchEvent(Object.assign(new Event(type), fields));
    Object.assign(window, {
      location, top: window, scrollY: 0, matchMedia: () => new EventTarget(),
      history: { pushState(_state, _title, url) { location.href = url; }, replaceState() {} },
      __linuxdo_desktop_site_page: true,
      __TAURI_INTERNALS__: {
        async invoke(command, { url, scrollY }) {
          if (command !== 'report_site_url') return;
          reports.push({ url, scrollY });
          if (failNextUrl && scrollY === undefined) {
            failNextUrl = false;
            throw Error('simulated rejected IPC');
          }
          if (scrollY === undefined && saved.url !== url) saved = { url, y: 0 };
          if (scrollY !== undefined && saved.url === url) saved.y = scrollY;
        },
      },
    });
    vm.runInNewContext(script, {
      window, document, location, console: { warn() {} },
      requestAnimationFrame(callback) { frames.push(callback); return frames.length; },
      setTimeout(callback) { const id = Symbol(); timers.set(id, callback); return id; },
      clearTimeout(id) { timers.delete(id); },
      MutationObserver: class { observe() {} disconnect() {} },
    });
    return {
      fire, location, window,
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
    rejectNextUrl() { failNextUrl = true; },
  };
}

test('cached back and forward save the restored URL and scroll position', async () => {
  const harness = createHarness();
  const list = harness.newPage('latest');
  list.fire('pageshow', { persisted: false });
  list.scroll(700);
  await list.flush();
  assert.deepEqual(harness.saved, { url: list.location.href, y: 700 });
  assert.equal(harness.reports.filter(report => report.scrollY === undefined).length, 1);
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
});
