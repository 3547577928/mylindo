const search = document.getElementById('search');
const filter = document.getElementById('filter');
const status = document.getElementById('status');
const list = document.getElementById('entries');
const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);
let entries = [];
let loadFailed = false;
let latestLoad = 0;

function button(label, action, className = '') {
  const control = document.createElement('button');
  control.type = 'button';
  control.textContent = label;
  control.className = className;
  control.addEventListener('click', async () => {
    control.disabled = true;
    try {
      await action();
    } catch {
      status.textContent = '操作失败，请重试。';
    } finally {
      control.disabled = false;
    }
  });
  return control;
}

function render() {
  if (loadFailed) return;
  const query = search.value.trim().toLocaleLowerCase();
  const visible = entries.filter(({ title, read }) =>
    title.toLocaleLowerCase().includes(query) &&
    (filter.value === 'all' || read === (filter.value === 'read')));
  status.textContent = visible.length ? '' : entries.length ? '没有匹配的帖子。' : '还没有保存的页面。';
  list.replaceChildren(...visible.map(({ url, title, site, read }) => {
    const row = document.createElement('li');
    const item = document.createElement('div');
    const metadata = document.createElement('span');
    metadata.className = 'site';
    metadata.textContent = site + ' · ' + (read ? '已读' : '未读');
    item.append(button(title, () => invoke('open_entry', { url }), 'title'), metadata);
    const actions = document.createElement('div');
    actions.className = 'actions';
    actions.append(
      button(read ? '标为未读' : '标为已读', () => update(url, !read)),
      button('移除', () => update(url, null))
    );
    row.append(item, actions);
    return row;
  }));
}

async function load() {
  const request = ++latestLoad;
  try {
    const loaded = await invoke('list_entries');
    if (request !== latestLoad) return;
    entries = loaded;
    loadFailed = false;
    render();
  } catch {
    if (request !== latestLoad) return;
    loadFailed = true;
    list.replaceChildren();
    status.textContent = '无法读取稍后读。请检查应用数据目录中的 reading-list.json，然后重启应用。';
  }
}

async function update(url, read) {
  await invoke('update_entry', { url, read });
  await load();
}

search.addEventListener('input', render);
filter.addEventListener('change', render);
window.addEventListener('focus', load);
load();
