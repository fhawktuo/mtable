import assert from 'node:assert/strict';

// 通过 CDP 暂停指定请求，手动放行。所有写入都走真实接口，最终状态由独立会话回读。
export async function runReviewSmoke({ api, click, press, go, evaluate, sel, send, byText, waitFor, insertText, sleep, stamp }) {
  const request = async (method, path, body) => {
    const result = await api(method, path, body);
    assert.ok(result.status >= 200 && result.status < 300, method + ' ' + path + ' ' + JSON.stringify(result.json));
    return result.json;
  };
  const resize = (width, height) => send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
  const hold = (method, path) => evaluate(`(() => {
    const original = window.fetch;
    window.fetch = async (url, options) => {
      if ((options?.method ?? 'GET') === ${JSON.stringify(method)} && new URL(url, location.href).pathname.endsWith(${JSON.stringify(path)})) {
        window.fetch = original;
        await new Promise(resolve => { window.releaseRequest = resolve; });
      }
      return original(url, options);
    };
  })()`);
  const release = () => evaluate('window.releaseRequest(); delete window.releaseRequest');
  const base = await request('POST', '/bases', { name: '前端回归 ' + stamp });
  try {
    const table = await request('POST', '/bases/' + base.id + '/tables', {
      name: '采购计划与关联跟踪',
      fields: [
        { name: '说明', type: 'singleLineText' }, { name: '附件', type: 'attachment' },
        { name: '计划日期', type: 'dateTime' },
        { name: '标签', type: 'multiSelect', options: { choices: ['甲', '乙', '丙', '研发，市场', '研发', '市场'].map(name => ({ name })) } },
      ],
    });
    const field = (name) => table.fields.find(f => f.name === name);
    const primary = table.primaryFieldId, note = field('说明').id, files = field('附件').id, tags = field('标签').id;
    const ids = field('标签').options.choices.map(o => o.id);
    const path = '/bases/' + base.id + '/' + table.id + '/';
    const records = '/tables/' + table.id + '/records';
    const record = await request('POST', records, { data: { [primary]: '采购条目1', [tags]: ids.slice(0, 2) } });
    const recordPath = '/records/' + record.id;
    const read = () => request('GET', recordPath);
    const save = sel('[data-record-save]'), input = sel('[data-field="' + note + '"] input');
    const open = async () => {
      const point = await evaluate(`(() => {
        const rect = document.querySelector('[data-open-record]').parentElement.parentElement.getBoundingClientRect();
        return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
      })()`);
      await send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point });
      await click(sel('[data-open-record]'));
    };
    const escape = () => press('Escape', 'Escape', 27);
    await go(path + table.views[0].id);
    await waitFor(sel('[data-open-record]'));
    await hold('GET', recordPath);
    await open();
    await waitFor('window.releaseRequest && ' + save + '?.disabled');
    await evaluate(save + '.click()');
    await release();
    await waitFor(input);
    const search = () => request('POST', '/views/' + table.views[0].id + '/records/search', { limit: 10 });
    assert.equal((await search()).records.length, 1, '加载中误新增记录');
    await click(input);
    await insertText('草稿 A');
    const remote = await request('PATCH', recordPath + '?expectedVersion=' + record.version, { data: { [note]: '已提交的 B' } });
    await click(save);
    await waitFor(sel('[data-conflict-diff]'));
    await escape();
    await waitFor('!' + sel('[data-conflict-diff]'));
    assert.equal(await evaluate(input + '.value'), '草稿 A');
    await click(sel('[data-record-close]'));
    await click(sel('[data-record-discard]'));
    await waitFor('!' + sel('[data-record-drawer]'));
    await escape();
    assert.equal((await read()).version, remote.version);
    assert.equal((await read()).data[note], '已提交的 B');
    console.log('✅ 加载期间禁止误新增，冲突后取消、放弃及 Esc 不覆盖远端值');

    await open();
    await waitFor(input);
    await click(input);
    await insertText('编辑中');
    await resize(375, 740);
    await click(byText('[data-record-actions] button', '只读分享'));
    await waitFor(byText('.ant-modal-title', '分享单条记录'));
    assert.equal((await read()).version, remote.version);
    await click(sel('.ant-modal .ant-modal-close'));
    await resize(1500, 900);
    await evaluate(`(() => {
      const original = XMLHttpRequest.prototype.send;
      XMLHttpRequest.prototype.send = function(body) {
        if (body?.get?.('file')?.name === 'a.txt') {
          XMLHttpRequest.prototype.send = original;
          window.releaseFile = () => original.call(this, body);
        } else original.call(this, body);
      };
      window.dropFile = name => {
        const dataTransfer = new DataTransfer();
        dataTransfer.items.add(new File([name], name, { type: 'text/plain' }));
        document.querySelector('[data-attachment-drop]').dispatchEvent(new DragEvent('drop', { bubbles: true, dataTransfer }));
      };
      window.dropFile('a.txt');
    })()`);
    await waitFor('window.releaseFile');
    await evaluate('window.dropFile("b.txt")');
    await waitFor(sel('[data-file-item]') + '?.innerText.includes("b.txt")');
    assert.equal(await evaluate(save + '.disabled'), true);
    await evaluate('window.releaseFile()');
    await waitFor('document.querySelectorAll("[data-file-item]").length === 2 && !' + save + '.disabled');
    await click(save);
    await waitFor(save + '.disabled && !' + save + '.classList.contains("ant-btn-loading")');
    assert.deepEqual((await read()).data[files].map(f => f.name).sort(), ['a.txt', 'b.txt']);
    console.log('✅ 手机只读分享和保存命中分离，逆序上传后两个附件均已落库');

    const view = await request('POST', '/tables/' + table.id + '/views', {
      name: '看板多选', type: 'kanban', config: { groupFieldId: tags, hideEmptyStacks: false },
    });
    await go(path + view.id);
    await waitFor('document.querySelectorAll("section[data-stack] [data-card]").length === 2');
    const [from, to] = await evaluate(`(() => {
      const stacks = document.querySelectorAll('section[data-stack]');
      return [stacks[0].querySelector('[data-card]'), stacks[2].children[1]].map(e => {
        const r = e.getBoundingClientRect();
        return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
      });
    })()`);
    const mouse = (type, point, buttons) => send('Input.dispatchMouseEvent', { type, button: 'left', buttons, clickCount: 1, ...point });
    await mouse('mouseMoved', from, 0);
    await mouse('mousePressed', from, 1);
    for (let i = 1; i <= 23; i++) {
      await mouse('mouseMoved', { x: from.x + (to.x - from.x) * i / 23, y: from.y + (to.y - from.y) * i / 23 }, 1);
      await sleep(40);
    }
    await mouse('mouseReleased', to, 0);
    await waitFor('document.querySelectorAll("section[data-stack]")[2].querySelector("[data-card]")');
    for (let i = 0; i < 50 && (await read()).data[tags].includes(ids[0]); i++) await sleep(100);
    assert.deepEqual((await read()).data[tags].sort(), ids.slice(1, 3).sort());
    console.log('✅ 甲、乙两列中的同一张卡片从甲拖到丙，仅替换甲');

    const fill = async (el, text) => {
      await click(el);
      await evaluate(el + '.select()');
      await insertText(text);
    };
    const readUntil = async (predicate) => {
      for (let i = 0; i < 60; i++) {
        const value = await read();
        if (predicate(value)) return value;
        await sleep(100);
      }
      throw new Error('接口回读未得到预期记录 ' + JSON.stringify(await read()));
    };
    const first = await request('POST', records, { data: { [primary]: '研发', [tags]: [ids[3]] } });
    await request('POST', records + '/bulk', { inserts: Array.from({ length: 85 }, (_, i) => ({ data: { [primary]: '合同' + i } })) });
    const cell = (id, key) => '[data-cell="' + id + ':' + key + '"]';
    const home = path + table.views[0].id;
    await go(home);
    await waitFor(sel(cell(record.id, tags)));
    await click(sel(cell(first.id, tags)));
    const copied = await evaluate(`(() => {
      const clipboardData = new DataTransfer();
      document.querySelector('[data-cell-selected]').dispatchEvent(new ClipboardEvent('copy', { bubbles: true, clipboardData }));
      return clipboardData.getData('text/plain');
    })()`);
    const paste = async (key, text) => {
      await click(sel(cell(record.id, key)));
      await evaluate(`(() => {
        const clipboardData = new DataTransfer();
        clipboardData.setData('text/plain', ${JSON.stringify(text)});
        document.querySelector('[data-cell-selected]').dispatchEvent(new ClipboardEvent('paste', { bubbles: true, clipboardData }));
      })()`);
    };
    await paste(tags, copied);
    const pasted = await readUntil(r => r.data[tags]?.includes(ids[3]));
    assert.deepEqual(pasted.data[tags], [ids[3]]);
    await paste(field('计划日期').id, '2026-02-31 13:00');
    await waitFor('document.body.innerText.includes("日期格式不正确")');
    assert.equal((await read()).version, pasted.version);
    console.log('✅ 网格复制多选项保留原值，非法日期拒绝写入');

    const titleCell = cell(record.id, primary), noteCell = cell(record.id, note);
    const enter = () => press('Enter', 'Enter', 13);
    await hold('PATCH', recordPath);
    await click(sel(titleCell));
    await enter();
    await fill(sel(titleCell + ' input'), '连改甲');
    await press('Tab', 'Tab', 9);
    await waitFor('window.releaseRequest');
    await enter();
    await fill(sel(noteCell + ' input'), '连改乙');
    await enter();
    await release();
    await readUntil(r => r.data[primary] === '连改甲' && r.data[note] === '连改乙');
    await click(sel(noteCell));
    await enter();
    const noteInput = sel(noteCell + ' input');
    await fill(noteInput, '未提交说明');
    const scroll = sel('[data-grid-scroll]');
    await evaluate(scroll + '.scrollTop = 1700');
    await waitFor(scroll + '.scrollTop > 1200');
    await evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))');
    await evaluate(scroll + '.scrollTop = 0');
    await waitFor(noteInput + '?.value === "未提交说明"');
    assert.equal((await read()).data[note], '连改乙');
    await escape();
    await click(byText('button', '新建字段'));
    const fieldName = sel('#field-drawer-name');
    await fill(fieldName, '项目实际费用');
    await request('POST', '/tables/' + table.id + '/fields', { name: '其他同时添加的列', type: 'singleLineText' });
    await waitFor('document.body.innerText.includes("其他同时添加的列")');
    assert.equal(await evaluate(fieldName + '.value'), '项目实际费用');
    await escape();
    console.log('✅ 浏览器连续提交、虚拟行滚动与实时新增字段均保留输入');

    await go(home + '?record=' + record.id);
    await waitFor(input);
    await hold('PATCH', recordPath);
    await fill(input, '版本一');
    await click(save);
    await waitFor('window.releaseRequest');
    await fill(input, '版本二');
    await release();
    await readUntil(r => r.data[note] === '版本一');
    await waitFor('!' + save + '.disabled && !' + save + '.classList.contains("ant-btn-loading")');
    assert.equal(await evaluate(input + '.value'), '版本二');
    await click(sel('[data-record-close]'));
    await click(sel('[data-record-discard]'));
    await waitFor('!location.search.includes("record=") && !' + sel('[data-record-drawer]'));
    console.log('✅ 保存响应保留下一版草稿，链接记录确认放弃后仅关闭一次');

    await go('/members');
    const mail = sel('[data-invite-email]');
    await waitFor(mail);
    await hold('POST', '/invites');
    await fill(mail, 'review-' + base.id + '@example.test');
    await enter();
    await waitFor('window.releaseRequest');
    await enter();
    await release();
    const invitations = async () => (await request('GET', '/invites')).items.filter(i => i.email === 'review-' + base.id + '@example.test');
    for (let i = 0; i < 40 && !(await invitations()).length; i++) await sleep(100);
    const list = await invitations();
    assert.equal(list.length, 1);
    await request('DELETE', '/invites/' + list[0].id);
    console.log('✅ 邀请连续回车只创建一次');

    await click(sel('[data-account-menu]'));
    await click(byText('[role=menuitem]', '系统设置'));
    const mb = sel('[data-setting="general.maxUploadBytes"] input');
    await waitFor(mb);
    await fill(mb, '98');
    await click(sel('h1'));
    await click(sel('[data-settings-tab="notifications"]'));
    await waitFor('location.pathname.endsWith("/notifications")');
    await evaluate('history.back()');
    await waitFor(mb + '?.value === "98"');
    await click(sel('header a'));
    await click(byText('.ant-modal button', '继续编辑'));
    assert.equal(await evaluate(mb + '.value'), '98');
    await evaluate('history.back()');
    await click(byText('.ant-modal button', '放弃并离开'));
    await waitFor('location.pathname === "/members"');
    console.log('✅ 设置切页保留草稿，取消离开及浏览器后退正确处理');
  } finally {
    await request('DELETE', '/bases/' + base.id);
  }
}
