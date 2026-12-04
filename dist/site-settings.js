const form = document.getElementById('settings');
const fields = document.getElementById('fields');
const save = document.getElementById('save');
const enabled = document.getElementById('enabled');
const builtIn = document.getElementById('built-in');
const custom = document.getElementById('custom');
const status = document.getElementById('status');
const removedBuiltIn = new Set();
window.showStorageWarning = (message) => {
  const warning = document.getElementById('storage-warning');
  warning.textContent = message ?? '';
  warning.hidden = !message;
};
const invoke = (name, args) => window.__TAURI_INTERNALS__.invoke(name, args);

function field(text, type, value) {
  const label = document.createElement('label');
  const input = document.createElement('input');
  input.type = type;
  input.setAttribute('aria-label', text);
  if (type === 'checkbox') {
    input.checked = value;
    label.className = 'check';
    label.append(input);
  } else {
    input.value = value;
    input.required = true;
    input.placeholder = text;
    label.append(input);
  }
  return { label, input };
}

function addRow({ id, title = '', url = '' } = {}, preload = false) {
  const row = document.createElement('div');
  row.className = 'row';
  if (id !== undefined) row.dataset.id = String(id);
  const name = field('名称', 'text', title);
  const address = field('网址', 'url', url);
  const load = field('预加载', 'checkbox', preload);
  const remove = document.createElement('button');
  remove.type = 'button';
  remove.className = 'remove';
  remove.textContent = '移除';
  remove.onclick = () => row.remove();
  const inputs = document.createElement('div');
  inputs.className = 'inputs';
  inputs.append(name.label, address.label);
  row.append(inputs, load.label, remove);
  custom.append(row);
  return name.input;
}

function render(settings) {
  const preload = new Set(settings.preload);
  enabled.checked = settings.preload_enabled;
  builtIn.replaceChildren();
  removedBuiltIn.clear();
  custom.replaceChildren();
  for (const [key, title] of settings.built_in) {
    const row = document.createElement('div');
    row.className = 'built-in-row';
    const name = document.createElement('span');
    name.textContent = title;
    const control = field('预加载', 'checkbox', preload.has(key));
    control.input.value = key;
    control.input.setAttribute('aria-label', '预加载 ' + title);
    const remove = document.createElement('button');
    remove.type = 'button';
    remove.className = 'remove';
    remove.textContent = '移除';
    remove.setAttribute('aria-label', '移除 ' + title);
    remove.onclick = () => {
      removedBuiltIn.add(key);
      row.remove();
    };
    row.append(name, control.label, remove);
    builtIn.append(row);
  }
  for (const site of settings.custom) {
    addRow(site, preload.has('custom-' + site.id));
  }
}

document.getElementById('add').onclick = () => addRow().focus();
form.addEventListener('submit', async (event) => {
  event.preventDefault();
  const rows = Array.from(custom.children, (row) => {
    const [title, url, preload] = row.querySelectorAll('input');
    return { id: row.dataset.id === undefined ? null : Number(row.dataset.id),
      title: title.value, url: url.value, preload: preload.checked };
  });
  fields.disabled = save.disabled = true;
  status.textContent = '正在保存…';
  try {
    render(await invoke('save_site_settings', {
      custom: rows,
      removedBuiltIn: Array.from(removedBuiltIn),
      preload: Array.from(builtIn.querySelectorAll('input:checked'), (input) => input.value),
      preloadEnabled: enabled.checked,
    }));
    status.textContent = '设置已应用。预加载设置将在下次启动生效。';
  } catch (error) {
    status.textContent = String(error);
  } finally {
    fields.disabled = save.disabled = false;
  }
});

invoke('get_site_settings').then((settings) => {
  render(settings);
  fields.disabled = save.disabled = false;
}, () => { status.textContent = '无法读取站点设置。请重新打开设置窗口。'; });
