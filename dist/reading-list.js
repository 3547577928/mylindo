const $ = (id) => document.getElementById(id);

const search = $('search');
const filter = $('filter');
const status = $('status');
const list = $('entries');
const summary = $('summary');
const empty = $('empty');
const emptyTitle = $('empty-title');
const emptyHint = $('empty-hint');
const unreadBadge = $('unread-badge');
const counts = { all: $('count-all'), unread: $('count-unread'), read: $('count-read') };
const segments = Array.from(document.querySelectorAll?.('[data-filter]') ?? []);

const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);

let entries = [];
let loadFailed = false;
let latestLoad = 0;

const hostOf = (url) => {
  const match = /^https?:\/\/([^/?#]+)/i.exec(String(url ?? ''));
  return match ? match[1].replace(/^www\./i, '') : '';
};

const hueOf = (text) => {
  let hash = 0;
  for (const char of String(text ?? '')) hash = (hash * 31 + char.codePointAt(0)) % 360;
  return hash;
};

const setText = (node, value) => { if (node) node.textContent = value; };
const setHidden = (node, hidden) => { if (node) node.hidden = hidden; };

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
      if (status.dataset) status.dataset.tone = 'error';
    } finally {
      control.disabled = false;
    }
  });
  return control;
}

function syncSegments() {
  for (const segment of segments) {
    segment.setAttribute?.('aria-pressed', String(segment.dataset?.filter === filter.value));
  }
}

function syncCounts() {
  const unread = entries.filter((entry) => !entry.read).length;
  setText(counts.all, String(entries.length));
  setText(counts.unread, String(unread));
  setText(counts.read, String(entries.length - unread));
  setText(unreadBadge, unread ? `${unread} 未读` : '');
  setHidden(unreadBadge, unread === 0);
  setText(summary, loadFailed
    ? '读取失败'
    : entries.length
      ? `共 ${entries.length} 篇 · ${unread} 篇未读`
      : '保存跨站帖子，稍后继续读');
}

function showEmpty(title, hint) {
  setText(emptyTitle, title);
  setText(emptyHint, hint);
  setHidden(empty, false);
}

function render() {
  if (loadFailed) return;
  const query = search.value.trim().toLocaleLowerCase();
  const visible = entries.filter(({ title, read }) =>
    title.toLocaleLowerCase().includes(query) &&
    (filter.value === 'all' || read === (filter.value === 'read')));
  status.textContent = '';
  if (status.dataset) status.dataset.tone = '';
  syncSegments();
  syncCounts();
  if (!visible.length) {
    list.replaceChildren();
    if (entries.length) showEmpty('没有匹配的帖子', '换一个关键词，或切换阅读状态。');
    else showEmpty('还没有保存的页面', '在站点页面按 ⌘⇧D 保存当前页面。');
    return;
  }
  setHidden(empty, true);
  list.replaceChildren(...visible.map(({ url, title, site, read }) => {
    const row = document.createElement('li');
    row.className = 'entry';
    if (row.dataset) row.dataset.read = String(read);

    const avatar = document.createElement('span');
    avatar.className = 'avatar';
    avatar.textContent = (site || hostOf(url) || '?').trim().charAt(0);
    avatar.style?.setProperty?.('--hue', String(hueOf(site || url)));

    const text = document.createElement('div');
    text.className = 'entry-text';
    const meta = document.createElement('div');
    meta.className = 'meta';
    const siteName = document.createElement('span');
    siteName.className = 'site';
    siteName.textContent = site;
    const host = document.createElement('span');
    host.className = 'host';
    host.textContent = hostOf(url);
    const state = document.createElement('span');
    state.className = 'state';
    state.textContent = read ? '已读' : '未读';
    meta.append(siteName);
    if (host.textContent) {
      const separator = document.createElement('span');
      separator.className = 'sep';
      separator.textContent = '·';
      meta.append(separator, host);
    }
    meta.append(state);
    text.append(button(title, () => invoke('open_entry', { url }), 'title'), meta);

    const actions = document.createElement('div');
    actions.className = 'actions';
    actions.append(
      button(read ? '标为未读' : '标为已读', () => update(url, !read), 'btn btn-sm btn-ghost'),
      button('移除', () => update(url, null), 'btn btn-sm btn-danger-ghost'),
    );

    row.append(avatar, text, actions);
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
    entries = [];
    list.replaceChildren();
    setHidden(empty, true);
    status.textContent = '无法读取稍后读。修复 reading-list.json 后重新聚焦此窗口即可重试，无需重启。';
    if (status.dataset) status.dataset.tone = 'error';
    syncCounts();
  }
}

async function update(url, read) {
  await invoke('update_entry', { url, read });
  await load();
}

search.addEventListener('input', render);
filter.addEventListener('change', render);
for (const segment of segments) {
  segment.addEventListener('click', () => {
    const value = segment.dataset?.filter;
    if (!value || filter.value === value) return;
    filter.value = value;
    render();
  });
}
window.addEventListener('keydown', (event) => {
  if (event.key === '/' && document.activeElement !== search) {
    event.preventDefault();
    search.focus?.();
  } else if (event.key === 'Escape' && document.activeElement === search) {
    search.blur?.();
  }
});
window.addEventListener('focus', load);
load();
