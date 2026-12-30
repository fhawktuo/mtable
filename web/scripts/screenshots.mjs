#!/usr/bin/env node
/**
 * 自检截图：用本机 google-chrome（CDP，无额外依赖）对 mock 模式的前端逐页截图。
 * 用法：MT_MOCK=1 起好 dev server 后，node scripts/screenshots.mjs [baseUrl]
 * 环境变量：MT_BASE_URL（默认 http://localhost:5199）、MT_SHOTS_DIR（默认 /tmp/mt-web-shots）
 */
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';

const BASE = process.argv[2] ?? process.env.MT_BASE_URL ?? 'http://localhost:5199';
const OUT = process.env.MT_SHOTS_DIR ?? '/tmp/mt-web-shots';
const PORT = 9333 + Math.floor(Math.random() * 400);
const W = 1700;
const H = 1000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
mkdirSync(OUT, { recursive: true });

const chrome = spawn(
  'google-chrome',
  [
    '--headless=new',
    '--no-sandbox',
    '--disable-gpu',
    '--hide-scrollbars',
    '--lang=zh-CN',
    `--window-size=${W},${H}`,
    `--remote-debugging-port=${PORT}`,
    '--user-data-dir=/tmp/mt-chrome-profile',
    'about:blank',
  ],
  { stdio: 'ignore' },
);

async function browserWs() {
  for (let i = 0; i < 100; i += 1) {
    try {
      const res = await fetch(`http://127.0.0.1:${PORT}/json/version`);
      if (res.ok) return (await res.json()).webSocketDebuggerUrl;
    } catch {
      /* chrome 还没起来 */
    }
    await sleep(100);
  }
  throw new Error('chrome 调试端口未就绪');
}

class Cdp {
  constructor(ws) {
    this.ws = ws;
    this.id = 0;
    this.pending = new Map();
    this.listeners = [];
    ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      } else {
        for (const l of this.listeners) l(msg);
      }
    };
  }
  send(method, params = {}, sessionId) {
    return new Promise((resolve, reject) => {
      const id = ++this.id;
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params, sessionId }));
    });
  }
  on(fn) {
    this.listeners.push(fn);
  }
}

let consoleLog = [];
const main = async () => {
  const ws = new WebSocket(await browserWs());
  await new Promise((r) => (ws.onopen = r));
  const cdp = new Cdp(ws);
  const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
  const send = (m, p) => cdp.send(m, p, sessionId);
  cdp.on((msg) => {
    if (msg.sessionId !== sessionId) return;
    if (msg.method === 'Runtime.consoleAPICalled' && ['error', 'warning'].includes(msg.params.type)) {
      consoleLog.push(`[console.${msg.params.type}] ` + msg.params.args.map((a) => a.value ?? a.description ?? '').join(' '));
    }
    if (msg.method === 'Runtime.exceptionThrown') {
      const d = msg.params.exceptionDetails;
      consoleLog.push(`[exception] ` + (d.exception?.description ?? d.text));
    }
    if (msg.method === 'Log.entryAdded' && ['error', 'warning'].includes(msg.params.entry.level)) {
      if (!msg.params.entry.url?.includes('favicon')) consoleLog.push(`[log.${msg.params.entry.level}] ` + msg.params.entry.text + (msg.params.entry.url ? ' <' + msg.params.entry.url + '>' : ''));
    }
  });
  await send('Page.enable');
  await send('Runtime.enable');
  await send('Log.enable');
  await send('Emulation.setDeviceMetricsOverride', { width: W, height: H, deviceScaleFactor: 1, mobile: false });

  const evaluate = async (expression, awaitPromise = true) => {
    const res = await send('Runtime.evaluate', { expression, awaitPromise, returnByValue: true });
    if (res.exceptionDetails) throw new Error('evaluate 失败: ' + (res.exceptionDetails.exception?.description ?? res.exceptionDetails.text));
    return res.result.value;
  };
  const waitFor = async (expression, timeout = 15000) => {
    const start = Date.now();
    while (Date.now() - start < timeout) {
      if (await evaluate('Boolean(' + expression + ')', true)) return true;
      await sleep(100);
    }
    throw new Error('等待超时: ' + expression);
  };
  const go = async (path, ready) => {
    consoleLog = [];
    await send('Page.navigate', { url: BASE + path });
    await waitFor(ready ?? 'document.querySelector("#root")?.children.length > 0');
    await sleep(400);
  };
  const mouse = (type, x, y, extra = {}) =>
    send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1, ...extra });
  const center = async (js) => {
    const r = await evaluate(`(() => { const el = ` + js + `; if (!el) return null; const b = el.getBoundingClientRect(); return { x: b.x + b.width / 2, y: b.y + b.height / 2, w: b.width, h: b.height }; })()`);
    if (!r) throw new Error('找不到元素: ' + js);
    return r;
  };
  const hover = async (js) => {
    const p = await center(js);
    await mouse('mouseMoved', p.x, p.y);
    await sleep(150);
  };
  const click = async (js) => {
    const p = await center(js);
    await mouse('mouseMoved', p.x, p.y);
    await mouse('mousePressed', p.x, p.y);
    await mouse('mouseReleased', p.x, p.y);
    await sleep(250);
  };
  const dblclick = async (js) => {
    const p = await center(js);
    await mouse('mouseMoved', p.x, p.y);
    await mouse('mousePressed', p.x, p.y);
    await mouse('mouseReleased', p.x, p.y);
    await mouse('mousePressed', p.x, p.y, { clickCount: 2 });
    await mouse('mouseReleased', p.x, p.y, { clickCount: 2 });
    await sleep(350);
  };
  const press = async (key, code) => {
    await send('Input.dispatchKeyEvent', { type: 'keyDown', key, code: code ?? key, windowsVirtualKeyCode: key === 'Escape' ? 27 : key === 'Enter' ? 13 : 0 });
    await send('Input.dispatchKeyEvent', { type: 'keyUp', key, code: code ?? key });
    await sleep(200);
  };
  const shot = async (name) => {
    const { data } = await send('Page.captureScreenshot', { format: 'png' });
    const file = `${OUT}/${name}.png`;
    writeFileSync(file, Buffer.from(data, 'base64'));
    const errs = consoleLog.filter((l) => !l.includes('favicon'));
    console.log(`📷 ${name} → ` + file + (errs.length ? '\n   ⚠ 控制台: ' + errs.join(' | ') : ''));
  };
  // 页面内查找元素的小工具（字符串拼进 evaluate）
  const byText = (sel, text) =>
    `(() => { const t = ` + JSON.stringify(text) + `; return [...document.querySelectorAll(` + JSON.stringify(sel) + `)].find((e) => e.textContent.trim().startsWith(t)); })()`;
  // 网格里每个单元格都带 data-cell，按行优先排列；表头列带 data-col
  let cols = 1;
  const cell = (row, col) => `document.querySelectorAll('[data-cell]')[${row} * ${cols} + ${col}]`;
  const head = (col) => `document.querySelectorAll('[data-col]')[${col}]`;

  // ---------- 工作台 ----------
  await go('/', 'document.querySelectorAll("[role=button]").length >= 1');
  await shot('01-home');
  await hover(`document.querySelector('[role=button]')`);
  await shot('01b-home-card-hover');
  await click(byText('button', '新建数据空间'));
  await waitFor('document.querySelector(".ant-modal")');
  await shot('02-new-base-modal');
  await press('Escape');
  await sleep(300);

  // ---------- 进入第一个 Base ----------
  await click(`document.querySelector('[role=button]')`);
  await waitFor('document.querySelectorAll("[data-cell]").length > 20');
  await sleep(500);
  const path = await evaluate('location.pathname');
  console.log('网格路由:', path);
  cols = await evaluate("document.querySelectorAll('[data-col]').length");
  console.log('列数:', cols, '行数:', await evaluate("document.querySelectorAll('[data-cell]').length / " + cols));
  await shot('03-grid');
  await click(cell(1, 0));
  await shot('04-grid-selected');
  await dblclick(cell(1, 1));
  await waitFor(`document.querySelector('[data-cell] input')`);
  await sleep(300);
  await shot('05-grid-editing-number');
  await press('Escape');
  await click(cell(0, 2));
  await sleep(300);
  await press('Enter');
  await waitFor(`document.querySelector('.ant-select-dropdown:not(.ant-select-dropdown-hidden)')`, 5000).catch(() => {});
  await sleep(400);
  await shot('06-grid-editing-select');
  await press('Escape');
  await sleep(200);
  await press('Escape');
  await sleep(200);
  // 备注列在可视区外：先把网格横向滚到底，再选中并按 Enter 进入多行文本编辑
  await evaluate(`(() => { let c = document.querySelector('[data-cell]'); while (c && !(c.scrollWidth > c.clientWidth)) c = c.parentElement; if (c) c.scrollLeft = c.scrollWidth; })()`, false);
  await sleep(400);
  await click(cell(2, 7));
  await sleep(500);
  await press('Enter');
  await waitFor(`document.querySelector('.ant-popover:not(.ant-popover-hidden)')`, 5000).catch(() => {});
  await sleep(400);
  await shot('07-grid-editing-longtext');
  await press('Escape');
  await sleep(200);
  await press('Escape');
  await sleep(300);

  // ---------- 表头菜单 ----------
  const headerDots = head(2) + `.querySelector('button')`;
  await hover(head(2));
  await click(headerDots);
  await waitFor(`document.querySelector('.ant-dropdown:not(.ant-dropdown-hidden)')`);
  await shot('08-grid-header-menu');
  await click(byText('.ant-dropdown:not(.ant-dropdown-hidden) .ant-dropdown-menu-item', '编辑字段'));
  await waitFor(`document.querySelector('.ant-drawer-open')`);
  await sleep(500);
  await shot('09-field-drawer-edit');
  await press('Escape');
  await waitFor(`!document.querySelector('.ant-drawer-open')`, 5000).catch(() => {});
  await sleep(300);

  // ---------- 字段抽屉（新建 + 选项编辑） ----------
  await click(byText('button', '新建字段'));
  await waitFor(`document.querySelector('.ant-drawer-open')`);
  await sleep(400);
  await click(byText('.ant-drawer-open .ant-drawer-body *', '单选'));
  await sleep(400);
  await shot('10-field-drawer-new');
  await press('Escape');
  await waitFor(`!document.querySelector('.ant-drawer-open')`, 5000).catch(() => {});
  await sleep(300);

  // ---------- 工具栏下拉 ----------
  await click(byText('button', '筛选'));
  await waitFor(`document.querySelector('.ant-dropdown:not(.ant-dropdown-hidden)')`);
  await sleep(300);
  await shot('11-filter-dropdown');
  await click(byText('.ant-dropdown:not(.ant-dropdown-hidden) button', '添加条件'));
  await sleep(400);
  await shot('11b-filter-dropdown-rule');
  // 规则行：第 1 个 Select 是字段（AND/OR 是分段控件），选「类型」后再展开算子
  await click(`document.querySelectorAll('.ant-dropdown:not(.ant-dropdown-hidden) .ant-select')[0]`);
  await waitFor(`[...document.querySelectorAll('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')].some((o) => o.textContent.trim() === '类型')`);
  await sleep(300);
  await shot('11b2-filter-dropdown-pick-field');
  await click(`[...document.querySelectorAll('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')].find((o) => o.textContent.trim() === '类型')`);
  await sleep(400);
  await click(`document.querySelectorAll('.ant-dropdown:not(.ant-dropdown-hidden) .ant-select')[1]`);
  await waitFor(`document.querySelector('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')`);
  await sleep(300);
  await shot('11c-filter-dropdown-op');
  await press('Escape');
  await sleep(200);
  await press('Escape');
  await sleep(300);
  await click(byText('button', '排序'));
  await waitFor(`document.querySelector('.ant-dropdown:not(.ant-dropdown-hidden)')`);
  await click(byText('.ant-dropdown:not(.ant-dropdown-hidden) button', '添加排序'));
  await sleep(400);
  await shot('12-sort-dropdown');
  await press('Escape');
  await sleep(300);
  await click(byText('button', '字段'));
  await waitFor(`document.querySelector('.ant-dropdown:not(.ant-dropdown-hidden)')`);
  await sleep(300);
  await shot('13-fields-dropdown');
  await press('Escape');
  await sleep(300);

  // ---------- 新建表弹窗 ----------
  await click(byText('button', '新建表'));
  await waitFor(`document.querySelector('.ant-modal')`);
  await sleep(300);
  await click(byText('.ant-modal button', '添加字段'));
  await sleep(300);
  await shot('14-new-table-modal');
  await press('Escape');
  await sleep(300);

  // ---------- 新增记录（有必填字段 → 弹窗） ----------
  const scrolled = await evaluate(`(() => { let el = document.querySelector('[data-cell]'); while (el && el.scrollHeight <= el.clientHeight) el = el.parentElement; if (!el) return false; el.scrollTop = el.scrollHeight; return true; })()`);
  await sleep(500);
  if (scrolled) {
    await click(byText('button', '新增记录'));
    await waitFor(`document.querySelector('.ant-modal')`, 5000).catch(() => {});
    await sleep(300);
    await shot('15-new-record-modal');
    await press('Escape');
  }
  await send('Browser.close').catch(() => {});
  console.log('完成');
};

main()
  .catch((e) => {
    console.error('截图失败:', e.message);
    process.exitCode = 1;
  })
  .finally(() => {
    chrome.kill('SIGKILL');
  });