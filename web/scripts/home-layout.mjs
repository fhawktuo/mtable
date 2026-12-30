import assert from 'node:assert/strict';

export async function checkHomeLayout({ base, page, evaluate, wait, click, resize, sleep }) {
  await page('Page.navigate', { url: base });
  await wait('document.querySelector("#workspace-title") && document.querySelector("[data-account-menu]")');
  for (const width of [320, 360, 375, 768, 1440]) {
    await resize(width, 760);
    const header = await evaluate(`(() => {
      const el = document.querySelector('header');
      const rect = el.getBoundingClientRect();
      const controls = [...el.querySelectorAll('button, a')];
      return { width: el.scrollWidth, count: controls.length, visible: controls.every(button => {
        const r = button.getBoundingClientRect();
        return r.x >= 0 && r.right <= innerWidth && r.top >= rect.top && r.bottom <= rect.bottom
          && button.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      }) };
    })()`);
    assert.ok(header.width <= width + 1 && header.count >= 4 && header.visible, width + 'px 工作台顶栏 ' + JSON.stringify(header));
    await click('[data-notification-bell]');
    await wait('document.querySelector("[data-notification-panel]")?.getBoundingClientRect().width > 0');
    await sleep(400);
    const panel = await evaluate(`(() => {
      const el = document.querySelector('[data-notification-panel]');
      const r = el.getBoundingClientRect();
      const read = el.querySelector('[data-read-all]').getBoundingClientRect();
      return { left: r.left, right: r.right, extra: el.scrollWidth - el.clientWidth,
        read: read.right, titleHeight: el.querySelector('span').getBoundingClientRect().height };
    })()`);
    assert.ok(panel.left >= 0 && panel.right <= width + 1 && panel.read <= width && panel.extra <= 1 && panel.titleHeight < 30,
      width + 'px 通知操作应完整可见 ' + JSON.stringify(panel));
    await click('[data-notification-bell]');
    await wait('!document.querySelector("[data-notification-panel]")?.getBoundingClientRect().width');
  }

  // 仅在此文档中替换显示值，不更改运行中服务的存储配置。
  const active = 'local:/srv/mtable/' + 'monthly-reports-'.repeat(8);
  const other = 's3://storage.example.test/' + 'documents-'.repeat(6);
  const { identifier } = await page('Page.addScriptToEvaluateOnNewDocument', { source: `(() => {
    const original = window.fetch;
    window.fetch = async (url, options) => {
      const res = await original(url, options);
      if (new URL(url, location.href).pathname !== '/api/v1/settings' || !res.ok) return res;
      const result = await res.json();
      return Response.json({ ...result, activeStorage: ${JSON.stringify(active)}, otherStorage: ${JSON.stringify(other)}, otherStorageError: null });
    };
  })()` });
  try {
    await page('Page.navigate', { url: base + '/settings/storage' });
    await wait('document.querySelector("[data-settings-other-storage]")?.textContent === ' + JSON.stringify(other));
    for (const width of [320, 375, 768]) {
      await resize(width, 760);
      const result = await evaluate(`(() => {
        const targets = ['main', '[data-settings-storage-test]', '[data-settings-migrate-card]'].map(s => document.querySelector(s));
        return { overflow: targets.map(e => e.scrollWidth - e.clientWidth), text: targets.slice(1).map(e => e.textContent) };
      })()`);
      assert.ok(result.overflow.every(px => px <= 1), width + 'px 存储页不应横滚 ' + result.overflow);
      assert.ok(result.text.every(text => text.includes(active)) && result.text[1].includes(other), '保留完整存储路径');
    }
  } finally {
    await page('Page.removeScriptToEvaluateOnNewDocument', { identifier });
    await resize(1440, 900);
    await page('Page.navigate', { url: base });
    await wait('document.querySelector("#workspace-title")');
  }
  console.log('✅ 工作台顶栏、通知操作和存储长路径布局');
}
