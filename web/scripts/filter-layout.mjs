import assert from 'node:assert/strict';

/** 在预览和真实服务新建临时表，核对窄屏筛选、可选字段和本地日期搜索。 */
export async function checkFilterLayout({ base, page, evaluate, wait, click, clickText, resize, sleep }) {
  const post = async (path, body) => evaluate(`(async () => {
    const response = await fetch('/api/v1' + ${JSON.stringify(path)}, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: ${JSON.stringify(JSON.stringify(body))},
    });
    const value = await response.json();
    if (!response.ok) throw new Error(JSON.stringify(value));
    return value;
  })()`);
  const { id: baseId } = await post('/bases', { name: '筛选布局测试 ' + Date.now() });
  const panel = '.ant-dropdown:not(.ant-dropdown-hidden) [data-tool-panel]';
  const rule = panel + ' .mt-filter-rule';
  const option = '.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option';
  const query = (selector) => `document.querySelector(${JSON.stringify(selector)})`;
  const pressEsc = () => page('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
  const checkFields = async (selector) => {
    await evaluate(`${query(selector)}.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))`);
    await wait(query(option));
    const names = await evaluate(`[...document.querySelectorAll(${JSON.stringify(option)})].map(el => el.textContent.trim())`);
    assert.ok(names.includes('到达时间') && names.includes('名称'), '日期时间和标题字段应可选');
    assert.ok(!names.includes('附件'), '不应提供无有效运算符或排序键的附件');
    await clickText('名称', option);
    await wait('!' + query(option));
  };
  try {
    const table = await post('/bases/' + baseId + '/tables', {
      name: '日程', primaryFieldName: '名称',
      fields: [{ name: '附件', type: 'attachment' }, { name: '到达时间', type: 'dateTime' }],
    });
    const time = table.fields.find(f => f.name === '到达时间').id;
    const examples = [['当天清晨', '2026-12-28T00:00:00'], ['当天深夜', '2026-12-28T23:59:59.999'], ['次日零点', '2026-12-29T00:00:00']];
    const inserts = await evaluate(`${JSON.stringify(examples)}.map(([name, value]) => ({
      data: { [${JSON.stringify(table.primaryFieldId)}]: name, [${JSON.stringify(time)}]: new Date(value).toISOString() }
    }))`);
    await post('/tables/' + table.id + '/records/bulk', { inserts });
    await resize(375, 740);
    await page('Page.navigate', { url: base + '/bases/' + baseId + '/' + table.id + '/' + table.views[0].id });
    await wait(query('[data-mobile-grid]') + '?.textContent.includes("次日零点")');
    await click('[data-toolbar="filter"]');
    await wait(query(panel));
    await clickText('添加条件', panel + ' button');
    await wait(query(rule + ' .mt-filter-value input'));
    await checkFields(rule + ' input[role="combobox"]');
    for (const width of [375, 320]) {
      await resize(width, 740);
      const bounds = await evaluate(`(() => {
        const panel = ${query(panel)}.getBoundingClientRect();
        const input = ${query(rule + ' .mt-filter-value input')}.getBoundingClientRect();
        const button = ${query(rule + ' [aria-label="删除条件"]')};
        const rect = button.getBoundingClientRect();
        const x = rect.x + rect.width / 2, y = rect.y + rect.height / 2;
        return { left: panel.left, right: panel.right, inputWidth: input.width,
          hit: button.contains(document.elementFromPoint(x, y)), x, y };
      })()`);
      assert.ok(bounds.left >= -1 && bounds.right <= width + 1 && bounds.inputWidth > 100 && bounds.hit,
        width + 'px 筛选面板、值输入和删除按钮必须可用 ' + JSON.stringify(bounds));
      if (width === 320) {
        await evaluate(`${query(rule + ' .mt-filter-value input')}.focus()`);
        await page('Input.insertText', { text: '当天清晨' });
        await wait(query('[data-mobile-grid]') + '?.textContent.includes("当天清晨") && !' + query('[data-mobile-grid]') + '?.textContent.includes("次日零点")');
        for (const type of ['mousePressed', 'mouseReleased']) {
          await page('Input.dispatchMouseEvent', { type, x: bounds.x, y: bounds.y, button: 'left', clickCount: 1 });
        }
        await wait('!' + query(rule) + ' && ' + query('[data-mobile-grid]') + '?.textContent.includes("次日零点")');
      }
    }
    await pressEsc();
    await wait('!' + query(panel));
    await resize(1440, 900);
    await click('[aria-label="排序"]');
    await wait(query(panel));
    await clickText('添加排序', panel + ' button');
    await wait(query(panel + ' input[role="combobox"]'));
    await checkFields(panel + ' input[role="combobox"]');
    await pressEsc();
    await wait('!' + query(panel));
    await click('[aria-label="搜索记录"]');
    const search = query('[aria-label="搜索记录内容"]');
    await wait(search);
    await evaluate(`${search}.focus()`);
    await page('Input.insertText', { text: '2026-12-28' });
    await wait('document.querySelector(".ant-modal")?.innerText.includes("当天深夜")');
    const results = await evaluate('document.querySelector(".ant-modal").innerText');
    assert.ok(results.includes('当天清晨') && !results.includes('次日零点') && results.includes('2026-12-28 23:59'),
      '搜索必须按浏览器时区包含一整天并排除次日 ' + results);
    await pressEsc();
    await sleep(100);
  } finally {
    await page('Page.navigate', { url: base });
    await wait('document.querySelector("h1")?.textContent === "我的数据空间"');
    await evaluate(`fetch('/api/v1/bases/' + ${JSON.stringify(baseId)}, { method: 'DELETE' }).then(r => { if (!r.ok) throw new Error('清理筛选测试空间失败'); })`);
    await resize(1440, 900);
  }
}
