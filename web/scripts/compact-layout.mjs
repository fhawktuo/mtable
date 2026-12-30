import assert from 'node:assert/strict';

/** 真实服务与预览共用窄屏导入回归，模型调用等流程还需要预览内的示例数据。 */
export async function checkCompactLayout({ base, page, evaluate, wait, click, clickText, resize, sleep }, { importOnly = false } = {}) {
  const read = (fn, ...args) => evaluate('(' + fn.toString() + ')(...' + JSON.stringify(args) + ')');
  const visit = async (path, selector) => {
    await page('Page.navigate', { url: base + path });
    await wait('document.querySelector(' + JSON.stringify(selector) + ')');
  };
  const press = async (selector) => {
    const point = await read((selector) => {
      const node = document.querySelector(selector);
      node.scrollIntoView({ block: 'center' });
      const rect = node.getBoundingClientRect();
      const x = rect.left + rect.width / 2, y = rect.top + rect.height / 2;
      if (!node.contains(document.elementFromPoint(x, y))) throw Error(selector + ' 中心位置不可点击');
      return { x, y };
    }, selector);
    for (const type of ['mousePressed', 'mouseReleased']) {
      await page('Input.dispatchMouseEvent', { type, ...point, button: 'left', clickCount: 1 });
    }
  };
  const api = (path, body) => read(async (path, body) => {
    const response = await fetch('/api/v1' + path, {
      method: body ? 'POST' : 'DELETE', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body ?? undefined),
    });
    if (!response.ok) throw Error(await response.text());
    if (response.status !== 204) return response.json();
  }, path, body);
  const fits = async (root, controls) => {
    const errors = await read((root, controls) => {
      const area = document.querySelector(root);
      const rect = area.getBoundingClientRect();
      const issues = [];
      if (area.scrollWidth > area.clientWidth + 1 || rect.left < -1 || rect.right > innerWidth + 1) issues.push([root, area.scrollWidth, area.clientWidth, rect.left, rect.right, innerWidth]);
      const items = [...area.querySelectorAll(controls)];
      if (!items.length) issues.push(['未找到', controls]);
      for (const node of items) {
        const box = node.getBoundingClientRect();
        const cropped = area.scrollHeight <= area.clientHeight && (box.bottom > rect.bottom + 1 || box.top < rect.top - 1);
        if (!box.width || box.left < rect.left - 1 || box.right > rect.right + 1 || cropped) {
          issues.push([node.innerText || node.outerHTML.slice(0, 100), box.left, box.right, box.top, box.bottom]);
        }
      }
      return issues;
    }, root, controls);
    assert.deepEqual(errors, [], root + ' 控件应完整显示');
  };
  const fixture = await api('/bases', { name: '窄屏交互 ' + Date.now() });
  const path = '/bases/' + fixture.id;
  let invite;
  try {
    const table = await api(path + '/tables', { name: '计划', primaryFieldName: '标题', fields: [] });
    await resize(375, 760);
    await visit(path + '/settings/import-export', '[data-import-open]');
    await click('[data-import-open]');
    await wait('document.querySelector("[data-import-drop]")');
    await read(() => {
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File(['标题,金额\n采购,120\n销售,260'], '导入.csv', { type: 'text/csv' }));
      document.querySelector('[data-import-drop]').dispatchEvent(new DragEvent('drop', { dataTransfer, bubbles: true }));
    });
    await click('[data-import-analyze]');
    await wait('document.querySelectorAll("[data-import-row]").length === 2 && document.querySelector("[data-import-primary]")');
    for (const width of [375, 320, 1280]) {
      await resize(width, 760);
      await fits('[data-import-mapping]', '[data-import-to],[data-import-field-type],[data-import-field-name],[data-import-primary]');
      assert.equal(await evaluate('document.querySelectorAll("[data-import-field-type]").length'), 2);
    }
    await clickText('取消', '.ant-modal-footer button');
    await wait('!document.querySelector("[data-import-map]")');

    console.log('✅ 窄屏与桌面导入映射控件全部可达');
    if (importOnly) return;
    const home = await read(async () => (await (await fetch('/api/v1/bases')).json()).items.find((b) => b.name === '家庭经营').id);
    await resize(375, 740);
    await visit('/bases/' + home + '/settings/llm-calls', '[data-llm-task]');
    assert.ok(await read(() => {
      const scroller = document.querySelector('[data-llm-tasks] .ant-table-content');
      const heads = scroller.querySelectorAll('th');
      const rect = scroller.getBoundingClientRect();
      if (heads[0].getBoundingClientRect().left < rect.left - 1 || !['auto', 'scroll'].includes(getComputedStyle(scroller).overflowX)) return false;
      scroller.scrollLeft = scroller.scrollWidth;
      return scroller.scrollLeft > 0 && heads[heads.length - 1].getBoundingClientRect().right <= rect.right + 1;
    }), '任务汇总首尾列均可到达');
    await press('[data-llm-dates] input');
    await wait('document.querySelector(".ant-picker-dropdown .ant-picker-header-next-btn")');
    await sleep(350);
    await fits('.ant-picker-dropdown', '.ant-picker-header-prev-btn,.ant-picker-header-next-btn');
    const caption = 'document.querySelector(".ant-picker-header-view").textContent';
    const original = await evaluate(caption);
    await press('.ant-picker-header-next-btn');
    assert.notEqual(await evaluate(caption), original);
    await press('.ant-picker-header-prev-btn');
    assert.equal(await evaluate(caption), original);

    const email = 'compact-' + 'longaddress'.repeat(4) + '@example.test';
    invite = await api('/invites', { role: 'viewer', email, expiresInDays: 1 });
    await visit('/members', '[data-invite-id="' + invite.id + '"]');
    const row = '[data-invite-id="' + invite.id + '"]';
    await read((selector) => document.querySelector(selector).scrollIntoView({ block: 'center' }), row);
    for (const width of [375, 320]) {
      await resize(width, 740);
      await fits('main', '[data-invite-rotate],[data-invite-revoke]');
      assert.ok(await read((selector, email) => {
        const li = document.querySelector(selector);
        const who = li.querySelector('[data-invite-who]');
        return who.textContent.includes(email) && who.getBoundingClientRect().bottom <= li.querySelector('[data-invite-rotate]').getBoundingClientRect().top;
      }, row, email), '完整邀请邮箱应位于操作按钮上方');
    }

    const automation = await api(path + '/automations', {
      name: '自动化布局', tableId: table.id, trigger: { type: 'record_created', config: { condition: null } },
      steps: [{ key: 'notify', name: '提醒', type: 'send_notification', config: { to: { kind: 'base' }, title: '提醒', body: null, recordId: null } }],
    });
    await visit(path + '/automations/' + automation.id, '[data-automation-name]');
    await read(() => document.querySelector('[data-automation-name]').select());
    await page('Input.insertText', { text: '窄屏测试中的自动化' });
    await wait('document.querySelector("[data-automation-header] [role=status]")');
    for (const width of [320, 375, 1280]) {
      await resize(width, 760);
      await fits('[data-automation-header]', 'button,input,[role=status]');
      assert.ok(await evaluate('document.querySelector("[data-automation-header] [role=status]").offsetHeight < 32'), '状态标签不应折行');
    }
    await click('[data-automation-header] [aria-label="返回"]');
    await wait('document.querySelector(".ant-modal")?.innerText.includes("放弃并离开")');
    await clickText('放弃并离开', '.ant-modal button');
    await wait('!document.querySelector("[data-automation-header]") && document.querySelector(\'[aria-label="表菜单"]\')');
    await click('[aria-label="表菜单"]');
    await wait('document.body.innerText.includes("Webhook")');
    await clickText('Webhook', '.ant-dropdown-menu-title-content');
    await wait('document.querySelector("[data-webhook-empty]")');
    await click('[data-webhook-empty] button');
    // 抽屉滑入和宽度变化都可能移动左边缘。先等它完全进入视口，再逐档缩窄。
    const waitForDrawer = () => wait(`(() => {
      const options = document.querySelector('.ant-drawer-open [data-webhook-options]');
      const rect = options?.getBoundingClientRect();
      if (!rect?.width || rect.left < -1 || rect.right > innerWidth + 1) return false;
      for (let node = options; node; node = node.parentElement) {
        if (node.getAnimations().some(a => a.playState === 'running' || a.pending)) return false;
      }
      return true;
    })()`);
    await waitForDrawer();
    for (const width of [360, 320]) {
      await resize(width, 740);
      await waitForDrawer();
      await fits('[data-webhook-options]', '[role=switch],.ant-segmented,.ant-input-number');
    }
    const toggle = '[data-webhook-options] [role=switch]';
    await press(toggle);
    assert.equal(await read((selector) => document.querySelector(selector).getAttribute('aria-checked'), toggle), 'false');
  } finally {
    if (invite) await api('/invites/' + invite.id);
    await api(path);
    await resize(1440, 900);
    await visit('/', '[aria-label="搜索数据空间"]');
  }
}
