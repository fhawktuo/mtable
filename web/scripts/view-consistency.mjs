import assert from 'node:assert/strict';

export async function checkViewConsistency({ api, go, waitFor, evaluate, sel, stamp }) {
  const post = async (path, data) => {
    const { status, json } = await api('POST', path, data);
    assert.ok(status === 201 || status === 200, path + ' ' + JSON.stringify(json));
    return json;
  };
  const base = await post('/bases', { name: '视图一致性 ' + stamp });
  try {
    await go('/no-workspace');
    await waitFor('location.pathname === "/" && ' + sel('[data-account-menu]'));
    const aux = await post('/bases/' + base.id + '/tables', { name: '协同恢复' });
    assert.equal((await api('DELETE', '/tables/' + aux.id)).status, 204);
    await go('/bases/' + base.id + '/settings/trash');
    const trashed = sel('[data-trash-id="' + aux.id + '"]');
    await waitFor(trashed);
    await post('/trash/table/' + aux.id + '/restore');
    await waitFor('!' + trashed);
    assert.equal((await api('GET', '/tables/' + aux.id)).json.name, '协同恢复');
    console.log('✅ 已加入空间自动返回工作台，其他会话恢复后回收站自动移除条目');

    const table = await post('/bases/' + base.id + '/tables', {
      name: '进度',
      fields: [
        { name: '日期', type: 'date' },
        { name: '已完成', type: 'checkbox' },
        { name: '标签', type: 'multiSelect', options: { choices: [{ name: '生产' }, { name: '采购' }] } },
      ],
    });
    const field = type => table.fields.find(f => f.type === type);
    const day = field('date').id, done = field('checkbox').id, tags = field('multiSelect').id;
    const title = table.primaryFieldId;
    const tablePath = '/tables/' + table.id, path = '/bases/' + base.id + '/' + table.id + '/';
    const create = data => post(tablePath + '/records', { data });
    await create({ [title]: '已办', [done]: true, [tags]: field('multiSelect').options.choices.map(c => c.id) });
    await create({ [title]: '待办', [done]: false, [tags]: [] });
    await create({ [title]: '未填' });
    const groups = () => evaluate(`[...document.querySelectorAll('section[data-stack]')].map(s =>
      [s.dataset.stack, [...s.querySelectorAll('[data-card]')].map(c => c.dataset.card).sort()]).sort()`);
    const boards = [];
    for (const [name, id] of [['按标签', tags], ['按完成状态', done]]) {
      const view = await post(tablePath + '/views', { type: 'kanban', name, config: { groupFieldId: id, hideEmptyStacks: false } });
      const link = await post('/views/' + view.id + '/public-links', { fieldIds: [title, id] });
      await go(path + view.id);
      await waitFor(sel('section[data-stack] [data-card]'));
      const expected = await groups();
      assert.equal(expected.length, id === tags ? 3 : 2);
      boards.push({ name, expected, token: link.token });
    }
    for (const board of [boards[0], boards[1], boards[0]]) {
      await go('/public/shares#token=' + encodeURIComponent(board.token));
      await waitFor(sel('[data-public-share] h1') + '?.innerText.includes(' + JSON.stringify(board.name) + ') && !location.hash');
      await waitFor(sel('section[data-stack] [data-card]'));
      assert.deepEqual(await groups(), board.expected, '公开看板分组不一致 ' + board.name);
    }
    console.log('✅ 同标签页来回切换两个分享链接，复选框、空值、多选逐组回读一致');

    for (let offset = 3; offset < 1000; offset += 100) {
      await post(tablePath + '/records/bulk', { inserts: Array.from({ length: Math.min(100, 1000 - offset) },
        (_, i) => ({ data: { [title]: '未排期 ' + (offset + i) } })) });
    }
    const view = await post(tablePath + '/views', { name: '排程', type: 'gantt', config: { startFieldId: day, endFieldId: day } });
    const task = await create({ [title]: '唯一已排期任务', [day]: '2026-12-29' });
    const first = await post('/views/' + view.id + '/records/search', { limit: 1000 });
    assert.equal(first.records.length, 1000);
    assert.ok(first.page.nextCursor && !first.records.some(r => r.id === task.id));
    await go(path + view.id);
    await waitFor(sel('[data-gantt-bar="' + task.id + '"]'));
    assert.equal(await evaluate('document.querySelectorAll("[data-gantt-bar]").length'), 1);
    console.log('✅ 甘特图显示第 1001 条唯一已排期记录');
  } finally {
    await api('DELETE', '/bases/' + base.id);
  }
}
