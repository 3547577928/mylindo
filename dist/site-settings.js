const form = document.getElementById('settings');
const fields = document.getElementById('fields');
const save = document.getElementById('save');
const restoreBackup = document.getElementById('restore-backup');
const enabled = document.getElementById('enabled');
const backgroundLimit = document.getElementById('background-limit');
const builtIn = document.getElementById('built-in');
const custom = document.getElementById('custom');
const customEmpty = document.getElementById('custom-empty');
const status = document.getElementById('status');
const addButton = document.getElementById('add');
const removedBuiltIn = new Set();
let backupAvailable = false;

window.showStorageWarning = (message) => {
  const warning = document.getElementById('storage-warning');
  warning.textContent = message ?? '';
  warning.hidden = !message;
};

const invoke = (name, args) => window.__TAURI_INTERNALS__.invoke(name, args);

const setStatus = (message, tone = '') => {
  status.textContent = message;
  status.dataset.tone = tone;
};

function field(text, type, value) {
  const label = document.createElement('label');
  const input = document.createElement('input');
  input.type = type;
  input.setAttribute('aria-label', text);
  if (type === 'checkbox') {
    input.checked = value;
    input.className = 'switch';
    label.className = 'check';
    label.append(input);
  } else {
    input.value = value;
    input.required = true;
    input.placeholder = text;
    input.className = 'input';
    label.append(input);
  }
  return { label, input };
}

function removeButton(label, onRemove) {
  const remove = document.createElement('button');
  remove.type = 'button';
  remove.className = 'btn btn-sm btn-danger-ghost';
  remove.textContent = '移除';
  remove.setAttribute('aria-label', label);
  remove.onclick = onRemove;
  return remove;
}

function syncCustomEmpty() {
  customEmpty.hidden = custom.children.length > 0;
}

function restoreButton(label, onRestore) {
  const restore = document.createElement('button');
  restore.type = 'button';
  restore.className = 'btn btn-sm btn-ghost';
  restore.textContent = '恢复';
  restore.setAttribute('aria-label', '恢复 ' + label);
  restore.onclick = onRestore;
  return restore;
}

function addRow({ id, title = '', url = '' } = {}, preload = false) {
  const row = document.createElement('div');
  row.className = 'row';
  if (id !== undefined) row.dataset.id = String(id);
  const name = field('名称', 'text', title);
  const address = field('网址', 'url', url);
  const load = field('预加载', 'checkbox', preload);
  load.input.setAttribute('aria-label', '预加载 ' + (title || '新站点'));
  const inputs = document.createElement('div');
  inputs.className = 'inputs';
  inputs.append(name.label, address.label);
  row.append(inputs, load.label, removeButton('移除自定义站点', () => {
    row.remove();
    syncCustomEmpty();
  }));
  custom.append(row);
  syncCustomEmpty();
  return name.input;
}

function builtInRow(key, title, preload, removed = false) {
  const row = document.createElement('div');
  row.className = 'built-in-row';
  const name = document.createElement('div');
  name.className = 'name';
  const avatar = document.createElement('span');
  avatar.className = 'avatar';
  avatar.textContent = title.trim().charAt(0);
  const text = document.createElement('span');
  text.textContent = title;
  name.append(avatar, text);
  if (removed) {
    const spacer = document.createElement('span');
    spacer.className = 'col-label';
    spacer.textContent = '已移除';
    row.append(name, spacer, restoreButton(title, () => {
      removedBuiltIn.delete(key);
      row.replaceWith(builtInRow(key, title, false));
    }));
  } else {
    const control = field('预加载', 'checkbox', preload);
    control.input.value = key;
    control.input.setAttribute('aria-label', '预加载 ' + title);
    row.append(name, control.label, removeButton('移除 ' + title, () => {
      removedBuiltIn.add(key);
      row.remove();
    }));
  }
  return row;
}

function render(settings) {
  const preload = new Set(settings.preload);
  enabled.checked = settings.preload_enabled;
  backgroundLimit.value = String(settings.background_limit ?? 0);
  builtIn.replaceChildren();
  removedBuiltIn.clear();
  for (const [key] of settings.removed_built_in) removedBuiltIn.add(key);
  custom.replaceChildren();
  for (const [key, title] of settings.built_in) {
    builtIn.append(builtInRow(key, title, preload.has(key)));
  }
  for (const [key, title] of settings.removed_built_in) {
    builtIn.append(builtInRow(key, title, false, true));
  }
  for (const site of settings.custom) {
    addRow(site, preload.has('custom-' + site.id));
  }
  syncCustomEmpty();
}

addButton.onclick = () => addRow().focus();

form.addEventListener('submit', async (event) => {
  event.preventDefault();
  const rows = Array.from(custom.children, (row) => {
    const [title, url, preload] = row.querySelectorAll('input');
    return {
      id: row.dataset.id === undefined ? null : Number(row.dataset.id),
      title: title.value,
      url: url.value,
      preload: preload.checked,
    };
  });
  fields.disabled = save.disabled = restoreBackup.disabled = true;
  setStatus('正在保存…');
  try {
    render(await invoke('save_site_settings', {
      custom: rows,
      removedBuiltIn: Array.from(removedBuiltIn),
      preload: Array.from(builtIn.querySelectorAll('input:checked'), (input) => input.value),
      preloadEnabled: enabled.checked,
      backgroundLimit: Number(backgroundLimit.value),
    }));
    setStatus('设置已应用。预加载设置将在下次启动生效。', 'ok');
  } catch (error) {
    setStatus(String(error), 'error');
  } finally {
    fields.disabled = save.disabled = false;
    restoreBackup.disabled = !backupAvailable;
  }
});

restoreBackup.addEventListener('click', async () => {
  if (!window.confirm('将恢复上一次保存前的设置并重启应用。当前未保存的修改会丢失，是否继续？')) return;
  fields.disabled = save.disabled = restoreBackup.disabled = true;
  setStatus('正在恢复备份…');
  try {
    await invoke('restore_settings_backup');
  } catch (error) {
    setStatus(String(error), 'error');
    fields.disabled = save.disabled = false;
    restoreBackup.disabled = !backupAvailable;
  }
});

invoke('get_site_settings').then((settings) => {
  render(settings);
  fields.disabled = save.disabled = false;
}, () => { setStatus('无法读取站点设置。请重新打开设置窗口。', 'error'); });

invoke('settings_backup_available').then((available) => {
  backupAvailable = available;
  restoreBackup.disabled = !available;
}, () => { restoreBackup.disabled = true; });
