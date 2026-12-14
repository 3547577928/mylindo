import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const script = readFileSync(new URL('../dist/reading-list.js', import.meta.url), 'utf8');

test('out-of-order loads cannot replace the latest reading list or its status', async () => {
  const requests = [];
  const makeElement = () => Object.assign(new EventTarget(), {
    value: '',
    append() {},
    replaceChildren(...children) { this.children = children; },
  });
  const elements = {
    search: makeElement(), status: makeElement(), entries: makeElement(), filter: makeElement(),
  };
  elements.filter.value = 'all';
  const window = Object.assign(new EventTarget(), {
    __TAURI_INTERNALS__: {
      invoke: () => new Promise((resolve, reject) => requests.push({ resolve, reject })),
    },
  });
  vm.runInNewContext(script, {
    window,
    document: { getElementById: id => elements[id], createElement: makeElement },
  });
  window.dispatchEvent(new Event('focus'));
  window.dispatchEvent(new Event('focus'));
  requests[2].resolve([{ title: '当前条目', site: 'LinuxDo', read: false, url: 'https://linux.do/' }]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(elements.entries.children.length, 1);
  requests[0].resolve([]);
  requests[1].reject(new Error('outdated failure'));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(elements.entries.children.length, 1);
  assert.equal(elements.status.textContent, '');
});

test('segmented buttons switch the reading status filter', () => {
  const makeElement = () => Object.assign(new EventTarget(), {
    value: '', dataset: {}, children: [],
    append() {}, replaceChildren(...children) { this.children = children; },
  });
  const elements = {
    search: makeElement(), status: makeElement(), entries: makeElement(), filter: makeElement(),
  };
  elements.filter.value = 'all';
  const segments = ['all', 'unread', 'read'].map((value) => {
    const segment = Object.assign(new EventTarget(), { dataset: { filter: value } });
    return segment;
  });
  const document = {
    getElementById: (id) => elements[id],
    createElement: makeElement,
    querySelectorAll: () => segments,
  };
  const window = Object.assign(new EventTarget(), {
    __TAURI_INTERNALS__: { invoke: () => new Promise(() => {}) },
  });
  vm.runInNewContext(script, { window, document, Event });
  assert.equal(elements.filter.value, 'all');
  segments[2].dispatchEvent(new Event('click'));
  assert.equal(elements.filter.value, 'read');
  segments[1].dispatchEvent(new Event('click'));
  assert.equal(elements.filter.value, 'unread');
});
