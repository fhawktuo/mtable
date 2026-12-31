// All changes live in this tab. No storage, account, API client or service worker.
const $ = selector => document.querySelector(selector);
const en = new URLSearchParams(location.search).get('lang') === 'en';
const t = (zh, english) => en ? english : zh;
const people = t(['小乔', '阿辰', '安安'], ['Jo', 'Kai', 'Ann']);
const states = t(['待开始', '进行中', '待确认', '已完成'], ['To do', 'In progress', 'In review', 'Done']);
const examples = [
  ['确认摊位平面图', 'Confirm floor plan', 0, 1, '04-08'],
  ['印制市集地图', 'Print maps', 1, 0, '04-12'],
  ['拍摄摊主故事', 'Record vendor stories', 2, 1, '04-10'],
  ['联系咖啡摊主', 'Contact coffee vendors', 1, 3, '04-03'],
  ['校对导览海报', 'Review posters', 2, 2, '04-09'],
  ['准备志愿者手册', 'Write volunteer guide', 0, 0, '04-15'],
  ['提交场地申请', 'Book the venue', 0, 3, '04-02'],
  ['安排现场音乐', 'Book the musicians', 1, 2, '04-11'],
];
const seed = () => examples.map(([zh, english, owner, status, date]) =>
  ({ title: t(zh, english), owner, status, date }));
let tasks = seed();
let view = 'grid';
const content = $('#content');
const search = $('#search');
const filter = $('#filter');
const labels = {
  title: t('春日市集筹备', 'Spring market'),
  privacy: t('虚构数据，仅在当前页面编辑。刷新即重置，请勿填写真实信息。', 'Sample data only. Edits reset on reload. Keep private information out.'),
  badge: t('互动示例', 'Demo'), reset: t('重置示例', 'Reset'), lang: t('English', '中文'),
  grid: t('网格', 'Grid'), board: t('看板', 'Board'), chart: t('统计', 'Summary'),
  add: t('＋ 新任务', '+ New task'), clear: t('清除筛选', 'Clear'),
  scope: t('这是独立的交互示例，完整功能请使用自托管版。', 'This is an interactive sample. Self-host mtable for the full app.'),
  install: t('查看安装指南 ↗', 'Installation guide ↗'),
  question: t('恢复示例并丢弃本页修改？', 'Discard changes and restore the sample?'),
  cancel: t('取消', 'Cancel'), confirm: t('重置', 'Reset'),
};
document.documentElement.lang = en ? 'en' : 'zh-CN';
document.title = 'mtable · ' + labels.title;
for (const [key, value] of Object.entries(labels)) {
  const node = $('#' + key);
  (node.querySelector('span') || node).textContent = value;
}
if (en) $('#install').href = 'https://github.com/fhawktuo/mtable/blob/main/README.en.md#quick-start';
$('#lang').onclick = () => { location.search = en ? '?lang=zh' : '?lang=en'; };
const task = t('任务', 'Task');
const statusLabel = t('状态', 'Status');
const ownerLabel = t('负责人', 'Owner');
const due = t('截止日期', 'Due');
search.placeholder = t('搜索任务或负责人', 'Find a task or owner');
search.setAttribute('aria-label', search.placeholder);
filter.setAttribute('aria-label', t('筛选状态', 'Filter by status'));
filter.add(new Option(t('全部状态', 'All statuses'), ''));
states.forEach((state, i) => filter.add(new Option(state, i)));

function node(tag, text = '', className = '') {
  const el = document.createElement(tag);
  el.textContent = text;
  el.className = className;
  return el;
}

function choice(row, key, items, label) {
  const input = node('select', '', key === 'status' ? 'state s' + row.status : '');
  input.setAttribute('aria-label', label + ' · ' + row.title);
  items.forEach((item, i) => input.add(new Option(item, i)));
  input.value = row[key];
  input.onchange = () => { row[key] = Number(input.value); render(); };
  return input;
}

function entry(row, index) {
  const title = node('input');
  title.maxLength = 48;
  title.value = row.title;
  title.setAttribute('aria-label', task + ' ' + (index + 1));
  title.onkeydown = event => {
    if (event.isComposing) return;
    if (event.key === 'Escape') { title.value = row.title; title.blur(); }
    if (event.key === 'Enter') title.blur();
  };
  title.onblur = () => {
    row.title = title.value.trim() || row.title;
    title.value = row.title;
    status.setAttribute('aria-label', statusLabel + ' · ' + row.title);
    owner.setAttribute('aria-label', ownerLabel + ' · ' + row.title);
    if (search.value && !matches(row)) render();
  };
  const status = choice(row, 'status', states, statusLabel);
  const owner = choice(row, 'owner', people, ownerLabel);
  const date = node('small', row.date);
  if (view === 'grid') {
    const line = node('div', '', 'row');
    line.append(node('span', index + 1), title, status, owner, date);
    return line;
  }
  const card = node('article');
  const meta = node('div');
  meta.append(owner, date);
  card.append(title, meta, status);
  card.draggable = true;
  card.ondragstart = event => event.dataTransfer.setData('application/x-mtable-task', String(index));
  return card;
}

function matches(row) {
  return (!filter.value || row.status === Number(filter.value)) &&
    (row.title + ' ' + people[row.owner]).toLowerCase().includes(search.value.toLowerCase().trim());
}

function lane(i, rows) {
  const col = node('section', '', 'lane s' + i);
  const heading = node('h2', states[i]);
  heading.append(node('small', rows.length));
  col.append(heading);
  for (const row of rows) col.append(entry(row, tasks.indexOf(row)));
  col.ondragover = event => { event.preventDefault(); col.classList.add('over'); };
  col.ondragleave = event => { if (!col.contains(event.relatedTarget)) col.classList.remove('over'); };
  col.ondrop = event => {
    event.preventDefault();
    const index = event.dataTransfer.getData('application/x-mtable-task');
    if (/^\d+$/.test(index) && tasks[index]) tasks[index].status = i;
    render();
  };
  return col;
}

function render() {
  const visible = tasks.filter(matches);
  const done = visible.filter(row => row.status === 3).length;
  for (const tab of document.querySelectorAll('[data-view]')) {
    tab.setAttribute('aria-pressed', String(tab.dataset.view === view));
  }
  $('#clear').hidden = !search.value && !filter.value;
  $('#count').textContent = t('共 ' + visible.length + ' 项 · 完成 ' + done + ' 项', visible.length + ' tasks · ' + done + ' done');
  $('#tip').textContent = {
    grid: t('直接改名或选择状态，再切换到看板。', 'Edit a title or status, then open the board.'),
    board: t('拖动卡片或使用下拉框更改状态。', 'Drag a card or use its status menu.'),
    chart: t('点击状态查看对应任务。', 'Select a bar to see the tasks.'),
  }[view];
  content.replaceChildren();
  if (!visible.length) {
    content.append(node('p', t('没有符合条件的任务。', 'No matching tasks.'), 'empty'));
    return;
  }
  if (view === 'grid') {
    const head = node('div', '', 'row labels');
    for (const label of ['#', task, statusLabel, ownerLabel, due]) head.append(node('span', label));
    content.append(head);
    for (const row of visible) content.append(entry(row, tasks.indexOf(row)));
    return;
  }
  const chart = view === 'chart';
  const box = node('div', '', chart ? 'summary' : 'lanes');
  if (chart) box.append(node('h2', t('完成率 ', 'Completed ') + Math.round(100 * done / visible.length) + '%'));
  states.forEach((state, i) => {
    const rows = visible.filter(row => row.status === i);
    if (!chart) { box.append(lane(i, rows)); return; }
    const bar = node('button', '', 'bar s' + i);
    const meter = node('meter');
    meter.max = visible.length;
    meter.value = rows.length;
    meter.setAttribute('aria-hidden', 'true');
    bar.append(node('span', state), meter, node('span', rows.length));
    bar.onclick = () => { filter.value = String(i); view = 'grid'; render(); };
    box.append(bar);
  });
  content.append(box);
}

for (const button of document.querySelectorAll('[data-view]')) {
  button.onclick = () => { view = button.dataset.view; render(); };
}
search.oninput = filter.onchange = render;
$('#clear').onclick = () => { search.value = filter.value = ''; render(); };
$('#add').onclick = () => {
  tasks.unshift({title: t('新任务', 'New task'), status: Number(filter.value), owner: 0, date: '—'});
  view = 'grid';
  search.value = '';
  render();
  content.querySelector('input').select();
};
const dialog = $('dialog');
$('#reset').onclick = () => { dialog.returnValue = ''; dialog.showModal(); };
dialog.onclose = () => {
  if (dialog.returnValue !== 'reset') return;
  tasks = seed();
  view = 'grid';
  search.value = filter.value = '';
  render();
};
render();
