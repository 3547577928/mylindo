import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const script = readFileSync(new URL('../dist/site-settings.js', import.meta.url), 'utf8');

class Element extends EventTarget {
  constructor(tagName = 'div') {
    super();
    this.tagName = tagName;
    this.children = [];
    this.dataset = {};
    this.attributes = {};
    this.className = '';
    this.textContent = '';
    this.value = '';
    this.checked = false;
    this.disabled = false;
    this.hidden = false;
    this.parent = null;
  }

  append(...children) {
    for (const child of children) {
      child.parent = this;
      this.children.push(child);
    }
  }

  replaceChildren(...children) {
    for (const child of this.children) child.parent = null;
    this.children = [];
    this.append(...children);
  }

  replaceWith(replacement) {
    const index = this.parent.children.indexOf(this);
    this.parent.children[index] = replacement;
    replacement.parent = this.parent;
    this.parent = null;
  }

  remove() {
    if (!this.parent) return;
    this.parent.children.splice(this.parent.children.indexOf(this), 1);
    this.parent = null;
  }

  setAttribute(name, value) {
    this.attributes[name] = value;
  }

  querySelectorAll(selector) {
    const matches = [];
    const visit = element => {
      for (const child of element.children) {
        if (selector === 'input' && child.tagName === 'input') matches.push(child);
        if (selector === 'input:checked' && child.tagName === 'input' && child.checked) {
          matches.push(child);
        }
        visit(child);
      }
    };
    visit(this);
    return matches;
  }

  focus() {}
}

function findButton(root, label) {
  if (root.attributes['aria-label'] === label) return root;
  for (const child of root.children) {
    const match = findButton(child, label);
    if (match) return match;
  }
  return null;
}

test('restoring one built-in site preserves other removals and custom edits', async () => {
  const ids = [
    'settings', 'fields', 'save', 'restore-backup', 'enabled', 'background-limit', 'built-in', 'custom', 'custom-empty', 'status',
    'add', 'storage-warning',
  ];
  const elements = Object.fromEntries(ids.map(id => [id, new Element(id === 'settings' ? 'form' : 'div')]));
  const document = {
    getElementById: id => elements[id],
    createElement: tagName => new Element(tagName),
  };
  const initial = {
    built_in: [['linuxdo', 'LinuxDo'], ['juejin', 'Juejin']],
    removed_built_in: [['v2ex', 'V2EX'], ['nodeseek', 'NodeSeek']],
    custom: [{ id: 7, title: 'Example', url: 'https://example.com/' }],
    preload: ['linuxdo'],
    preload_enabled: true,
    background_limit: 2,
  };
  const saves = [];
  const window = {
    __TAURI_INTERNALS__: {
      async invoke(command, args) {
        if (command === 'get_site_settings') return initial;
        if (command === 'settings_backup_available') return false;
        if (command === 'save_site_settings') {
          saves.push(args);
          return {
            ...initial,
            custom: args.custom,
            removed_built_in: initial.removed_built_in.filter(([key]) => key !== 'v2ex'),
            preload: args.preload,
            preload_enabled: args.preloadEnabled,
          };
        }
        throw new Error(`Unexpected command: ${command}`);
      },
    },
  };
  vm.runInNewContext(script, { window, document, Event });
  await new Promise(resolve => setImmediate(resolve));

  const customTitle = elements.custom.querySelectorAll('input')[0];
  customTitle.value = 'Edited example';
  findButton(elements['built-in'], '恢复 V2EX').onclick();

  assert.ok(findButton(elements['built-in'], '恢复 NodeSeek'));
  assert.equal(findButton(elements['built-in'], '恢复 V2EX'), null);
  assert.equal(elements.custom.querySelectorAll('input')[0].value, 'Edited example');

  elements.settings.dispatchEvent(new Event('submit', { cancelable: true }));
  await new Promise(resolve => setImmediate(resolve));

  assert.equal(saves.length, 1);
  assert.deepEqual(Array.from(saves[0].removedBuiltIn), ['nodeseek']);
  assert.equal(saves[0].custom[0].title, 'Edited example');
  assert.deepEqual(Array.from(saves[0].preload), ['linuxdo']);
  assert.equal(saves[0].backgroundLimit, 2);
});
