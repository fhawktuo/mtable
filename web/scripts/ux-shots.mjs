#!/usr/bin/env node
/** 在本地 mock 服务上生成界面复核截图。用法见 docs/界面优化清单.md。 */
import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const base = process.argv[2] ?? 'http://127.0.0.1:5199';
if (!['127.0.0.1', 'localhost', '[::1]'].includes(new URL(base).hostname)) {
  throw Error('截图脚本只能连接本地模拟服务');
}
const out = resolve(process.env.MT_SHOTS_DIR ?? '../docs/shots/ux');
const profile = mkdtempSync(join(tmpdir(), 'mt-ux-'));
const port = 12000 + Math.floor(Math.random() * 40000);
mkdirSync(out, { recursive: true });
const chrome = spawn(process.env.CHROME ?? 'google-chrome', [
  '--headless=new', '--no-sandbox', '--disable-dev-shm-usage', '--disable-gpu',
  '--lang=zh-CN', `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`, 'about:blank',
], { stdio: 'ignore' });
const sleep = ms => new Promise(r => setTimeout(r, ms));
let socket;
try {
  let endpoint;
  for (let i = 0; i < 100; i++) {
    try { endpoint = (await (await fetch(`http://127.0.0.1:${port}/json/version`)).json()).webSocketDebuggerUrl; break; }
    catch { await sleep(100); }
  }
  if (!endpoint) throw Error('Chrome 未启动');
  socket = new WebSocket(endpoint);
  await new Promise((r, j) => { socket.onopen = r; socket.onerror = j; });
  let id = 0;
  const pending = new Map();
  socket.onmessage = e => {
    const msg = JSON.parse(e.data);
    const p = pending.get(msg.id);
    if (!p) return;
    pending.delete(msg.id);
    if (msg.error) p.reject(Error(msg.error.message)); else p.resolve(msg.result);
  };
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    const seq = ++id; pending.set(seq, { resolve, reject });
    socket.send(JSON.stringify({ id: seq, method, params, sessionId }));
  });
  const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  const page = (m, p) => send(m, p, sessionId);
  await page('Page.enable'); await page('Runtime.enable');
  const evaluate = async expression => {
    const r = await page('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) throw Error(r.exceptionDetails.text);
    return r.result.value;
  };
  const wait = async expression => {
    for (let i = 0; i < 150; i++) {
      try { if (await evaluate(`Boolean(${expression})`)) return; } catch {}
      await sleep(100);
    }
    throw Error('等待超时 ' + expression);
  };
  const size = async (width, height) => {
    await page('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
    await sleep(250);
  };
  const go = async (path, ready) => {
    await page('Page.navigate', { url: base + path });
    await wait(`(location.pathname === ${JSON.stringify(path)} || ${JSON.stringify(path)} !== '/' && location.pathname.startsWith(${JSON.stringify(path + '/')})) && (${ready})`);
    await sleep(400);
  };
  const click = async expression => {
    const ok = await evaluate(`(() => { const e = ${expression}; if (!e) return false; e.click(); return true; })()`);
    if (!ok) throw Error('找不到 ' + expression);
    await sleep(350);
  };
  const text = (selector, value) => `[...document.querySelectorAll(${JSON.stringify(selector)})].find(e => e.textContent.trim() === ${JSON.stringify(value)})`;
  const shot = async name => {
    await sleep(350);
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(out, name + '.png'), Buffer.from(data, 'base64'));
    console.log(name);
  };
  await size(1440, 900);
  const query = selector => `document.querySelector(${JSON.stringify(selector)})`;
  if (process.env.MT_SHOTS_AUTH === '1') {
    await go('/', query('[data-account-menu]'));
    const invite = await evaluate(`(async () => {
      const res = await fetch('/api/v1/invites', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ role: 'editor', expiresInDays: 7 }) });
      if (!res.ok) throw Error(await res.text());
      return (await res.json()).url;
    })()`);
    const invitePath = new URL(invite, base).pathname;
    await go(invitePath, query('[data-invite-join]')); await shot('invite-signed-in');
    await evaluate(`fetch('/api/v1/auth/logout', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' }).then(r => { if (!r.ok) throw Error('退出模拟账号失败'); })`);
    try {
      await go(invitePath, query('[data-invite-form]')); await shot('invite');
      // 首次设置只需要模拟状态，避免改动 mock 的账号数据。
      const { identifier } = await page('Page.addScriptToEvaluateOnNewDocument', { source: `
        const originalFetch = window.fetch.bind(window);
        window.fetch = (input, init) => String(input).includes('/auth/status')
          ? Promise.resolve(new Response(JSON.stringify({ setupRequired: true, ldap: { enabled: false } }), { status: 200, headers: { 'Content-Type': 'application/json' } }))
          : originalFetch(input, init);
      ` });
      try { await go('/setup', query('[data-setup-form]')); await shot('setup'); }
      finally { await page('Page.removeScriptToEvaluateOnNewDocument', { identifier }); }
    } finally {
      await evaluate(`fetch('/api/v1/auth/login', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ email: 'owner@mtable.mock', password: 'mock-password' }) })`);
    }
  } else if (process.env.MT_SHOTS_FOCUS === '1') {
    await go('/', query('[aria-label^="打开 "]'));
    await click(query('[aria-label^="打开 "]')); await wait(query('[data-cell]'));
    const baseId = await evaluate('location.pathname.split("/")[2]');
    await page('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 320, y: 186 });
    await wait(query('[aria-label="删除记录"]')); await click(query('[aria-label="删除记录"]'));
    await wait(query('.ant-modal-confirm'));
    await wait('document.activeElement?.textContent?.replace(/\\s/g, "") === "取消"');
    await shot('08-delete-confirm');
    await go('/bases/' + baseId, query('[data-cell]'));
    await click(text('button', '新建字段')); await wait(query('[data-field-config]'));
    await click(query('[data-field-config] [aria-label="条件汇总"]'));
    await wait(query('[data-field-preview]')); await shot('06-field-config');
    await go('/bases/' + baseId, query('[data-nav-match]'));
    await click(`[...document.querySelectorAll('[data-nav-match]')].find(e => e.textContent.includes('任务'))`);
    await wait(query('[data-view-tabs]'));
    await click(text('[data-view-id] span', '新建任务'));
    await wait(query('[data-form-editor]'));
    await shot('view-新建任务');
    await go('/bases/' + baseId + '/settings/mcp', query('[data-mcp-keys]')); await shot('mcp-mcp');
    await go('/bases/' + baseId, query('[data-nav-match]'));
    await click(query('[aria-label="表菜单"]')); await click(text('[role="menuitem"]', 'Webhook'));
    await wait(`document.querySelector('[data-webhook-empty], [data-webhook-list]')`); await shot('webhook');
    await go('/', query('[data-notification-bell]')); await click(query('[data-notification-bell]'));
    await wait(`document.querySelector('[data-notification-id], [data-notifications-empty]')`); await shot('notifications');
  } else {
  await go('/', query('[aria-label^="打开 "]'));
  await shot('01-workspace');
  await click(query('[aria-label^="打开 "]'));
  await wait(query('[data-cell]'));
  const baseId = await evaluate('location.pathname.split("/")[2]');
  await shot('02-grid');
  await page('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 320, y: 186 });
  await wait(query('[aria-label="删除记录"]'));
  await click(query('[aria-label="删除记录"]'));
  await wait(query('.ant-modal-confirm')); await shot('08-delete-confirm');
  await go('/bases/' + baseId, query('[data-cell]'));
  await click(text('button', '新建字段'));
  await wait(query('[data-field-config]'));
  await click(query('[data-field-config] [aria-label="条件汇总"]'));
  await wait(query('[data-field-preview]'));
  await shot('06-field-config');
  await go('/bases/' + baseId, query('[data-cell]'));
  await click(query('[data-import-open]'));
  await wait(query('[data-import-wizard]'));
  await shot('07-import-wizard');
  await go('/bases/' + baseId, query('[data-cell]'));
  await click(query('[aria-label="搜索记录"]'));
  await wait(query('[aria-label="搜索记录内容"]'));
  await evaluate(`(() => { const e = document.querySelector('[aria-label="搜索记录内容"]'); const s = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set; s.call(e,'房贷'); e.dispatchEvent(new Event('input',{bubbles:true})); })()`);
  await wait('document.querySelector(".ant-modal-body")?.innerText.includes("房贷月供")');
  await shot('03-search');
  await click(`[...document.querySelectorAll('.ant-modal button')].find(e => e.textContent.includes('房贷月供'))`);
  await wait(query('[data-record-drawer]'));
  await shot('04-record');
  await size(390, 844); await shot('04b-record-mobile');
  await size(1440, 900);
  await go('/', query('[aria-label^="打开 "]'));
  await click(query('[aria-label^="打开 "]'));
  await wait(query('[data-nav-match]'));
  await click(`[...document.querySelectorAll('[data-nav-match]')].find(e => e.textContent.includes('任务'))`);
  await wait('document.querySelector("[data-view-tabs]")?.innerText.includes("甘特")');
  for (const [name, ready] of [['看板','[data-kanban]'],['日历','[data-calendar]'],['甘特','[data-gantt]'],['新建任务','[data-form-editor]']]) {
    await click(text('[data-view-id] span', name));
    await wait(query(ready)); await shot('view-' + name);
  }
  await click(`[...document.querySelectorAll('[data-nav-match]')].find(e => e.textContent.includes('家庭看板'))`);
  await wait(query('[data-widget-id]')); await shot('05-dashboard');
  for (const [path, ready, name] of [
    ['/members','document.querySelector("main h1")','members'],
    ['/trash','document.querySelector("main h1")','trash'],
    ['/settings/general','document.querySelector("[data-setting]")','settings'],
    ['/settings/storage','document.querySelector("[data-setting]")','settings-storage'],
    ['/settings/ldap','document.querySelector("[data-setting]")','settings-ldap'],
    ['/settings/audit','document.querySelector("main h1")','settings-audit'],
  ]) { await go(path, ready); await shot(name); }
  for (const [slug, ready, name] of [
    ['import-export', '[data-jobs-list]', 'jobs'],
    ['trash', '[data-trash-list]', 'base-trash'],
    ['mcp', '[data-mcp-keys]', 'mcp'],
    ['llm-calls', '[data-llm-panel]', 'llm-calls'],
    ['audit', '[data-audit-log-panel]', 'base-audit'],
  ]) {
    await go('/bases/' + baseId + '/settings/' + slug, query(ready)); await shot(slug + '-' + name);
  }
  await go('/', query('[data-notification-bell]'));
  await click(query('[data-notification-bell]'));
  await wait(`document.querySelector('[data-notification-id], [data-notifications-empty]')`); await shot('notifications');
  await go('/', query('[data-account-menu]'));
  await click(query('[data-account-menu]')); await click(text('[role="menuitem"]', '账号设置'));
  await wait(query('[data-account-profile]')); await shot('account');
  const fixture = await evaluate(`(async () => {
    const api = async (path, body) => {
      const res = await fetch('/api/v1' + path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
      const data = await res.json(); if (!res.ok) throw Error(JSON.stringify(data)); return data;
    };
    const baseId = (await api('/bases', { name: '界面复核 ' + Date.now() })).id;
    const table = await api('/bases/' + baseId + '/tables', { name: '任务', primaryFieldName: '标题', fields: [{ name: '负责人', type: 'singleLineText' }] });
    const automation = await api('/bases/' + baseId + '/automations', { name: '任务提醒', tableId: table.id,
      trigger: { type: 'record_created', config: { condition: null } },
      steps: [{ key: 'notify', name: '发送提醒', type: 'send_notification', config: { to: { kind: 'base' }, title: '提醒', body: null, recordId: null } }] });
    const plan = await api('/bases/' + baseId + '/import-plans', { name: '任务导入', config: {
      tableId: table.id, mappings: [{ source: '标题', fieldId: table.primaryFieldId }], steps: [], matchGroups: [],
      onMatch: 'skip', onMissing: 'create', updateFields: [], executionMode: 'confirm', createLinkedRecords: false } });
    const form = await api('/tables/' + table.id + '/views', { type: 'form', name: '任务登记' });
    const share = await api('/views/' + form.id + '/share', {});
    return { baseId, tableId: table.id, automationId: automation.id, planId: plan.id, formToken: share.token };
  })()`);
  await go('/bases/' + fixture.baseId + '/automations/' + fixture.automationId, query('[data-automation-canvas]'));
  await shot('automation');
  await go('/bases/' + fixture.baseId + '/import-plans/' + fixture.planId, query('[data-import-plan-page]'));
  await shot('import-plan');
  await go('/bases/' + fixture.baseId + '/' + fixture.tableId, query('[data-nav-match]'));
  await click(query('[aria-label="表菜单"]')); await click(text('[role="menuitem"]', 'Webhook'));
  await wait(query('[data-webhook-empty]')); await shot('webhook');
  await go('/f/' + fixture.formToken, query('[data-form-shell]')); await shot('public-form');
  await size(390, 844); await shot('public-form-mobile'); await size(1440, 900);
  await evaluate(`fetch('/api/v1/auth/logout', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' }).then(r => { if (!r.ok) throw Error('退出模拟账号失败'); })`);
  await go('/login', query('[data-login-form]')); await shot('login');
  await evaluate(`fetch('/api/v1/auth/login', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ email: 'owner@mtable.mock', password: 'mock-password' }) })`);
  }
} catch (e) {
  console.error(e.message); process.exitCode = 1;
} finally {
  socket?.close(); chrome.kill('SIGKILL');
  await sleep(150); rmSync(profile, { recursive: true, force: true });
}
