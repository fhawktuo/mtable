#!/usr/bin/env node
/** 在已启动的 mock 服务上运行响应式布局检查。用法为 node scripts/layout-e2e.mjs [baseUrl]。 */
import { checkHomeLayout } from './home-layout.mjs';
import { checkCompactLayout } from './compact-layout.mjs';
import { checkFilterLayout } from './filter-layout.mjs';
import { checkUndoContract } from './undo-contract.mjs';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const base = process.argv[2] ?? process.env.MT_BASE_URL ?? 'http://127.0.0.1:5199';
const profile = mkdtempSync(join(tmpdir(), 'mt-layout-'));
const chrome = spawn(process.env.CHROME ?? 'google-chrome', [
  '--headless=new', '--no-sandbox', '--disable-dev-shm-usage', '--disable-gpu',
  '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank',
], { stdio: 'ignore' });
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let ws;
try {
  let url;
  for (let i = 0; i < 300 && chrome.exitCode === null; i++) {
    try {
      const [port, path] = readFileSync(join(profile, 'DevToolsActivePort'), 'utf8').trim().split('\n');
      if (!Number(port) || !path?.startsWith('/devtools/browser/')) throw new Error('等待调试端口');
      url = `ws://127.0.0.1:${port}${path}`;
      break;
    } catch { await sleep(100); }
  }
  assert.ok(url, 'Chrome 调试端口未就绪，请检查 CHROME 路径');
  ws = new WebSocket(url);
  await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
  let seq = 0;
  const pending = new Map();
  const browserErrors = [];
  ws.onmessage = (event) => {
    const msg = JSON.parse(event.data);
    if (msg.method === 'Runtime.exceptionThrown') {
      browserErrors.push(msg.params.exceptionDetails.exception?.description ?? msg.params.exceptionDetails.text);
    }
    if (msg.method === 'Runtime.consoleAPICalled' && msg.params.type === 'error') {
      browserErrors.push(msg.params.args.map((arg) => arg.description ?? arg.value ?? arg.type).join(' '));
    }
    const entry = pending.get(msg.id);
    if (!entry) return;
    pending.delete(msg.id);
    if (msg.error) entry.reject(new Error(msg.error.message));
    else entry.resolve(msg.result);
  };
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    const id = ++seq;
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params, sessionId }));
  });
  const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  const page = (method, params) => send(method, params, sessionId);
  const evaluate = async (expression) => {
    const result = await page('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
    return result.result.value;
  };
  const wait = async (expression) => {
    for (let i = 0; i < 600; i++) {
      if (await evaluate(`Boolean(${expression})`)) return;
      await sleep(100);
    }
    throw new Error(`等待超时 ${expression}，当前页面 ${await evaluate('location.pathname + " " + document.body.innerText.slice(0, 500)')}\n${browserErrors.slice(-5).join('\n')}`);
  };
  const resize = async (width, height) => {
    await page('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
    await sleep(250);
  };
  const click = async (selector) => {
    assert.ok(await evaluate(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!el) return false; el.click(); return true; })()`), `找不到 ${selector}`);
  };
  const clickText = async (text, selector = 'a,button,span,div') => {
    assert.ok(await evaluate(`(() => { const el = [...document.querySelectorAll(${JSON.stringify(selector)})].filter(e => e.textContent.replace(/\\s/g, '') === ${JSON.stringify(text)}).sort((a,b) => a.textContent.length-b.textContent.length)[0]; if (!el) return false; el.click(); return true; })()`), `找不到 ${text}`);
  };
  const clickContaining = async (text, selector) => {
    await wait(`[...document.querySelectorAll(${JSON.stringify(selector)})].some(e => e.textContent.includes(${JSON.stringify(text)}))`);
    assert.ok(await evaluate(`(() => { const el = [...document.querySelectorAll(${JSON.stringify(selector)})].find(e => e.textContent.includes(${JSON.stringify(text)})); if (!el) return false; el.click(); return true; })()`));
  };
  await page('Page.enable');
  await page('Runtime.enable');
  await resize(1440, 900);
  await page('Page.navigate', { url: base });
  await wait('document.body?.innerText.includes("家庭经营")');
  await wait('document.querySelector("h1")?.textContent === "我的数据空间"');
  // 节点在画布旁就地配置，支持临时展开、切换节点和窄屏编辑。
  const checkAutomationLayout = async () => {
    const fixture = await evaluate(`(async () => {
      const api = async (path, body) => {
        const res = await fetch('/api/v1' + path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
        const data = await res.json(); if (!res.ok) throw new Error(JSON.stringify(data)); return data;
      };
      const baseId = (await api('/bases', { name: '节点布局测试 ' + Date.now() })).id;
      const table = await api('/bases/' + baseId + '/tables', {
        name: '任务', primaryFieldName: '标题', fields: [{ name: '负责人', type: 'singleLineText' }]
      });
      const automation = await api('/bases/' + baseId + '/automations', {
        name: '节点布局测试', tableId: table.id, trigger: { type: 'record_created', config: { condition: null } },
        steps: [
          { key: 'notify', name: '发送提醒', type: 'send_notification', config: { to: { kind: 'base' }, title: '提醒', body: null, recordId: null } },
          { key: 'find', name: '查询任务', type: 'find_records', config: { tableId: table.id, filter: null, sort: [], limit: 10 } },
          { key: 'create', name: '新建任务', type: 'create_record', config: { tableId: table.id, fields: {} } },
          { key: 'rules', name: '任务分类', type: 'process_data', config: { input: '{{trigger.rows}}', operations: [
            { id: 'classify', type: 'rules', output: '分类', fallback: '其他', rules: [
              { value: '紧急', conditions: { any: false, rules: [{ field: '标题', op: 'contains', value: '故障' }],
                groups: [{ any: true, rules: [{ field: '负责人', op: 'empty', value: '' }] }] } },
              { value: '普通', conditions: { any: false, rules: [{ field: '标题', op: 'contains', value: '咨询' }] } }
            ] }
          ] } }
        ]
      });
      return { baseId, automationId: automation.id };
    })()`);
    try {
      await page('Page.navigate', { url: base + '/bases/' + fixture.baseId + '/automations/' + fixture.automationId });
      await wait('document.querySelector(\'[data-canvas-node="notify"]\')');
      await click('[data-canvas-node="notify"]');
      await wait('document.querySelector(\'[data-inspector-mode="panel"]\')');
      assert.ok(await evaluate('Boolean(document.querySelector(".flow-config-section")) && document.querySelector("[data-canvas-inspector]").getBoundingClientRect().width >= 380'), '配置区应提供分区和可用空间');
      await wait(`(() => {
        const node = document.querySelector('[data-canvas-node="notify"]')?.getBoundingClientRect();
        const canvas = document.querySelector('.flow-workspace')?.getBoundingClientRect();
        return node && canvas && node.left >= canvas.left && node.right <= canvas.right;
      })()`);
      if (process.env.MT_AUTOMATION_SHOT) {
        const shot = await page('Page.captureScreenshot', { format: 'png' });
        writeFileSync(process.env.MT_AUTOMATION_SHOT + '-panel.png', Buffer.from(shot.data, 'base64'));
      }
      await click('[aria-label="重命名节点"]');
      await wait('document.querySelector(\'[aria-label="节点名称"]\')');
      await evaluate(`(() => { const input = document.querySelector('[aria-label="节点名称"]'); input.focus(); input.select(); })()`);
      await page('Input.insertText', { text: '新的提醒名称' });
      await page('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
      await click('[data-canvas-node="__trigger"]');
      await wait('document.querySelector("[data-trigger-type]")');
      await click('[data-canvas-node="notify"]');
      await wait('document.querySelector(".flow-inspector-title")?.textContent === "新的提醒名称"');
      // 查询条件在窄栏中按字段、算子、值分行，展开时可利用更宽的布局。
      await click('[data-canvas-node="find"]');
      await wait('document.querySelector(".mt-filter-editor")');
      await clickText('添加条件', 'button');
      await wait('document.querySelector(".mt-filter-rule")');
      assert.ok(await evaluate('getComputedStyle(document.querySelector(".mt-filter-rule")).gridTemplateColumns.split(" ").length === 3'), '窄栏条件应分行展示');
      await evaluate(`document.querySelector('.mt-filter-value input[placeholder="输入值"]').focus()`);
      await page('Input.insertText', { text: '待处理' });
      await click('[data-filter-depth="1"] > .mt-filter-actions button:last-child');
      await wait('document.querySelector(\'[data-filter-depth="2"]\')');
      await evaluate(`document.querySelector('[data-filter-depth="2"] .mt-filter-value input[placeholder="输入值"]').focus()`);
      await page('Input.insertText', { text: '补充' });
      // 选择字段即添加赋值，切换节点后查询条件和赋值都应保留。
      await click('[data-canvas-node="create"]');
      await wait('document.querySelector("[data-step-add-field]")');
      await evaluate('document.querySelector("[data-step-add-field]").dispatchEvent(new MouseEvent("mousedown", { bubbles: true }))');
      await wait('document.querySelector(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")');
      await clickText('负责人', '.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option');
      await wait(`document.querySelector('[aria-label="不修改 负责人"]')`);
      await click('[data-canvas-node="find"]');
      await wait(`document.querySelector('.mt-filter-value input[placeholder="输入值"]')?.value === "待处理"`);
      await wait(`document.querySelector('[data-filter-depth="2"] .mt-filter-value input[placeholder="输入值"]')?.value === "补充"`);
      await click('[data-canvas-node="rules"]');
      await wait(`document.querySelector('[data-classification-rule] [data-condition-depth="1"]')`);
      await click('[aria-label="收起规则 1"]');
      await click('[aria-label="上移规则 2"]');
      await wait(`document.querySelector('[data-classification-rule] input[placeholder="填写分类"]')?.value === "普通"`);
      await click('[aria-label="展开规则 2"]');
      await wait(`document.querySelector('[data-classification-rule] [data-condition-depth="1"]')`);
      assert.ok(await evaluate(`document.querySelector('[data-canvas-inspector] .flow-inspector-fields').scrollWidth <= document.querySelector('[data-canvas-inspector] .flow-inspector-fields').clientWidth + 1`), '嵌套规则不应横向溢出');
      await clickText('公式', '.ant-segmented-item-label');
      await wait(`document.querySelector('[aria-label="规则公式"]')?.value.includes("IF(")`);
      await evaluate(`document.querySelector('.mt-rule-formula-tools .ant-select').dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))`);
      await wait(`[...document.querySelectorAll('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')].some(el => el.textContent.trim() === "标题")`);
      await clickText('标题', '.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option');
      await wait(`document.querySelector('[aria-label="规则公式"]')?.value.endsWith("[标题]")`);
      await evaluate(`(() => { const el = document.querySelector('[aria-label="规则公式"]'); el.focus(); el.select(); })()`);
      await page('Input.insertText', { text: 'IF(' });
      await wait(`document.querySelector('.mt-rule-formula-editor .ant-alert')`);
      assert.ok(await evaluate('document.querySelector("[data-save]").disabled'), '无效公式应阻止保存');
      await click('[data-canvas-node="notify"]');
      await click('[data-canvas-node="rules"]');
      await wait(`document.querySelector('[aria-label="规则公式"]')?.value === "IF("`);
      await evaluate(`(() => { const el = document.querySelector('[aria-label="规则公式"]'); el.focus(); el.select(); })()`);
      await page('Input.insertText', { text: `IF(
  AND([标题] = "故障",
      OR(EMPTY([负责人]),
         [负责人] = "张三")),
  "紧急",
  IF(
    CONTAINS([标题], "咨询"),
    "普通",
    "其他"
  )
)` });
      await wait(`document.querySelector('.mt-rule-formula-status')`);
      if (process.env.MT_AUTOMATION_SHOT) {
        await resize(1440, 1200);
        await evaluate(`(() => { const el = document.querySelector('[aria-label="规则公式"]'); el.blur(); el.scrollTop = 0; })()`);
        await sleep(300);
        const shot = await page('Page.captureScreenshot', { format: 'png' });
        writeFileSync(process.env.MT_AUTOMATION_SHOT + '-formula.png', Buffer.from(shot.data, 'base64'));
      }
      await clickText('可视化', '.ant-segmented-item-label');
      await wait(`document.querySelector('[data-classification-rule] input[placeholder="填写分类"]')?.value === "紧急"`);
      await wait(`document.querySelector('[data-classification-rule] [data-condition-depth="1"]')`);
      if (process.env.MT_AUTOMATION_SHOT) {
        await sleep(300);
        await evaluate(`document.querySelector('[data-canvas-inspector] .flow-inspector-fields').scrollTop = 0`);
        const shot = await page('Page.captureScreenshot', { format: 'png' });
        writeFileSync(process.env.MT_AUTOMATION_SHOT + '-visual.png', Buffer.from(shot.data, 'base64'));
        await resize(1440, 900);
      }
      await click('[data-canvas-node="notify"]');
      await wait('document.querySelector(".flow-inspector-title")?.textContent === "新的提醒名称"');
      await click('[aria-label="展开配置"]');
      await wait('document.querySelector(\'[data-inspector-mode="expanded"]\')');
      assert.ok(await evaluate('document.querySelector("[data-canvas-inspector]").getBoundingClientRect().width > 500'), '展开应在当前页面提供更多空间');
      if (process.env.MT_AUTOMATION_SHOT) {
        const shot = await page('Page.captureScreenshot', { format: 'png' });
        writeFileSync(process.env.MT_AUTOMATION_SHOT + '-expanded.png', Buffer.from(shot.data, 'base64'));
      }
      await click('[aria-label="收起配置"]');
      await click('[aria-label="关闭配置"]');
      await wait('!document.querySelector("[data-canvas-inspector]")');
      await resize(390, 844);
      await clickText('配置选中节点', 'button');
      await wait('document.querySelector("[data-canvas-inspector]")');
      assert.ok(await evaluate('document.querySelector("[data-canvas-inspector]").scrollWidth <= document.querySelector("[data-canvas-inspector]").clientWidth + 1'), '窄屏配置不应横向溢出');
      await click('[aria-label="关闭配置"]');
      await click('[data-canvas-node="__trigger"]');
      await wait('document.querySelector("[data-trigger-type]")');
      await click('[aria-label="关闭配置"]');
      await wait('!document.querySelector("[data-canvas-inspector]")');
      await click('[data-automation-header] [aria-label="返回"]');
      await wait('document.querySelector(".ant-modal")?.innerText.includes("放弃并离开")');
      await clickText('放弃并离开', '.ant-modal button');
      await wait('!document.querySelector("[data-automation-header]")');
    } finally {
      await evaluate(`fetch('/api/v1/bases/' + ${JSON.stringify(fixture.baseId)}, { method: 'DELETE' }).then(r => { if (!r.ok) throw new Error('清理测试 Base 失败'); })`);
      await resize(1440, 900);
    }
  };
  // F1 数字显示格式：网格按格式显示，抽屉里就地切换格式时样例与联动输入随之变化；375px 与桌面宽度都不溢出、不遮挡。
  const checkFieldFormatLayout = async () => {
    const errorsBefore = browserErrors.length;
    const fixture = await evaluate(`(async () => {
      const api = async (path, body) => {
        const res = await fetch('/api/v1' + path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
        const data = await res.json(); if (!res.ok) throw new Error(JSON.stringify(data)); return data;
      };
      const baseId = (await api('/bases', { name: '数字格式布局测试 ' + Date.now() })).id;
      const table = await api('/bases/' + baseId + '/tables', { name: '收支', primaryFieldName: '标题', fields: [
        { name: '金额', type: 'number', options: { format: 'currency', symbol: '¥' } },
        { name: '使用率', type: 'number', options: { format: 'percent', precision: 1 } },
        { name: '进度', type: 'number', options: { format: 'progress', max: 1 } },
      ] });
      const field = (name) => table.fields.find((f) => f.name === name).id;
      await api('/tables/' + table.id + '/records', { data: { [table.primaryFieldId]: '工资', [field('金额')]: 12500, [field('使用率')]: 0.125, [field('进度')]: 1.2 } });
      return { baseId, tableId: table.id, viewId: table.views[0].id };
    })()`);
    // antd Select 靠 mousedown 展开（抽屉滑入动画期间坐标会漂，直接在元素上派发 mousedown），再点选项
    const pick = async (selector, option) => {
      await evaluate(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); el.scrollIntoView({ block: 'nearest' }); el.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })); return true; })()`);
      await wait(`[...document.querySelectorAll('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')].some((e) => e.textContent.trim() === ${JSON.stringify(option)})`);
      await clickText(option, '.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option');
    };
    try {
      for (const [width, height] of [[1440, 900], [375, 844]]) {
        await resize(width, height);
        await page('Page.navigate', { url: base + '/bases/' + fixture.baseId + '/' + fixture.tableId + '/' + fixture.viewId });
        // 网格（桌面）与记录卡片（窄屏）都按格式显示；进度图形带无障碍名称
        await wait('document.body.innerText.includes("¥12500.00") && document.body.innerText.includes("12.5%")');
        await wait('document.querySelector(\'[role="img"][aria-label="进度 120%"]\')');
        await click('[aria-label="新建字段"]');
        await wait('document.querySelector("#field-drawer-name")');
        await evaluate(`(() => { const el = document.querySelector('#field-drawer-name'); el.focus(); return true; })()`);
        await page('Input.insertText', { text: '比例' + width });
        await click('button[aria-label="数字"]');
        await wait('document.querySelector("[data-number-format-block]")');
        const sample = () => evaluate('document.querySelector("[data-number-sample]")?.textContent');
        const linked = () => evaluate(`({ symbol: !!document.querySelector('[data-number-symbol]'), max: document.querySelector('[data-number-max]')?.value ?? null })`);
        assert.equal(await sample(), '样例：1234.5 → 1234.50', '默认格式的样例');
        assert.deepEqual(await linked(), { symbol: false, max: null }, '普通数字没有符号 / 满值');
        await pick('[data-number-format]', '百分比');
        await wait('document.querySelector("[data-number-sample]")?.textContent === "样例：0.125 → 12.50%"');
        assert.deepEqual(await linked(), { symbol: false, max: null }, '百分比没有符号 / 满值');
        await pick('[data-number-format]', '货币');
        await wait('document.querySelector("[data-number-symbol]")?.value === "¥"');
        assert.deepEqual(await linked(), { symbol: true, max: null }, '货币只有符号');
        await pick('[data-number-format]', '进度');
        await wait('document.querySelector("[data-number-max]")?.value === "1"');
        assert.deepEqual(await linked(), { symbol: false, max: '1' }, '进度只有满值（默认 1）');
        await pick('[data-number-format]', '评分');
        await wait('document.querySelector("[data-number-max]")?.value === "5"');
        assert.equal(await sample(), '样例：3 → 3/5', '评分样例');
        // 布局：抽屉内容不横向溢出，联动出来的控件都在视口内且没被抽屉边缘裁掉
        assert.ok(await evaluate(`(() => { const body = document.querySelector('.ant-drawer-open [data-field-config]'); return body.scrollWidth <= body.clientWidth + 1; })()`), width + 'px：字段抽屉不应横向溢出');
        // 数字区块不高：滚到抽屉可视区中间后，四个联动控件应整体可见（没被抽屉边缘或页脚遮住）
        const outside = await evaluate(`(() => {
          document.querySelector('.ant-drawer-open [data-number-sample]').scrollIntoView({ block: 'center' });
          return [...document.querySelectorAll('.ant-drawer-open [data-number-format], .ant-drawer-open [data-number-max], .ant-drawer-open [data-number-precision], .ant-drawer-open [data-number-sample]')]
            .filter((el) => { const r = el.getBoundingClientRect(); return !(r.width > 0 && r.height > 0 && r.left >= 0 && r.right <= window.innerWidth && r.top >= 0 && r.bottom <= window.innerHeight); })
            .map((el) => el.outerHTML.slice(0, 120) + ' @' + JSON.stringify(el.getBoundingClientRect().toJSON()));
        })()`);
        assert.deepEqual(outside, [], width + 'px：格式联动控件应完整落在视口内');
        await clickText('创建字段', '.ant-drawer-open button');
        await wait('!document.querySelector(".ant-drawer-open")');
        const saved = await evaluate(`(async () => {
          const table = await (await fetch('/api/v1/tables/${fixture.tableId}')).json();
          return table.fields.find((f) => f.name === ${JSON.stringify('比例' + width)}).options;
        })()`);
        assert.deepEqual(saved, { precision: 2, format: 'rating', max: 5 }, '显示格式随字段保存进 options');
      }
      // 侧栏 Drawer 的 width 弃用提示是既有告警（TableShell），不算这次的异常
      const unexpected = browserErrors.slice(errorsBefore).filter((line) => !/\[antd: \w+\] `\w+` is deprecated/.test(line));
      assert.deepEqual(unexpected, [], '控制台不应有异常');
    } finally {
      await evaluate(`fetch('/api/v1/bases/' + ${JSON.stringify(fixture.baseId)}, { method: 'DELETE' }).then(r => { if (!r.ok) throw new Error('清理测试 Base 失败'); })`);
      await resize(1440, 900);
    }
  };
  const compactOnly = process.env.MT_LAYOUT_COMPACT_ONLY === '1';
  if (compactOnly || (!process.env.MT_AUTOMATION_LAYOUT_ONLY && !process.env.MT_LAYOUT_FORMAT_ONLY)) {
    const tools = { base, page, evaluate, wait, click, clickText, resize, sleep };
    await checkHomeLayout(tools);
    await checkCompactLayout(tools);
  }
  const formatOnly = process.env.MT_LAYOUT_FORMAT_ONLY === '1';
  if (formatOnly) await checkFieldFormatLayout();
  if (!formatOnly && !compactOnly) await checkAutomationLayout();
  if (!process.env.MT_AUTOMATION_LAYOUT_ONLY && !formatOnly && !compactOnly) {
  await page('Page.navigate', { url: base });
  await wait('document.querySelector("h1")?.textContent === "我的数据空间"');
  assert.ok(await evaluate(`[...document.querySelectorAll("button")].some(b => b.textContent.trim() === "新建数据空间")`), '首页应提供新建数据空间');
  assert.ok(await evaluate(`Boolean(document.querySelector('[aria-label="搜索数据空间"]'))`), '首页应提供数据空间搜索');
  await checkUndoContract(evaluate);
  await checkFilterLayout({ base, page, evaluate, wait, click, clickText, resize, sleep });
  assert.equal(await evaluate("fetch('/api/v1/bases', {method: 'POST', body: 'invalid'}).then(r => r.status)"), 415);
  if (!process.env.MT_LAYOUT_UX_ONLY) {
  // 工作台搜索、收藏和分组筛选只改变本地偏好。
  await click('[aria-label="收藏 家庭经营"]');
  await wait(`document.querySelector('[aria-label="取消收藏 家庭经营"]')`);
  await clickText('收藏', '.ant-segmented-item-label');
  await wait('document.querySelectorAll("article").length === 1');
  await clickText('全部', '.ant-segmented-item-label');
  // Base 重命名可以就地保存，Esc 取消。
  await click('[aria-label="家庭经营 的菜单"]');
  await clickText('重命名', '.ant-dropdown-menu-title-content');
  await wait('document.querySelector(\'[aria-label="数据空间名称"]\')');
  await page('Input.insertText', { text: '临时名称' });
  await page('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
  await wait('document.querySelector(\'[aria-label="打开 家庭经营"]\')');
  await click('[aria-label="家庭经营 的菜单"]');
  await clickText('重命名', '.ant-dropdown-menu-title-content');
  await wait('document.querySelector(\'[aria-label="数据空间名称"]\')');
  await page('Input.insertText', { text: '临时名称' });
  await page('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
  await wait('document.querySelector(\'[aria-label="打开 临时名称"]\')');
  await click('[aria-label="临时名称 的菜单"]');
  await clickText('重命名', '.ant-dropdown-menu-title-content');
  await wait('document.querySelector(\'[aria-label="数据空间名称"]\')');
  await page('Input.insertText', { text: '家庭经营' });
  await page('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
  await wait('document.querySelector(\'[aria-label="打开 家庭经营"]\')');
  await evaluate(`document.querySelector('[aria-label="搜索数据空间"]').focus()`);
  await page('Input.insertText', { text: '家庭经营' });
  await wait('document.querySelectorAll("article").length === 1');
  await clickText('家庭经营');
  await wait('document.querySelector("[data-grid-toolbar]")');
  await wait('document.querySelector("[data-table-heading]")');
  await click('[aria-label="收起侧栏"]');
  await wait(`document.querySelector('[aria-label="展开侧栏"]')?.getAttribute("aria-expanded") === "false"`);
  await click('[aria-label="展开侧栏"]');
  await wait(`document.querySelector('[aria-label="收起侧栏"]')?.getAttribute("aria-expanded") === "true"`);
  await resize(390, 844);
  await wait('document.querySelector(\'[data-grid-toolbar="compact"]\')');
  await click('[aria-label="更多表格设置"]');
  await wait('document.querySelector(".ant-popover")');
  await clickContaining('行高', '.ant-popover button');
  await wait('document.querySelector("[data-toolbar-options]")');
  await clickContaining('紧凑', '[data-toolbar-options] button');
  await resize(1440, 900);
  await wait('document.querySelector(\'[data-grid-toolbar="wide"]\')');
  await clickText('任务');
  await wait('document.querySelector("[data-view-id]") && document.body.innerText.includes("新建任务")');
  const view = async (name) => clickText(name, '[data-view-id] > span');
  await view('日历');
  await wait('document.querySelector(\'[data-cal-layout="grid"]\')');
  await resize(390, 844);
  await wait('document.querySelector("[data-cal-list]")');
  await view('新建任务');
  await wait('document.querySelector(\'[data-form-layout="tabs"]\')');
  await click('[data-form-panel="preview"]');
  assert.ok(await evaluate('!document.querySelector("[data-form-preview]").classList.contains("hidden")'));
  await click('[data-form-panel="config"]');
  await view('甘特');
  await wait('document.querySelector("[data-gantt]")');
  await clickText('展开标题列', 'button');
  await wait('document.body.innerText.includes("收起标题列")');
  await view('看板');
  await wait('document.querySelector("[data-kanban]")');
  await resize(1440, 900);
  await clickText('家庭看板');
  await wait('document.querySelector(\'[data-dashboard-layout="grid"]\')');
  await wait('document.querySelector("[data-metric-value]")');
  assert.ok(await evaluate(`[...document.querySelectorAll("[data-metric-value]")].every(el => {
    const value = el.getBoundingClientRect(), card = el.closest("[data-widget-id]").getBoundingClientRect();
    return value.top >= card.top && value.bottom <= card.bottom;
  })`), '指标数值应完整显示在卡片内');
  // 创建全局日期筛选，验证会话链接、组件取数和默认值。
  const filterCount = await evaluate('document.querySelectorAll("[data-dashboard-filter]").length');
  await clickText('编辑', 'button');
  await clickText('添加筛选', 'button');
  await wait('document.querySelector(".ant-drawer-open")');
  await wait('[...document.querySelectorAll("button")].some(e => e.textContent.replace(/\\s/g, "") === "保存")');
  await clickText('保存', 'button');
  await wait('document.querySelectorAll("[data-dashboard-filter]").length > ' + filterCount);
  const filterId = await evaluate('[...document.querySelectorAll("[data-dashboard-filter]")].at(-1).getAttribute("data-dashboard-filter")');
  await clickText('完成', 'button');
  await wait('!document.querySelector("[data-dashboard-filter-add]")');
  const filterSelector = '[data-dashboard-filter="' + filterId + '"] .ant-select';
  const point = await evaluate(`(() => { const el = document.querySelector(${JSON.stringify(filterSelector)}); el.scrollIntoView({block:"nearest"}); const r = el.getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2}; })()`);
  for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
    await page('Input.dispatchMouseEvent', { type, x: point.x, y: point.y, button: 'left', clickCount: 1 });
  }
  // 下拉选项使用虚拟滚动，搜索后再点击目标选项。
  await page('Input.insertText', { text: '上月' });
  await wait('[...document.querySelectorAll(".ant-select-item-option")].some(e => e.textContent.trim() === "上月")');
  await clickText('上月', '.ant-select-item-option');
  await wait('new URL(location.href).searchParams.has("f")');
  await wait('document.querySelector(' + JSON.stringify(filterSelector) + ')?.textContent.includes("上月")');
  await wait(`!document.querySelector('[aria-label="配置日期范围"]')`);
  const filtered = await evaluate(`(async () => {
    const id = location.pathname.split('/').pop();
    const f = new URL(location.href).searchParams.get('f');
    const data = await (await fetch('/api/v1/dashboards/' + id + '/data?timeZone=Asia/Shanghai&f=' + f)).json();
    return data.widgets.some(w => !!w.filter);
  })()`);
  assert.ok(filtered, '日期筛选应作用于组件');
  // 按周期翻页：‹ 把「上月」再往前翻一个周期，只改会话链接里的临时值，不写进保存的默认值。
  const chip = '[data-dashboard-filter="' + filterId + '"] ';
  const savedExpr = `(await (await fetch('/api/v1/dashboards/' + location.pathname.split('/').pop())).json()).filters.find(x => x.id === ${JSON.stringify(filterId)}).value`;
  const savedBefore = await evaluate(`(async () => ${savedExpr})()`);
  await click(chip + '[data-period-step="-1"]');
  await wait('document.querySelector(' + JSON.stringify(chip + '[data-period-reset]') + ')?.textContent.includes("回到上月")');
  const stepped = await evaluate(`(async () => {
    const id = location.pathname.split('/').pop();
    const f = new URL(location.href).searchParams.get('f');
    const state = JSON.parse(atob(f.replace(/-/g, '+').replace(/_/g, '/')));
    const data = await (await fetch('/api/v1/dashboards/' + id + '/data?timeZone=Asia/Shanghai&f=' + f)).json();
    const saved = ${savedExpr};
    return { value: Object.values(state)[0], filtered: data.widgets.some(w => !!w.filter), saved };
  })()`);
  assert.deepEqual(stepped.value, { preset: 'last_month', offset: -1 }, '翻页应在会话值上叠加 offset');
  assert.ok(stepped.filtered, '翻页后的区间仍应作用于组件');
  assert.deepEqual(stepped.saved, savedBefore, '翻页不应写进保存的默认值');
  assert.match(await evaluate('document.querySelector(' + JSON.stringify(chip + '.ant-select') + ').textContent'), /\d{4}年\d{1,2}月/, '翻页后应显示具体周期');
  await click(chip + '[data-period-reset]');
  await wait('!document.querySelector(' + JSON.stringify(chip + '[data-period-reset]') + ')');
  await wait('document.querySelector(' + JSON.stringify(filterSelector) + ')?.textContent.includes("上月")');
  // MT_LAYOUT_SHOT=/path.png：保存一张翻页中的截图，方便肉眼检查顶栏
  if (process.env.MT_LAYOUT_SHOT) {
    await click(chip + '[data-period-step="-1"]');
    await wait('document.querySelector(' + JSON.stringify(chip + '[data-period-reset]') + ')');
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(process.env.MT_LAYOUT_SHOT, Buffer.from(data, 'base64'));
    await click(chip + '[data-period-reset]');
  }
  await page('Page.reload');
  await wait('document.querySelector(' + JSON.stringify(filterSelector) + ')?.textContent.includes("上月")');
  await resize(900, 800);
  await wait('document.querySelector(\'[data-dashboard-layout="flow"][data-wide="true"]\')');
  await resize(390, 844);
  await wait('document.querySelector(\'[data-dashboard-layout="flow"][data-wide="false"]\')');
  await wait('document.querySelector(".mt-chart-pie-legend")');
  }
  // 工作台最近访问和系统设置的改动定位。
  const baseId = await evaluate(`(async () => (await (await fetch('/api/v1/bases')).json()).items.find(b => b.name === '家庭经营').id)()`);
  if (process.env.MT_LAYOUT_UX_ONLY) {
    await page('Page.navigate', { url: base + '/bases/' + baseId });
    await wait('document.querySelector("[data-grid-toolbar]")');
  }
  await resize(1440, 900);
  await page('Page.navigate', { url: base });
  await wait('document.querySelector(".mt-workspace-title") && document.body.innerText.includes("最近访问")');
  await wait('document.querySelector(".mt-home-space") && document.querySelector(".mt-base-card-cover")');
  await clickText('最近访问', '.ant-segmented-item-label');
  await wait('document.querySelectorAll("article").length > 0 && document.body.innerText.includes("访问于")');
  await clickText('全部', '.ant-segmented-item-label');
  await evaluate(`document.querySelector('[aria-label="搜索数据空间"]').focus()`);
  await page('Input.insertText', { text: '不存在的数据空间' });
  await wait('document.body.innerText.includes("没有匹配的数据空间")');
  await clickText('查看全部', 'button');
  await wait('document.querySelector(".mt-base-card")');
  await resize(390, 844);
  await wait('document.querySelector(".mt-home-art") && getComputedStyle(document.querySelector(".mt-home-art")).display === "none"');
  assert.ok(await evaluate('document.querySelector("main").scrollWidth <= document.querySelector("main").clientWidth + 1'), '窄屏工作台不应横向溢出');
  await resize(1440, 900);
  await page('Page.navigate', { url: base + '/settings/general' });
  await wait('document.querySelector(\'[data-setting-path="general.maxUploadBytes"]\')');
  await evaluate(`(() => {
    const field = document.querySelector('[data-setting="general.maxUploadBytes"] input');
    field.focus(); field.select();
  })()`);
  await page('Input.insertText', { text: '123' });
  await click('[data-settings-tab="models"]');
  await wait('document.querySelector("[data-settings-savebar]")');
  await clickText('查看改动', 'button');
  await clickText('general.maxUploadBytes', '.ant-dropdown-menu-title-content');
  await wait('document.activeElement?.closest(\'[data-setting="general.maxUploadBytes"]\')');
  await clickText('放弃', 'button');
  await wait('!document.querySelector("[data-settings-savebar]")');

  // 模型记录的筛选和详情使用 mock 中的样例数据。
  await page('Page.navigate', { url: base + '/bases/' + baseId + '/settings/llm-calls' });
  await wait('document.querySelector("[data-llm-stat]") && document.querySelector("[data-llm-row]")');
  await click('[data-llm-row] button');
  await wait('document.body.innerText.includes("模型响应") && document.querySelector(".ant-drawer-open")');
  await click('.ant-drawer-close');
  await wait('!document.querySelector(".ant-drawer-open")');
  await evaluate(`document.querySelector('[data-llm-filter-overridden] input').dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))`);
  await wait('document.querySelector(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")');
  await clickText('只看被人工改过的', '.ant-select-item-option');
  await wait('document.body.innerText.includes("清除筛选")');
  const filteredCalls = await evaluate(`(async () => {
    const data = await (await fetch('/api/v1/llm-calls?baseId=' + ${JSON.stringify(baseId)} + '&overridden=true')).json();
    return data.items.length > 0 && data.items.every(c => c.overridden);
  })()`);
  assert.ok(filteredCalls, '人工纠正筛选应返回对应记录');
  await clickText('清除筛选', 'button');

  // 数据空间设置的同级页面共用导航，筛选和窄屏布局都可用。
  for (const [slug, heading] of [['import-export', '导入导出'], ['trash', '回收站'], ['mcp', 'MCP'], ['audit', '操作日志']]) {
    await click(`[data-settings-tab="${slug}"]`);
    await wait(`document.querySelector('[data-settings-tab="${slug}"][aria-current="page"]') && document.querySelector('section[aria-label="${heading}"] h2')?.textContent === "${heading}"`);
  }
  await wait('document.querySelector("[data-audit-log-panel]")');
  await click('[data-settings-tab="import-export"]');
  await wait(`document.querySelector('[aria-label="搜索任务"]')`);
  await evaluate(`document.querySelector('[aria-label="搜索任务"]').focus()`);
  await page('Input.insertText', { text: '不存在的任务' });
  await wait('document.body.innerText.includes("没有符合筛选条件的任务")');
  await clickText('清除筛选', 'button');
  await click('[data-settings-tab="trash"]');
  await wait(`document.querySelector('[aria-label="回收站类型"]')`);
  await click('[data-settings-tab="mcp"]');
  await wait(`document.querySelector('[aria-label="搜索密钥"]')`);
  await evaluate(`document.querySelector('[aria-label="搜索密钥"]').focus()`);
  await page('Input.insertText', { text: '不存在的密钥' });
  await wait('document.body.innerText.includes("没有符合筛选条件的密钥")');
  await clickText('清除筛选', 'button');
  await resize(390, 844);
  await wait('document.querySelector(".mt-settings-nav") && getComputedStyle(document.querySelector(".mt-settings-nav")).flexDirection === "row"');
  await click('[data-settings-tab="audit"]');
  await wait('document.querySelector("[data-audit-log-panel]")');
  assert.ok(await evaluate('document.querySelector("main").scrollWidth <= document.querySelector("main").clientWidth + 1'), '窄屏设置内容不应撑宽页面');
  await resize(1440, 900);

  // 成员列表支持就地搜索和清除。
  await page('Page.navigate', { url: base + '/members' });
  await wait(`document.querySelector('[aria-label="搜索成员"]')`);
  await evaluate(`document.querySelector('[aria-label="搜索成员"]').focus()`);
  await page('Input.insertText', { text: '不存在的成员' });
  await wait('document.body.innerText.includes("没有符合筛选条件的成员")');
  await clickText('清除筛选', 'button');

  // 建立独立的 mock 核对运行，验证问题定位和行详情。
  const flow = await evaluate(`(async () => {
    const api = async (path, body) => {
      const res = await fetch('/api/v1' + path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
      const data = await res.json();
      if (!res.ok) throw new Error(JSON.stringify(data));
      return data;
    };
    const baseId = (await api('/bases', { name: '核对测试 ' + Date.now() })).id;
    const table = await api('/bases/' + baseId + '/tables', {
      name: '核对测试', primaryFieldName: '编号',
      fields: [{ name: '分类', type: 'singleSelect', options: { choices: [{ name: '交通' }, { name: '餐饮' }] } }]
    });
    const field = name => table.fields.find(f => f.name === name).id;
    const plan = { tableId: table.id, mappings: [{ source: '编号', fieldId: field('编号') }, { source: '分类', fieldId: field('分类') }],
      steps: [], matchGroups: [], onMatch: 'skip', onMissing: 'create', updateFields: [], executionMode: 'confirm', createLinkedRecords: false };
    const automation = await api('/bases/' + baseId + '/automations', {
      name: '核对测试', tableId: table.id, trigger: { type: 'file_uploaded', config: {} },
      steps: [{ key: 'write', type: 'import_records', config: { input: '{{trigger.rows}}', plan } }]
    });
    await api('/automations/' + automation.id + '/publish', {});
    const form = new FormData();
    form.append('baseId', baseId);
    form.append('file', new File(['编号,分类\\nA,交通\\nB,不存在'], 'review.csv', { type: 'text/csv' }));
    const upload = await fetch('/api/v1/imports', { method: 'POST', body: form });
    if (!upload.ok) throw new Error(await upload.text());
    const file = await upload.json();
    const run = await api('/automations/' + automation.id + '/run', { importId: file.id, sheet: 0 });
    return { baseId, automationId: automation.id, runId: run.runId };
  })()`);
  await page('Page.navigate', { url: base + '/bases/' + flow.baseId + '/automations/' + flow.automationId + '?run=' + flow.runId });
  await wait('document.querySelector("[data-review-run]")');
  await click('[data-review-run]');
  await wait('document.querySelector("[data-flow-review]")');
  await clickText('下一处问题', 'button');
  await wait('document.activeElement?.closest("[data-flow-row]")');
  await click('[data-flow-row] [data-flow-raw]');
  await wait('document.querySelector("[data-flow-row-detail]")');
  assert.ok(await evaluate('document.querySelector("[data-flow-row-detail]").textContent.includes("来源列")'));
  await click('.ant-drawer-open .ant-drawer-close');
  await wait('!document.querySelector(".ant-drawer-open")');
  await evaluate(`fetch('/api/v1/bases/' + ${JSON.stringify(flow.baseId)}, { method: 'DELETE' }).then(r => { if (!r.ok) throw new Error('清理测试 Base 失败'); })`);
  }
  assert.deepEqual(browserErrors.filter((message) => /two children with the same key|Drawer.*width.*deprecated|InputNumber.*addonAfter.*deprecated/i.test(message)), [], '组件键值或抽屉属性回归');
  console.log('布局回归检查通过');
  await send('Browser.close').catch(() => {});
} finally {
  ws?.close();
  if (chrome.exitCode === null) {
    chrome.kill('SIGKILL');
    await new Promise((resolve) => chrome.once('exit', resolve));
  }
  rmSync(profile, { recursive: true, force: true });
}
