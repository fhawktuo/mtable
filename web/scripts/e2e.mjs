#!/usr/bin/env node
/**
 * 真实后端联调冒烟：对「后端托管的前端」用真实点击 / 键入走一遍最小业务流程——
 *   首次设置账号（新库）或登录 → 建 Base → 建表（带一个预置字段）→ 新增记录并录入两列
 *   → 刷新后还在 → 筛选 → 站内通知的深链接打开记录 → 接口复核 → 退出登录再登录
 *   → 实时（第二个标签页改一格，这边不刷新也跟上）→ 成员与邀请（生成链接、新账号经链接加入、改角色、移出、邀请页）
 *   → 评论与关注（@提及对方立刻收到、对方回复自己铃铛实时 +1、关注后被改也 +1、主字段角标、解决后消失）
 *   → 导出（CSV 立刻下载、Excel 转后台、任务页实时做完并下载、通知落地到导入导出、删文件后行还在）→ 导入（默认导到这张表、当场导完、网格实时多一行；多 sheet 同名不同型先问人）
 *   → 附件（抽屉里上传、格子缩略图、看大图、可执行文件被挡）→ 回收站（删字段、恢复、彻底删除）
 *   → MCP（建 key、智能体查字段并建记录、界面上看到、越界被拒、撤销后失效）→ 清理。
 * 用法：先让后端跑起来并托管 web/dist，然后
 *   node web/scripts/e2e.mjs [baseUrl]        # 默认 http://127.0.0.1:8180
 * 账号：新库会在界面里做首次设置；库里已有账号时用 MT_E2E_EMAIL / MT_E2E_PASSWORD 登录
 *   （默认 owner@mtable.test / owner-password-1）。
 * 浏览器可换：CHROME=/path/to/chrome-headless-shell node web/scripts/e2e.mjs
 * （CI 里没有 google-chrome，用下载的 chrome-headless-shell；两者 CDP 协议一致）
 * 失败时截图存 MT_E2E_FAIL_SCREENSHOT（默认 /tmp/mt-e2e-fail.png），退出码 1。
 * 公开表单品牌 / 跳转段（X2）：MT_E2E_X2_ONLY=1 只跑这一段。
 * 日历导出 .ics 段（X1）：MT_E2E_X1_ONLY=1 只跑这一段。
 * 甘特依赖段（V2）：MT_E2E_V2_ONLY=1 只跑这一段。
 * 视图复制段（V3）：MT_E2E_V3_ONLY=1 只跑这一段。
 * 视图锁定段（V4）：MT_E2E_V4_ONLY=1 只跑这一段。
 * Gallery 画册段（V1）：MT_E2E_V1_ONLY=1 只跑这一段。
 * 视图可见角色段（A3）：MT_E2E_A3_ONLY=1 只跑这一段。
 * 中位数 / 标准差 / 极差段（P4）：MT_E2E_P4_ONLY=1 只跑这一段。
 * 撤销段（C1）：MT_E2E_C1_ONLY=1 只跑这一段。
 * 网格编辑与回读：MT_E2E_GRID_ONLY=1 只跑这一段。
 * 网格窗口与缩放：MT_E2E_WINDOW_ONLY=1 单独加载 1000 行。
 */
import { checkHomeLayout } from './home-layout.mjs';
import { checkCompactLayout } from './compact-layout.mjs';
import { checkFilterLayout } from './filter-layout.mjs';
import { checkViewConsistency } from './view-consistency.mjs';
import { checkUndoContract } from './undo-contract.mjs';
import { runReviewSmoke } from './review-e2e.mjs';
import { spawn } from 'node:child_process';
import { createHmac } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = (process.argv[2] ?? 'http://127.0.0.1:8180').replace(/\/$/, '');
const profile = mkdtempSync(join(tmpdir(), 'mt-chrome-e2e-'));
const failScreenshot = process.env.MT_E2E_FAIL_SCREENSHOT || '/tmp/mt-e2e-fail.png';
const W = 1500;
const H = 900;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// 单条 CDP 调用的上限：正常都是几十毫秒，60 秒还没回就是页面卡死了（run 1003 实录：e2e 卡 27 分钟没动静）
const SEND_TIMEOUT = 60000;

const chromeBin = process.env.CHROME || 'google-chrome';

const chrome = spawn(
  chromeBin,
  ['--headless=new', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage', '--hide-scrollbars', '--lang=zh-CN',
    // 减少 Chrome 自己在后台下东西（组件 / 默认应用会往下载目录写 downloads.html 之类的文件）；
    // 真正防干扰的是 waitDownload 排除 .crdownload + .ics 后缀过滤，这三项 flag 只是减少后台请求
    '--no-first-run', '--no-default-browser-check',
    '--disable-background-networking', '--disable-component-update', '--disable-default-apps',
    '--window-size=' + W + ',' + H, '--remote-debugging-port=0',
    '--user-data-dir=' + profile, 'about:blank'],
  { stdio: 'ignore' },
);
chrome.once('close', () => rmSync(profile, { recursive: true, force: true, maxRetries: 3 }));
process.once('SIGTERM', () => {
  // 父脚本取消时不等未完成的 CDP 调用超时。
  if (!chrome.kill('SIGKILL')) process.exit(143);
  chrome.once('close', () => process.exit(143));
});

async function browserWs() {
  // 和布局回归一样，给冷启动留 30 秒。并行测试只读各自的浏览器目录。
  for (let i = 0; i < 300 && chrome.exitCode === null && chrome.signalCode === null; i += 1) {
    try {
      const [port, path] = readFileSync(join(profile, 'DevToolsActivePort'), 'utf8').trim().split('\n');
      if (Number(port) && path?.startsWith('/devtools/browser/')) return `ws://127.0.0.1:${port}${path}`;
    } catch {
      /* chrome 还没起来 */
    }
    await sleep(100);
  }
  const reason = chrome.signalCode ?? chrome.exitCode;
  throw new Error(reason === null ? 'Chrome 启动 30 秒后调试端口仍未就绪' : `Chrome 在调试端口就绪前退出（${reason}）`);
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
    // 渲染进程卡死时 CDP 会一直不回：给每条调用加超时，否则整个 job 只能等到 CI 的 50 分钟上限
    return new Promise((resolve, reject) => {
      const id = ++this.id;
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error('CDP 调用超时（' + (SEND_TIMEOUT / 1000) + ' 秒没回）：' + method));
      }, SEND_TIMEOUT);
      this.pending.set(id, {
        resolve: (v) => { clearTimeout(timer); resolve(v); },
        reject: (err) => { clearTimeout(timer); reject(err); },
      });
      this.ws.send(JSON.stringify({ id, method, params, sessionId }));
    });
  }
}

const consoleLog = [];
let send = () => {};
// 一个「页面」= 一组绑到某个 CDP session 的助手；主页面用 session 1，实时的第二个标签页再开一个
let page = null;
// 浏览器级调用（开新上下文 / 新标签页）要从剧本函数里拿到 CDP 连接：main 里赋值
let cdpRef = null;
const evaluate = (...a) => page.evaluate(...a);
const click = (...a) => page.click(...a);
const press = (...a) => page.press(...a);
const insertText = (...a) => page.insertText(...a);
const waitFor = (...a) => page.waitFor(...a);
const go = (...a) => page.go(...a);
const makePage = (sendTo) => {
  const ev = async (expression) => {
    const res = await sendTo('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (res.exceptionDetails) {
      throw new Error('页面脚本出错: ' + (res.exceptionDetails.exception?.description ?? res.exceptionDetails.text) + '\n  表达式: ' + expression);
    }
    return res.result.value;
  };
  const mouse = (type, x, y, extra = {}) => sendTo('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1, ...extra });
  const center = (js) => ev(`(() => {
    const el = ${js};
    if (!el) return null;
    el.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
    const b = el.getBoundingClientRect();
    const x = b.x + b.width / 2, y = b.y + b.height / 2;
    const hit = document.elementFromPoint(x, y);
    return { x, y, hit: !!hit && el.contains(hit), target: hit?.outerHTML.slice(0, 160) ?? null };
  })()`);
  const click = async (js) => {
    // 弹层会在打开和滚动时重新定位，等目标稳定且确实可点击再发送鼠标事件。
    const deadline = Date.now() + 8000;
    let previous = null, stable = 0, point = null;
    while (Date.now() < deadline) {
      point = await center(js);
      if (point?.hit && previous?.hit && Math.abs(point.x - previous.x) < 1 && Math.abs(point.y - previous.y) < 1) stable += 1;
      else stable = 0;
      if (stable >= 2) {
        await mouse('mouseMoved', point.x, point.y);
        await sleep(80);
        const check = await center(js);
        if (check?.hit && Math.abs(check.x - point.x) < 1 && Math.abs(check.y - point.y) < 1) {
          await mouse('mousePressed', point.x, point.y);
          await mouse('mouseReleased', point.x, point.y);
          await sleep(250);
          return;
        }
        stable = 0;
      }
      previous = point;
      await sleep(80);
    }
    throw new Error('元素不可点击: ' + js + ' ' + JSON.stringify(point));
  };
  // modifiers 是 CDP 的位掩码（Alt=1 Ctrl=2 Meta/⌘=4 Shift=8），Ctrl+Z 传 2
  const press = async (key, code, vk, modifiers = 0) => {
    const base = { key, code: code ?? key, windowsVirtualKeyCode: vk ?? 0, modifiers };
    await sendTo('Input.dispatchKeyEvent', { type: 'keyDown', ...base });
    await sendTo('Input.dispatchKeyEvent', { type: 'keyUp', ...base });
    await sleep(200);
  };
  const insertText = async (text) => {
    await sendTo('Input.insertText', { text });
    await sleep(250);
  };
  const waitFor = async (expression, timeout = 30000) => {
    const start = Date.now();
    while (Date.now() - start < timeout) {
      if (await ev('Boolean(' + expression + ')')) return true;
      await sleep(100);
    }
    throw new Error('等待超时: ' + expression);
  };
  const go = async (path) => {
    const navigation = await sendTo('Page.navigate', { url: BASE + path });
    if (navigation.errorText) throw new Error('打开页面失败：' + path + ' ' + navigation.errorText);
    try {
      await waitFor('document.querySelector("#root")?.children.length > 0');
    } catch (err) {
      const state = await ev('({ url: location.href, ready: document.readyState, title: document.title, root: document.querySelector("#root")?.innerHTML.slice(0, 300), body: document.body?.innerText.slice(0, 300) })').catch(() => null);
      throw new Error('页面未启动：' + path + ' ' + JSON.stringify(state) + '；' + err.message);
    }
    await sleep(400);
  };
  const init = async () => {
    await sendTo('Page.enable');
    await sendTo('Runtime.enable');
  };
  return { evaluate: ev, init, click, press, insertText, waitFor, go };
};

const DL = process.env.MT_E2E_DOWNLOAD_DIR || '/tmp/mt-e2e-dl';
// 等下载目录里出现一个 before 里没有的文件（Chrome 落盘完会去掉 .crdownload）；给了 ext 就只认这个后缀
const waitDownload = async (before, ext) => {
  for (let i = 0; i < 150; i += 1) {
    const names = readdirSync(DL).filter((f) => !f.endsWith('.crdownload') && !before.includes(f) && (!ext || f.endsWith(ext)));
    if (names.length > 0) return DL + '/' + names[0];
    await sleep(100);
  }
  throw new Error('没有等到下载文件');
};
const byText = (sel, text) =>
  '[...document.querySelectorAll(' + JSON.stringify(sel) + ')].find((e) => e.textContent.trim().startsWith(' + JSON.stringify(text) + '))';
const sel = (css) => 'document.querySelector(' + JSON.stringify(css) + ')';
// 自动化画布的「保存」：保存中与保存完都是 disabled，只有 loading 结束才算真正落库
const SAVE_SETTLED = '(() => { const b = document.querySelector("[data-save]"); return !!b && b.disabled && !b.classList.contains("ant-btn-loading"); })()';
// 点一下输入框再打字；万一焦点没落上去（下拉刚收起时会被抢回去），直接用脚本聚焦
const typeIntoInput = async (js, text) => {
  await click(js);
  await sleep(200);
  const focused = await evaluate('(() => { const el = ' + js + '; return el === document.activeElement; })()');
  if (!focused) await evaluate('(() => { ' + js + '.focus(); return true; })()');
  await sleep(100);
  await evaluate('(() => { ' + js + '.select(); return true; })()');
  await insertText(text);
};
// 新增记录先打开整行草稿，填完后回车一次提交。
const fillNewDraft = async (entries) => {
  await click(byText('button', '新增记录'));
  await waitFor('document.querySelector("[data-grid-draft] [data-draft-field] input")');
  for (const [fieldId, value] of entries) {
    await typeIntoInput(sel('[data-grid-draft] [data-draft-field="' + fieldId + '"] input'), value);
  }
  await press('Enter', 'Enter', 13);
  await waitFor('!document.querySelector("[data-grid-draft]")', 15000);
};
const bodyHas = (text) => 'document.body.innerText.includes(' + JSON.stringify(text) + ')';
// 弹窗关闭有约 300ms 的淡出动画，期间遮罩还会挡住点击
const noModal = () => waitFor('!document.querySelector(".ant-modal-wrap")');
// 页面上此刻显示着的错误提示文案（message / notification / 弹窗里的 Alert），没有就是空数组
const visibleErrors = '[...document.querySelectorAll(".ant-message-error, .ant-notification-notice-error, .ant-modal .ant-alert-error, .ant-drawer .ant-alert-error")].map((e) => e.textContent.trim()).filter(Boolean)';
// 等「重新生成并启用」的结果：凭据展示区出现就返回；页面报了错（比如服务端没配 MT_MODEL_SECRET_KEY）
// 立刻带着文案抛出，别干等 15 秒再报一个看不出原因的 NETWORK_ERROR。
const waitForHookFresh = async (what, before = []) => {
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    if (await evaluate('!!' + sel('[data-hook-fresh]'))) return;
    const errors = (await evaluate(visibleErrors)).filter((text) => !before.includes(text));
    if (errors.length > 0) throw new Error(what + '被拒：' + errors.join(' / '));
    await sleep(200);
  }
  throw new Error('等待超时: ' + what + '没等到凭据展示区，页面也没有错误提示');
};
// 关掉记录抽屉：Escape（antd 的关闭按钮类名不稳定；抽屉上还开着气泡时第一次 Escape 先关气泡）
const closeDrawer = async () => {
  for (let i = 0; i < 3; i += 1) {
    await press('Escape', 'Escape', 27);
    await sleep(300);
    if (!(await evaluate('Boolean(document.querySelector(".ant-drawer-open"))'))) return;
  }
  throw new Error('抽屉关不掉');
};
// 接口调用和浏览器一样带会话 Cookie、带同源 Origin（后端的跨站检查：API-M4 §0.4）
let cookie = '';
// Node 这边直接打后端的 fetch 都走这里：复用的空闲连接刚好被服务端关掉时（HTTP/1.1 keep-alive 的经典竞态，
// run 1097 的 .exe 探测就是这样挂的），undici 报 TypeError 'fetch failed'、cause.code = UND_ERR_SOCKET。
// 这种情况服务端根本没收到请求，重试一次是安全的；别的原因（连接被拒、超时）原样抛，别把真故障盖掉。
const nodeFetch = async (url, init) => {
  try {
    return await fetch(url, init);
  } catch (e) {
    const code = e?.cause?.code ?? '';
    if (!(e instanceof TypeError) || !['UND_ERR_SOCKET', 'ECONNRESET', 'EPIPE'].includes(code)) {
      const why = e?.cause ? '（' + (code || e.cause.message) + '）' : '';
      throw new Error((e?.message ?? String(e)) + why, { cause: e?.cause });
    }
    console.log('  ⚠️ 连接被对端关了（' + code + '），重试一次：' + (init?.method ?? 'GET') + ' ' + url);
    await sleep(200);
    return fetch(url, init);
  }
};
// 带指定会话调一次（ck 为空 = 匿名）；回传这次之后的会话 Cookie
const apiWith = async (ck, method, path, body) => {
  const headers = { 'content-type': 'application/json', origin: BASE };
  if (ck) headers.cookie = ck;
  const res = await nodeFetch(BASE + '/api/v1' + path, {
    method,
    headers,
    body: body ? JSON.stringify(body) : undefined,
  });
  const set = typeof res.headers.getSetCookie === 'function' ? res.headers.getSetCookie() : [];
  const session = set.map((c) => c.split(';')[0]).find((c) => c.startsWith('mt_session=') || c.startsWith('mt_mock_session='));
  // txn = 登录会话写记录时服务端签发的 X-MT-Transaction-Id（C1 撤销用；204 也带）
  return { status: res.status, json: res.status === 204 ? null : await res.json(), cookie: session ?? ck, txn: res.headers.get('x-mt-transaction-id') || null };
};
// 主账号（下面的「接口登录」拿到的会话）
const api = async (method, path, body) => {
  const r = await apiWith(cookie, method, path, body);
  if (r.cookie !== cookie) cookie = r.cookie ?? '';
  return r;
};
const EMAIL = process.env.MT_E2E_EMAIL || 'owner@mtable.test';
const PASSWORD = process.env.MT_E2E_PASSWORD || 'owner-password-1';

// 权限预览和真实 CSV 必须使用同一套行列范围。
async function checkPermissionExport(stamp, person, userIdC, cookieC) {
  const base = (await api('POST', '/bases', { name: '导出权限 ' + stamp })).json;
  const table = (await api('POST', '/bases/' + base.id + '/tables', {
    name: '任务', fields: [{ name: '负责人', type: 'collaborator' }, { name: '成本', type: 'number' }],
  })).json;
  const who = table.fields.find((f) => f.type === 'collaborator').id;
  const cost = table.fields.find((f) => f.type === 'number').id;
  for (const [name, uid] of [['可见任务', userIdC], ['其他任务', person.id]]) {
    const r = await api('POST', '/tables/' + table.id + '/records', { data: { [table.primaryFieldId]: name, [who]: [uid], [cost]: 987654 } });
    if (r.status !== 201) throw new Error('插入权限样本失败 ' + JSON.stringify(r.json));
  }
  const path = '/bases/' + base.id + '/permissions';
  const filter = { conj: 'and', children: [{ fieldId: who, op: 'contains', value: { token: 'currentUser' } }] };
  const policy = { tableId: table.id, role: 'editor', hiddenFieldIds: [cost], readOnlyFieldIds: [], rowMode: 'filter', filter, revision: 0 };
  const initial = await api('PUT', path, policy);
  if (initial.status !== 200) throw new Error('权限样本保存失败 ' + JSON.stringify(initial.json));
  await go('/bases/' + base.id + '/settings/permissions');
  await waitFor(bodyHas('当前用户'), 15000);
  await click(byText('button', '预览可见行数'));
  await waitFor(bodyHas('可见 1 条记录'), 10000);
  const csv = await nodeFetch(BASE + '/api/v1/views/' + table.views[0].id + '/export', {
    method: 'POST', headers: { cookie: cookieC, origin: BASE, 'content-type': 'application/json' }, body: JSON.stringify({ format: 'csv' }),
  });
  const text = await csv.text();
  if (csv.status !== 200 || !text.includes('可见任务') || text.includes('其他任务') || text.includes('成本') || text.includes('987654')) throw new Error('导出范围不正确 ' + text);
  const job = csv.headers.get('x-export-job');
  const revoked = await api('PUT', path, { ...policy, rowMode: 'none', filter: null, revision: 1 });
  const oldFile = await nodeFetch(BASE + '/api/v1/exports/' + job + '/file', { headers: { cookie: cookieC } });
  if (revoked.status !== 200 || oldFile.status !== 403) throw new Error('撤权未阻断旧文件 ' + oldFile.status);
  await api('DELETE', '/bases/' + base.id);
  console.log('✅ 数据权限预览、按当前用户导出、隐藏列、撤权阻断旧文件');
}

// 可单独运行处理方案冒烟，便于检查配置页和预览。
const runPlanSmoke = async (stamp) => {
  const b = (await api('POST', '/bases', { name: '导入方案 ' + stamp })).json;
  try {
    const t = (await api('POST', '/bases/' + b.id + '/tables', { name: '账本', primaryFieldName: '流水号',
      fields: [{ name: '摘要', type: 'singleLineText' }, { name: '分类', type: 'singleLineText' }] })).json;
    const f = Object.fromEntries(t.fields.map((x) => [x.name, x.id]));
    const plan = await api('POST', '/bases/' + b.id + '/import-plans', { name: '流水分类', config: {
      tableId: t.id, mappings: ['流水号', '摘要', '分类'].map((name) => ({ source: name, fieldId: f[name] })),
      steps: [{ id: 'rule', type: 'rules', output: '分类', rules: [
        { conditions: { any: false, rules: [{ field: '摘要', op: 'contains', value: '滴滴' }] }, value: '交通' },
      ], fallback: '其他' }],
      matchGroups: [[f['流水号']]], onMatch: 'skip', onMissing: 'create', updateFields: [],
      executionMode: 'confirm', createLinkedRecords: false,
    } });
    if (plan.status !== 201) throw new Error('创建处理方案失败：' + JSON.stringify(plan.json));
    const published = await api('POST', '/import-plans/' + plan.json.id + '/publish', { revision: plan.json.revision });
    if (published.status !== 200) throw new Error('发布处理方案失败：' + JSON.stringify(published.json));
    await go('/bases/' + b.id + '/import-plans/' + plan.json.id);
    await waitFor(sel('[data-import-plan-page]'), 20000);
    await click('[...document.querySelectorAll("button")].find(e => e.textContent.includes("数据处理") && e.textContent.includes("组合转换"))');
    await waitFor('document.body.innerText.includes("规则分类")');
    if (process.env.MT_E2E_PLAN_SCREENSHOT) {
      const { data } = await send('Page.captureScreenshot', { format: 'png' });
      writeFileSync(process.env.MT_E2E_PLAN_SCREENSHOT, Buffer.from(data, 'base64'));
    }
    await click(byText('button', '运行导入'));
    await waitFor(sel('[data-plan-upload] input[type=file]'));
    await evaluate('(() => { const input = document.querySelector("[data-plan-upload] input[type=file]"); const dt = new DataTransfer(); dt.items.add(new File(["流水号,摘要\\nA,滴滴出行"], "流水.csv", { type: "text/csv" })); input.files = dt.files; input.dispatchEvent(new Event("change", { bubbles: true })); return true; })()');
    await waitFor(byText('button', '生成预览'), 20000);
    await click(byText('button', '生成预览'));
    await waitFor('document.body.innerText.includes("逐行结果") && document.body.innerText.includes("交通")', 20000);
    const before = await api('POST', '/views/' + t.views[0].id + '/records/search', { limit: 100 });
    if (before.json.records.length) throw new Error('预览阶段写入了记录');
    await click(byText('button', '确认写入'));
    await waitFor(sel('.ant-modal-confirm'), 10000);
    await click('document.querySelector(".ant-modal-confirm .ant-btn-primary")');
    await waitFor('document.body.innerText.includes("已完成")', 20000);
    const after = await api('POST', '/views/' + t.views[0].id + '/records/search', { limit: 100 });
    if (after.json.records.length !== 1 || after.json.records[0].data[f['分类']] !== '交通')
      throw new Error('处理方案写入结果错误：' + JSON.stringify(after.json));
    console.log('✅ 导入处理方案：规则分类、预览无写入、确认后落库');

    // 更新关联字段时，核对页展示旧记录名称和文件中的新名称。
    const customers = (await api('POST', '/bases/' + b.id + '/tables', { name: '客户', primaryFieldName: '名称' })).json;
    const customerName = customers.fields.find((field) => field.isPrimary).id;
    const oldCustomer = (await api('POST', '/tables/' + customers.id + '/records', { data: { [customerName]: '旧公司' } })).json;
    const newCustomer = (await api('POST', '/tables/' + customers.id + '/records', { data: { [customerName]: '新公司' } })).json;
    const link = (await api('POST', '/tables/' + t.id + '/fields', { name: '客户', type: 'link', options: { tableId: customers.id, bidirectional: false } })).json;
    const record = after.json.records[0];
    const patch = await api('PATCH', '/records/' + record.id, { data: { [link.id]: [oldCustomer.id] } });
    if (patch.status !== 200) throw new Error('设置原关联失败：' + JSON.stringify(patch.json));
    const linkedPlan = await api('POST', '/bases/' + b.id + '/import-plans', { name: '关联更新', config: {
      tableId: t.id, mappings: [{ source: '流水号', fieldId: f['流水号'] }, { source: '客户', fieldId: link.id }],
      steps: [], matchGroups: [[f['流水号']]], onMatch: 'update', onMissing: 'create', updateFields: [link.id],
      executionMode: 'confirm', createLinkedRecords: false,
    } });
    if (linkedPlan.status !== 201) throw new Error('创建关联方案失败：' + JSON.stringify(linkedPlan.json));
    const linkedPublish = await api('POST', '/import-plans/' + linkedPlan.json.id + '/publish', { revision: linkedPlan.json.revision });
    if (linkedPublish.status !== 200) throw new Error('发布关联方案失败：' + JSON.stringify(linkedPublish.json));
    await go('/bases/' + b.id + '/import-plans/' + linkedPlan.json.id);
    await waitFor(sel('[data-import-plan-page]'), 20000);
    await click(byText('button', '运行导入'));
    await waitFor(sel('[data-plan-upload] input[type=file]'));
    await evaluate('(() => { const input = document.querySelector("[data-plan-upload] input[type=file]"); const dt = new DataTransfer(); dt.items.add(new File(["流水号,客户\\nA,新公司"], "关联.csv", { type: "text/csv" })); input.files = dt.files; input.dispatchEvent(new Event("change", { bubbles: true })); return true; })()');
    await waitFor(byText('button', '生成预览'), 20000);
    await click(byText('button', '生成预览'));
    await waitFor('document.body.innerText.includes("旧公司") && document.body.innerText.includes("新公司")', 20000);
    const preview = await evaluate('document.body.innerText');
    if (preview.includes(oldCustomer.id) || preview.includes(newCustomer.id)) throw new Error('关联核对显示了记录 ID');
    await click(byText('button', '确认写入'));
    await waitFor(sel('.ant-modal-confirm'), 10000);
    await click('document.querySelector(".ant-modal-confirm .ant-btn-primary")');
    await waitFor('document.body.innerText.includes("已完成")', 20000);
    const updated = (await api('GET', '/records/' + record.id)).json;
    if (updated.data[link.id]?.[0] !== newCustomer.id) throw new Error('关联更新没有写入：' + JSON.stringify(updated));
    console.log('✅ 关联更新核对显示名称并正确写入');
  } finally {
    await api('DELETE', '/bases/' + b.id).catch(() => {});
  }
};

// 默认验证两页；设 MT_E2E_WINDOW_ONLY=1 可单独验证 1000 行和两个断点的节点数量。
const runGridWindowSmoke = async (stamp, limit = 200) => {
  const create = async (path, body) => {
    const res = await api('POST', path, body);
    if (![200, 201].includes(res.status)) throw new Error(path + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const desktop = { width: W, height: H, deviceScaleFactor: 1, mobile: false };
  const mobile = { ...desktop, width: 375, height: 740 };
  const base = await create('/bases', { name: '网格窗口 ' + stamp });
  try {
    const table = await create('/bases/' + base.id + '/tables', { name: '滚动', fields: [
      { name: '数量', type: 'number' }, { name: '说明', type: 'longText' }, { name: '完成', type: 'checkbox' },
    ] });
    const title = table.primaryFieldId;
    const value = table.fields.find((f) => f.name === '数量').id;
    const done = table.fields.find((f) => f.name === '完成').id;
    const inserts = Array.from({ length: limit }, (_, i) => ({ data: { [title]: '测试 ' + (i + 1), [value]: i, [done]: i < 103 } }));
    await create('/tables/' + table.id + '/records/bulk', { inserts });
    await go('/bases/' + base.id + '/' + table.id + '/' + table.views[0].id);
    const scroller = sel('[data-grid-scroll]');
    await waitFor(sel('[data-grid-row]'));
    const firstTitle = await evaluate(sel('[data-grid-row] [data-primary-column]') + '.textContent');
    for (let loaded = 200; loaded <= limit; loaded += 100) {
      await evaluate('(() => { const el = ' + scroller + '; el.scrollTop = el.scrollHeight; })()');
      await waitFor(bodyHas('已加载 ' + loaded));
      if (loaded !== 200 && loaded !== limit) continue;
      await evaluate(scroller + '.scrollTop = 0');
      await waitFor(sel('[data-grid-row] [data-primary-column]') + '?.textContent === ' + JSON.stringify(firstTitle));
      const counts = await evaluate('({rows:document.querySelectorAll("[data-grid-row]").length,cards:document.querySelectorAll("[data-mobile-record-card]").length})');
      await click(sel('[data-grid-row] [data-primary-column]:not([data-cell-selected])'));
      const timings = [];
      for (const key of 'abcdefghij') {
        const keypress = { key, code: 'Key' + key.toUpperCase(), windowsVirtualKeyCode: key.toUpperCase().charCodeAt(0) };
        const start = performance.now();
        await send('Input.dispatchKeyEvent', { ...keypress, type: 'keyDown', text: key });
        timings.push(Math.round(performance.now() - start));
        await send('Input.dispatchKeyEvent', { ...keypress, type: 'keyUp' });
      }
      await waitFor(sel('[data-cell-selected] input') + '?.value === "abcdefghij"');
      console.log('网格加载 ' + loaded, counts, '连续按键耗时（ms）', timings.join(','));
      if (!counts.rows || counts.rows > 80 || counts.cards) throw new Error('桌面不应全量挂载网格或隐藏的卡片');
      await send('Emulation.setDeviceMetricsOverride', mobile);
      await waitFor('window.innerWidth === 375');
      if (!(await evaluate(sel('[data-cell-selected] input') + '?.value === "abcdefghij"'))) throw new Error('断点切换丢失未提交的编辑');
      await press('Escape', 'Escape', 27);
      await waitFor(sel('[data-mobile-record-card]'));
      const cards = await evaluate('document.querySelectorAll("[data-mobile-record-card]").length');
      console.log('移动端挂载卡片', cards);
      if (cards > 40 || await evaluate('!!' + sel('[data-grid-row]'))) throw new Error('移动端不应全量挂载卡片或隐藏的桌面行');
      await send('Emulation.setDeviceMetricsOverride', desktop);
      await waitFor(sel('[data-cell-selected]'));
    }
    // 滚动到列表中部再切换，检查同一条记录仍在窗口内。
    const offset = await evaluate(sel('[data-grid-row]') + '.offsetHeight * 80');
    await evaluate(scroller + '.scrollTop = ' + offset);
    await waitFor('Math.abs(' + scroller + '.scrollTop - ' + offset + ') < 2 && !document.querySelector("[data-cell-selected]")');
    await send('Emulation.setDeviceMetricsOverride', mobile);
    await waitFor(sel('[data-mobile-grid] [data-index="80"]'));
    await send('Emulation.setDeviceMetricsOverride', desktop);
    await waitFor(sel('[data-grid-row]') + ' && Math.abs(' + scroller + '.scrollTop - ' + offset + ') < 80');
    await evaluate('(() => { const el = ' + scroller + '; el.scrollTop = el.scrollHeight; })()');
    await click(byText('button', '新增记录'));
    const input = sel('[data-grid-draft] [data-draft-field="' + title + '"] input');
    await waitFor(input);
    await typeIntoInput(input, '未提交的草稿');
    await send('Emulation.setDeviceMetricsOverride', mobile);
    await waitFor(sel('[data-mobile-grid]') + ' && ' + input + '?.value === "未提交的草稿"');
    await send('Emulation.setDeviceMetricsOverride', desktop);
    await waitFor(sel('[data-grid-row]') + ' && ' + input + '?.value === "未提交的草稿"');
    await press('Escape', 'Escape', 27);
    console.log('✅ 两种布局均只挂载可视窗口，切换保留选中行、滚动和草稿');
    // 首屏与单列续页始终使用同一个 50 条规则的筛选树，核对两列的每条记录。
    for (const conj of ['and', 'or']) {
      const tests = conj === 'and' ? [['gt', 0], ['lt', 107]] : [['lt', 101], ['eq', 106]];
      for (let i = 0; i < 48; i++) tests.push(conj === 'and' ? ['lt', 108 + i] : ['eq', -1 - i]);
      const filter = { conj, children: tests.map(([op, n]) => ({ fieldId: value, op, value: n })) };
      const board = await create('/tables/' + table.id + '/views', {
        type: 'kanban', name: '翻页 ' + conj, config: { groupFieldId: done, filter, hideEmptyStacks: false },
      });
      await go('/bases/' + base.id + '/' + table.id + '/' + board.id);
      const more = byText('[data-stack] button', '加载更多');
      await waitFor(more);
      await click(more);
      await waitFor('document.querySelectorAll("[data-stack] [data-card]").length === ' + (conj === 'and' ? 106 : 102));
      // 切换空分组只保存视图设置，不能把已加载的卡片再取一遍。
      if (conj === 'and') {
        const toggle = sel('button[aria-label="隐藏空分组"]');
        const requests = () => evaluate(`performance.getEntriesByType('resource').filter(r => new URL(r.name).pathname.endsWith('/views/${board.id}/kanban')).length`);
        const before = await requests();
        for (const pressed of [true, false]) {
          await click(toggle);
          await waitFor(`${toggle}?.getAttribute('aria-pressed') === '${pressed}'`);
        }
        const after = await requests();
        if (before < 2 || after !== before) throw new Error(`切换空分组时看板请求次数异常（切换前 ${before}，切换后 ${after}）`);
      }
      const stacks = await evaluate('Array.from(document.querySelectorAll("[data-stack]"), s => Array.from(s.querySelectorAll("[data-card]"), c => c.firstElementChild.textContent.trim())).filter(a => a.length > 0)');
      const rows = inserts.filter((_, i) => conj === 'and' ? i > 0 && i < 107 : i < 101 || i === 106);
      const expected = [true, false].map((checked) => rows.filter((r) => r.data[done] === checked).map((r) => r.data[title]));
      const canonical = (groups) => groups.map((a) => a.sort()).sort((a, b) => a.length - b.length);
      if (JSON.stringify(canonical(stacks)) !== JSON.stringify(canonical(expected))) {
        throw new Error('看板 ' + conj + ' 续页有重复、遗漏或串列 ' + JSON.stringify(stacks.map((s) => s.slice(0, 3))));
      }
    }
    console.log('✅ 看板切换空分组不重取，AND 和 OR 筛选的首屏及第二页与原始数据逐列一致');

  } finally {
    await send('Emulation.setDeviceMetricsOverride', desktop).catch(() => {});
    await api('DELETE', '/bases/' + base.id);
  }
};

// 从选中态真实键入，覆盖由网格处理首个按键、编辑器处理后续按键的交接。
const runGridEditingSmoke = async (stamp) => {
  const create = async (path, body) => {
    const res = await api('POST', path, body);
    if (res.status !== 201) throw new Error(path + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const base = await create('/bases', { name: '网格编辑 ' + stamp });
  const writes = [];
  const capture = ({ method, params }) => {
    if (method !== 'Network.requestWillBeSent' || params.request.method !== 'PATCH') return;
    if (new URL(params.request.url).pathname === '/api/v1/records/' + recordId) {
      writes.push(JSON.parse(params.request.postData).data);
    }
  };
  let recordId;
  try {
    const table = await create('/bases/' + base.id + '/tables', { name: '编辑', fields: [
      { name: '比例', type: 'number', options: { format: 'percent', precision: 1 } },
      { name: '状态', type: 'singleSelect', options: { choices: [{ name: '新建' }] } },
      { name: '标签', type: 'multiSelect', options: { choices: [{ name: '甲' }, { name: '乙' }] } },
      { name: '备注', type: 'longText' },
      { name: '文档', type: 'singleLineText', options: { format: 'markdown' } },
    ] });
    const ratio = table.fields.find((f) => f.name === '比例').id;
    const status = table.fields.find((f) => f.name === '状态');
    const tags = table.fields.find((f) => f.name === '标签');
    const note = table.fields.find((f) => f.name === '备注').id;
    const doc = table.fields.find((f) => f.name === '文档').id;
    const markdown = '段落\n\n- 甲\n- 乙';
    const row = await create('/tables/' + table.id + '/records', { data: {
      [table.primaryFieldId]: '测试', [ratio]: 0.125, [status.id]: status.options.choices[0].id,
      [doc]: markdown,
    } });
    recordId = row.id;
    cdpRef.listeners.push(capture);
    const path = '/bases/' + base.id + '/' + table.id + '/' + table.views[0].id;
    const cell = (id) => sel('[data-cell="' + row.id + ':' + id + '"]');
    const checkStored = async (field, expected, count) => {
      await waitFor('!document.querySelector(\'[data-cell] [title="保存中…"]\')');
      const saved = (await api('GET', '/records/' + row.id)).json;
      if (writes.length !== count || saved.version !== row.version + count ||
          JSON.stringify(writes.at(-1)?.[field]) !== JSON.stringify(expected) ||
          JSON.stringify(saved.data[field]) !== JSON.stringify(expected)) {
        throw new Error('编辑结果不符 ' + JSON.stringify({ expected, count, writes, saved }));
      }
    };
    await go(path);
    await waitFor(cell(ratio));
    await click(cell(ratio));
    let count = 0;
    for (const text of ['-5', '.7', '-.7', '0', '-1']) {
      for (const key of text) {
        const code = key === '-' ? 'Minus' : key === '.' ? 'Period' : 'Digit' + key;
        const windowsVirtualKeyCode = key === '-' ? 189 : key === '.' ? 190 : key.charCodeAt(0);
        await send('Input.dispatchKeyEvent', { type: 'keyDown', key, code, windowsVirtualKeyCode, text: key });
        await send('Input.dispatchKeyEvent', { type: 'keyUp', key, code, windowsVirtualKeyCode });
      }
      await waitFor(cell(ratio) + '?.querySelector("input")?.value === ' + JSON.stringify(text));
      const cancel = text === '-1';
      if (cancel) await press('Escape', 'Escape', 27);
      else await press('Enter', 'Enter', 13);
      await checkStored(ratio, cancel ? 0 : Number(text), cancel ? count : ++count);
    }
    await go(path);
    await waitFor(cell(ratio) + '?.textContent.includes("0.0%")');
    console.log('✅ 数字直接键入、覆盖、取消、刷新后原值与提交次数');

    const edit = async (field) => {
      await click(cell(field));
      await press('Enter', 'Enter', 13);
    };
    await edit(tags.id);
    const option = (text) => byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', text);
    await waitFor(option('甲'));
    await click(option('甲'));
    await click(option('乙'));
    await click(cell(table.primaryFieldId));
    await checkStored(tags.id, tags.options.choices.map((c) => c.id), ++count);
    await edit(tags.id);
    await waitFor(option('甲'));
    await click(option('甲'));
    await press('Escape', 'Escape', 27);
    await checkStored(tags.id, tags.options.choices.map((c) => c.id), count);
    console.log('✅ 连选多项关闭时合并提交，Esc 保留原值');

    const editing = 'document.activeElement.matches(".ant-popover textarea")';
    await edit(note);
    await waitFor(editing);
    await insertText('第一行\n第二行');
    await click(cell(table.primaryFieldId));
    await checkStored(note, '第一行\n第二行', ++count);
    await edit(doc);
    await waitFor(editing);
    await press('End', 'End', 35, 2);
    await insertText('。');
    await click(byText('.ant-popover button', '保'));
    await checkStored(doc, markdown + '。', ++count);
    console.log('✅ 多行切格与 Markdown 显式保存只提交一次，保留原换行');

    const board = await create('/tables/' + table.id + '/views', {
      type: 'kanban', name: '看板', config: { groupFieldId: status.id, stackFieldId: ratio, stackFn: 'count' },
    });
    if ((await api('PUT', '/views/' + board.id + '/lock', { mode: 'locked' })).status !== 200) throw new Error('锁定看板失败');
    await go('/bases/' + base.id + '/' + table.id + '/' + board.id);
    await waitFor(sel('[data-stack-summary]') + '?.textContent === "1"');
    await click(byText('[data-view-toolbar] [data-tool-label]', '分组'));
    await waitFor(sel('[data-toolbar-options] button:disabled'));
    if (await evaluate(sel('[data-toolbar-options] button:enabled') + ' !== null')) throw new Error('锁定看板仍可改分组');
    await api('PUT', '/views/' + board.id + '/lock', { mode: 'collaborative' });
    const viewPath = '/views/' + table.views[0].id;
    const config = { summaries: { [ratio]: 'count', [tags.id]: 'count' } };
    if ((await api('PATCH', viewPath, { config })).status !== 200) throw new Error('列底统计配置失败');
    const link = await create(viewPath + '/public-links', { fieldIds: [table.primaryFieldId, ratio, tags.id] });
    await go('/public/shares#token=' + encodeURIComponent(link.token));
    await waitFor(sel('[data-share-summary]'));
    const counts = await evaluate('[...document.querySelectorAll("[data-share-summary-cell]")].map((el) => el.textContent)');
    if (counts.join(',') !== '1,1') throw new Error('公开网格计数显示错误 ' + JSON.stringify(counts));
    console.log('✅ 看板与公开网格的百分比、多选列计数保持整数');
    await create('/tables/' + table.id + '/records', { data: {
      [table.primaryFieldId]: '下一条', [tags.id]: [tags.options.choices[1].id],
    } });
    if ((await api('PATCH', viewPath, { config: { groupFieldId: tags.id } })).status !== 200) throw new Error('多选分组失败');
    await go(path);
    await waitFor('document.querySelectorAll("[data-grid-row]").length === 3');
    await click(sel('[data-grid-row] [data-primary-column]'));
    for (let i = 0; i < 3; i++) {
      if (i) await press('ArrowDown', 'ArrowDown', 40);
      const selected = await evaluate('[...document.querySelectorAll("[data-grid-row]")].flatMap((r,i)=>r.querySelector("[data-cell-selected]") ? [i] : [])');
      if (selected.length !== 1 || selected[0] !== i) throw new Error('多选分组光标位置错误 ' + JSON.stringify({ i, selected }));
    }
    console.log('✅ 跨多选分组只高亮当前一行，方向键可逐行移动');
    const form = await create('/tables/' + table.id + '/views', { type: 'form', name: '报名' });
    const formPath = '/bases/' + base.id + '/' + table.id + '/' + form.id;
    await go(formPath);
    await waitFor(sel('[data-form-title]'));
    await evaluate(sel('[data-form-title]') + '.select()');
    await send('Input.insertText', { text: '离开前的标题' });
    // 同步点击视图标签，在 400 ms 防抖期内切走，重新加载确认写入服务端。
    await evaluate(sel('[data-view-tabs] [data-view-id="' + table.views[0].id + '"]') + '.click()');
    await waitFor(sel('[data-grid-row]'));
    await go(formPath);
    await waitFor(sel('[data-form-title]') + '?.value === "离开前的标题"');
    console.log('✅ 表单防抖期内切回网格，重新打开仍显示最后输入');
  } finally {
    cdpRef.listeners = cdpRef.listeners.filter((listener) => listener !== capture);
    await api('DELETE', '/bases/' + base.id);
  }
};

// F1 数字显示格式（合同 F1 / 验收 F1-3）：货币列按 ¥ 显示，列底 sum / count 继承单位与整数，公式列的 display 与汇总列继承来源格式，图表数据点保持原值。
const runNumberFormatSmoke = async (stamp) => {
  const b = (await api('POST', '/bases', { name: '数字格式 ' + stamp })).json;
  const must = (res, what) => {
    if (res.status !== 200 && res.status !== 201) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  // 选项按键排序后比较，不受服务端键顺序影响
  const sameOptions = (options, expected) => JSON.stringify(Object.entries(options ?? {}).sort()) === JSON.stringify(Object.entries(expected).sort());
  try {
    // 预算 80；流水两笔 12.5 / 7.5，金额是货币 ¥、2 位小数（走建字段接口，校验 format / symbol）
    const budget = must(await api('POST', '/bases/' + b.id + '/tables', { name: '预算', primaryFieldName: '名称', fields: [{ name: '预算', type: 'number' }] }), '建预算表');
    const flow = must(await api('POST', '/bases/' + b.id + '/tables', { name: '流水', primaryFieldName: '名称' }), '建流水表');
    const budgetAmount = budget.fields.find((f) => f.name === '预算');
    const amount = must(await api('POST', '/tables/' + flow.id + '/fields', { name: '金额', type: 'number', options: { precision: 2, format: 'currency', symbol: '¥' } }), '建金额字段');
    if (!sameOptions(amount.options, { precision: 2, format: 'currency', symbol: '¥' })) throw new Error('金额字段的 options 应只带非默认键：' + JSON.stringify(amount.options));
    const b1 = must(await api('POST', '/tables/' + budget.id + '/records', { data: { [budget.primaryFieldId]: '餐饮', [budgetAmount.id]: 80 } }), '建预算记录');
    const link = must(await api('POST', '/tables/' + flow.id + '/fields', { name: '预算', type: 'link', options: { tableId: budget.id, multiple: false, bidirectional: true } }), '建关联字段');
    const back = must(await api('GET', '/tables/' + budget.id), '读预算表').fields.find((f) => f.type === 'link');
    if (!back) throw new Error('双向关联没有在预算表建出反向字段');
    const l1 = must(await api('POST', '/tables/' + flow.id + '/records', { data: { [flow.primaryFieldId]: '早餐', [amount.id]: 12.5, [link.id]: [b1.id] } }), '建流水 1');
    const l2 = must(await api('POST', '/tables/' + flow.id + '/records', { data: { [flow.primaryFieldId]: '午饭', [amount.id]: 7.5, [link.id]: [b1.id] } }), '建流水 2');

    // 网格：¥12.50 / ¥7.50；列底 sum ¥20.00、count 2
    must(await api('PATCH', '/views/' + flow.views[0].id, { config: { summaries: { [amount.id]: 'sum', [flow.primaryFieldId]: 'count' } } }), '配置列底汇总');
    const flowGrid = '/bases/' + b.id + '/' + flow.id + '/' + flow.views[0].id;
    await go(flowGrid);
    await waitFor('document.querySelectorAll("[data-cell]").length > 0', 30000);
    const cellText = (record, field) => sel('[data-cell="' + record.id + ':' + field.id + '"]') + '?.textContent';
    await waitFor(cellText(l1, amount) + '.includes("¥12.50")', 15000);
    await waitFor(cellText(l2, amount) + '.includes("¥7.50")', 15000);
    await waitFor(sel('[data-footer-summary="' + amount.id + '"]') + '?.textContent.includes("¥20.00")', 15000);
    await waitFor(sel('[data-footer-summary="' + flow.primaryFieldId + '"]') + '?.textContent.includes("2")', 15000);
    // 存储仍是原值：复制、导入、导出的口径不变（12.5 / 7.5）
    const stored = (await api('POST', '/views/' + flow.views[0].id + '/records/search', { limit: 10 })).json.records.map((r) => r.data[amount.id]).sort((x, y) => x - y);
    if (JSON.stringify(stored) !== JSON.stringify([7.5, 12.5])) throw new Error('金额的原值被改动：' + JSON.stringify(stored));

    // PATCH 合并（合同 F1 §2）：没传的键沿用；format 变了清掉不相关的键；不匹配 → 400 定位到 options.symbol
    const kept = must(await api('PATCH', '/fields/' + amount.id, { options: { precision: 2, format: 'currency', symbol: '¥' } }), '改金额精度');
    if (!sameOptions(kept.options, { precision: 2, format: 'currency', symbol: '¥' })) throw new Error('货币选项 PATCH 后变了：' + JSON.stringify(kept.options));
    const toPercent = must(await api('PATCH', '/fields/' + amount.id, { options: { precision: 1, format: 'percent' } }), '切成百分比');
    if (!sameOptions(toPercent.options, { precision: 1, format: 'percent' })) throw new Error('切格式后应清掉 symbol：' + JSON.stringify(toPercent.options));
    await go(flowGrid);
    await waitFor('document.querySelectorAll("[data-cell]").length > 0', 30000);
    await waitFor(cellText(l1, amount) + '.includes("1250.0%")', 15000);
    // 显示精度为 1，原值有 3 位小数。进入编辑后直接保存不能改变数据或版本。
    const ratioRecord = must(await api('PATCH', '/records/' + l1.id, { data: { [amount.id]: 0.125 } }), '写入原始比例');
    await waitFor(cellText(l1, amount) + '.includes("12.5%")', 15000);
    const ratioCell = sel('[data-cell="' + l1.id + ':' + amount.id + '"]');
    await click(ratioCell);
    await evaluate(ratioCell + '.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }))');
    await waitFor(ratioCell + '?.querySelector("input")?.value === "0.125"', 15000);
    await press('Enter', 'Enter', 13);
    await waitFor('!' + ratioCell + '?.querySelector("input")', 15000);
    const afterEdit = must(await api('GET', '/records/' + l1.id), '读未修改记录');
    if (afterEdit.data[amount.id] !== 0.125 || afterEdit.version !== ratioRecord.version) throw new Error('未修改的编辑改变了原始比例或记录版本');
    must(await api('PATCH', '/records/' + l1.id, { data: { [amount.id]: 12.5 } }), '恢复金额样本');
    const mismatch = await api('PATCH', '/fields/' + amount.id, { options: { precision: 1, format: 'percent', symbol: '¥' } });
    if (mismatch.status !== 400 || mismatch.json?.error?.code !== 'VALIDATION_FAILED' || mismatch.json?.error?.details?.field !== 'options.symbol') {
      throw new Error('百分比带 symbol 应 400 VALIDATION_FAILED 定位到 options.symbol：' + mismatch.status + ' ' + JSON.stringify(mismatch.json));
    }
    must(await api('PATCH', '/fields/' + amount.id, { options: { precision: 2, format: 'currency', symbol: '¥' } }), '改回货币');
    await go(flowGrid);
    await waitFor(cellText(l1, amount) + '.includes("¥12.50")', 30000);

    // 预算表：汇总列继承来源的 ¥（20 → ¥20.00）；公式列带 display percent → 25%（20 / 80）
    const total = must(await api('POST', '/tables/' + budget.id + '/fields', { name: '流水合计', type: 'rollup', options: { linkFieldId: back.id, targetFieldId: amount.id, agg: 'sum' } }), '建汇总列');
    const ratio = must(await api('POST', '/tables/' + budget.id + '/fields', { name: '使用率', type: 'formula',
      options: { expression: '{' + total.id + '} / {' + budgetAmount.id + '}', resultType: 'number', display: { format: 'percent', precision: 0 } } }), '建公式列');
    const withDerived = must(await api('GET', '/records/' + b1.id), '读预算记录');
    if (withDerived.derived?.[total.id] !== 20 || withDerived.derived?.[ratio.id] !== 0.25) throw new Error('汇总 / 公式的原值不对：' + JSON.stringify(withDerived.derived));
    const budgetGrid = '/bases/' + b.id + '/' + budget.id + '/' + budget.views[0].id;
    await go(budgetGrid);
    await waitFor('document.querySelectorAll("[data-cell]").length > 0', 30000);
    // 汇总列没有自己的 display，格式来自可见的来源字段「金额」
    await waitFor(cellText(b1, total) + '.includes("¥20.00")', 15000);
    await waitFor(cellText(b1, ratio) + '.includes("25%")', 15000);
    // 已有汇总字段口径不变时可以改 display（合同 F1 §3）：显式货币与继承来源显示相同
    const explicit = must(await api('PATCH', '/fields/' + total.id, { options: { linkFieldId: back.id, targetFieldId: amount.id, agg: 'sum', display: { format: 'currency' } } }), '改汇总显示格式');
    if (explicit.options?.display?.format !== 'currency') throw new Error('汇总列的 display 没有保存：' + JSON.stringify(explicit.options));

    // 仪表盘：指标卡与柱图的原始点值都是 20，文字按 ¥ 显示；tooltip 里也是 ¥20.00
    const dash = must(await api('POST', '/bases/' + b.id + '/dashboards', { name: '金额图表' }), '建仪表盘');
    const bar = must(await api('POST', '/dashboards/' + dash.id + '/widgets', { type: 'bar', title: '各预算金额', source: { tableId: flow.id, groupBy: { fieldId: link.id }, aggregate: { fieldId: amount.id, fn: 'sum' } } }), '建柱图');
    const metric = must(await api('POST', '/dashboards/' + dash.id + '/widgets', { type: 'metric', title: '金额合计', source: { tableId: flow.id, aggregate: { fieldId: amount.id, fn: 'sum' } } }), '建指标卡');
    const data = must(await api('GET', '/dashboards/' + dash.id + '/data'), '读仪表盘数据');
    const point = data.widgets.find((w) => w.id === bar.id)?.data?.points?.[0];
    if (point?.agg !== 20 || data.widgets.find((w) => w.id === metric.id)?.data?.value !== 20) throw new Error('图表数据点应保持原值 20：' + JSON.stringify(data.widgets.map((w) => w.data)));
    await go('/bases/' + b.id + '/dashboards/' + dash.id);
    const card = sel('[data-widget-id="' + metric.id + '"]');
    await waitFor(card + '?.querySelector("[data-metric-value]")?.textContent.includes("¥20.00")', 20000);
    await waitFor(sel('[data-widget-id="' + bar.id + '"] canvas'), 20000);
    // 鼠标移到柱子上让 echarts 弹出 tooltip（柱子只有一根，取画布中下部）；弹不出来不算失败，tooltip 文本另有单测覆盖
    const canvas = await evaluate('(() => { const c = document.querySelector(' + JSON.stringify('[data-widget-id="' + bar.id + '"] canvas') + '); const r = c.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height * 0.75 }; })()');
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: canvas.x, y: canvas.y });
    let tooltip = false;
    for (let i = 0; i < 80 && !tooltip; i += 1) {
      tooltip = await evaluate(sel('[data-widget-id="' + bar.id + '"]') + '?.textContent.includes("¥20.00")');
      if (!tooltip) await sleep(100);
    }
    console.log(tooltip ? '✅ 数字显示格式：图表 tooltip 显示 ¥20.00' : '⚠️ 未捕获图表 tooltip（鼠标模拟未命中柱子）；tooltip 文本由 chartOptions 单测覆盖');
    console.log('✅ 数字显示格式：货币 / 百分比 / 汇总继承 / 列底单位 / 图表原始点值');
  } finally {
    await api('DELETE', '/bases/' + b.id).catch(() => {});
  }
};

// P4 中位数 / 标准差 / 极差（设计 docs/实施方案/03 #p4；合同 API-M7 聚合小节、API-M2）。
// 接口先对固定向量 [1,2,3,4,null] 核对 2.5 / 1.118 / 3；网格列底、看板列头、透视表与组件预览逐项切换三种函数，
// 保存后刷新值一致；按汇总字段分组的点 / 格子没有精确过滤，点击不打开全表（档位分组照常下钻）。MT_E2E_P4_ONLY=1 只跑这一段。
const runAggFnsSmoke = async (stamp) => {
  const b = (await api('POST', '/bases', { name: '统计函数 ' + stamp })).json;
  const must = (res, what) => {
    if (res.status !== 200 && res.status !== 201) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const option = (text) => '[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find((o) => o.textContent.trim() === ' + JSON.stringify(text) + ')';
  const pick = async (selectJs, text) => {
    await click(selectJs);
    await waitFor('!!' + option(text), 8000);
    await click(option(text));
  };
  const near = (actual, expected, what) => {
    if (typeof actual !== 'number' || Math.abs(actual - expected) > 1e-8) throw new Error(what + '：期望 ' + expected + '，得到 ' + JSON.stringify(actual));
  };
  // 页面上的数字文字：极差跟列精度显示（默认 2 位小数，如 3.00），取文本里最后一个数字与期望比较
  const showsNumber = (js, expected, tol = 1e-9) => '(() => { const m = (' + js + '?.textContent ?? "").match(/-?\\d+(\\.\\d+)?/g); return !!m && m.length > 0 && Math.abs(Number(m[m.length - 1]) - ' + expected + ') < ' + tol + '; })()';
  // 透视表每一行的单元格文字（按文档顺序）：第一格是行标签，其后是各列，最后一格是行合计
  const pivotRows = (id) => evaluate('[...document.querySelectorAll(' + JSON.stringify('[data-widget-id="' + id + '"] tbody tr') + ')].map((tr) => [...tr.querySelectorAll("td")].map((td) => td.textContent.trim()))');
  // expected：每行 [行标签, 各格…, 行合计]；数字期望按显示精度（至少 2 位小数）比较，文字期望精确比较
  const expectPivot = async (id, expected, what) => {
    const rows = await pivotRows(id);
    const ok = (actual, exp) => (typeof exp === 'number' ? Math.abs(parseFloat(actual) - exp) < 0.006 : actual === exp);
    for (const [label, ...cells] of expected) {
      const row = rows.find((r) => r[0] === label);
      if (!row || row.length !== cells.length + 1 || cells.some((exp, i) => !ok(row[i + 1], exp))) throw new Error(what + '：' + label + ' 行应为 ' + JSON.stringify(cells) + '，得到 ' + JSON.stringify(rows));
    }
  };
  // 合计行（行标签「合计」）的最后一格 = 总计；scope 用来限定在抽屉预览里找
  const grandIs = (n, scope = '', tol = 1e-9) => '(() => { const v = [...document.querySelectorAll(' + JSON.stringify(scope + ' tbody tr') + ')].find((r) => r.querySelector("td")?.textContent.trim() === "合计")?.querySelectorAll("td"); const t = v?.[v.length - 1]?.textContent; return t !== undefined && Math.abs(parseFloat(t) - ' + n + ') < ' + tol + '; })()';
  const cellOf = (id, label) => '[...document.querySelectorAll(' + JSON.stringify('[data-widget-id="' + id + '"] tbody tr') + ')].find((r) => r.querySelector("td")?.textContent.trim() === ' + JSON.stringify(label) + ')?.querySelector("td:nth-child(2)")';
  // 行标签是数字（可能带小数位），按数值找那一行的第一格
  const cellOfNumber = (id, n) => '[...document.querySelectorAll(' + JSON.stringify('[data-widget-id="' + id + '"] tbody tr') + ')].find((r) => parseFloat(r.querySelector("td")?.textContent) === ' + n + ')?.querySelector("td:nth-child(2)")';
  try {
    // 金额 [1,2,3,4,null]：总体中位数 2.5、标准差 1.118…、极差 3；档位 高 = [1,2,null]，低 = [3,4]；地区 东 = [1,3,null]，西 = [2,4]
    const table = must(await api('POST', '/bases/' + b.id + '/tables', { name: '评分', primaryFieldName: '名称', fields: [{ name: '金额', type: 'number' }] }), '建表');
    const amount = table.fields.find((f) => f.name === '金额');
    const tier = must(await api('POST', '/tables/' + table.id + '/fields', { name: '档位', type: 'singleSelect', options: { choices: [{ name: '高' }, { name: '低' }] } }), '建档位');
    const region = must(await api('POST', '/tables/' + table.id + '/fields', { name: '地区', type: 'singleSelect', options: { choices: [{ name: '东' }, { name: '西' }] } }), '建地区');
    const choice = (f, name) => f.options.choices.find((c) => c.name === name).id;
    const high = choice(tier, '高');
    const low = choice(tier, '低');
    const east = choice(region, '东');
    const west = choice(region, '西');
    for (const [name, v, t, r] of [['甲', 1, high, east], ['乙', 2, high, west], ['丙', 3, low, east], ['丁', 4, low, west], ['戊', null, high, east]]) {
      const data = { [table.primaryFieldId]: name, [tier.id]: t, [region.id]: r };
      if (v !== null) data[amount.id] = v;
      must(await api('POST', '/tables/' + table.id + '/records', { data }), '建记录 ' + name);
    }
    const dbl = must(await api('POST', '/tables/' + table.id + '/fields', { name: '双倍', type: 'formula', options: { expression: '{' + amount.id + '} * 2', resultType: 'number' } }), '建公式');
    // 汇总字段作分组：派生值没有精确过滤，点 / 格子不能下钻（甲 1、乙 2、丙 3，其余 0）
    const flows = must(await api('POST', '/bases/' + b.id + '/tables', { name: '流水', primaryFieldName: '名称', fields: [{ name: '金额', type: 'number' }] }), '建流水表');
    const fAmount = flows.fields.find((f) => f.name === '金额');
    const link = must(await api('POST', '/tables/' + flows.id + '/fields', { name: '评分', type: 'link', options: { tableId: table.id, multiple: false, bidirectional: true } }), '建关联');
    const back = must(await api('GET', '/tables/' + table.id), '读评分表').fields.find((f) => f.type === 'link');
    if (!back) throw new Error('双向关联没有在评分表建出反向字段');
    const rated = Object.fromEntries((await api('POST', '/tables/' + table.id + '/records/search', { limit: 10 })).json.records.map((r) => [r.data[table.primaryFieldId], r.id]));
    for (const [name, v] of [['甲', 1], ['乙', 2], ['丙', 3]]) {
      must(await api('POST', '/tables/' + flows.id + '/records', { data: { [flows.primaryFieldId]: name, [fAmount.id]: v, [link.id]: [rated[name]] } }), '建流水 ' + name);
    }
    const rollup = must(await api('POST', '/tables/' + table.id + '/fields', { name: '流水合计', type: 'rollup', options: { linkFieldId: back.id, targetFieldId: fAmount.id, agg: 'sum' } }), '建汇总列');

    // 接口：固定向量（P4-1）；分组后两组的标准差都是 0.5，总计 1.118 是按明细重算的，不是各组平均
    const grid = table.views[0];
    const aggs = ['median', 'std_dev', 'range'].map((fn) => ({ fieldId: amount.id, fn }));
    const stats = must(await api('POST', '/views/' + grid.id + '/stats', { aggregates: aggs }), '统计');
    near(stats.groups[0].values['0'], 2.5, '中位数');
    near(stats.groups[0].values['1'], 1.118033988749895, '标准差');
    near(stats.groups[0].values['2'], 3, '极差');
    const grouped = must(await api('POST', '/views/' + grid.id + '/stats', { aggregates: aggs, groupBy: [tier.id] }), '分组统计');
    const byLabel = Object.fromEntries(grouped.groups.map((g) => [g.label, g.values]));
    near(byLabel['高']['0'], 1.5, '高位组中位数');
    near(byLabel['低']['0'], 3.5, '低位组中位数');
    near(byLabel['高']['1'], 0.5, '高位组标准差');
    near(byLabel['低']['1'], 0.5, '低位组标准差');
    near(byLabel['高']['2'], 1, '高位组极差');

    // 网格列底：median 2.50 → 面板切「标准差」出现总体口径提示、列底 1.12 → 切「极差」提示消失、列底 3；刷新后还是 3
    must(await api('PATCH', '/views/' + grid.id, { config: { summaries: { [amount.id]: 'median' } } }), '配置列底');
    const gridPath = '/bases/' + b.id + '/' + table.id + '/' + grid.id;
    const footer = sel('[data-footer-summary="' + amount.id + '"]');
    await go(gridPath);
    await waitFor(footer + '?.textContent.includes("2.50")', 30000);
    await click(byText('button:has([data-tool-label])', '汇总'));
    await waitFor(sel('[data-summary-panel]'), 8000);
    const rowSelect = sel('[data-summary-row="' + amount.id + '"] .ant-select');
    await pick(rowSelect, '标准差');
    await waitFor(sel('[data-summary-hint="' + amount.id + '"]') + '?.textContent.includes("总体标准差")', 10000);
    await waitFor(footer + '?.textContent.includes("1.12")', 15000);
    await pick(rowSelect, '极差');
    await waitFor(showsNumber(footer, 3), 15000);
    if (await evaluate('!!' + sel('[data-summary-hint="' + amount.id + '"]'))) throw new Error('极差不该显示标准差的口径提示（网格）');
    await go(gridPath);
    await waitFor(showsNumber(footer, 3), 30000);
    const savedSummary = must(await api('GET', '/views/' + grid.id), '读网格视图').config?.summaries?.[amount.id];
    if (savedSummary !== 'range') throw new Error('网格列底函数没有保存：' + JSON.stringify(savedSummary));

    // P4 派生字段边界：数字公式也能在网格列底选 median / std_dev，计算值按公式结果汇总
    must(await api('PATCH', '/views/' + grid.id, { config: { summaries: { [dbl.id]: 'median' } } }), '配置公式列底');
    const formulaFooter = sel('[data-footer-summary="' + dbl.id + '"]');
    await go(gridPath);
    await waitFor(showsNumber(formulaFooter, 5), 30000);
    await click(byText('button:has([data-tool-label])', '汇总'));
    await waitFor(sel('[data-summary-panel]'), 8000);
    const formulaSelect = sel('[data-summary-row="' + dbl.id + '"] .ant-select');
    await pick(formulaSelect, '标准差');
    await waitFor(showsNumber(formulaFooter, 2.23606797749979, 0.01), 15000);
    const savedFormulaSummary = must(await api('GET', '/views/' + grid.id), '读公式列底').config?.summaries?.[dbl.id];
    if (savedFormulaSummary !== 'std_dev') throw new Error('数字公式列底函数没有保存：' + JSON.stringify(savedFormulaSummary));

    // 看板列头：高 1.50 / 低 3.50 → 切「标准差」提示 + 两列 0.50 → 切「极差」两列 1；刷新后还是 1
    const kanban = must(await api('POST', '/tables/' + table.id + '/views', { type: 'kanban', name: '看板' }), '建看板');
    must(await api('PATCH', '/views/' + kanban.id, { config: { groupFieldId: tier.id, stackFieldId: amount.id, stackFn: 'median' } }), '配置看板');
    const kanbanPath = '/bases/' + b.id + '/' + table.id + '/' + kanban.id;
    const stackSummary = (label) => '[...document.querySelectorAll("[data-stack]")].find((s) => s.querySelector("span.font-medium")?.textContent === ' + JSON.stringify(label) + ')?.querySelector("[data-stack-summary]")';
    await go(kanbanPath);
    await waitFor(stackSummary('高') + '?.textContent.includes("1.50")', 30000);
    await waitFor(stackSummary('低') + '?.textContent.includes("3.50")', 15000);
    await click(byText('button:has([data-tool-label])', '列底汇总'));
    await waitFor(sel('[data-tool-panel] .ant-select'), 8000);
    const fnSelect = '[...document.querySelectorAll("[data-tool-panel] .ant-select")][1]';
    await pick(fnSelect, '标准差');
    await waitFor(sel('[data-stack-fn-hint]') + '?.textContent.includes("总体标准差")', 10000);
    await waitFor(stackSummary('高') + '?.textContent.includes("0.50")', 15000);
    await waitFor(stackSummary('低') + '?.textContent.includes("0.50")', 15000);
    await pick(fnSelect, '极差');
    await waitFor(showsNumber(stackSummary('高'), 1), 15000);
    if (await evaluate('!!' + sel('[data-stack-fn-hint]'))) throw new Error('极差不该显示标准差的口径提示（看板）');
    await go(kanbanPath);
    await waitFor(showsNumber(stackSummary('低'), 1), 30000);
    const savedStackFn = must(await api('GET', '/views/' + kanban.id), '读看板视图').config?.stackFn;
    if (savedStackFn !== 'range') throw new Error('看板列头函数没有保存：' + JSON.stringify(savedStackFn));

    // P4 派生字段边界：数值 rollup 也能用于看板列头。sum rollup 对无关联记录按定义为 0，
    // 所以高组为 [1,2,0]、低组为 [3,0]。
    must(await api('PATCH', '/views/' + kanban.id, { config: { stackFieldId: rollup.id, stackFn: 'median' } }), '配置汇总字段看板');
    await go(kanbanPath);
    await waitFor(showsNumber(stackSummary('高'), 1), 30000);
    await waitFor(showsNumber(stackSummary('低'), 1.5), 15000);
    await click(byText('button:has([data-tool-label])', '列底汇总'));
    await waitFor(sel('[data-tool-panel] .ant-select'), 8000);
    const rollupFnSelect = '[...document.querySelectorAll("[data-tool-panel] .ant-select")][1]';
    await pick(rollupFnSelect, '标准差');
    await waitFor(showsNumber(stackSummary('高'), Math.sqrt(2 / 3), 0.01), 15000);
    await waitFor(showsNumber(stackSummary('低'), 1.5), 15000);
    const savedRollupFn = must(await api('GET', '/views/' + kanban.id), '读汇总字段看板').config?.stackFn;
    if (savedRollupFn !== 'std_dev') throw new Error('数值汇总字段看板函数没有保存：' + JSON.stringify(savedRollupFn));

    // 仪表盘：透视 / 指标卡，以及按汇总字段分组的柱图与透视（派生分组没有精确过滤，不能下钻）
    const dash = must(await api('POST', '/bases/' + b.id + '/dashboards', { name: '评分仪表盘' }), '建仪表盘');
    const mk = async (type, title, source) => must(await api('POST', '/dashboards/' + dash.id + '/widgets', { type, title, source }), '建组件 ' + title);
    const pivot = await mk('pivot', '档位透视', {
      tableId: table.id, rowFieldId: tier.id, colFieldId: region.id, aggregate: { fieldId: amount.id, fn: 'median' },
      filter: { conj: 'and', children: [{ fieldId: amount.id, op: 'is_not_empty' }] },
    });
    const pivotStd = await mk('pivot', '档位标准差', { tableId: table.id, rowFieldId: tier.id, colFieldId: region.id, aggregate: { fieldId: amount.id, fn: 'std_dev' } });
    const metric = await mk('metric', '金额中位数', { tableId: table.id, aggregate: { fieldId: amount.id, fn: 'median' } });
    // 数字公式按结果类型开放：双倍的标准差是金额的 2 倍
    const metricDbl = await mk('metric', '双倍标准差', { tableId: table.id, aggregate: { fieldId: dbl.id, fn: 'std_dev' } });
    const derivedBar = await mk('bar', '汇总分布', { tableId: table.id, groupBy: { fieldId: rollup.id }, aggregate: { fieldId: amount.id, fn: 'median' } });
    const derivedPivot = await mk('pivot', '汇总透视', { tableId: table.id, rowFieldId: rollup.id, colFieldId: tier.id, aggregate: { fieldId: amount.id, fn: 'median' } });
    const data = must(await api('GET', '/dashboards/' + dash.id + '/data'), '读仪表盘数据');
    const widgetData = (id) => data.widgets.find((w) => w.id === id)?.data;
    near(widgetData(metric.id)?.value, 2.5, '指标卡中位数');
    near(widgetData(metricDbl.id)?.value, 2.23606797749979, '公式指标标准差');
    // 四格 [1] / [2] / [3] / [4] 的标准差都是 0，总计 1.118 是按明细重算的；东列 [1,3] 的标准差是 1
    near(widgetData(pivotStd.id)?.totals?.col?.[0], 1, '透视列合计标准差（东列）');
    if (!widgetData(derivedBar.id)?.points?.every((p) => p.filter === null) || !widgetData(derivedPivot.id)?.rows?.every((r) => r.filter === null)) {
      throw new Error('按汇总字段分组的点不该带下钻过滤：' + JSON.stringify(widgetData(derivedBar.id)?.points?.map((p) => p.filter)));
    }
    const dashPath = '/bases/' + b.id + '/dashboards/' + dash.id;
    await go(dashPath);
    await waitFor(sel('[data-widget-id="' + metric.id + '"] [data-metric-value]') + '?.textContent.includes("2.50")', 30000);
    await expectPivot(pivot.id, [['高', 1, 2, 1.5], ['低', 3, 4, 3.5], ['合计', 2, 3, 2.5]], '透视表中位数');
    await expectPivot(pivotStd.id, [['高', 0, 0, 0.5], ['低', 0, 0, 0.5], ['合计', 1, 1, 1.118033988749895]], '透视表标准差');

    // 组件设置：编辑态 → 配置组件 → 抽屉里切「标准差」预览合计 1.12 并提示口径 → 切「极差」预览合计 3 → 保存 → 刷新一致
    await click('[...document.querySelectorAll("button")].find((e) => e.textContent.trim() === "编辑")');
    await waitFor(sel('[data-widget-id="' + pivot.id + '"] button[aria-label="配置组件"]'), 10000);
    await click(sel('[data-widget-id="' + pivot.id + '"] button[aria-label="配置组件"]'));
    const drawerFn = '[...document.querySelectorAll(".ant-drawer-open .ant-select")].find((e) => e.style.width === "130px")';
    await waitFor(drawerFn, 10000);
    await pick(drawerFn, '标准差');
    await waitFor(sel('.ant-drawer-open [data-agg-fn-hint]') + '?.textContent.includes("总体标准差")', 10000);
    await waitFor(grandIs(1.118033988749895, '.ant-drawer-open', 0.006), 15000);
    await pick(drawerFn, '极差');
    if (await evaluate('!!' + sel('.ant-drawer-open [data-agg-fn-hint]'))) throw new Error('极差不该显示标准差的口径提示（组件设置）');
    await waitFor(grandIs(3, '.ant-drawer-open'), 15000);
    await click('[...document.querySelectorAll(".ant-drawer-open button")].find(e => e.textContent.replace(/\\s/g, "") === "保存")');
    await waitFor('!document.querySelector(".ant-drawer-open")', 15000);
    await waitFor(grandIs(3, '[data-widget-id="' + pivot.id + '"]'), 15000);
    await expectPivot(pivot.id, [['高', 0, 0, 1], ['低', 0, 0, 1], ['合计', 2, 2, 3]], '保存后的透视极差');
    const savedFn = must(await api('GET', '/dashboards/' + dash.id), '读仪表盘').widgets.find((w) => w.id === pivot.id)?.source?.aggregate?.fn;
    if (savedFn !== 'range') throw new Error('组件函数没有保存：' + JSON.stringify(savedFn));
    await go(dashPath);
    await waitFor(grandIs(3, '[data-widget-id="' + pivot.id + '"]'), 30000);
    await expectPivot(pivot.id, [['高', 0, 0, 1], ['低', 0, 0, 1], ['合计', 2, 2, 3]], '刷新后的透视极差');

    // 下钻：档位分组的格子有精确过滤，点击打开记录表；按汇总字段分组的格子没有，不标可点、点击也不打开全表
    await click(cellOf(pivot.id, '高'));
    // 高档东区的甲、戊中，组件筛选排除了金额为空的戊，行列条件排除了乙、丙、丁。
    await waitFor(sel('.ant-drawer-open') + '?.textContent.includes("共 1 条") && ' +
      sel('.ant-drawer-open tbody tr') + '?.textContent.includes("甲")', 10000);
    await closeDrawer();
    const derivedCell = cellOfNumber(derivedPivot.id, 2);
    await waitFor(derivedCell, 15000);
    if (await evaluate(derivedCell + '.classList.contains("cursor-pointer") || ' + derivedCell + '.title === "点击查看记录"')) throw new Error('没有精确过滤的格子不该标成可下钻');
    await click(derivedCell);
    await sleep(600);
    if (await evaluate('!!document.querySelector(".ant-drawer-open")')) throw new Error('没有精确过滤的组点击后打开了全表');
    console.log('✅ 统计函数：中位数 / 标准差 / 极差在网格列底、看板列头、透视表与组件预览中切换保存一致，按汇总字段分组的组不可下钻');
  } finally {
    await api('DELETE', '/bases/' + b.id).catch(() => {});
  }
};

// F3 邮箱 / 网址 / 电话（合同 F3 / 验收 F3-3）：电话在格子里输入 00123，存储与 CSV 导出都保留前导零（不数值化）；
// 格子里的 mailto / tel / 网址链接单击不进入编辑、不选中、不抢焦点，双击链接也不编辑，双击格子空白处照常编辑；
// 网址链接新窗口且 rel=noopener noreferrer；抽屉里建邮箱字段；收紧遇到旧值被拒（条数 + 记录定位，不回显原值），修好后能切，切回文本只是放宽。
// MT_E2E_F3_ONLY=1 只跑这一段。
const runTextFormatSmoke = async (stamp) => {
  const b = (await api('POST', '/bases', { name: '文本格式 ' + stamp })).json;
  const must = (res, what) => {
    if (res.status !== 200 && res.status !== 201) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  try {
    const table = must(await api('POST', '/bases/' + b.id + '/tables', { name: '联系人', primaryFieldName: '姓名', fields: [
      { name: '邮箱', type: 'singleLineText', options: { format: 'email' } },
      { name: '电话', type: 'singleLineText', options: { format: 'phone' } },
      { name: '网址', type: 'singleLineText', options: { format: 'url' } },
      { name: '联系', type: 'singleLineText' },
    ] }), '建联系人表');
    const byName = (name) => table.fields.find((f) => f.name === name);
    const email = byName('邮箱'), phone = byName('电话'), url = byName('网址'), contact = byName('联系');
    for (const [f, format] of [[email, 'email'], [phone, 'phone'], [url, 'url']]) {
      if (JSON.stringify(f.options) !== JSON.stringify({ format })) throw new Error(f.name + ' 的 options 应只带 format：' + JSON.stringify(f.options));
    }
    if (contact.options !== null && JSON.stringify(contact.options) !== '{}') throw new Error('plain 文本的 options 应为空：' + JSON.stringify(contact.options));
    const rec = must(await api('POST', '/tables/' + table.id + '/records', { data: {
      [table.primaryFieldId]: '甲', [email.id]: 'a+b@example.test', [url.id]: 'https://example.test/?q=1#top', [contact.id]: 'legacy value',
    } }), '建记录');
    const rec2 = must(await api('POST', '/tables/' + table.id + '/records', { data: { [table.primaryFieldId]: '乙', [phone.id]: ' +86 010-12345678 ' } }), '建记录 2');
    if (rec2.data[phone.id] !== '+86 010-12345678') throw new Error('电话应裁首尾空白并保留加号：' + JSON.stringify(rec2.data[phone.id]));

    const grid = '/bases/' + b.id + '/' + table.id + '/' + table.views[0].id;
    await go(grid);
    const cellOf = (r, f) => sel('[data-cell="' + r.id + ':' + f.id + '"]');
    const linkOf = (r, f, format) => sel('[data-cell="' + r.id + ':' + f.id + '"] a[data-text-link="' + format + '"]');
    await waitFor(sel('[data-cell]'), 30000);
    await waitFor(linkOf(rec, email, 'email') + '?.getAttribute("href") === "mailto:a+b@example.test"', 15000);
    await waitFor(linkOf(rec2, phone, 'phone') + '?.getAttribute("href") === "tel:+86010-12345678"', 15000);
    // 网址：新窗口 + noopener noreferrer（隔离原页面）
    const urlLink = linkOf(rec, url, 'url');
    const isolated = await evaluate('(() => { const a = ' + urlLink + '; return !!a && a.getAttribute("href") === "https://example.test/?q=1#top" && a.target === "_blank" && a.relList.contains("noopener") && a.relList.contains("noreferrer"); })()');
    if (!isolated) throw new Error('网址链接应 target=_blank 且 rel 含 noopener noreferrer');
    // plain 与邮箱 / 网址的 mailto 以外没有新窗口；plain 没有链接
    if (await evaluate('Boolean(document.querySelector(' + JSON.stringify('[data-cell="' + rec.id + ':' + contact.id + '"] a') + '))')) throw new Error('plain 文本不该渲染成链接');
    if (await evaluate(linkOf(rec, email, 'email') + '.target !== "" || ' + linkOf(rec, email, 'email') + '.rel !== ""')) throw new Error('mailto 链接不该带 target / rel');

    // 电话格子：双击进入编辑，输入框 inputMode=tel；敲 00123 回车保存
    const phoneCell = cellOf(rec, phone);
    await click(phoneCell);
    await evaluate(phoneCell + '.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }))');
    await waitFor(phoneCell + '?.querySelector("input")', 15000);
    const inputMode = await evaluate(phoneCell + '.querySelector("input").inputMode');
    if (inputMode !== 'tel') throw new Error('电话格子的编辑框 inputMode 应为 tel：' + inputMode);
    await insertText('00123');
    await press('Enter', 'Enter', 13);
    await waitFor('!' + phoneCell + '?.querySelector("input")', 15000);
    const stored = must(await api('GET', '/records/' + rec.id), '读记录');
    if (stored.data[phone.id] !== '00123') throw new Error('电话应保留前导零、存成文本：' + JSON.stringify(stored.data[phone.id]));
    await waitFor(linkOf(rec, phone, 'phone') + '?.getAttribute("href") === "tel:00123"', 15000);

    // 单击链接：点击落在链接上、不进入编辑、不改选中、不抢焦点、不离开当前页（先把选中放在乙的姓名格上便于对照）。
    // 无头浏览器点 tel: 会弹系统拨号确认，之后的鼠标输入都不再送达页面，所以在捕获阶段拦下跳转并记下目标（去哪儿由上面的 href 断言）。
    const telLink = linkOf(rec, phone, 'phone');
    const nameCell = cellOf(rec2, table.fields.find((f) => f.isPrimary));
    await click(nameCell);
    await waitFor(nameCell + '.hasAttribute("data-cell-selected")', 10000);
    await evaluate('(() => { window.__mtLinkClicks = []; document.addEventListener("click", (e) => { const a = e.target.closest && e.target.closest("a[data-text-link]"); if (a) { window.__mtLinkClicks.push(a.getAttribute("href")); e.preventDefault(); } }, true); return true; })()');
    await click(telLink);
    await sleep(400);
    const afterClick = await evaluate('({ clicks: window.__mtLinkClicks, editing: Boolean(' + phoneCell + '.querySelector("input")), selected: ' + phoneCell + '.hasAttribute("data-cell-selected"), focused: document.activeElement === ' + telLink + ', kept: ' + nameCell + '.hasAttribute("data-cell-selected") })');
    if (JSON.stringify(afterClick.clicks) !== JSON.stringify(['tel:00123']) || afterClick.editing || afterClick.selected || afterClick.focused || !afterClick.kept) throw new Error('单击链接应落在链接上，且不进入编辑 / 改选中 / 抢焦点：' + JSON.stringify(afterClick));
    if (!(await evaluate('location.pathname')).endsWith(grid)) throw new Error('单击链接不该离开当前页');
    // 选中电话格后双击链接本身也不编辑（链接拦下双击）；双击格子空白处照常编辑；选中后 Enter 也能进编辑
    await click(phoneCell);
    await waitFor(phoneCell + '.hasAttribute("data-cell-selected") && !' + phoneCell + '.querySelector("input")', 10000);
    await evaluate(telLink + '.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }))');
    await sleep(400);
    if (await evaluate('Boolean(' + phoneCell + '.querySelector("input"))')) throw new Error('双击链接不应进入编辑');
    await evaluate(phoneCell + '.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }))');
    await waitFor(phoneCell + '?.querySelector("input")', 15000);
    await waitFor(phoneCell + '.querySelector("input").value === "00123"', 15000);
    await press('Escape', 'Escape', 27);
    await waitFor('!' + phoneCell + '?.querySelector("input")', 15000);
    await press('Enter', 'Enter', 13);
    await waitFor(phoneCell + '?.querySelector("input")', 15000);
    await press('Escape', 'Escape', 27);
    await waitFor('!' + phoneCell + '?.querySelector("input")', 15000);

    // CSV 导出：前导零与加号原样（电话不数值化）
    const csv = await nodeFetch(BASE + '/api/v1/views/' + table.views[0].id + '/export', {
      method: 'POST', headers: { cookie, origin: BASE, 'content-type': 'application/json' }, body: JSON.stringify({ format: 'csv' }),
    });
    const text = await csv.text();
    if (csv.status !== 200 || !text.includes(',00123,') || !text.includes('+86 010-12345678')) throw new Error('导出应保留前导零与加号：' + text);

    // 抽屉：新建单行文本字段，格式选「邮箱」
    await go(grid);
    await waitFor(sel('[aria-label="新建字段"]'));
    await click(sel('[aria-label="新建字段"]'));
    await waitFor(sel('#field-drawer-name'));
    await typeIntoInput(sel('#field-drawer-name'), '备用邮箱');
    await waitFor(sel('[data-text-format] input[role="combobox"]'));
    if (await evaluate(sel('[data-text-format] .ant-select-content') + '?.textContent !== "文本"')) throw new Error('新建单行文本默认格式应为「文本」');
    await click(sel('[data-text-format] input[role="combobox"]'));
    await click(byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', '邮箱'));
    await waitFor(sel('[data-text-format] .ant-select-content') + '?.textContent === "邮箱"', 10000);
    if (!(await evaluate(sel('[data-text-format-hint]') + '?.textContent.includes("邮箱")'))) throw new Error('切到邮箱后应有格式提示');
    await click(byText('.ant-drawer-open button', '创建字段'));
    await waitFor('!document.querySelector(".ant-drawer-open")');
    const spare = must(await api('GET', '/tables/' + table.id), '读表').fields.find((f) => f.name === '备用邮箱');
    if (JSON.stringify(spare?.options) !== JSON.stringify({ format: 'email' })) throw new Error('抽屉建的邮箱字段 options 不对：' + JSON.stringify(spare?.options));

    // 收紧：「联系」里有一条 legacy value，切邮箱被拒（条数 + 记录定位，不回显原值）；修好后能切；切回文本只是放宽
    const refused = await api('PATCH', '/fields/' + contact.id, { options: { format: 'email' } });
    const err = refused.json?.error;
    if (refused.status !== 400 || err?.code !== 'VALIDATION_FAILED' || err?.details?.field !== 'options.format' || err?.details?.count !== 1 || err?.details?.recordIds?.[0] !== rec.id) {
      throw new Error('收紧遇到旧值应 400 并给出条数与记录定位：' + refused.status + ' ' + JSON.stringify(refused.json));
    }
    if (JSON.stringify(refused.json).includes('legacy value')) throw new Error('错误不该回显原值：' + JSON.stringify(refused.json));
    const unchanged = must(await api('GET', '/tables/' + table.id), '读表').fields.find((f) => f.id === contact.id);
    if (unchanged.options !== null && JSON.stringify(unchanged.options) !== '{}') throw new Error('被拒后字段不该变：' + JSON.stringify(unchanged.options));
    must(await api('PATCH', '/records/' + rec.id, { data: { [contact.id]: 'fixed@example.test' } }), '修正旧值');
    const tightened = must(await api('PATCH', '/fields/' + contact.id, { options: { format: 'email' } }), '收紧为邮箱');
    if (JSON.stringify(tightened.options) !== JSON.stringify({ format: 'email' })) throw new Error('修正后应能切到邮箱：' + JSON.stringify(tightened.options));
    const relaxed = must(await api('PATCH', '/fields/' + contact.id, { options: {} }), '切回文本');
    if (relaxed.options !== null && JSON.stringify(relaxed.options) !== '{}') throw new Error('切回文本应为空 options：' + JSON.stringify(relaxed.options));
    const kept = must(await api('GET', '/records/' + rec.id), '读记录');
    if (kept.data[contact.id] !== 'fixed@example.test') throw new Error('切回文本不该改动历史值');
    console.log('✅ 文本格式：链接渲染 / 单击不编辑 / 双击编辑 / 前导零与加号保留 / 导出原样 / 抽屉格式 / 收紧拒绝与放宽');
  } finally {
    await api('DELETE', '/bases/' + b.id).catch(() => {});
  }
};

// Q1 未来 / 过去 N 天（合同 Q1 / 验收 Q1-4）：条件菜单里直接选「未来 N 天」、就地输入 3，下方显示实际起止日期（浏览器时区，不含今天）；
// 列表命中与接口用同一条件查出来的记录一致；输入 0 就地标红不保存、列表不变（接口 n=0 → 400 filter.is_within.value.n）；
// 切到固定桶再切回来不带 N；保存为视图默认后刷新，方向 / N / 起止日期与列表都还在。MT_E2E_Q1_ONLY=1 只跑这一段。
const runDateRangeSmoke = async (stamp) => {
  // 以浏览器自己报的时区算「今天」：页面显示的起止日期和列表请求用的都是它
  const tz = await evaluate('Intl.DateTimeFormat().resolvedOptions().timeZone');
  const ymdIn = (date) => new Intl.DateTimeFormat('en-CA', { timeZone: tz, year: 'numeric', month: '2-digit', day: '2-digit' }).format(date);
  const addDays = (ymd, days) => { const [y, m, d] = ymd.split('-').map(Number); return new Date(Date.UTC(y, m - 1, d + days)).toISOString().slice(0, 10); };
  const today = ymdIn(new Date());
  const b = (await api('POST', '/bases', { name: '未来过去 N 天 ' + stamp })).json;
  const must = (res, what) => {
    if (res.status !== 200 && res.status !== 201) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  try {
    const table = must(await api('POST', '/bases/' + b.id + '/tables', { name: '任务', primaryFieldName: '任务名', fields: [{ name: '截止日', type: 'date' }] }), '建任务表');
    const due = table.fields.find((f) => f.name === '截止日');
    const primary = table.fields.find((f) => f.isPrimary);
    const viewId = table.views[0].id;
    const grid = '/bases/' + b.id + '/' + table.id + '/' + viewId;
    const plan = [['今天', 0], ['明天', 1], ['后天', 2], ['大后天', 3], ['第四天', 4], ['昨天', -1], ['没截止日', null]];
    const made = {};
    for (const [name, offset] of plan) {
      made[name] = must(await api('POST', '/tables/' + table.id + '/records', { data: { [primary.id]: name, ...(offset === null ? {} : { [due.id]: addDays(today, offset) }) } }), '建记录 ' + name);
    }
    const start = addDays(today, 1), end = addDays(today, 3);
    const rangeText = start + ' ~ ' + end + '（不含今天）';
    const dd = '.ant-dropdown:not(.ant-dropdown-hidden) ';
    const option = (text) => '[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find((o) => o.textContent.trim() === ' + JSON.stringify(text) + ')';
    const valueSelect = sel(dd + 'input[aria-label="时间范围"]');
    const daysInput = sel(dd + 'input[aria-label="天数"]');
    const rangeShown = sel('[data-testid="days-range"]') + '?.textContent === ' + JSON.stringify(rangeText);
    const gridIds = '[...document.querySelectorAll(' + JSON.stringify('[data-cell$=":' + primary.id + '"]') + ')].map((e) => e.getAttribute("data-cell").split(":")[0]).sort()';
    const apiIds = async (value) => must(await api('POST', '/views/' + viewId + '/records/search', { filter: { conj: 'and', children: [{ fieldId: due.id, op: 'is_within', value }] }, limit: 100, timeZone: tz }), '按条件查记录').records.map((r) => r.id).sort();
    const expected = [made['明天'].id, made['后天'].id, made['大后天'].id].sort();

    await go(grid);
    await waitFor(sel('[data-cell]'), 30000);
    await waitFor(bodyHas('共 ' + plan.length + ' 条记录'), 15000);
    await click(byText('button', '筛选'));
    await waitFor(sel(dd.trim()));
    await click(byText(dd + 'button', '添加条件'));
    await click(sel(dd + '.ant-select'));
    await click(option('截止日'));
    await sleep(400);
    await click('[...document.querySelectorAll(' + JSON.stringify(dd + '.ant-select') + ')][1]');
    await click(option('在范围内'));
    await waitFor(valueSelect, 10000);
    await click(valueSelect);
    await click(option('未来 N 天'));
    await waitFor(daysInput, 10000);
    await typeIntoInput(daysInput, '3');
    await press('Enter', 'Enter', 13);
    await waitFor(rangeShown, 10000);
    await waitFor(bodyHas('共 3 条记录'), 15000);
    const shown = await evaluate(gridIds);
    const viaApi = await apiIds({ kind: 'next_days', n: 3 });
    if (JSON.stringify(shown) !== JSON.stringify(expected) || JSON.stringify(viaApi) !== JSON.stringify(expected)) {
      throw new Error('未来 3 天应只命中明天 / 后天 / 大后天：页面 ' + JSON.stringify(shown) + ' 接口 ' + JSON.stringify(viaApi));
    }
    console.log('✅ 未来 N 天：选方向、输入 3 → 显示 ' + rangeText + '，列表与接口命中一致（3 条）');

    // 输入 0：就地标红、不保存，列表不变；接口同样拒掉并指到 value.n
    await typeIntoInput(daysInput, '0');
    await press('Enter', 'Enter', 13);
    await waitFor(bodyHas('N 应为 1–1000 的整数'), 5000);
    if (!(await evaluate(rangeShown)) || !(await evaluate(bodyHas('共 3 条记录')))) throw new Error('输入 0 被拒后应仍显示原来的起止日期，列表不变');
    const zero = await api('POST', '/views/' + viewId + '/records/search', { filter: { conj: 'and', children: [{ fieldId: due.id, op: 'is_within', value: { kind: 'next_days', n: 0 } }] }, limit: 10, timeZone: tz });
    const zerr = zero.json?.error;
    if (zero.status !== 400 || zerr?.code !== 'VALIDATION_FAILED' || zerr?.details?.field !== 'filter.is_within.value.n') throw new Error('n=0 接口应 400 并指向 filter.is_within.value.n：' + zero.status + ' ' + JSON.stringify(zero.json));
    console.log('✅ 未来 N 天：输入 0 就地标红不保存，列表不变；接口 n=0 → 400 filter.is_within.value.n');

    // 切到固定桶「本月」再切回来：不带原来的 N，要重新填才算完整
    await click(valueSelect);
    await click(option('本月'));
    await waitFor('!' + daysInput, 10000);
    await click(valueSelect);
    await click(option('未来 N 天'));
    await waitFor(daysInput, 10000);
    if ((await evaluate(daysInput + '.value')) !== '') throw new Error('切回未来 N 天不该带着原来的 N');
    await waitFor(bodyHas('请补全条件'), 5000);
    await typeIntoInput(daysInput, '3');
    await press('Enter', 'Enter', 13);
    await waitFor(rangeShown, 10000);
    console.log('✅ 未来 N 天：切到「本月」再切回来不带 N');

    // 保存为视图默认 → 刷新后方向 / N / 起止日期与列表都在（存的是 {kind,n}，不是冻结成某几天）
    await click(byText(dd + 'button', '保存为视图默认'));
    await waitFor('[...document.querySelectorAll(' + JSON.stringify(dd + 'button') + ')].find((e) => e.textContent.trim().startsWith("保存为视图默认"))?.disabled', 15000);
    const saved = must(await api('GET', '/views/' + viewId), '读视图');
    if (JSON.stringify(saved.config?.filter?.children?.[0]?.value) !== JSON.stringify({ kind: 'next_days', n: 3 })) throw new Error('视图默认筛选应原样保存 {kind,n}：' + JSON.stringify(saved.config?.filter));
    await go(grid);
    await waitFor(sel('[data-cell]'), 30000);
    await waitFor(bodyHas('共 3 条记录'), 15000);
    await click(byText('button', '筛选'));
    await waitFor(daysInput, 10000);
    const after = await evaluate('({ n: ' + daysInput + '.value, range: document.querySelector(\'[data-testid="days-range"]\')?.textContent, bucket: ' + sel(dd + '.ant-select:has(input[aria-label="时间范围"]) .ant-select-content') + '?.textContent })');
    if (after.n !== '3' || after.range !== rangeText || after.bucket !== '未来 N 天') throw new Error('刷新后条件应保留：' + JSON.stringify(after));
    if (JSON.stringify(await evaluate(gridIds)) !== JSON.stringify(expected)) throw new Error('刷新后列表应仍是未来 3 天');
    await press('Escape', 'Escape', 27);
    console.log('✅ 未来 N 天：保存为视图默认 → 刷新后方向、N、起止日期与列表都保留');
  } finally {
    await api('DELETE', '/bases/' + b.id).catch(() => {});
  }
};
// 导出已保存配置，在另一空间映射字段后导入并验证实际触发。
const runAutomationTransferSmoke = async (stamp) => {
  const bases = [];
  const createBase = async (name) => {
    const result = await api('POST', '/bases', { name: name + ' ' + stamp });
    if (result.status !== 201) throw new Error('创建空间失败：' + JSON.stringify(result.json));
    bases.push(result.json.id);
    return result.json;
  };
  const createTable = async (base, name, primary, fields = []) => {
    const result = await api('POST', '/bases/' + base + '/tables', { name, primaryFieldName: primary, fields });
    if (result.status !== 201) throw new Error('创建表失败：' + JSON.stringify(result.json));
    return result.json;
  };
  const upload = async (text, name) => {
    await evaluate('(() => { const input = document.querySelector("[data-automation-import-file]");'
      + ' const dt = new DataTransfer(); dt.items.add(new File([' + JSON.stringify(text) + '], ' + JSON.stringify(name)
      + ', {type:"application/json"})); input.files = dt.files; input.dispatchEvent(new Event("change", {bubbles:true})); return true; })()');
  };
  try {
    const source = await createBase('自动化源');
    const destination = await createBase('自动化目标');
    const a = await createTable(source.id, '订单', '标题');
    const statusField = [{ name: '状态', type: 'singleSelect', options: { choices: [{ name: '完成' }] } }];
    const b = await createTable(source.id, '日志', '内容', statusField);
    const x = await createTable(destination.id, '订单', '标题');
    const y = await createTable(destination.id, '日志', '备注', statusField);
    const sourceStatus = b.fields.find((f) => f.name === '状态');
    const targetStatus = y.fields.find((f) => f.name === '状态');
    const oldRecord = await api('POST', '/tables/' + b.id + '/records', { data: { [b.primaryFieldId]: '源日志' } });
    const newRecord = await api('POST', '/tables/' + y.id + '/records', { data: { [y.primaryFieldId]: '目标日志' } });
    if (oldRecord.status !== 201 || newRecord.status !== 201) throw new Error('创建固定记录失败');
    const flow = await api('POST', '/bases/' + source.id + '/automations', {
      name: '订单日志', tableId: a.id, trigger: { type: 'record_created', config: {} },
      steps: [{ key: 'write', type: 'create_record', config: {
        tableId: b.id, fields: { [b.primaryFieldId]: '{{' + a.primaryFieldId + '}}',
          [sourceStatus.id]: sourceStatus.options.choices[0].id },
      } }, { key: 'update', type: 'update_record', config: {
        tableId: b.id, target: { kind: 'record', recordId: oldRecord.json.id },
        fields: { [b.primaryFieldId]: '{{' + a.primaryFieldId + '}}' },
      } }],
    });
    if (flow.status !== 201) throw new Error('创建自动化失败：' + JSON.stringify(flow.json));
    mkdirSync(DL, { recursive: true });
    await send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: DL });
    const before = readdirSync(DL);
    await go('/bases/' + source.id + '/automations/' + flow.json.id);
    await waitFor(sel('[data-automation-id="' + flow.json.id + '"] [aria-label="自动化菜单"]'));
    await click(sel('[data-automation-id="' + flow.json.id + '"] [aria-label="自动化菜单"]'));
    await click(byText('.ant-dropdown-menu-item', '导出配置'));
    await waitFor(sel('.ant-modal-confirm .ant-btn-primary'));
    await click(sel('.ant-modal-confirm .ant-btn-primary'));
    const path = await waitDownload(before);
    const exported = readFileSync(path, 'utf8');
    rmSync(path);
    const doc = JSON.parse(exported);
    if (doc.format !== 'mtable.automation' || doc.tables.length !== 2) throw new Error('导出配置不正确');
    await go('/bases/' + destination.id);
    await waitFor(sel('[aria-label="导入自动化"]'));
    await click(sel('[aria-label="导入自动化"]'));
    await waitFor(sel('[data-automation-import-file]'));
    await upload('{', '错误.json');
    await waitFor(bodyHas('文件不是有效的 JSON'));
    await upload(exported, '订单日志.json');
    await waitFor(sel('[aria-label="目标字段：内容"]'));
    const ok = '.ant-modal .ant-btn-primary';
    if (!(await evaluate(sel(ok) + '.disabled'))) throw new Error('未映射字段时不应允许导入');
    await click(sel('[aria-label="目标字段：内容"]'));
    await click(byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', '备注'));
    await click(sel('[aria-label="目标记录：' + oldRecord.json.id + '"]'));
    await click(byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', '目标日志'));
    await click(sel(ok));
    await waitFor('!document.querySelector(".ant-modal-wrap")');
    const list = await api('GET', '/bases/' + destination.id + '/automations');
    const imported = list.json.items.find((item) => item.name === '订单日志');
    if (!imported || imported.active || imported.publishedAt || imported.tableId !== x.id
      || imported.steps[0].config.tableId !== y.id
      || imported.steps[0].config.fields[y.primaryFieldId] !== '{{' + x.primaryFieldId + '}}'
      || imported.steps[0].config.fields[targetStatus.id] !== targetStatus.options.choices[0].id
      || imported.steps[1].config.target.recordId !== newRecord.json.id)
      throw new Error('导入映射或草稿状态错误：' + JSON.stringify(imported));
    const published = await api('POST', '/automations/' + imported.id + '/publish');
    const active = await api('PATCH', '/automations/' + imported.id, { active: true });
    if (published.status !== 200 || active.status !== 200) throw new Error('发布导入流程失败');
    const inserted = await api('POST', '/tables/' + x.id + '/records', { data: { [x.primaryFieldId]: '迁移成功' } });
    if (inserted.status !== 201) throw new Error('触发记录创建失败');
    let found = false;
    for (let i = 0; i < 80 && !found; i += 1) {
      const rows = await api('POST', '/tables/' + y.id + '/records/search', { limit: 20 });
      found = rows.json.records?.some((r) => r.data[y.primaryFieldId] === '迁移成功'
        && r.data[targetStatus.id] === targetStatus.options.choices[0].id);
      if (!found) await sleep(250);
    }
    if (!found) throw new Error('导入流程未写入目标表');
    let updated = false;
    for (let i = 0; i < 40 && !updated; i += 1) {
      const record = await api('GET', '/records/' + newRecord.json.id);
      updated = record.json.data[y.primaryFieldId] === '迁移成功';
      if (!updated) await sleep(250);
    }
    if (!updated) throw new Error('固定记录未正确更新');
    console.log('✅ 自动化导出、跨空间映射、草稿导入与实际执行');
  } finally {
    for (const base of bases) await api('DELETE', '/bases/' + base).catch(() => {});
  }
};

// 文件触发 → 过滤 → 删列 → 规则 → 转换 → 导入，并在界面核对和跳过行。
const runDataFlowSmoke = async (stamp) => {
  const b = (await api('POST', '/bases', { name: '数据流 ' + stamp })).json;
  try {
    const t = (await api('POST', '/bases/' + b.id + '/tables', { name: '账本', primaryFieldName: '流水号',
      fields: [{ name: '摘要', type: 'singleLineText' }, { name: '分类', type: 'singleLineText' }] })).json;
    const f = Object.fromEntries(t.fields.map((x) => [x.name, x.id]));
    const flow = await api('POST', '/bases/' + b.id + '/automations', {
      tableId: t.id, name: '流水数据流', trigger: { type: 'file_uploaded', config: {} },
      steps: [
        { key: 'filter', type: 'filter_data', config: { input: '{{trigger.rows}}', conditions: {
          any: false, rules: [{ field: '备注', op: 'not_empty', value: '' }],
        } } },
        { key: 'drop', type: 'drop_columns', config: { input: '{{steps.filter.rows}}', columns: ['备注'] } },
        { key: 'classify', type: 'process_data', config: { input: '{{steps.drop.rows}}', operation: {
          id: 'classify', type: 'rules', output: '分类', rules: [
            { conditions: { any: false, rules: [{ field: '摘要', op: 'contains', value: '滴滴' }] }, value: '交通' },
          ],
        } } },
        { key: 'trim', type: 'process_data', config: { input: '{{steps.classify.rows}}', operation: {
          id: 'trim', type: 'transform', input: ['摘要'], output: '摘要', action: 'trim',
        } } },
        { key: 'write', type: 'import_records', config: { input: '{{steps.trim.rows}}', plan: {
          tableId: t.id, mappings: ['流水号', '摘要', '分类'].map((name) => ({ source: name, fieldId: f[name] })),
          steps: [], matchGroups: [[f['流水号']]], onMatch: 'skip', onMissing: 'create', updateFields: [],
          executionMode: 'confirm', createLinkedRecords: false,
        } } },
      ],
    });
    if (flow.status !== 201) throw new Error('创建数据流失败：' + JSON.stringify(flow.json));
    const published = await api('POST', '/automations/' + flow.json.id + '/publish');
    if (published.status !== 200) throw new Error('发布数据流失败：' + JSON.stringify(published.json));
    await go('/bases/' + b.id + '/automations/' + flow.json.id);
    await waitFor(sel('[data-canvas-node="trim"]') + ' && ' + sel('[data-canvas-node="write"]'));
    await click(sel('[data-canvas-node="filter"]'));
    await waitFor(sel('[data-file-columns-editor] input[type=file]'));
    await evaluate('(() => { const input = document.querySelector("[data-file-columns-editor] input[type=file]"); const dt = new DataTransfer(); dt.items.add(new File(["流水号,摘要,备注,外部编号\\nA,滴滴,保留,X"], "样例.csv", {type:"text/csv"})); input.files = dt.files; input.dispatchEvent(new Event("change", {bubbles:true})); return true; })()');
    await waitFor('document.querySelector("[data-file-columns-editor]")?.textContent.includes("外部编号")');
    await click(sel('[data-canvas-inspector] [data-condition-field] input'));
    await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'a', code: 'KeyA', modifiers: 2, windowsVirtualKeyCode: 65 });
    await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'a', code: 'KeyA', modifiers: 2, windowsVirtualKeyCode: 65 });
    await press('Backspace', 'Backspace', 8);
    const fieldOptions = '.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option';
    await waitFor('[...document.querySelectorAll(' + JSON.stringify(fieldOptions) + ')].some(e => e.textContent.trim() === "外部编号")');
    if (await evaluate('[...document.querySelectorAll(' + JSON.stringify(fieldOptions) + ')].some(e => e.textContent.trim() === "分类")'))
      throw new Error('文件过滤字段混入了目标表字段');
    await click(byText(fieldOptions, '备注'));
    await click(sel('[aria-label="关闭配置"]'));
    await waitFor(sel('[data-canvas-palette="transform"]'));
    for (const kind of ['join_data', 'deduplicate']) {
      await click(sel('[data-canvas-palette="' + kind + '"]'));
      await waitFor(sel('[data-canvas-inspector] [aria-label="匹配列"]'));
      if (kind === 'join_data') await waitFor(sel('[data-canvas-inspector] [aria-label="带回字段"]'));
      await press('Delete', 'Delete', 46);
      await waitFor(sel('.ant-modal-confirm .ant-btn-primary'));
      await click(sel('.ant-modal-confirm .ant-btn-primary'));
      await waitFor('!' + sel('[data-canvas-inspector] [aria-label="匹配列"]'));
    }
    await evaluate('(() => { const pane = document.querySelector(".flow-workspace"); const r = pane.getBoundingClientRect(); const dt = new DataTransfer(); dt.setData("application/x-mtable-automation-node", "transform"); pane.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: dt, clientX: r.left + r.width / 2, clientY: r.top + r.height * .8 })); return true; })()');
    await waitFor(sel('[data-canvas-node="p1"]'));
    await press('Delete', 'Delete', 46);
    await waitFor(sel('.ant-modal-confirm .ant-btn-primary'));
    await click(sel('.ant-modal-confirm .ant-btn-primary'));
    await waitFor('!' + sel('[data-canvas-node="p1"]'));
    // 画布已指定 LLM 类型，配置中可选择分类表和层级。
    await click(sel('[data-canvas-palette="llm"]'));
    await waitFor(sel('[data-category-source]'));
    if (await evaluate('document.querySelector("[data-canvas-inspector]")?.textContent.includes("处理方式")'))
      throw new Error('节点中仍有重复的处理方式选择');
    const option = (text) => byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', text);
    await click(sel('[data-category-source] .ant-select'));
    await click(option('关联记录与多级分类'));
    await click(sel('[data-category-table] .ant-select'));
    await click(option('账本'));
    await click(sel('[data-category-levels] .ant-select'));
    await click(option('流水号'));
    await click(option('摘要'));
    await waitFor('document.querySelector(\'[data-canvas-inspector] input[placeholder="输出字段名"]\')?.value === "流水号"');
    await press('Escape', 'Escape', 27);
    await click(byText('[data-canvas-inspector] button', '删除节点'));
    await waitFor(sel('.ant-modal-confirm .ant-btn-primary'));
    await click(sel('.ant-modal-confirm .ant-btn-primary'));
    await click(sel('[data-canvas-node="trim"]'));
    await waitFor(sel('[data-canvas-inspector] [data-flow-input="trim"]'));
    await click(sel('[aria-label="关闭配置"]'));
    // 从输出端口拖到输入端口，重新绑定写入节点。
    const wire = async (from, to) => {
      const point = async (selector) => evaluate('(() => { const r = document.querySelector(' + JSON.stringify(selector) + ')?.getBoundingClientRect(); return r ? {x:r.x+r.width/2,y:r.y+r.height/2} : null; })()');
      const a = await point('[data-canvas-node="' + from + '"] [data-port="output"]');
      const b = await point('[data-canvas-node="' + to + '"] [data-port="input"]');
      if (!a || !b) throw new Error('没有找到连线端口');
      await send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...a });
      await send('Input.dispatchMouseEvent', { type: 'mousePressed', ...a, button: 'left', clickCount: 1 });
      for (let i = 1; i <= 12; i++) {
        await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: a.x + (b.x - a.x) * i / 12, y: a.y + (b.y - a.y) * i / 12, button: 'left', buttons: 1 });
      }
      await send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...b, button: 'left', clickCount: 1 });
      await sleep(350);
    };
    await wire('classify', 'write');
    await click(sel('[data-save]'));
    // 保存中按钮也是 disabled：要等到 loading 结束，否则 GET 可能跑在 PUT 前面（run 1090 实录）
    await waitFor(SAVE_SETTLED, 20000);
    const rewired = await api('GET', '/automations/' + flow.json.id);
    if (!rewired.json.trigger.config.sampleColumns?.includes('外部编号')) throw new Error('样例文件列未保存');
    if (rewired.json.steps.find((s) => s.key === 'write')?.config.input !== '{{steps.classify.rows}}')
      throw new Error('画布连线未保存：' + JSON.stringify(rewired.json));
    await evaluate('(() => { const edge = document.querySelector(\'.react-flow__edge[data-testid="rf__edge-write"] .react-flow__edge-interaction\'); if (!edge) throw new Error("未找到连线"); edge.dispatchEvent(new MouseEvent("click", { bubbles: true })); })()');
    await waitFor(bodyHas('断开连线'));
    await press('Delete', 'Delete', 46);
    await waitFor('!document.querySelector(\'.react-flow__edge[data-testid="rf__edge-write"]\')');
    await wire('classify', 'write');
    await wire('trim', 'write');
    await click(sel('[data-save]'));
    await waitFor(SAVE_SETTLED, 20000);
    await click(sel('[data-publish]'));
    await waitFor('document.querySelector("[data-publish]")?.disabled && !document.querySelector("[data-run-now]")?.disabled', 20000);
    await click(sel('[data-run-now]'));
    await waitFor(sel('[data-flow-upload] input[type=file]'));
    await evaluate('(() => { const input = document.querySelector("[data-flow-upload] input[type=file]"); const dt = new DataTransfer(); dt.items.add(new File(["流水号,摘要,备注\\nA,滴滴出行,保留\\nB,咖啡,保留\\nC,未分类,保留\\nD,过滤掉,"], "流水.csv", { type: "text/csv" })); input.files = dt.files; input.dispatchEvent(new Event("change", { bubbles: true })); return true; })()');
    await waitFor('document.querySelector("[data-flow-upload]")?.textContent.includes("流水.csv")');
    await click(byText('.ant-modal button', '运行自动化'));
    await waitFor(sel('[data-run-id][data-status="review"]'), 30000);
    await click(sel('[data-review-run]'));
    // 有待核对的行时默认只列这些：行 1（待写入）先不出现，点「全部」才列出来
    await waitFor(sel('[data-flow-row="3"]'));
    if (await evaluate('Boolean(document.querySelector(\'[data-flow-row="1"]\'))')) throw new Error('默认筛选应只列待核对的行');
    await waitFor('document.querySelector("[data-flow-review] .ant-segmented-item")');
    await evaluate('[...document.querySelectorAll("[data-flow-review] .ant-segmented-item")].find((e) => e.textContent.trim().startsWith("全部")).click(); true');
    await waitFor(sel('[data-flow-row="1"]'));
    // 核对页只列要写入的目标字段，原始列（备注）不再混在里面
    await waitFor('!document.querySelector(\'[data-flow-row="1"]\')?.textContent.includes("备注")');
    if (await evaluate('Boolean(document.querySelector(\'[data-flow-row="4"]\'))')) throw new Error('过滤后仍存在第四行');
    const headers = await evaluate('[...document.querySelectorAll("[data-flow-review] .ant-table-thead th")].map((e) => e.textContent.trim())');
    for (const name of ['#', '状态', '流水号', '摘要', '分类', '操作']) if (!headers.includes(name)) throw new Error('核对页缺少列「' + name + '」：' + JSON.stringify(headers));
    // 报错写明是哪个节点、什么错：顶部按节点汇总，行下面展开原因
    await waitFor('document.querySelector("[data-flow-issues]")?.textContent.includes("节点「classify」")');
    await waitFor('document.querySelector(\'[data-flow-detail="3"] [data-flow-issue]\')?.textContent.includes("规则未命中")');
    const before = await api('POST', '/views/' + t.views[0].id + '/records/search', { limit: 100 });
    if (before.json.records.length) throw new Error('核对前已经写入');
    // 单元格点一下就地改，回车保存；只换这一行，不整页重拉
    await click(sel('[data-flow-row="2"] [data-edit-cell="分类"]'));
    await typeIntoInput(sel('[data-flow-row="2"] input[aria-label="编辑单元格"]'), '餐饮');
    await press('Enter', 'Enter', 13);
    await waitFor(sel('[data-flow-row="2"]') + '?.textContent.includes("待写入")');
    // 写入方式在状态列里选（这张表没配更新字段，所以不显示下拉）；不再有「编辑第 N 行」表单
    if (await evaluate('Boolean(document.querySelector("[data-flow-edit]"))')) throw new Error('不应再有「编辑」按钮');
    await click(sel('[data-flow-row="3"] [data-flow-skip]'));
    await waitFor(sel('[data-flow-row="3"]') + '?.textContent.includes("已跳过")');
    // 跳过的行仍列在「全部」里：原因写明是手动跳过
    await waitFor('document.querySelector(\'[data-flow-row="3"]\')?.textContent.includes("手动跳过")');
    // 跳过可以撤销：行 3 回到待核对（写入方式、计数一起恢复），再跳过一次
    await click(sel('[data-flow-row="3"] [data-flow-unskip]'));
    await waitFor('document.querySelector(\'[data-flow-row="3"]\')?.textContent.includes("待核对") && document.querySelector("[data-flow-review]")?.textContent.includes("待核对 1")');
    await click(sel('[data-flow-row="3"] [data-flow-skip]'));
    await waitFor(sel('[data-flow-row="1"]') + ' && document.querySelector(\'[data-flow-row="3"]\')?.textContent.includes("已跳过")');
    // 搜索在后端整份预览里做：只留匹配的行，头部写明匹配数；清空就恢复
    await typeIntoInput(sel('[data-flow-review] input[placeholder^="搜索"]'), '咖啡');
    await waitFor('document.querySelector("[data-flow-review]")?.textContent.includes("匹配 1 行") && Boolean(document.querySelector(\'[data-flow-row="2"]\')) && !document.querySelector(\'[data-flow-row="1"]\')');
    await evaluate('(() => { const i = document.querySelector(\'[data-flow-review] input[placeholder^="搜索"]\'); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(i, ""); i.dispatchEvent(new Event("input", { bubbles: true })); return true; })()');
    await waitFor(sel('[data-flow-row="1"]') + ' && ' + sel('[data-flow-row="3"]'));
    // 勾选两行批量设值：挑列、填值、一键应用；两行都换成新值且还是待写入
    await click(sel('[data-flow-row="1"] input.ant-checkbox-input'));
    await click(sel('[data-flow-row="2"] input.ant-checkbox-input'));
    await waitFor(sel('[data-flow-bulk]'));
    await click(sel('[data-flow-bulk-field] input[role="combobox"]'));
    await click(option('摘要'));
    await typeIntoInput(sel('[data-flow-bulk-value] input'), '批量改写');
    await click(sel('[data-flow-bulk-apply]'));
    await waitFor('[1, 2].every((n) => { const r = document.querySelector(`[data-flow-row="${n}"]`); return r?.textContent.includes("批量改写") && r?.textContent.includes("待写入"); }) && !document.querySelector("[data-flow-bulk]")');
    await click(byText('.ant-modal button', '确认并继续'));
    await waitFor('document.querySelector(".ant-modal-confirm")?.textContent.includes("将写入 2 行")');
    await click(byText('.ant-modal-confirm .ant-btn-primary', '确认写入'));
    await waitFor(sel('[data-run-id][data-status="success"]'), 30000);
    const after = await api('POST', '/views/' + t.views[0].id + '/records/search', { limit: 100 });
    const categories = after.json.records.map((r) => r.data[f['分类']]).sort();
    if (JSON.stringify(categories) !== JSON.stringify(['交通', '餐饮'].sort())) throw new Error('数据流写入错误：' + JSON.stringify(after.json));
    const summaries = after.json.records.map((r) => r.data[f['摘要']]).sort();
    if (JSON.stringify(summaries) !== JSON.stringify(['批量改写', '批量改写'])) throw new Error('批量设值没有写入：' + JSON.stringify(after.json));
    console.log('✅ 自动化数据流：多节点、核对编辑、撤销跳过、搜索、批量设值与写入');
  } finally {
    await api('DELETE', '/bases/' + b.id).catch(() => {});
  }
};

let baseId = null;
// 公式函数：通过字段抽屉新建含嵌套函数的公式列，核对网格单元与刷新后的结果；函数参考面板按分类折叠、点函数名插到光标处。
const runFormulaFunctionsSmoke = async (stamp) => {
  const b = (await api('POST', '/bases', { name: '公式函数 ' + stamp })).json;
  const metrics = { width: W, height: H, deviceScaleFactor: 1, mobile: false };
  try {
    const t = (await api('POST', '/bases/' + b.id + '/tables', { name: '合同', primaryFieldName: '名称',
      fields: [{ name: '日期', type: 'date' }, { name: '备注', type: 'singleLineText' }] })).json;
    const f = Object.fromEntries(t.fields.map((x) => [x.name, x.id]));
    const samples = [
      { name: '甲', date: '2024-02-29', note: 'hello world', year: '2024', digest: 'HEL' },
      { name: '乙', date: '2025-12-03', note: null, year: '2025', digest: '无' },
    ];
    for (const s of samples) {
      const data = { [f['名称']]: s.name, [f['日期']]: s.date };
      if (s.note !== null) data[f['备注']] = s.note;
      const r = await api('POST', '/tables/' + t.id + '/records', { data });
      if (r.status !== 201) throw new Error('写入公式样本失败 ' + JSON.stringify(r.json));
      s.id = r.json.id;
    }
    const grid = '/bases/' + b.id + '/' + t.id + '/' + t.views[0].id;
    // 通过抽屉建公式列：输入字段名 → 选「公式」类型 → 写表达式 →（文本列要改结果类型）→ 创建
    const addFormulaColumn = async (name, expression, resultType) => {
      await go(grid);
      await waitFor(sel('[aria-label="新建字段"]'));
      await click(sel('[aria-label="新建字段"]'));
      await waitFor(sel('#field-drawer-name'));
      await typeIntoInput(sel('#field-drawer-name'), name);
      await click(sel('button[aria-label="公式"]'));
      await waitFor(sel('#formula-expression'));
      if (resultType !== 'number') {
        await click('[...document.querySelectorAll(".ant-drawer-open .ant-select")].find((e) => e.textContent.trim() === "数字")');
        await click(byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', resultType));
      }
      await typeIntoInput(sel('#formula-expression'), expression);
      await click(byText('.ant-drawer-open button', '创建字段'));
      await waitFor('!document.querySelector(".ant-drawer-open")');
      const schema = (await api('GET', '/tables/' + t.id)).json;
      const column = schema.fields.find((x) => x.name === name);
      if (!column) throw new Error('公式列未保存：' + JSON.stringify(schema.fields));
      // 保存的表达式 = 输入里的 [名称] 换成 {uuid}
      const expected = expression.replace(/\[([^\[\]]+)\]/g, (_, n) => '{' + f[n] + '}');
      if (column.options.expression !== expected || column.options.resultType !== (resultType === '文本' ? 'text' : 'number'))
        throw new Error(name + ' 公式未按输入保存：' + JSON.stringify(column.options) + ' 期望 ' + expected);
      return column.id;
    };
    // 函数参考面板：五个分类都在、默认收起；展开「日期」后点 YEAR 把 YEAR() 插到文本框光标处
    await go(grid);
    await waitFor(sel('[aria-label="新建字段"]'));
    await click(sel('[aria-label="新建字段"]'));
    await waitFor(sel('#field-drawer-name'));
    await typeIntoInput(sel('#field-drawer-name'), '签约年');
    await click(sel('button[aria-label="公式"]'));
    await waitFor(sel('[data-formula-functions]'));
    for (const c of ['logical', 'text', 'math', 'date', 'null']) await waitFor(sel('[data-formula-category="' + c + '"]'));
    if (await evaluate('Boolean(document.querySelector("[data-formula-function]"))')) throw new Error('函数参考应默认收起');
    await waitFor(sel('[data-formula-sample]') + '?.textContent.includes("YEAR([日期])=YEAR(TODAY())")');
    await click(sel('[data-formula-category="date"]'));
    await waitFor(sel('[data-formula-function="YEAR"]'));
    await click(sel('#formula-expression'));
    await click(sel('[data-formula-function="YEAR"]'));
    await waitFor(sel('#formula-expression') + '.value === "YEAR()"');
    // 375px 窄屏：展开的函数参考与抽屉都不横向溢出、不被遮挡
    await send('Emulation.setDeviceMetricsOverride', { ...metrics, width: 375 });
    await sleep(300);
    const narrow = await evaluate(`(() => {
      const drawer = document.querySelector('.ant-drawer-content-wrapper');
      const panel = document.querySelector('[data-formula-functions]');
      const box = (el) => el.getBoundingClientRect();
      return { vw: window.innerWidth, drawerRight: box(drawer).right, panelRight: box(panel).right,
        pageOverflow: document.documentElement.scrollWidth > window.innerWidth,
        panelOverflow: panel.scrollWidth > panel.clientWidth + 1 };
    })()`);
    if (narrow.pageOverflow || narrow.panelOverflow || narrow.drawerRight > narrow.vw + 1 || narrow.panelRight > narrow.vw + 1)
      throw new Error('窄屏下函数参考溢出或被遮挡：' + JSON.stringify(narrow));
    await send('Emulation.setDeviceMetricsOverride', metrics);
    await typeIntoInput(sel('#formula-expression'), 'YEAR([日期])');
    await click(byText('.ant-drawer-open button', '创建字段'));
    await waitFor('!document.querySelector(".ant-drawer-open")');
    const schema = (await api('GET', '/tables/' + t.id)).json;
    const year = schema.fields.find((x) => x.name === '签约年');
    if (!year || year.options.expression !== 'YEAR({' + f['日期'] + '})') throw new Error('签约年公式未保存：' + JSON.stringify(year));
    const digest = await addFormulaColumn('摘要', 'IF(ISBLANK([备注]),"无",UPPER(LEFT([备注],3)))', '文本');
    // 网格单元文本；刷新后结果相同
    const waitForText = async (cell) => {
      await waitFor(cell + ' && ' + cell + '.textContent.trim().length > 0', 15000);
      return evaluate(cell + '.textContent');
    };
    const checkCells = async () => {
      await waitFor(sel('[data-cell="' + samples[1].id + ':' + digest + '"]'));
      for (const s of samples) {
        // 新列刚建好时格子先出现、派生值随后才到：等到文本非空再核对
        const yearCell = await waitForText(sel('[data-cell="' + s.id + ':' + year.id + '"]'));
        const digestCell = await waitForText(sel('[data-cell="' + s.id + ':' + digest + '"]'));
        // 数字单元按精度显示（2024.00；若以后带千分位则是 2,024.00）
        if (!new RegExp('^' + s.year[0] + ',?' + s.year.slice(1) + '([.]0+)?$').test(yearCell.trim())) throw new Error('签约年单元不对：' + yearCell);
        if (digestCell.trim() !== s.digest) throw new Error('摘要单元不对：' + digestCell);
      }
    };
    // 新建字段后网格只刷新字段、不重取已有记录（既有行为），派生值要刷新页面才到：两次都在刷新后核对
    await go(grid);
    await checkCells();
    await go(grid);
    await checkCells();
    console.log('✅ 公式函数：抽屉建列（嵌套函数）、函数参考分类与插入、窄屏不溢出、网格与刷新后一致');
  } finally {
    await send('Emulation.setDeviceMetricsOverride', metrics).catch(() => {});
    await api('DELETE', '/bases/' + b.id).catch(() => {});
  }
};

// S1 视图公开链接（合同 API-M11；验收 S1-3）：页面里建链接（不公开备注列）→ 匿名上下文打开（无 Cookie）→
// 看到只读列表与列底统计、地址栏没有 token、隐藏列的值不出现、375px 可读 → 撤销后旧页面失效
const runPublicShareSmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const base = must(await api('POST', '/bases', { name: 'S1 公开链接 ' + stamp }), '建 Base');
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', {
      name: '任务', primaryFieldName: '标题',
      fields: [{ name: '金额', type: 'number' }, { name: '备注', type: 'singleLineText' }],
    }), '建表');
    const F = Object.fromEntries(table.fields.map((f) => [f.name, f.id]));
    const MARK = 'SECRET-NOTE-' + stamp;
    must(await api('POST', '/tables/' + table.id + '/records/bulk', { inserts: [
      { data: { [F['标题']]: '甲', [F['金额']]: 10, [F['备注']]: MARK } },
      { data: { [F['标题']]: '乙', [F['金额']]: 20, [F['备注']]: MARK + '2' } },
      { data: { [F['标题']]: '丙', [F['金额']]: 5, [F['备注']]: MARK + '3' } },
    ] }), '写记录', [200, 201]);
    const grid = table.views[0];
    must(await api('PATCH', '/views/' + grid.id, { config: { summaries: { [F['金额']]: 'sum' } } }), '配列底统计');

    // 页面：视图菜单 → 公开链接 → 新建 → 不公开备注 → 创建
    await go('/bases/' + base.id + '/' + table.id + '/' + grid.id);
    const tab = 'document.querySelector("[data-view-id=\'' + grid.id + '\']")';
    await waitFor(tab);
    await click(tab + '.querySelector("button[aria-label]")');
    await click(byText('.ant-dropdown-menu-item', '公开链接'));
    await waitFor('document.querySelector("[data-public-link-new]")');
    await click('document.querySelector("[data-public-link-new]")');
    await waitFor('document.querySelector("[data-public-link-create]")');
    await click(byText('[data-public-link-create] .ant-checkbox-wrapper', '备注'));
    await click('document.querySelector("[data-public-link-submit]")');
    await waitFor('document.querySelector("[data-public-link-fresh]")', 15000);
    const url = await evaluate('document.querySelector("[data-public-link-url]").value');
    if (!/#token=/.test(url)) throw new Error('链接里没有 token：' + url);
    // antd 会在两个汉字的按钮里插空格（「完 成」），比对前去掉空白
    await click('[...document.querySelectorAll("[data-public-link-fresh] button")].find((e) => e.textContent.replace(/\\s/g, "").startsWith("完成"))');
    await waitFor('document.querySelector("[data-public-link-item]")');
    if (await evaluate('document.querySelector("[data-public-link-list]").innerText.includes("#token=")')) throw new Error('列表里不该再出现 token');
    console.log('✅ 公开链接：视图菜单里创建，token 只显示一次，列表里没有 token');

    // 匿名访客：新的 browserContext（没有 Cookie）
    const ctx = await cdpRef.send('Target.createBrowserContext', {});
    const target = await cdpRef.send('Target.createTarget', { url: 'about:blank', browserContextId: ctx.browserContextId });
    const session = await cdpRef.send('Target.attachToTarget', { targetId: target.targetId, flatten: true });
    const visitor = makePage((m, q) => cdpRef.send(m, q, session.sessionId));
    await visitor.init();
    try {
      await visitor.go(url.replace(BASE, ''));
      await visitor.waitFor('document.querySelector("[data-public-share][data-share-status=ready]")', 20000);
      if (await visitor.evaluate('location.hash')) throw new Error('地址栏还留着 token');
      const rows = await visitor.evaluate('document.querySelectorAll("[data-share-row]").length');
      if (rows !== 3) throw new Error('访客看到的行数不对：' + rows);
      const text = await visitor.evaluate('document.body.innerText');
      if (text.includes(MARK)) throw new Error('没公开的备注列的值出现在页面上');
      if (text.includes('导出') || text.includes('新建记录')) throw new Error('公开页不该有内部操作');
      if (!text.includes('共 3 条')) throw new Error('没有显示行数统计');
      await visitor.waitFor('document.querySelector("[data-share-summary]")');
      const sum = await visitor.evaluate('document.querySelector("[data-share-summary]").innerText');
      if (!sum.includes('35')) throw new Error('列底统计不对：' + sum);
      // 不带 Cookie 的接口也必须能读（页面发出去的就是这些请求）
      const grant = await visitor.evaluate('sessionStorage.getItem("mt:share:grant")');
      const anonMeta = await nodeFetch(BASE + '/api/v1/public/shares/meta', { headers: { authorization: 'Bearer ' + JSON.parse(grant).grant } });
      if (anonMeta.status !== 200) throw new Error('匿名读 meta 失败：' + anonMeta.status);
      // 375px 窄屏：标题可见，表格自己横向滚动，页面整体不横向溢出
      await cdpRef.send('Emulation.setDeviceMetricsOverride', { width: 375, height: 740, deviceScaleFactor: 1, mobile: true }, session.sessionId);
      await sleep(300);
      const narrow = await visitor.evaluate('(() => { const t = document.querySelector("[data-share-grid]"); const m = t.parentElement; return { title: !!document.querySelector("[data-share-title]")?.getBoundingClientRect().width, overflow: m.scrollWidth >= m.clientWidth, bodyOverflow: document.documentElement.scrollWidth <= window.innerWidth + 1 }; })()');
      if (!narrow.title || !narrow.overflow || !narrow.bodyOverflow) throw new Error('375px 下布局不对：' + JSON.stringify(narrow));
      await cdpRef.send('Emulation.clearDeviceMetricsOverride', {}, session.sessionId);
      console.log('✅ 公开页：匿名上下文打开、地址栏无 token、列表 + 列底统计、隐藏列不泄露、375px 可读');

      // 撤销（管理端）→ 旧页面重开后显示已关闭；接口 open 也关闭
      const list = must(await api('GET', '/views/' + grid.id + '/public-links'), '读链接列表');
      if (list.items.length !== 1) throw new Error('链接列表条数不对');
      const revoked = await api('DELETE', '/public-links/' + list.items[0].id);
      if (revoked.status !== 204) throw new Error('撤销失败：' + revoked.status);
      await visitor.go('/public/shares');
      await visitor.waitFor('document.querySelector("[data-share-status=closed]")', 20000);
      const token = decodeURIComponent(url.split('#token=')[1]);
      const reopened = await nodeFetch(BASE + '/api/v1/public/shares/open', { method: 'POST', headers: { 'content-type': 'application/json', origin: BASE }, body: JSON.stringify({ token }) });
      const body = await reopened.json();
      if (reopened.status !== 403 || body.error?.code !== 'VIEW_SHARE_CLOSED') throw new Error('撤销后 open 应 403 VIEW_SHARE_CLOSED：' + reopened.status + ' ' + JSON.stringify(body));
      console.log('✅ 公开链接：撤销后旧页面失效，接口 403 VIEW_SHARE_CLOSED');
    } finally {
      await cdpRef.send('Target.disposeBrowserContext', { browserContextId: ctx.browserContextId }).catch(() => {});
    }
  } finally {
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};

// X2 公开表单品牌与跳转（设计 docs/实施方案/05 #x2；合同 docs/API-M2.md §2.6）：搭建器里就地上传 logo / 横幅，
// 预览与匿名页的品牌图比例一致；配了跳转的成功页显示目标域并倒计时，取消后还能再填；
// 撤掉品牌图后旧图片地址 404；停收后提交不跳转。MT_E2E_X2_ONLY=1 只跑这一段。
const runFormBrandingSmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAEAAAAAwCAIAAAAuKetIAAAAY0lEQVR4nO3PQQkAMAzAwAqrfxUTMxF7HINABFzm7H7dcEEDWtCAFjSgBQ1oQQNa0IAWNKAFDWhBA1rQgBY0oAUNaEEDWtCAFjSgBQ1oQQNa0IAWNKAFDWhBA1rQgBY0oAUNaEEDWtCAFjSgBQ1oQQNa0IAWNKAFDWhBA1rQgBY0oAWPXQsp8OKCSqicAAAAAElFTkSuQmCC';
  // 一张 128×48 的 PNG（与附件段用的同一张），logo 与横幅都用它
  const uploadVia = async (kind) => evaluate('(() => { const input = document.querySelector("[data-form-brand-input=' + kind + ']"); const dt = new DataTransfer(); dt.items.add(new File([Uint8Array.from(atob(' + JSON.stringify(PNG) + '), (c) => c.charCodeAt(0))], ' + JSON.stringify(kind + '.png') + ', { type: "image/png" })); input.files = dt.files; input.dispatchEvent(new Event("change", { bubbles: true })); return true; })()');
  const base = must(await api('POST', '/bases', { name: 'X2 表单品牌 ' + stamp }), '建 Base');
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', {
      name: '报名', primaryFieldName: '姓名',
      fields: [{ name: '邮箱', type: 'singleLineText', options: { format: 'email' } }],
    }), '建表');
    const F = Object.fromEntries(table.fields.map((f) => [f.name, f.id]));
    const form = must(await api('POST', '/tables/' + table.id + '/views', { type: 'form', name: '报名表单' }), '建表单视图');
    const current = async () => (await api('GET', '/views/' + form.id)).json.config.form;
    const patchForm = async (over) => must(await api('PATCH', '/views/' + form.id, { config: { form: { ...(await current()), ...over } } }), '改表单配置');
    await patchForm({ receiptEmailFieldId: F['邮箱'], submitAnother: true });

    // 搭建器：就地上传 logo 与横幅、填跳转地址（全部自动保存）
    await go('/bases/' + base.id + '/' + table.id + '/' + form.id);
    await waitFor(sel('[data-form-branding]'), 20000);
    await uploadVia('logo');
    await waitFor(sel('[data-form-brand="logo"] img'), 20000);
    await uploadVia('banner');
    await waitFor(sel('[data-form-brand="banner"] img'), 20000);
    await typeIntoInput(sel('[data-form-redirect]'), '/thanks');
    const deadline = Date.now() + 15000;
    let cfg = null;
    while (Date.now() < deadline) {
      cfg = await current();
      if (cfg.logoAssetId && cfg.bannerAssetId && cfg.redirectUrl === '/thanks' && cfg.receiptEmailFieldId === F['邮箱']) break;
      await sleep(300);
    }
    if (!cfg?.logoAssetId || !cfg?.bannerAssetId || cfg.redirectUrl !== '/thanks') throw new Error('搭建器的改动没有保存：' + JSON.stringify(cfg));
    console.log('✅ 搭建器：logo / 横幅就地上传、跳转地址与回执字段保存');

    // 预览里的品牌图比例（桌面宽度），与 375px 下预览、匿名页都一致
    const ratios = '(() => { const box = (s) => { const e = document.querySelector(s); if (!e || !e.naturalWidth) return null; const r = e.getBoundingClientRect(); return r.height > 0 ? Math.round((r.width / r.height) * 100) / 100 : null; }; return { logo: box("[data-form-logo]"), banner: box("[data-form-banner]") }; })()';
    await waitFor('(() => { const r = ' + ratios + '; return r.logo !== null && r.banner !== null; })()');
    const previewWide = await evaluate(ratios);
    await send('Emulation.setDeviceMetricsOverride', { width: 375, height: 740, deviceScaleFactor: 1, mobile: true });
    await sleep(400);
    await click(sel('[data-form-panel="preview"]'));
    await waitFor('(() => { const e = document.querySelector("[data-form-preview] [data-form-logo]"); return !!e && e.getBoundingClientRect().width > 0; })()', 10000);
    const previewNarrow = await evaluate(ratios);
    await send('Emulation.clearDeviceMetricsOverride');
    if (previewWide.logo !== previewNarrow.logo || previewWide.banner !== previewNarrow.banner) throw new Error('预览在 375px 下品牌图比例变了：' + JSON.stringify({ previewWide, previewNarrow }));
    console.log('✅ 预览：桌面与 375px 下 logo ' + previewWide.logo + '、横幅 ' + previewWide.banner + ' 比例一致');

    // 从表单搭建器生成分享：成功后工具栏立即显示已生成，列表重取后状态仍从 GET /views 读到。
    await click(byText('button:has([data-tool-label])', '分享：未生成'));
    await waitFor(sel('[data-form-share-create]'), 10000);
    await click(sel('[data-form-share-create]'));
    // 视图刷新会短暂替换分享面板。检查链接时立即保留它，避免稍后再读已卸载的输入框。
    const shareDeadline = Date.now() + 15000;
    let shareUrl;
    while (Date.now() < shareDeadline) {
      shareUrl = await evaluate(sel('[data-form-share-url]') + '?.value');
      if (shareUrl?.includes('/f/')) break;
      await sleep(100);
    }
    if (!shareUrl?.includes('/f/')) throw new Error('搭建器没有显示生成的表单分享链接');
    await waitFor('document.querySelector("[data-tool-label]")?.textContent.includes("已生成链接")', 10000);
    const token = shareUrl.split('/f/').at(-1);
    if (!token) throw new Error('表单分享链接缺少令牌');
    const sharedView = must(await api('GET', '/views/' + form.id), '读表单分享状态');
    if (sharedView.shareToken !== token) throw new Error('表单分享状态与生成的链接不一致：' + JSON.stringify(sharedView));
    console.log('✅ 表单分享：搭建器生成后立即显示已生成链接，服务端状态一致');

    // 匿名访客（新上下文，没有 Cookie）
    const ctx = await cdpRef.send('Target.createBrowserContext', {});
    const target = await cdpRef.send('Target.createTarget', { url: 'about:blank', browserContextId: ctx.browserContextId });
    const session = await cdpRef.send('Target.attachToTarget', { targetId: target.targetId, flatten: true });
    const visitor = makePage((m, q) => cdpRef.send(m, q, session.sessionId));
    await visitor.init();
    try {
      await visitor.go('/f/' + token);
      await visitor.waitFor(sel('[data-public-form] [data-form-logo]') + ' && ' + sel('[data-public-form] [data-form-banner]'), 20000);
      await visitor.waitFor('(() => { const r = ' + ratios + '; return r.logo !== null && r.banner !== null; })()', 15000);
      const publicRatios = await visitor.evaluate(ratios);
      if (publicRatios.logo !== previewWide.logo || publicRatios.banner !== previewWide.banner) throw new Error('匿名页品牌图比例与预览不一致：' + JSON.stringify({ previewWide, publicRatios }));
      const logoUrl = await visitor.evaluate('document.querySelector("[data-form-logo]").getAttribute("src")');
      if (!logoUrl.startsWith('/api/v1/public/forms/' + token + '/assets/logo/')) throw new Error('匿名页 logo 地址不对：' + logoUrl);
      const anonymous = await nodeFetch(BASE + logoUrl);
      if (anonymous.status !== 200 || !(anonymous.headers.get('content-type') ?? '').startsWith('image/png')) throw new Error('匿名取品牌图失败：' + anonymous.status);
      // 不带 Cookie、换了 token 也不行；换槽位也不行
      const wrongSlot = await nodeFetch(BASE + logoUrl.replace('/assets/logo/', '/assets/banner/'));
      if (wrongSlot.status !== 404) throw new Error('槽位不对也取到了：' + wrongSlot.status);
      console.log('✅ 匿名页：品牌图经表单 token 的公开端点取到，比例与预览一致');

      // 375px 匿名页：不横向溢出，品牌图比例与桌面预览一致
      await cdpRef.send('Emulation.setDeviceMetricsOverride', { width: 375, height: 740, deviceScaleFactor: 1, mobile: true }, session.sessionId);
      await sleep(300);
      const narrow = await visitor.evaluate('document.documentElement.scrollWidth <= window.innerWidth + 1');
      if (!narrow) throw new Error('375px 下匿名页横向溢出');
      const narrowRatios = await visitor.evaluate(ratios);
      if (narrowRatios.logo !== previewWide.logo || narrowRatios.banner !== previewWide.banner) throw new Error('375px 下匿名页品牌图比例与预览不一致：' + JSON.stringify({ previewWide, narrowRatios }));
      console.log('✅ 匿名页 375px：logo ' + narrowRatios.logo + '、横幅 ' + narrowRatios.banner + ' 比例与预览一致');
      await cdpRef.send('Emulation.clearDeviceMetricsOverride', {}, session.sessionId);

      // 提交 → 成功页：目标域 + 倒计时 → 取消 → 还能再填
      const visitorType = async (js, text) => {
        await visitor.click(js);
        await sleep(200);
        await visitor.evaluate('(() => { const el = ' + js + '; if (el !== document.activeElement) el.focus(); el.select(); return true; })()');
        await sleep(100);
        await visitor.insertText(text);
      };
      await visitorType(sel('#pub-' + F['姓名']), '小张');
      await visitorType(sel('#pub-' + F['邮箱']), 'guest-' + stamp + '@example.test');
      await visitor.click('[...document.querySelectorAll("[data-form-shell=public] button")].find((b) => b.textContent.replace(/\\s/g, "") === "提交")');
      await visitor.waitFor(sel('[data-form-success] [data-form-redirect]'), 20000);
      const redirect = await visitor.evaluate('(() => { const d = document.querySelector("[data-form-redirect]"); return { host: d.getAttribute("data-form-redirect-host"), count: Number(document.querySelector("[data-form-redirect-countdown]").textContent.trim()), again: !!document.querySelector("[data-form-again]"), receipt: !!document.querySelector("[data-form-receipt-note]") }; })()');
      if (redirect.host !== '本站' || !(redirect.count > 0) || redirect.again || !redirect.receipt) throw new Error('成功页跳转块不对：' + JSON.stringify(redirect));
      await visitor.click(sel('[data-form-redirect-cancel]'));
      await visitor.waitFor(sel('[data-form-again]'), 10000);
      if (await visitor.evaluate('!!document.querySelector("[data-form-redirect]")')) throw new Error('取消后还在倒计时');
      await visitor.click(sel('[data-form-again]'));
      await visitor.waitFor(sel('[data-form-shell=public]'), 10000);
      if (await visitor.evaluate('location.pathname !== "/f/' + token + '"')) throw new Error('取消跳转后离开了表单页');
      console.log('✅ 成功页：显示目标域与倒计时，取消后按 submitAnother 可以再填一份');

      // 停收：页面显示已停收，接口提交 403，没有任何跳转
      await patchForm({ closed: true });
      await visitor.go('/f/' + token);
      await visitor.waitFor(bodyHas('已停收'), 20000);
      if (await visitor.evaluate('!!document.querySelector("[data-form-redirect]") || !!document.querySelector("[data-form-success]")')) throw new Error('停收页出现了跳转或成功块');
      const closed = await apiWith('', 'POST', '/public/forms/' + token + '/submit', { data: { [F['姓名']]: '甲' } });
      if (closed.status !== 403) throw new Error('停收后提交应 403：' + closed.status + ' ' + JSON.stringify(closed.json));
      // 撤掉品牌图：旧地址 404（表单仍能打开）
      await patchForm({ logoAssetId: null });
      const old = await nodeFetch(BASE + logoUrl);
      if (old.status !== 404) throw new Error('撤掉 logo 后旧地址还能取到：' + old.status);
      const still = await nodeFetch(BASE + '/api/v1/public/forms/' + token);
      if (still.status !== 200) throw new Error('撤图后表单打不开：' + still.status);
      // 撤销分享：表单与横幅都 404
      const bannerUrl = await visitor.evaluate('document.querySelector("[data-form-banner]")?.getAttribute("src") ?? ""');
      const revoked = await api('DELETE', '/views/' + form.id + '/share');
      if (revoked.status !== 204) throw new Error('撤销分享失败：' + revoked.status);
      if ((await nodeFetch(BASE + '/api/v1/public/forms/' + token)).status !== 404) throw new Error('撤销后表单还能打开');
      if (bannerUrl && (await nodeFetch(BASE + bannerUrl)).status !== 404) throw new Error('撤销后横幅还能取到');
      console.log('✅ 停收后提交 403 且不跳转；撤掉品牌图 / 撤销分享后旧地址 404');
    } finally {
      await cdpRef.send('Target.disposeBrowserContext', { browserContextId: ctx.browserContextId }).catch(() => {});
    }
  } finally {
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};

// X1 日历导出 .ics（设计 docs/实施方案/11 #x1；合同 API-M5 §2.3）。MT_E2E_X1_ONLY=1 只跑这一段。
// 日历视图工具栏「导出」→ iCalendar → 默认当前可见段、就地改区间 → 下载 → Node 侧按 RFC 5545 读回校验
// → 再导一次 UID 不变 → 带时间视图转 UTC → 非日历视图没有这个入口、接口被拒 → 任务页按事件计。
const parseIcs = (text) => {
  const bare = text.replace(/\r\n/g, '');
  if (!text.endsWith('\r\n') || bare.includes('\n') || bare.includes('\r')) throw new Error('.ics 行尾不是 CRLF');
  const physical = text.slice(0, -2).split('\r\n');
  for (const line of physical) if (Buffer.byteLength(line, 'utf8') > 75) throw new Error('.ics 有超过 75 octets 的行：' + line.slice(0, 40));
  const logical = [];
  for (const line of physical) {
    if (line.startsWith(' ') || line.startsWith('\t')) logical[logical.length - 1] += line.slice(1);
    else logical.push(line);
  }
  const unescapeIcs = (v) => v.replace(/\\(.)/g, (_m, c) => (c === 'n' || c === 'N' ? '\n' : c));
  const events = [];
  let cur = null;
  const top = {};
  for (const line of logical) {
    const i = line.indexOf(':');
    const name = line.slice(0, i).split(';')[0];
    const value = unescapeIcs(line.slice(i + 1));
    if (name === 'BEGIN' && value === 'VEVENT') cur = {};
    else if (name === 'END' && value === 'VEVENT') { events.push(cur); cur = null; }
    else if (cur) cur[name] = value;
    else top[name] = value;
  }
  return { top, events };
};
const runIcsExportSmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const exportViaApi = async (viewId, body) => {
    const res = await nodeFetch(BASE + '/api/v1/views/' + viewId + '/export', {
      method: 'POST', headers: { cookie, origin: BASE, 'content-type': 'application/json' }, body: JSON.stringify(body),
    });
    return { status: res.status, text: await res.text(), headers: res.headers };
  };
  const base = must(await api('POST', '/bases', { name: 'X1 日历导出 ' + stamp }), '建 Base');
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', {
      name: '日程', primaryFieldName: '标题',
      fields: [{ name: '开始日', type: 'date' }, { name: '结束日', type: 'date' }, { name: '开始时间', type: 'dateTime' }],
    }), '建表');
    const F = Object.fromEntries(table.fields.map((f) => [f.name, f.id]));
    const cal = must(await api('POST', '/tables/' + table.id + '/views', { type: 'calendar', name: '日程日历', config: { startFieldId: F['开始日'], endFieldId: F['结束日'], displayFieldId: null } }), '建日历视图');
    const calTime = must(await api('POST', '/tables/' + table.id + '/views', { type: 'calendar', name: '时间日历', config: { startFieldId: F['开始时间'], endFieldId: null, displayFieldId: null } }), '建时间日历视图');
    const grid = must(await api('POST', '/tables/' + table.id + '/views', { type: 'grid', name: '表格' }), '建表格视图');
    const longTitle = '季度复盘'.repeat(60);
    const samples = [
      { 标题: '全天事件', 开始日: '2026-12-31' },
      { 标题: '跨年事件, 含逗号; 分号\n换行', 开始日: '2026-12-30', 结束日: '2027-01-03' },
      { 标题: longTitle, 开始日: '2026-12-20' },
      { 标题: '', 开始日: '2026-12-30' },
      { 标题: '明年', 开始日: '2027-02-05' },
      { 标题: '上午九点', 开始时间: '2026-12-31T01:00:00.000Z' },
    ];
    const inserted = [];
    for (const row of samples) inserted.push(must(await api('POST', '/tables/' + table.id + '/records', { data: Object.fromEntries(Object.entries(row).map(([k, v]) => [F[k], v])) }), '建记录'));

    // 界面：日历视图工具栏 → 导出 → iCalendar；默认区间 = 当前可见段；就地改成 2026-12-01 ~ 2027-01-31
    rmSync(DL, { recursive: true, force: true });
    mkdirSync(DL, { recursive: true });
    await send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: DL });
    await go('/bases/' + base.id + '/' + table.id + '/' + cal.id);
    await waitFor(sel('[data-calendar] [data-cal-day]'), 20000);
    await waitFor(sel('[data-cal-day="2026-12-31"] [data-cal-event]'), 20000);
    const days = await evaluate('[...document.querySelectorAll("[data-cal-day]")].map((e) => e.getAttribute("data-cal-day"))');
    await click(byText('button', '导出'));
    await waitFor(sel('[data-export-panel]'), 8000);
    await evaluate('[...document.querySelectorAll("[data-export-panel] .ant-radio-wrapper")].find((e) => e.textContent.includes("iCalendar")).click(); true');
    await waitFor(sel('[data-export-from]') + ' && !document.querySelector("[data-export-panel]").textContent.includes("导出哪些字段")', 8000);
    const defaults = await evaluate('({ from: document.querySelector("[data-export-from]").value, to: document.querySelector("[data-export-to]").value })');
    if (defaults.from !== days[0] || defaults.to !== days[days.length - 1]) throw new Error('默认区间不是当前可见段：' + JSON.stringify({ defaults, first: days[0], last: days[days.length - 1] }));
    const setDate = (key, value) => evaluate('(() => { const el = document.querySelector("[data-export-' + key + ']"); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(el, ' + JSON.stringify(value) + '); el.dispatchEvent(new Event("input", { bubbles: true })); el.dispatchEvent(new Event("change", { bubbles: true })); return el.value; })()');
    if ((await setDate('from', '2026-12-01')) !== '2026-12-01' || (await setDate('to', '2027-01-31')) !== '2027-01-31') throw new Error('区间没改进去');
    // 结束早于开始：就地提示、不发请求、面板不关
    await setDate('to', '2026-11-30');
    await click(sel('[data-export-run]'));
    await waitFor(bodyHas('开始日期不能晚于结束日期'), 5000);
    if (!(await evaluate('!!document.querySelector("[data-export-panel]")'))) throw new Error('区间不合法时面板不该关');
    await setDate('to', '2027-01-31');
    await click(sel('[data-export-run]'));
    const file = await waitDownload([], '.ics');
    if (!file.endsWith('.ics')) throw new Error('下载的不是 .ics：' + file);
    await waitFor(bodyHas('已导出 3 个事件，跳过 1 条（标题不可见或为空）'), 8000);
    const text = readFileSync(file, 'utf8');
    const parsed = parseIcs(text);
    if (parsed.top.BEGIN !== 'VCALENDAR' || parsed.top.VERSION !== '2.0' || parsed.top['X-WR-CALNAME'] !== '日程日历' || 'METHOD' in parsed.top) throw new Error('VCALENDAR 头不对：' + JSON.stringify(parsed.top));
    const titles = parsed.events.map((e) => e.SUMMARY).sort();
    const expected = ['全天事件', '跨年事件, 含逗号; 分号\n换行', longTitle].sort();
    if (JSON.stringify(titles) !== JSON.stringify(expected)) throw new Error('导出的事件标题不对：' + JSON.stringify(titles));
    const allday = parsed.events.find((e) => e.SUMMARY === '全天事件');
    if (allday.DTSTART !== '20261231' || allday.DTEND !== '20270101' || allday.UID !== inserted[0].id + '@mtable') throw new Error('全天事件排他边界 / UID 不对：' + JSON.stringify(allday));
    if (!/^\d{8}T\d{6}Z$/.test(allday.DTSTAMP)) throw new Error('DTSTAMP 不是 UTC：' + allday.DTSTAMP);
    console.log('✅ 日历工具栏导出 .ics：默认可见段、就地改区间、下载文件读回中文 / 逗号 / 分号 / 换行 / 折行长标题、全天 DTEND 次日、提示跳过条数');

    // 再导一次：UID 稳定；响应头与 MIME；任务行带 range / skipped
    const again = await exportViaApi(cal.id, { format: 'ics', from: '2026-12-01', to: '2027-01-31' });
    if (again.status !== 200 || (again.headers.get('content-type') ?? '') !== 'text/calendar; charset=utf-8' || again.headers.get('x-export-rows') !== '3' || again.headers.get('x-export-skipped') !== '1' || !(again.headers.get('content-disposition') ?? '').includes('.ics')) throw new Error('接口导出 .ics 的响应不对：' + again.status + ' ' + JSON.stringify(Object.fromEntries(again.headers)));
    const againParsed = parseIcs(again.text);
    if (JSON.stringify(againParsed.events.map((e) => e.UID).sort()) !== JSON.stringify(parsed.events.map((e) => e.UID).sort())) throw new Error('重复导出 UID 变了');
    const job = again.headers.get('x-export-job');
    const jobJson = (await api('GET', '/exports/' + job)).json;
    if (jobJson.format !== 'ics' || jobJson.rows !== 3 || jobJson.skipped?.noTitle !== 1 || jobJson.range?.from !== '2026-12-01') throw new Error('任务行不对：' + JSON.stringify(jobJson));
    // 带时间视图：上海上午 9 点 → 01:00Z，没有结束没有 DTEND
    const timed = await exportViaApi(calTime.id, { format: 'ics', from: '2026-12-01', to: '2027-01-31' });
    const timedParsed = parseIcs(timed.text);
    if (timed.status !== 200 || timedParsed.events.length !== 1 || timedParsed.events[0].DTSTART !== '20261231T010000Z' || 'DTEND' in timedParsed.events[0] || timedParsed.top['X-WR-CALNAME'] !== '时间日历') throw new Error('带时间事件不对：' + JSON.stringify(timedParsed.events));
    // 空日历导出 0 个事件；非日历视图被拒；区间颠倒被拒
    const empty = await exportViaApi(cal.id, { format: 'ics', from: '2030-01-01', to: '2030-01-31' });
    if (empty.status !== 200 || empty.headers.get('x-export-rows') !== '0' || parseIcs(empty.text).events.length !== 0) throw new Error('空日历应导出 0 个事件：' + empty.status);
    const refused = await nodeFetch(BASE + '/api/v1/views/' + grid.id + '/export', { method: 'POST', headers: { cookie, origin: BASE, 'content-type': 'application/json' }, body: JSON.stringify({ format: 'ics', from: '2026-12-01', to: '2026-12-31' }) });
    const refusedJson = await refused.json();
    if (refused.status !== 400 || refusedJson.error?.code !== 'VALIDATION_FAILED' || !refusedJson.error?.message?.includes('只有日历视图能导出 .ics')) throw new Error('非日历视图请求 .ics 没被拒：' + refused.status + ' ' + JSON.stringify(refusedJson));
    const reversed = await nodeFetch(BASE + '/api/v1/views/' + cal.id + '/export', { method: 'POST', headers: { cookie, origin: BASE, 'content-type': 'application/json' }, body: JSON.stringify({ format: 'ics', from: '2026-12-31', to: '2026-12-01' }) });
    if (reversed.status !== 400 || (await reversed.json()).error?.details?.field !== 'to') throw new Error('区间颠倒应 400（field=to）：' + reversed.status);
    console.log('✅ 接口：重复导出 UID 稳定、MIME / 文件名 / X-Export-Rows / X-Export-Skipped、任务行 range / skipped、上海 9 点 → 01:00Z、空日历 0 个、非日历视图 400、区间颠倒 400');

    // 表格视图没有 .ics 入口；任务页按事件计并显示区间与跳过条数
    await go('/bases/' + base.id + '/' + table.id + '/' + grid.id);
    await waitFor(sel('[data-cell="' + inserted[0].id + ':' + F['标题'] + '"]'), 15000);
    await click(byText('button', '导出'));
    await waitFor(sel('[data-export-panel]'), 8000);
    if (await evaluate(sel('[data-export-panel]') + '.textContent.includes("iCalendar")')) throw new Error('表格视图不该有 .ics 入口');
    await press('Escape', 'Escape', 27);
    await go('/bases/' + base.id + '/settings/import-export');
    // 任务页里最新的 .ics 是刚才空日历那次；按文件名（表-视图）和条数定位到日程日历 3 个事件的那条
    const row = '[...document.querySelectorAll("[data-job]")].find((e) => (e.querySelector("[data-job-name]")?.textContent ?? "").includes("日程日历") && e.textContent.includes("3 个事件"))';
    await waitFor(row + ' && ' + row + '.textContent.includes("个事件") && ' + row + '.textContent.includes("跳过 1 条") && ' + row + '.textContent.includes("2026-12-01 ~ 2027-01-31")', 15000);
    rmSync(file, { force: true }); // 第一份已经校验过；目录清空，接下来出现的就是任务页下载的
    await evaluate(row + '.querySelector("[data-job-download]").click(); true');
    const redownloaded = await waitDownload([], '.ics');
    const redownloadedText = readFileSync(redownloaded, 'utf8');
    if (parseIcs(redownloadedText).events.length !== 3) throw new Error('任务页重新下载的 .ics 不对：' + redownloaded + ' ' + JSON.stringify(redownloadedText.slice(0, 160)) + ' ' + readdirSync(DL).join('|'));
    console.log('✅ 表格视图无 .ics 入口；任务页显示区间 / 事件数 / 跳过条数并能重新下载');
  } finally {
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};

// V2 甘特依赖（设计 docs/实施方案/08 #v2；合同 API-M7 §1.7）。MT_E2E_V2_ONLY=1 只跑这一段。
// 建三条任务 + 本表多条单向关联「前置」→ 甘特工具栏把它设成前置字段 → 接口连成 甲→乙→丙，页面出两条线、
// 箭头贴在后继条形左缘（滚到不同位置量像素都贴合）→ 抽屉里给丙选前置时丙自己是禁选的，选甲成环被拒并恢复原选择 →
// 改日期制造冲突：条形红环 + 悬浮说明，日期不会被改 → 点线就地改缓冲出冲突、恢复默认消冲突 →
// 删掉一条前置后线消失、日期未动 → 整表依赖接口与页面一致。
const runGanttDependencySmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const base = must(await api('POST', '/bases', { name: 'V2 甘特依赖 ' + stamp }), '建 Base');
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', {
      name: '任务', primaryFieldName: '标题', fields: [{ name: '截止日', type: 'date' }],
    }), '建表');
    const due = table.fields.find((f) => f.name === '截止日').id;
    const pre = must(await api('POST', '/tables/' + table.id + '/fields', {
      name: '前置', type: 'link', options: { tableId: table.id, bidirectional: false },
    }), '建前置字段').id;
    const title = table.primaryFieldId;
    const add = async (name, day) => must(await api('POST', '/tables/' + table.id + '/records', { data: { [title]: name, [due]: day } }), '建记录 ' + name).id;
    // 28 条填充任务把甘特撑出垂直滚动条；丁把范围撑宽到能横向滚动
    for (let i = 0; i < 28; i += 1) await add('填充 ' + (i + 1), '2026-01-1' + (i % 10) + 'T00:00:00.000Z'.replace('T00:00:00.000Z', ''));
    const far = await add('丁', '2026-03-30');
    const a = await add('甲', '2026-01-05');
    const b = await add('乙', '2026-01-06');
    const c = await add('丙', '2026-01-07');
    const gantt = must(await api('POST', '/tables/' + table.id + '/views', { type: 'gantt', name: '甘特', config: { startFieldId: due, endFieldId: due } }), '建甘特视图');

    // 工具栏「前置」里选字段；此时还没有边，一条线都没有
    await go('/bases/' + base.id + '/' + table.id + '/' + gantt.id);
    await waitFor('document.querySelectorAll("[data-gantt-bar]").length === 32', 20000);
    await click(sel('[data-toolbar="predecessor"]'));
    await click(byText('[data-toolbar-options] button', '前置'));
    await waitFor(sel('[data-toolbar="predecessor"]') + '.textContent.includes("前置：前置")', 8000);
    await waitFor(sel('[data-gantt-lines]'), 8000);
    if ((await evaluate('document.querySelectorAll("[data-dep-line]").length')) !== 0) throw new Error('还没连边就出现了连线');

    // 接口连成 甲→乙→丙；页面通过实时总线刷新出两条线
    must(await api('PATCH', '/records/' + b, { data: { [pre]: [a] } }), '乙 的前置设为甲');
    must(await api('PATCH', '/records/' + c, { data: { [pre]: [b] } }), '丙 的前置设为乙');
    await waitFor('document.querySelectorAll("[data-dep-line]").length === 2', 20000);
    await waitFor(sel('[data-dep-line="' + a + '>' + b + '"]') + ' && ' + sel('[data-dep-line="' + b + '>' + c + '"]'), 10000);
    // 箭头尖（data-dep-tip）要贴在后继条形左缘的中点上
    const tipGap = (from, to) => evaluate('(() => { const tip = document.querySelector(' + JSON.stringify('[data-dep-tip="' + from + '>' + to + '"]') + ').getBoundingClientRect(); const bar = document.querySelector(' + JSON.stringify('[data-gantt-bar="' + to + '"]') + ').getBoundingClientRect(); return { dx: Math.abs(tip.left + tip.width / 2 - bar.left), dy: Math.abs(tip.top + tip.height / 2 - (bar.top + bar.height / 2)) }; })()');
    const assertAttached = async (what) => {
      for (const [from, to] of [[a, b], [b, c]]) {
        const gap = await tipGap(from, to);
        if (gap.dx > 1.5 || gap.dy > 1.5) throw new Error(what + '：线头没有贴住条形 ' + JSON.stringify(gap));
      }
    };
    await assertAttached('初始位置');
    // 上下 + 左右都滚一段：线画在内容坐标系里，跟着内容走，依然贴合
    await evaluate('(() => { const sc = document.querySelector("[data-gantt-scroll]"); sc.scrollLeft = Math.min(300, sc.scrollWidth - sc.clientWidth); sc.scrollTop = Math.min(400, sc.scrollHeight - sc.clientHeight); return [sc.scrollLeft, sc.scrollTop]; })()');
    await sleep(300);
    await assertAttached('滚动后');
    const scrolled = await evaluate('(() => { const sc = document.querySelector("[data-gantt-scroll]"); return [sc.scrollLeft, sc.scrollTop]; })()');
    if (scrolled[0] < 100 || scrolled[1] < 100) throw new Error('甘特没有滚起来：' + JSON.stringify(scrolled));
    console.log('✅ 甘特依赖：工具栏设前置字段，甲→乙→丙 两条线，初始 / 滚动后箭头尖都贴在后继条形左缘（像素差 ≤ 1.5）');

    // 抽屉：给甲选前置，甲自己是禁选的；选丙会成环（甲→乙→丙→甲）→ 被拒并恢复原选择
    await click(sel('[data-gantt-row="' + a + '"] > button'));
    await waitFor(sel('[data-record-drawer] [data-field="' + pre + '"] .ant-select'), 10000);
    await click(sel('[data-record-drawer] [data-field="' + pre + '"] .ant-select'));
    await waitFor(sel('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option'), 8000);
    const options = await evaluate('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].map((e) => ({ t: e.textContent.trim(), disabled: e.classList.contains("ant-select-item-option-disabled") }))');
    const self = options.find((o) => o.t === '甲');
    if (!self?.disabled) throw new Error('前置下拉里自己（甲）应该是禁选的：' + JSON.stringify(options.slice(0, 6)));
    if (options.find((o) => o.t === '丙')?.disabled) throw new Error('丙不该被禁选');
    await click(byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', '丙'));
    await click(byText('[data-record-drawer] button', '保存'));
    await waitFor('[...document.querySelectorAll(".ant-message-error")].some((e) => e.textContent.includes("会形成循环依赖：甲 → 乙 → 丙 → 甲") && e.textContent.includes("已恢复原来的选择"))', 10000);
    // 草稿里这个字段已经退回原值：下拉里只剩原来的（空）
    await waitFor('document.querySelectorAll(' + JSON.stringify('[data-record-drawer] [data-field="' + pre + '"] .ant-select-selection-item') + ').length === 0', 8000);
    await closeDrawer();
    const afterCycle = must(await api('GET', '/records/' + a), '读甲');
    if ((afterCycle.data[pre] ?? null) !== null) throw new Error('成环被拒后甲的前置变了：' + JSON.stringify(afterCycle.data[pre]));
    if ((await evaluate('document.querySelectorAll("[data-dep-line]").length')) !== 2) throw new Error('被拒的边画出来了');
    console.log('✅ 抽屉：前置多选里自己是禁选项；给甲选丙成环被拒（提示点名环上记录），甲的前置恢复为空，页面线数不变');

    // 改日期制造冲突：乙改到 1/4（早于甲的结束 1/5）→ 红环 + 说明；日期不会被自动改
    must(await api('PATCH', '/records/' + b, { data: { [due]: '2026-01-04' } }), '乙 改到 1/4');
    await waitFor(sel('[data-gantt-conflict-count]') + ' && ' + sel('[data-gantt-bar="' + b + '"][data-gantt-conflict="1"]'), 20000);
    const barTitle = await evaluate(sel('[data-gantt-bar="' + b + '"]') + '.title');
    if (!barTitle.includes('最早 2026-01-05') || !barTitle.includes('实际 2026-01-04') || !barTitle.includes('不会自动改期')) throw new Error('冲突说明不对：' + barTitle);
    const stillMoved = must(await api('GET', '/records/' + b), '读乙');
    if (stillMoved.data[due] !== '2026-01-04') throw new Error('冲突被自动改期了：' + stillMoved.data[due]);
    // 点线就地改缓冲：甲→乙 缓冲 3 天（先把乙日期改回去，再看缓冲造成的冲突）
    must(await api('PATCH', '/records/' + b, { data: { [due]: '2026-01-06' } }), '乙 改回 1/6');
    // 刷新依赖时连线和冲突提示都会暂时消失。等目标线恢复且不再冲突，在同一帧点击命中路径。
    const hit = sel('[data-dep-hit="' + a + '>' + b + '"]');
    await waitFor(`(() => {
      const line = ${hit};
      if (!line || document.querySelector("[data-gantt-conflict-count]")) return false;
      line.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, view: window }));
      return true;
    })()`, 20000);
    await waitFor(sel('[data-dep-editor]'), 8000);
    await typeIntoInput(sel('[data-dep-lag] input'), '3');
    await press('Enter', 'Enter', 13);
    await waitFor(sel('[data-dep-conflict]') + ' && ' + sel('[data-gantt-conflict-count]'), 10000);
    const editorText = await evaluate(sel('[data-dep-editor]') + '.textContent');
    if (!editorText.includes('最早 2026-01-08') || !editorText.includes('实际 2026-01-06')) throw new Error('就地编辑面板的冲突说明不对：' + editorText);
    const edgeNow = must(await api('POST', '/views/' + gantt.id + '/dependencies', {}), '整表依赖');
    const edited = edgeNow.dependencies.find((d) => d.fromRecordId === a && d.toRecordId === b);
    if (edited?.kind !== 'FS' || edited?.lagDays !== 3) throw new Error('缓冲没落到边属性上：' + JSON.stringify(edited));
    // 恢复默认：冲突消失
    await click(sel('[data-dep-reset]'));
    await waitFor(`${hit} && !document.querySelector("[data-gantt-conflict-count]") && !document.querySelector("[data-dep-conflict]")`, 10000);
    await press('Escape', 'Escape', 27);
    await waitFor('!document.querySelector("[data-dep-editor]")', 5000);
    console.log('✅ 冲突只提示不改期（红环 + 悬浮说明，日期保持 1/4）；点线把缓冲改成 3 天出冲突、恢复默认后消失');

    // 删掉一条前置：线消失，乙的日期没动
    must(await api('PATCH', '/records/' + b, { data: { [pre]: [] } }), '乙 删前置');
        await waitFor('document.querySelectorAll("[data-dep-line]").length === 1 && !document.querySelector(' + JSON.stringify('[data-dep-line="' + a + '>' + b + '"]') + ')', 20000);
    const untouched = must(await api('GET', '/records/' + b), '读乙');
    if (untouched.data[due] !== '2026-01-06') throw new Error('删前置把日期改了：' + untouched.data[due]);
    const whole = must(await api('POST', '/views/' + gantt.id + '/dependencies', {}), '整表依赖');
    if (whole.dependencies.length !== 1 || whole.dependencies[0].fromRecordId !== b || whole.dependencies[0].toRecordId !== c || whole.fieldId !== pre || whole.conflicts.length !== 0) throw new Error('整表依赖接口与页面不一致：' + JSON.stringify(whole));
    console.log('✅ 删除乙的前置后 甲→乙 消失、乙日期未动；整表依赖接口只剩 乙→丙');
  } finally {
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};

// V3 视图复制（设计 docs/实施方案/07 #v3；合同 API-M2 §2.1.1）。MT_E2E_V3_ONLY=1 只跑这一段。
// 一张表建齐网格 / 看板 / 日历 / 甘特 / 表单（表单已分享，带跳转与回执）→ 每类视图都从视图菜单「复制视图…」复制一次：
// 弹窗默认名「xxx 副本」、按类型列出可勾选维度，提交后立即切到副本；刷新后五类副本都能打开。
// 接口复核：只勾筛选与列宽 → 其它回默认；全维度 → 配置相同；表单副本无 token / 跳转 / 回执；记录数不变；
// 改副本不影响源；非法维度 400；匿名 401、可见但无编辑权限的 viewer 403；A3 隐藏视图另按 404；删掉源后 404。
const runViewDuplicateSmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const same = (a, b, what) => {
    if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(what + '不一致：' + JSON.stringify(a) + ' vs ' + JSON.stringify(b));
  };
  const base = must(await api('POST', '/bases', { name: 'V3 视图复制 ' + stamp }), '建 Base');
  let member = null;
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', {
      name: '报名', primaryFieldName: '姓名',
      fields: [
        { name: '邮箱', type: 'singleLineText', options: { format: 'email' } },
        { name: '状态', type: 'singleSelect', options: { choices: [{ name: '待审' }, { name: '通过' }] } },
        { name: '金额', type: 'number' },
        { name: '截止日', type: 'date' },
        { name: '结束日', type: 'date' },
      ],
    }), '建表');
    const F = Object.fromEntries(table.fields.map((f) => [f.name, f]));
    const status = F['状态'];
    const pending = status.options.choices.find((c) => c.name === '待审').id;
    const passed = status.options.choices.find((c) => c.name === '通过').id;
    const day = (n) => new Date(Date.now() + n * 86400000).toISOString().slice(0, 10);
    must(await api('POST', '/tables/' + table.id + '/records/bulk', { inserts: [
      { data: { [F['姓名'].id]: '甲', [F['邮箱'].id]: 'a@mtable.test', [status.id]: pending, [F['金额'].id]: 10, [F['截止日'].id]: day(1), [F['结束日'].id]: day(4) } },
      { data: { [F['姓名'].id]: '乙', [F['邮箱'].id]: 'b@mtable.test', [status.id]: passed, [F['金额'].id]: 20, [F['截止日'].id]: day(2), [F['结束日'].id]: day(5) } },
      { data: { [F['姓名'].id]: '丙', [F['邮箱'].id]: 'c@mtable.test', [status.id]: pending, [F['金额'].id]: 5, [F['截止日'].id]: day(3), [F['结束日'].id]: day(6) } },
    ] }), '写记录', [200, 201]);
    const grid = table.views[0];
    const gridCfg = {
      filter: { conj: 'and', children: [{ fieldId: status.id, op: 'eq', value: pending }] },
      sort: [{ fieldId: F['金额'].id, direction: 'desc' }],
      columnWidth: { [F['金额'].id]: 240 }, rowHeight: 56, hiddenFieldIds: [F['邮箱'].id],
      fieldOrder: [F['金额'].id, F['截止日'].id, status.id, F['邮箱'].id, F['姓名'].id],
      groupFieldId: status.id, summaries: { [F['金额'].id]: 'sum' },
    };
    must(await api('PATCH', '/views/' + grid.id, { config: gridCfg }), '配网格');
    // 服务端 normalize 会把隐藏字段从 fieldOrder 里摘掉，比对以读回来的源为准
    const gridSource = must(await api('GET', '/views/' + grid.id), '读源网格');
    for (const key of Object.keys(gridCfg)) if (key !== 'fieldOrder') same(gridSource.config[key], gridCfg[key], '源网格 ' + key);
    const kanban = must(await api('POST', '/tables/' + table.id + '/views', {
      type: 'kanban', name: '看板', config: { groupFieldId: status.id, cardFieldIds: [F['金额'].id], stackFieldId: F['金额'].id, stackFn: 'sum', hideEmptyStacks: true },
    }), '建看板');
    const calendar = must(await api('POST', '/tables/' + table.id + '/views', {
      type: 'calendar', name: '日历', config: { startFieldId: F['截止日'].id, endFieldId: F['截止日'].id, titleFieldIds: [F['姓名'].id, F['金额'].id], titleSeparator: ' · ' },
    }), '建日历');
    const gantt = must(await api('POST', '/tables/' + table.id + '/views', {
      // 起止各一字段，三天跨度一定盖到工作日（只看工作日时落在周末的单日条形没有列可画）
      type: 'gantt', name: '甘特', config: { startFieldId: F['截止日'].id, endFieldId: F['结束日'].id, includeWeekends: false },
    }), '建甘特');
    // 回执字段必须先放进表单（X2）：布局里显式列三个字段
    const formCfg = { title: '报名表单', successMessage: '收到', submitAnother: true, redirectUrl: '/thanks', receiptEmailFieldId: F['邮箱'].id, fields: [{ fieldId: F['姓名'].id }, { fieldId: F['邮箱'].id, required: true }, { fieldId: F['金额'].id }] };
    const form = must(await api('POST', '/tables/' + table.id + '/views', { type: 'form', name: '报名表', config: { form: formCfg } }), '建表单');
    const shareToken = must(await api('POST', '/views/' + form.id + '/share'), '分享表单').token;
    // 记录数走没有筛选的看板视图（网格自带「状态 = 待审」筛选，只剩 2 条）
    const count = async () => must(await api('POST', '/views/' + kanban.id + '/records/search', { limit: 1 }), '查记录数').page.total;
    if ((await count()) !== 3) throw new Error('记录数不对');

    // 页面：每类视图都从菜单复制一次。弹窗默认名「xxx 副本」、维度按类型给出；提交后立即切到副本
    const dupViaUi = async (view, { rename, uncheck, check } = {}) => {
      await go('/bases/' + base.id + '/' + table.id + '/' + view.id);
      const tab = 'document.querySelector("[data-view-id=\'' + view.id + '\']")';
      await waitFor(tab, 20000);
      await click(tab + '.querySelector("button[aria-label]")');
      await click(byText('.ant-dropdown-menu-item', '复制视图'));
      await waitFor('document.querySelector("[data-duplicate-view] [data-duplicate-name]")', 10000);
      const def = await evaluate('document.querySelector("[data-duplicate-name]").value');
      if (def !== view.name + ' 副本') throw new Error('默认副本名不对：' + def);
      const parts = await evaluate('[...document.querySelectorAll("[data-duplicate-part]")].map((e) => e.getAttribute("data-duplicate-part"))');
      if (check) check(parts);
      if (uncheck) await click(byText('.ant-modal .ant-checkbox-wrapper', uncheck));
      if (rename) await typeIntoInput(sel('[data-duplicate-name]'), rename);
      const tabsBefore = await evaluate('document.querySelectorAll("[data-view-tabs] [data-view-id]").length');
      await click(sel('.ant-modal .ant-btn-primary'));
      await noModal();
      await waitFor('(() => { const a = document.querySelector("[data-view-tabs] [data-active]"); return document.querySelectorAll("[data-view-tabs] [data-view-id]").length === ' + (tabsBefore + 1) + ' && a && a.getAttribute("data-view-id") !== ' + JSON.stringify(view.id) + '; })()', 15000);
      const copyId = await evaluate('document.querySelector("[data-view-tabs] [data-active]").getAttribute("data-view-id")');
      return must(await api('GET', '/views/' + copyId), '读副本');
    };
    const expectParts = (want) => (parts) => {
      if (JSON.stringify(parts) !== JSON.stringify(want)) throw new Error('可勾选的维度不对：' + JSON.stringify(parts) + '，应为 ' + JSON.stringify(want));
    };

    // 网格：8 个维度默认全选；取消「筛选」后其它照搬，筛选回空
    const gridCopy = await dupViaUi(grid, {
      rename: '网格副本', uncheck: '筛选',
      check: expectParts(['fieldVisibility', 'fieldOrder', 'columnWidth', 'rowHeight', 'filter', 'grouping', 'sort', 'summaries']),
    });
    if (gridCopy.name !== '网格副本' || gridCopy.tableId !== table.id || gridCopy.type !== 'grid' || gridCopy.position <= grid.position) throw new Error('副本位置 / 名称不对：' + JSON.stringify(gridCopy));
    if ((gridCopy.config.filter ?? null) !== null) throw new Error('取消勾选的筛选被复制了：' + JSON.stringify(gridCopy.config.filter));
    for (const key of ['sort', 'columnWidth', 'rowHeight', 'hiddenFieldIds', 'fieldOrder', 'groupFieldId', 'summaries']) same(gridCopy.config[key], gridSource.config[key], '网格副本 ' + key);
    console.log('✅ 网格：菜单「复制视图…」弹窗默认名与 8 个维度，取消筛选后其余照搬，立即切到副本，源不变');

    // 看板：分组（分列 + 列底汇总 + 收起空列）与卡片字段成套复制
    const kanbanCopy = await dupViaUi(kanban, { check: expectParts(['filter', 'grouping', 'sort', 'typeSpecific']) });
    for (const key of ['groupFieldId', 'cardFieldIds', 'stackFieldId', 'stackFn', 'hideEmptyStacks']) same(kanbanCopy.config[key], kanban.config[key], '看板副本 ' + key);
    console.log('✅ 看板：分列、列底汇总、收起空列与卡片字段一起带过去');

    // 日历 / 甘特：起止字段、标题字段与分隔符、周末列
    const calendarCopy = await dupViaUi(calendar, { check: expectParts(['filter', 'sort', 'summaries', 'typeSpecific']) });
    for (const key of ['startFieldId', 'endFieldId', 'titleFieldIds', 'titleSeparator']) same(calendarCopy.config[key], calendar.config[key], '日历副本 ' + key);
    const ganttCopy = await dupViaUi(gantt, { check: expectParts(['filter', 'sort', 'typeSpecific']) });
    for (const key of ['startFieldId', 'endFieldId', 'includeWeekends']) same(ganttCopy.config[key], gantt.config[key], '甘特副本 ' + key);
    console.log('✅ 日历 / 甘特：起止字段、标题字段与分隔符、周末列照搬');

    // 表单：文案与布局复制，不带 token / 跳转 / 回执；源还在分享
    const formCopy = await dupViaUi(form, { check: expectParts(['filter', 'sort', 'typeSpecific']) });
    if (formCopy.shareToken ?? null) throw new Error('表单副本继承了分享 token');
    for (const key of ['title', 'successMessage', 'submitAnother', 'fields']) same(formCopy.config.form[key], form.config.form[key], '表单副本 form.' + key);
    if (formCopy.config.form.redirectUrl || formCopy.config.form.receiptEmailFieldId || (formCopy.config.form.notifyMemberIds ?? []).length) throw new Error('表单副本带了投递设置：' + JSON.stringify(formCopy.config.form));
    const formSource = must(await api('GET', '/views/' + form.id), '读源表单');
    if (formSource.shareToken !== shareToken || formSource.config.form.redirectUrl !== '/thanks' || formSource.config.form.receiptEmailFieldId !== F['邮箱'].id) throw new Error('源表单被改了：' + JSON.stringify(formSource));
    console.log('✅ 表单：文案与字段布局复制，副本没有 token / 跳转 / 回执，源仍在分享');

    // 刷新后五类副本都能打开
    const roots = {
      [gridCopy.id]: '[data-cell]', [kanbanCopy.id]: '[data-stack-list] [data-card]', [calendarCopy.id]: '[data-calendar] [data-cal-day]',
      [ganttCopy.id]: '[data-gantt-bar]', [formCopy.id]: '[data-form-preview]',
    };
    for (const [id, root] of Object.entries(roots)) {
      await go('/bases/' + base.id + '/' + table.id + '/' + id);
      await waitFor(sel(root), 20000);
      // 条形 / 卡片随事件分页陆续渲染，等到数齐再算
      if (id === ganttCopy.id) await waitFor('document.querySelectorAll("[data-gantt-bar]").length === 3', 20000);
      if (id === kanbanCopy.id) await waitFor('document.querySelectorAll("[data-stack-list] [data-card]").length === 3', 20000);
    }
    console.log('✅ 刷新后网格 / 看板 / 日历 / 甘特 / 表单副本都能打开');

    // 接口：只勾筛选与列宽 → 其它回默认；全维度 → 与源相同；不传 parts → 全默认
    const partial = must(await api('POST', '/views/' + grid.id + '/duplicate', { name: '部分副本', parts: ['filter', 'columnWidth'] }), '部分复制');
    same(partial.config.filter, gridCfg.filter, '部分副本 filter');
    same(partial.config.columnWidth, gridCfg.columnWidth, '部分副本 columnWidth');
    // 服务端省略为空的键（groupFieldId / summaries 等），统一按空判
    if ((partial.config.rowHeight ?? 36) !== 36 || (partial.config.hiddenFieldIds ?? []).length || (partial.config.sort ?? []).length || partial.config.groupFieldId != null || Object.keys(partial.config.summaries ?? {}).length) throw new Error('没勾的维度没回默认：' + JSON.stringify(partial.config));
    same(partial.config.fieldOrder, table.fields.map((f) => f.id), '部分副本 fieldOrder');
    const all = ['fieldVisibility', 'fieldOrder', 'columnWidth', 'rowHeight', 'filter', 'grouping', 'sort', 'summaries'];
    const full = must(await api('POST', '/views/' + grid.id + '/duplicate', { name: '完整副本', parts: [...all, 'filter'] }), '全维度复制');
    same(full.config, gridSource.config, '全维度副本 config');
    const plain = must(await api('POST', '/views/' + grid.id + '/duplicate', { name: '空白副本' }), '不带维度复制');
    if ((plain.config.filter ?? null) !== null || (plain.config.rowHeight ?? 36) !== 36 || Object.keys(plain.config.columnWidth ?? {}).length) throw new Error('不带维度的副本不是默认配置：' + JSON.stringify(plain.config));
    const detail = must(await api('GET', '/tables/' + table.id), '读表');
    const names = detail.views.map((v) => v.name);
    for (const want of ['网格副本', '看板 副本', '日历 副本', '甘特 副本', '报名表 副本', '部分副本', '完整副本', '空白副本']) {
      if (!names.includes(want)) throw new Error('表详情里没有副本 ' + want + '：' + JSON.stringify(names));
    }
    if ((await count()) !== 3) throw new Error('复制改了记录数');
    // 改副本不影响源
    must(await api('PATCH', '/views/' + formCopy.id, { name: '报名表 副本 2', config: { form: { title: '另一张' } } }), '改表单副本');
    const formSource2 = must(await api('GET', '/views/' + form.id), '再读源表单');
    if (formSource2.name !== '报名表' || formSource2.config.form.title !== '报名表单') throw new Error('改副本动了源：' + JSON.stringify(formSource2));
    console.log('✅ 接口：部分复制回默认、全维度相同、记录数不变、改副本不影响源、表详情列出全部副本');

    // 非法维度 / 未知维度 / 空名 → 400
    for (const [body, what] of [
      [{ name: 'x', parts: ['rowHeight'] }, '看板没有行高'],
      [{ name: 'x', parts: ['bogus'] }, '未知维度'],
      [{ name: '   ' }, '空名'],
    ]) {
      const bad = await api('POST', '/views/' + kanban.id + '/duplicate', body);
      if (bad.status !== 400 || bad.json?.error?.code !== 'VALIDATION_FAILED') throw new Error(what + '应当 400：' + bad.status + ' ' + JSON.stringify(bad.json));
    }
    // 无权限：匿名 401；viewer 能读不能复制（编辑器门 403；A3 上线后改 404）；删掉源后 404
    const anon = await apiWith('', 'POST', '/views/' + grid.id + '/duplicate', { name: 'x' });
    if (anon.status !== 401) throw new Error('匿名复制应当 401：' + anon.status);
    const invited = await api('POST', '/invites', { role: 'viewer' });
    const joined = await apiWith('', 'POST', '/public/invites/' + invited.json.url.split('/').pop() + '/accept', {
      name: '复制访客', email: 'v3-viewer-' + stamp + '@mtable.test', password: 'member-password-1',
    });
    member = joined.json.user.id;
    const viewerRead = await apiWith(joined.cookie, 'GET', '/views/' + grid.id);
    const viewerDup = await apiWith(joined.cookie, 'POST', '/views/' + grid.id + '/duplicate', { name: '访客副本' });
    if (viewerRead.status !== 200 || viewerDup.status !== 403) throw new Error('viewer 复制的结果不对：读 ' + viewerRead.status + ' / 复制 ' + viewerDup.status + ' ' + JSON.stringify(viewerDup.json));
    if ((await api('GET', '/tables/' + table.id)).json.views.some((v) => v.name === '访客副本')) throw new Error('被拒的复制却建出了视图');
    must(await api('DELETE', '/views/' + plain.id), '删空白副本', [204]);
    const gone = await api('POST', '/views/' + plain.id + '/duplicate', { name: 'x' });
    if (gone.status !== 404) throw new Error('删掉源后复制应当 404：' + gone.status);
    const missing = await api('POST', '/views/00000000-0000-0000-0000-000000000000/duplicate', { name: 'x' });
    if (missing.status !== 404) throw new Error('不存在的源应当 404：' + missing.status);
    console.log('✅ 拒绝路径：非法维度 / 未知维度 / 空名 400，匿名 401，viewer 读得到但复制 403（A3 后改 404），删掉源后 404');
  } finally {
    if (member) await api('DELETE', '/members/' + member).catch(() => {});
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};

// C1 撤销（设计 docs/实施方案/12 #c1；合同 API-M1 §2.6）。MT_E2E_C1_ONLY=1 只跑这一段。
// 接口：登录会话的新增 / 修改 / 删除响应带 X-MT-Transaction-Id（204 也带）→ 连续两次撤销版本递增（3→4→5）→
// 重复请求返回原结果不再改 → 删除 204 也带、撤销恢复 → 改过之后撤销 409 且整批不回填。
// 页面：工具栏「撤销」提示栈顶动作；网格上 Ctrl+Z 撤销最近一次写入；新增草稿的输入框里 Ctrl+Z 是原生撤销、栈不动；
// 第二个标签页不串栈；退出账号清栈。
const runUndoSmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const get = async (id, what) => must(await api('GET', '/records/' + id), '读' + what);
  // HOME / LOGIN 在剧本主体里才声明（下面才到），这里自带一份
  const LOGIN = 'document.querySelector("[data-login-form]")';
  const HOME = bodyHas('新建数据空间');
  const base = must(await api('POST', '/bases', { name: 'C1 撤销 ' + stamp }), '建 Base');
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', { name: '任务', primaryFieldName: '标题', fields: [{ name: '备注', type: 'singleLineText' }] }), '建表');
    const title = table.primaryFieldId;
    const note = table.fields.find((f) => f.name === '备注').id;

    // ---------- 接口 ----------
    const r1 = await api('POST', '/tables/' + table.id + '/records', { data: { [title]: '甲' } });
    must(r1, '建甲');
    if (!r1.txn) throw new Error('新增响应没带 X-MT-Transaction-Id');
    const a = r1.json.id;
    const r2 = await api('PATCH', '/records/' + a, { data: { [note]: '改一' } });
    must(r2, '甲 第一次修改');
    const r3 = await api('PATCH', '/records/' + a, { data: { [note]: '改二' } });
    must(r3, '甲 第二次修改');
    if (!r2.txn || !r3.txn || r2.txn === r1.txn || r3.txn === r2.txn) throw new Error('每次写入应是不同的事务 id：' + JSON.stringify([r1.txn, r2.txn, r3.txn]));
    if (r3.json.version !== 3) throw new Error('两次修改后应是第 3 版：' + r3.json.version);
    // 连续两次撤销：3 → 4 → 5，值一路回到新增时的样子
    const u3 = must(await api('POST', '/transactions/' + r3.txn + '/undo'), '撤销第二次修改');
    if (u3.transactionId !== r3.txn || u3.records.length !== 1 || u3.records[0].op !== 'reverted' || u3.records[0].recordId !== a || u3.records[0].version !== 4) throw new Error('撤销第二次修改的结果不对：' + JSON.stringify(u3));
    let now = await get(a, '甲');
    if (now.version !== 4 || now.data[note] !== '改一') throw new Error('撤销后应是第 4 版、备注回到「改一」：' + JSON.stringify(now));
    const u2 = must(await api('POST', '/transactions/' + r2.txn + '/undo'), '撤销第一次修改');
    if (u2.records[0].version !== 5) throw new Error('第二次撤销应是第 5 版：' + JSON.stringify(u2));
    now = await get(a, '甲');
    if (now.version !== 5 || (now.data[note] ?? null) !== null) throw new Error('两次撤销后应是第 5 版、备注为空：' + JSON.stringify(now));
    // 重复请求：返回原结果，不再改记录（栈顶、栈底都一样）；不存在的事务 404
    const again = await api('POST', '/transactions/' + r2.txn + '/undo');
    if (again.status !== 200 || JSON.stringify(again.json) !== JSON.stringify(u2)) throw new Error('重复撤销应返回原结果：' + JSON.stringify(again.json));
    now = await get(a, '甲');
    if (now.version !== 5) throw new Error('重复撤销改了记录：' + now.version);
    const again3 = await api('POST', '/transactions/' + r3.txn + '/undo');
    if (JSON.stringify(again3.json) !== JSON.stringify(u3)) throw new Error('重复撤销（栈底）应返回原结果：' + JSON.stringify(again3.json));
    const missing = await api('POST', '/transactions/00000000-0000-4000-8000-000000000000/undo');
    if (missing.status !== 404 || missing.json?.error?.code !== 'UNDO_NOT_FOUND') throw new Error('不存在的事务应 404 UNDO_NOT_FOUND：' + missing.status + ' ' + JSON.stringify(missing.json));
    // 删除：204 也带事务 id（第 6 版）；撤销 → 恢复，第 7 版
    const del = await api('DELETE', '/records/' + a);
    if (del.status !== 204 || !del.txn) throw new Error('删除 204 没带 X-MT-Transaction-Id：' + del.status + ' ' + del.txn);
    if ((await api('GET', '/records/' + a)).status !== 404) throw new Error('删除后还能读到甲');
    const uDel = must(await api('POST', '/transactions/' + del.txn + '/undo'), '撤销删除');
    if (uDel.records[0].op !== 'restored' || uDel.records[0].version !== 7) throw new Error('撤销删除应恢复为第 7 版：' + JSON.stringify(uDel));
    now = await get(a, '甲');
    if (now.version !== 7 || now.data[title] !== '甲') throw new Error('恢复后的甲不对：' + JSON.stringify(now));
    // 撤销新增：第 8 版进回收站 → 读不到
    const uIns = must(await api('POST', '/transactions/' + r1.txn + '/undo'), '撤销新增');
    if (uIns.records[0].op !== 'removed') throw new Error('撤销新增应是 removed：' + JSON.stringify(uIns));
    if ((await api('GET', '/records/' + a)).status !== 404) throw new Error('撤销新增后还能读到甲');
    // 改过之后撤销 → 409 整批不回填（乙：新增 → 改一 → 改二；撤销「改一」时已是改二）
    const b1 = await api('POST', '/tables/' + table.id + '/records', { data: { [title]: '乙' } });
    const b = b1.json.id;
    const bp = await api('PATCH', '/records/' + b, { data: { [note]: '改一' } });
    must(await api('PATCH', '/records/' + b, { data: { [note]: '改二' } }), '乙 第二次修改');
    const conflict = await api('POST', '/transactions/' + bp.txn + '/undo');
    if (conflict.status !== 409 || conflict.json?.error?.code !== 'UNDO_CONFLICT' || conflict.json?.error?.details?.reason !== 'version_changed') throw new Error('改过之后撤销应 409 version_changed：' + conflict.status + ' ' + JSON.stringify(conflict.json));
    now = await get(b, '乙');
    if (now.version !== 3 || now.data[note] !== '改二') throw new Error('409 之后乙不该被动：' + JSON.stringify(now));
    // 空批量不签发事务 id
    const empty = await api('POST', '/tables/' + table.id + '/records/bulk', {});
    if (empty.status !== 200 || empty.txn) throw new Error('空批量不该带事务 id：' + JSON.stringify(empty));
    console.log('✅ 接口：写入响应带 X-MT-Transaction-Id（204 也带）；连续撤销 3→4→5；重复请求不二次修改；删除撤销恢复 v6；撤销新增进回收站；改过后撤销 409 整批不回填');

    // ---------- 页面 ----------
    const gridPath = '/bases/' + base.id + '/' + table.id + '/' + table.views[0].id;
    await go(gridPath);
    await waitFor(sel('[data-cell]'), 30000);
    // 前面「成员选择」那步在这个标签页里改过记录，栈里已有东西：清掉 sessionStorage 再进一次，从空栈开始
    await evaluate('Object.keys(sessionStorage).filter((k) => k.startsWith("mt.undo.")).forEach((k) => sessionStorage.removeItem(k))');
    await go(gridPath);
    await waitFor(sel('[data-cell]'), 30000);
    const undoBtn = sel('[data-undo]');
    const undoLabel = () => evaluate('(' + undoBtn + ').getAttribute("aria-label")');
    const findRow = async (name, what) => {
      const list = must(await api('POST', '/tables/' + table.id + '/records/search', { limit: 50 }), '查' + what).records;
      const row = list.find((r) => r.data[title] === name);
      if (!row) throw new Error('没查到' + what + '：' + JSON.stringify(list.map((r) => r.data[title])));
      return row;
    };
    // 这个标签页还没写过：空栈置灰
    if (!(await evaluate('(' + undoBtn + ').disabled'))) throw new Error('空栈时撤销按钮该置灰');
    if ((await undoLabel()) !== '撤销') throw new Error('空栈的提示不对：' + (await undoLabel()));
    // 新增一条：工具栏提示「撤销：新增记录」
    await fillNewDraft([[title, '丁']]);
    await waitFor('[...document.querySelectorAll("[data-cell]")].some((c) => c.textContent.trim() === "丁")', 15000);
    await waitFor('(' + undoBtn + ').getAttribute("aria-label") === "撤销：新增记录" && !(' + undoBtn + ').disabled', 8000);
    const ding = await findRow('丁', '丁');
    // 改一格：丁 的备注 = 戊 → 提示「撤销：修改记录」
    const cellOf = (r, f) => sel('[data-cell="' + r + ':' + f + '"]');
    await click(cellOf(ding.id, note));
    await sleep(200);
    if (!(await evaluate('Boolean(document.querySelector("[data-cell] input"))'))) await press('Enter', 'Enter', 13);
    await waitFor('document.querySelector("[data-cell] input")');
    await evaluate('document.querySelector("[data-cell] input").select()');
    await insertText('戊');
    await press('Enter', 'Enter', 13);
    await waitFor(cellOf(ding.id, note) + '.textContent.trim() === "戊"', 10000);
    await waitFor('(' + undoBtn + ').getAttribute("aria-label") === "撤销：修改记录"', 8000);
    console.log('✅ 页面：工具栏「撤销」随写入变可用，提示栈顶动作（新增记录 → 修改记录）');
    // 新增草稿的输入框里 Ctrl+Z：原生撤销（刚打的字没了），撤销栈不动、记录不动
    await click(byText('button', '新增记录'));
    await waitFor('document.querySelector("[data-grid-draft] [data-draft-field] input")');
    await typeIntoInput(sel('[data-grid-draft] [data-draft-field="' + title + '"] input'), 'abc');
    await press('z', 'KeyZ', 90, 2);
    await sleep(600);
    const draftValue = await evaluate(sel('[data-grid-draft] [data-draft-field="' + title + '"] input') + '.value');
    if (draftValue !== '') throw new Error('输入框里的 Ctrl+Z 应是原生撤销（刚输入的 abc 没了）：' + JSON.stringify(draftValue));
    if ((await undoLabel()) !== '撤销：修改记录') throw new Error('输入框里的 Ctrl+Z 不该动撤销栈');
    now = await get(ding.id, '丁');
    if (now.data[note] !== '戊' || now.version !== 2) throw new Error('输入框里的 Ctrl+Z 不该发撤销请求：' + JSON.stringify(now));
    await press('Escape', 'Escape', 27);
    await waitFor('!document.querySelector("[data-grid-draft]")', 5000);
    console.log('✅ 输入框：草稿里 Ctrl+Z 是原生撤销，撤销栈与记录都不动');
    // 网格上 Ctrl+Z：撤销「修改记录」→ 备注空、第 3 版；再按一次：撤销「新增记录」→ 丁 从网格消失、接口 404；按钮置灰
    await click(cellOf(ding.id, title));
    await sleep(150);
    await press('z', 'KeyZ', 90, 2);
    await waitFor(bodyHas('已撤销：修改记录'), 10000);
    await waitFor(cellOf(ding.id, note) + '.textContent.trim() === ""', 10000);
    now = await get(ding.id, '丁');
    if (now.version !== 3 || (now.data[note] ?? null) !== null) throw new Error('Ctrl+Z 后丁应是第 3 版、备注空：' + JSON.stringify(now));
    await press('z', 'KeyZ', 90, 2);
    await waitFor(bodyHas('已撤销：新增记录'), 10000);
    await waitFor('!document.querySelector(' + JSON.stringify('[data-cell="' + ding.id + ':' + title + '"]') + ')', 10000);
    if ((await api('GET', '/records/' + ding.id)).status !== 404) throw new Error('撤销新增后还能读到丁');
    await waitFor('(' + undoBtn + ').disabled && ' + undoBtn + '.getAttribute("aria-label") === "撤销"', 8000);
    console.log('✅ 快捷键：网格上 Ctrl+Z 撤销修改（v3）再撤销新增（记录消失、按钮置灰）');
    // 第二个标签页：同一个会话（Cookie 共享），但栈按标签页 → 那边空栈、Ctrl+Z 无事发生；回来这边还能撤
    await fillNewDraft([[title, '己']]);
    await waitFor('(' + undoBtn + ').getAttribute("aria-label") === "撤销：新增记录"', 8000);
    const ji = await findRow('己', '己');
    const tabTarget = await cdpRef.send('Target.createTarget', { url: 'about:blank' });
    const tabSession = await cdpRef.send('Target.attachToTarget', { targetId: tabTarget.targetId, flatten: true });
    const tab2 = makePage((m, q) => cdpRef.send(m, q, tabSession.sessionId));
    await tab2.init();
    try {
      await tab2.go(gridPath);
      await tab2.waitFor(sel('[data-cell]'), 30000);
      if (!(await tab2.evaluate('(' + undoBtn + ').disabled'))) throw new Error('第二个标签页不该看到第一个标签页的撤销栈');
      await tab2.click(sel('[data-cell]'));
      await tab2.press('z', 'KeyZ', 90, 2);
      await sleep(800);
      if ((await api('GET', '/records/' + ji.id)).status !== 200) throw new Error('第二个标签页的空栈 Ctrl+Z 居然撤了东西');
      if (await tab2.evaluate('document.body.innerText.includes("已撤销")')) throw new Error('第二个标签页不该出现撤销成功的提示');
    } finally {
      await cdpRef.send('Target.closeTarget', { targetId: tabTarget.targetId }).catch(() => {});
    }
    await press('z', 'KeyZ', 90, 2);
    await waitFor(bodyHas('已撤销：新增记录'), 10000);
    if ((await api('GET', '/records/' + ji.id)).status !== 404) throw new Error('回到第一个标签页 Ctrl+Z 没撤掉己');
    console.log('✅ 两标签页不串栈：第二个标签页空栈、Ctrl+Z 无事发生；第一个标签页照常撤销');
    // 退出账号清栈：先留一条可撤销的，退出后 sessionStorage 里的栈键没了；重新登录仍是空栈
    await fillNewDraft([[title, '庚']]);
    await waitFor('(' + undoBtn + ').getAttribute("aria-label") === "撤销：新增记录"', 8000);
    const stackKeys = 'Object.keys(sessionStorage).filter((k) => k.startsWith("mt.undo.")).length';
    if ((await evaluate(stackKeys)) === 0) throw new Error('栈没写进 sessionStorage');
    await go('/');
    await waitFor(HOME);
    await click(sel('[data-account-menu]'));
    await click(byText('.ant-dropdown:not(.ant-dropdown-hidden) .ant-dropdown-menu-item', '退出登录'));
    await waitFor(LOGIN);
    const keysAfter = await evaluate(stackKeys);
    if (keysAfter !== 0) throw new Error('退出账号后撤销栈没清：' + keysAfter);
    await click(sel('[data-login-email]'));
    await insertText(EMAIL);
    await click(sel('[data-login-password]'));
    await insertText(PASSWORD);
    await click(sel('[data-login-form] .ant-btn-primary'));
    await waitFor(HOME);
    await go(gridPath);
    await waitFor(sel('[data-cell]'), 30000);
    if (!(await evaluate('(' + undoBtn + ').disabled'))) throw new Error('重新登录后不该恢复旧栈');
    console.log('✅ 退出账号清栈（sessionStorage 里的栈键没了），重新登录仍是空栈');
  } finally {
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};

// V4 视图锁定（设计 docs/实施方案/07 #v4；合同 API-M2 §2.1.2）。MT_E2E_V4_ONLY=1 只跑这一段。
// 一张表：网格（默认）+ 第二个网格「次要」+ 看板 + 表单（已分享）。管理员在视图菜单里「锁定视图」→ 标签出锁图标，
// 重命名 / 删除 / 移动 / 公开链接全部禁用，菜单项变「解锁视图」；工具栏筛选照常能用，但只在本页生效：
// 下拉里标「已锁定」、没有「保存为视图默认」，工具栏不出「未保存的视图设置」，行高同理，服务端配置不变，刷新后回服务端配置；解锁后入口恢复。
// 编辑者：看得到锁图标，菜单里没有锁定 / 解锁项，接口改锁 403。
// 接口复核：锁定后改配置 / 改名 / 删除 / 移动 / 公开链接 / 分享一律 409 VIEW_LOCKED（管理员也一样），锁检查先于版本检查，
// 记录照常读写，从锁定源复制出的副本不带锁；解锁后过期版本 412、带版本 200 且版本 +1；幂等；非法 mode 400、匿名 401、不存在 404。
const runViewLockSmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const same = (a, b, what) => {
    if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(what + '不一致：' + JSON.stringify(a) + ' vs ' + JSON.stringify(b));
  };
  const code = (res) => res.json?.error?.code;
  const expectLocked = async (res, what) => {
    if (res.status !== 409 || code(res) !== 'VIEW_LOCKED') throw new Error(what + '应当 409 VIEW_LOCKED：' + res.status + ' ' + JSON.stringify(res.json));
  };
  const modeOf = (view) => view.lock?.mode ?? 'collaborative';
  const base = must(await api('POST', '/bases', { name: 'V4 视图锁定 ' + stamp }), '建 Base');
  let member = null;
  let ctx = null;
  const lockedIds = [];
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', {
      name: '任务', primaryFieldName: '标题',
      fields: [
        { name: '状态', type: 'singleSelect', options: { choices: [{ name: '待审' }, { name: '完成' }] } },
        { name: '金额', type: 'number' },
      ],
    }), '建表');
    const F = Object.fromEntries(table.fields.map((f) => [f.name, f]));
    const status = F['状态'];
    const pending = status.options.choices.find((c) => c.name === '待审').id;
    const done = status.options.choices.find((c) => c.name === '完成').id;
    must(await api('POST', '/tables/' + table.id + '/records/bulk', { inserts: [
      { data: { [F['标题'].id]: '甲', [status.id]: pending, [F['金额'].id]: 10 } },
      { data: { [F['标题'].id]: '乙', [status.id]: done, [F['金额'].id]: 20 } },
      { data: { [F['标题'].id]: '丙', [status.id]: pending, [F['金额'].id]: 5 } },
    ] }), '写记录', [200, 201]);
    const grid = table.views[0];
    lockedIds.push(grid.id);
    const other = must(await api('POST', '/tables/' + table.id + '/views', { type: 'grid', name: '次要' }), '建次要网格');
    const kanban = must(await api('POST', '/tables/' + table.id + '/views', { type: 'kanban', name: '看板', config: { groupFieldId: status.id, cardFieldIds: [F['金额'].id] } }), '建看板');
    const form = must(await api('POST', '/tables/' + table.id + '/views', { type: 'form', name: '报名表', config: { form: { title: '报名表单', fields: [{ fieldId: F['标题'].id }] } } }), '建表单');
    lockedIds.push(form.id);
    must(await api('POST', '/views/' + form.id + '/share'), '分享表单');
    const before = must(await api('GET', '/views/' + grid.id), '读网格');
    if (before.configVersion !== 1 || modeOf(before) !== 'collaborative' || before.lock?.lockedBy) throw new Error('新视图应是协作中、版本 1：' + JSON.stringify(before));

    // 页面（管理员）：菜单「锁定视图」→ 锁图标、禁用项；筛选只在本页生效；「解锁视图」恢复
    const gridPath = '/bases/' + base.id + '/' + table.id + '/' + grid.id;
    await go(gridPath);
    await waitFor(sel('[data-cell]'), 20000);
    await waitFor(bodyHas('共 3 条记录'), 15000);
    const tab = 'document.querySelector("[data-view-tabs] [data-view-id=\'' + grid.id + '\']")';
    const lockIcon = 'document.querySelector("[data-view-tabs] [data-view-lock=\'locked\']")';
    const menu = '.ant-dropdown:not(.ant-dropdown-hidden) .ant-dropdown-menu-item';
    const openMenu = async () => {
      await click(tab + '.querySelector("button[aria-label]")');
      await waitFor(sel(menu), 10000);
    };
    const menuState = async () => {
      await openMenu();
      const items = await evaluate('[...document.querySelectorAll(' + JSON.stringify(menu) + ')].map((e) => ({ label: e.textContent.replace(/\\s/g, ""), disabled: e.getAttribute("aria-disabled") }))');
      await press('Escape', 'Escape', 27);
      await sleep(300);
      return items;
    };
    const item = (items, label) => items.find((i) => i.label.startsWith(label));
    if (await evaluate('Boolean(' + lockIcon + ')')) throw new Error('没锁就显示了锁图标');
    let items = await menuState();
    if (!item(items, '锁定视图') || item(items, '解锁视图') || item(items, '重命名')?.disabled === 'true') throw new Error('协作中的视图菜单不对：' + JSON.stringify(items));
    await openMenu();
    await click(byText('.ant-dropdown-menu-item', '锁定视图'));
    await waitFor(lockIcon, 15000);
    const lockedView = must(await api('GET', '/views/' + grid.id), '读锁定后的网格');
    if (modeOf(lockedView) !== 'locked' || !lockedView.lock.lockedBy || !lockedView.lock.lockedAt) throw new Error('锁定后的 lock 不对：' + JSON.stringify(lockedView.lock));
    if (lockedView.configVersion !== before.configVersion + 1) throw new Error('锁定应让配置版本 +1：' + lockedView.configVersion);
    items = await menuState();
    for (const label of ['重命名', '删除', '右移', '公开链接']) {
      if (item(items, label)?.disabled !== 'true') throw new Error('锁定后「' + label + '」应禁用：' + JSON.stringify(items));
    }
    if (!item(items, '解锁视图') || item(items, '锁定视图')) throw new Error('锁定后菜单应是「解锁视图」：' + JSON.stringify(items));
    console.log('✅ 页面：菜单「锁定视图」→ 标签锁图标，重命名 / 删除 / 移动 / 公开链接禁用，菜单项变「解锁视图」');

    const dd = '.ant-dropdown:not(.ant-dropdown-hidden) ';
    const option = (text) => '[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find((o) => o.textContent.trim() === ' + JSON.stringify(text) + ')';
    const ddHas = (text) => '[...document.querySelectorAll(' + JSON.stringify(dd + 'span, ' + dd + 'button') + ')].some((e) => e.textContent.includes(' + JSON.stringify(text) + '))';
    await click(byText('button', '筛选'));
    await waitFor(sel(dd.trim()), 10000);
    await waitFor(ddHas('已锁定'), 10000);
    if (await evaluate('Boolean(' + ddHas('保存为视图默认') + ')')) throw new Error('锁定后不该有「保存为视图默认」');
    await click(byText(dd + 'button', '添加条件'));
    await click(sel(dd + '.ant-select'));
    await click(option('状态'));
    await sleep(400);
    await click('[...document.querySelectorAll(' + JSON.stringify(dd + '.ant-select') + ')][2]');
    await click(option('完成'));
    await waitFor(bodyHas('共 1 条记录'), 15000);
    await waitFor(ddHas('仅本页生效'), 10000);
    if (await evaluate('Boolean(' + byText('button', '未保存的视图设置') + ')')) throw new Error('锁定后工具栏不该出「未保存的视图设置」');
    const untouched = must(await api('GET', '/views/' + grid.id), '读筛选后的网格');
    same(untouched.config, lockedView.config, '锁定期间的视图配置');
    if (untouched.configVersion !== lockedView.configVersion) throw new Error('锁定期间配置版本变了');
    await press('Escape', 'Escape', 27);
    await sleep(300);
    await click(byText('button', '行高'));
    await waitFor(sel(dd + '[data-toolbar-options]'), 10000);
    await click(byText(dd + 'button', '宽松'));
    await waitFor(byText('button', '行高：宽松'), 10000);
    if ((untouched.config.rowHeight ?? 36) !== 36) throw new Error('锁定期间改行高却写了服务端');
    await go(gridPath);
    await waitFor(sel('[data-cell]'), 20000);
    await waitFor(bodyHas('共 3 条记录'), 15000);
    if (await evaluate('Boolean(' + byText('button', '行高：宽松') + ')')) throw new Error('刷新后行高没有回到服务端配置');
    console.log('✅ 页面：锁定后筛选 / 行高照常可改但只在本页生效（无保存入口、服务端配置不变），刷新后回服务端配置');

    await waitFor(tab, 20000);
    await openMenu();
    await click(byText('.ant-dropdown-menu-item', '解锁视图'));
    await waitFor('!' + lockIcon, 15000);
    const unlockedView = must(await api('GET', '/views/' + grid.id), '读解锁后的网格');
    if (modeOf(unlockedView) !== 'collaborative' || unlockedView.lock?.lockedBy) throw new Error('解锁后的 lock 不对：' + JSON.stringify(unlockedView.lock));
    if (unlockedView.configVersion !== lockedView.configVersion + 1) throw new Error('解锁应让配置版本 +1：' + unlockedView.configVersion);
    items = await menuState();
    if (!item(items, '锁定视图') || item(items, '解锁视图') || item(items, '重命名')?.disabled === 'true') throw new Error('解锁后菜单应恢复：' + JSON.stringify(items));
    console.log('✅ 页面：菜单「解锁视图」→ 锁图标消失、重命名恢复，版本再 +1');

    // 编辑者：接口改锁 403 且锁不变；页面上有锁图标，菜单里没有锁定 / 解锁项
    const invited = await api('POST', '/invites', { role: 'editor' });
    const joined = await apiWith('', 'POST', '/public/invites/' + invited.json.url.split('/').pop() + '/accept', {
      name: '锁定编辑者', email: 'v4-editor-' + stamp + '@mtable.test', password: 'member-password-1',
    });
    member = joined.json.user.id;
    must(await api('PUT', '/views/' + grid.id + '/lock', { mode: 'locked' }), '再锁定');
    const denied = await apiWith(joined.cookie, 'PUT', '/views/' + grid.id + '/lock', { mode: 'collaborative' });
    if (denied.status !== 403) throw new Error('编辑器改锁应当 403：' + denied.status + ' ' + JSON.stringify(denied.json));
    const still = must(await api('GET', '/views/' + grid.id), '读网格');
    if (modeOf(still) !== 'locked') throw new Error('被拒的解锁却改了锁');
    ctx = await cdpRef.send('Target.createBrowserContext', {});
    const target = await cdpRef.send('Target.createTarget', { url: 'about:blank', browserContextId: ctx.browserContextId });
    const session = await cdpRef.send('Target.attachToTarget', { targetId: target.targetId, flatten: true });
    const editor = makePage((m, q) => cdpRef.send(m, q, session.sessionId));
    await editor.init();
    await editor.go('/');
    const loginForm = 'document.querySelector("[data-login-form]")';
    await editor.waitFor(loginForm, 20000);
    await editor.click(sel('[data-login-email]'));
    await editor.insertText('v4-editor-' + stamp + '@mtable.test');
    await editor.click(sel('[data-login-password]'));
    await editor.insertText('member-password-1');
    await editor.click(sel('[data-login-form] .ant-btn-primary'));
    await editor.waitFor('!' + loginForm + ' && document.querySelector("#root")?.children.length > 0', 20000);
    await editor.go(gridPath);
    await editor.waitFor(sel('[data-cell]'), 20000);
    await editor.waitFor(tab, 20000);
    await editor.waitFor(lockIcon, 20000);
    await editor.click(tab + '.querySelector("button[aria-label]")');
    await editor.waitFor(sel(menu), 10000);
    const editorItems = await editor.evaluate('[...document.querySelectorAll(' + JSON.stringify(menu) + ')].map((e) => e.textContent.replace(/\\s/g, ""))');
    if (editorItems.some((l) => l.startsWith('锁定视图') || l.startsWith('解锁视图'))) throw new Error('编辑者菜单不该有锁定项：' + JSON.stringify(editorItems));
    if (!editorItems.some((l) => l.startsWith('复制视图'))) throw new Error('编辑者菜单应有复制视图：' + JSON.stringify(editorItems));
    await cdpRef.send('Target.disposeBrowserContext', { browserContextId: ctx.browserContextId }).catch(() => {});
    ctx = null;
    console.log('✅ 页面：编辑者看得到锁图标，菜单里没有锁定 / 解锁项；接口改锁 403 且锁不变');

    // 接口：锁定后所有写配置的路径 409（管理员也一样），锁检查先于版本检查，被拒的写入不留痕迹
    const ver = still.configVersion;
    await expectLocked(await api('PATCH', '/views/' + grid.id, { config: { rowHeight: 88 } }), '锁定后改配置');
    await expectLocked(await api('PATCH', '/views/' + grid.id, { name: '改名' }), '锁定后改名');
    await expectLocked(await api('DELETE', '/views/' + grid.id), '锁定后删除');
    await expectLocked(await api('PUT', '/tables/' + table.id + '/views/order', { viewIds: [other.id, grid.id, kanban.id, form.id] }), '移动锁定视图');
    await expectLocked(await api('POST', '/views/' + grid.id + '/public-links', { fieldIds: [F['标题'].id] }), '锁定后发布公开链接');
    await expectLocked(await api('PATCH', '/views/' + grid.id, { configVersion: ver + 100, config: { rowHeight: 88 } }), '锁定且版本过期');
    const unchanged = must(await api('GET', '/views/' + grid.id), '读网格');
    if (unchanged.name !== grid.name || unchanged.configVersion !== ver || (unchanged.config.rowHeight ?? 36) !== 36) throw new Error('被拒的写入却改了视图：' + JSON.stringify(unchanged));
    same(must(await api('GET', '/tables/' + table.id), '读表').views.map((v) => v.id), [grid.id, other.id, kanban.id, form.id], '视图顺序');
    must(await api('PUT', '/tables/' + table.id + '/views/order', { viewIds: [grid.id, kanban.id, other.id, form.id] }), '只移动未锁视图');
    must(await api('PUT', '/tables/' + table.id + '/views/order', { viewIds: [grid.id, other.id, kanban.id, form.id] }), '排回原顺序');
    // 表单：锁定后分享 / 轮换 / 撤销 409；解锁后可以
    must(await api('PUT', '/views/' + form.id + '/lock', { mode: 'locked' }), '锁定表单');
    await expectLocked(await api('POST', '/views/' + form.id + '/share'), '锁定后分享');
    await expectLocked(await api('POST', '/views/' + form.id + '/share/rotate'), '锁定后轮换');
    await expectLocked(await api('DELETE', '/views/' + form.id + '/share'), '锁定后撤销');
    must(await api('PUT', '/views/' + form.id + '/lock', { mode: 'collaborative' }), '解锁表单');
    if (!must(await api('POST', '/views/' + form.id + '/share/rotate'), '轮换分享').token) throw new Error('解锁后轮换应返回 token');
    // 记录不受影响；从锁定源复制允许，副本不带锁
    const rec = must(await api('POST', '/tables/' + table.id + '/records', { data: { [F['标题'].id]: '丁', [status.id]: done, [F['金额'].id]: 7 } }), '锁定期间新建记录');
    must(await api('PATCH', '/records/' + rec.id, { data: { [F['金额'].id]: 8 } }), '锁定期间改记录');
    if (must(await api('POST', '/views/' + kanban.id + '/records/search', { limit: 1 }), '查记录数').page.total !== 4) throw new Error('锁定影响了记录读写');
    const copy = must(await api('POST', '/views/' + grid.id + '/duplicate', { name: '锁定源的副本' }), '复制锁定源');
    if (modeOf(copy) !== 'collaborative' || copy.configVersion !== 1) throw new Error('副本不该带锁：' + JSON.stringify(copy));
    console.log('✅ 接口：锁定后改配置 / 改名 / 删除 / 移动 / 公开链接 / 分享 409 且不留痕迹，不动锁视图的排序照常，记录照常读写，副本不带锁');

    // 解锁 → canConfigure；过期版本 412 不改配置；带版本 200 且版本 +1；重复解锁幂等
    const unlock = must(await api('PUT', '/views/' + grid.id + '/lock', { mode: 'collaborative' }), '解锁');
    if (modeOf(unlock.lock) !== 'collaborative' || unlock.canConfigure !== true) throw new Error('解锁响应不对：' + JSON.stringify(unlock));
    const vNow = must(await api('GET', '/views/' + grid.id), '读网格').configVersion;
    const stale = await api('PATCH', '/views/' + grid.id, { configVersion: vNow - 1, config: { rowHeight: 88 } });
    if (stale.status !== 412 || code(stale) !== 'VERSION_CONFLICT') throw new Error('过期版本应 412 VERSION_CONFLICT：' + stale.status + ' ' + JSON.stringify(stale.json));
    if ((must(await api('GET', '/views/' + grid.id), '读网格').config.rowHeight ?? 36) !== 36) throw new Error('412 却改了配置');
    must(await api('PATCH', '/views/' + grid.id, { configVersion: vNow, config: { rowHeight: 88 } }), '带版本保存');
    const after = must(await api('GET', '/views/' + grid.id), '读网格');
    if (after.config.rowHeight !== 88 || after.configVersion !== vNow + 1) throw new Error('保存后版本应 +1：' + JSON.stringify(after));
    must(await api('PUT', '/views/' + grid.id + '/lock', { mode: 'collaborative' }), '重复解锁');
    if (must(await api('GET', '/views/' + grid.id), '读网格').configVersion !== vNow + 1) throw new Error('重复解锁不该动版本');
    for (const mode of ['open', '']) {
      const bad = await api('PUT', '/views/' + grid.id + '/lock', { mode });
      if (bad.status !== 400) throw new Error('非法 mode「' + mode + '」应当 400：' + bad.status + ' ' + JSON.stringify(bad.json));
    }
    const anon = await apiWith('', 'PUT', '/views/' + grid.id + '/lock', { mode: 'locked' });
    if (anon.status !== 401) throw new Error('匿名改锁应当 401：' + anon.status);
    const missing = await api('PUT', '/views/00000000-0000-0000-0000-000000000000/lock', { mode: 'locked' });
    if (missing.status !== 404) throw new Error('不存在的视图应当 404：' + missing.status);
    console.log('✅ 接口：解锁返回 canConfigure；过期版本 412 不改配置，带版本 200 且版本 +1；重复解锁幂等；非法 mode 400、匿名 401、不存在 404');
  } finally {
    if (ctx) await cdpRef.send('Target.disposeBrowserContext', { browserContextId: ctx.browserContextId }).catch(() => {});
    if (member) await api('DELETE', '/members/' + member).catch(() => {});
    // 先解锁再删，免得级联删除被锁挡住
    for (const id of lockedIds) await api('PUT', '/views/' + id + '/lock', { mode: 'collaborative' }).catch(() => {});
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};

async function runExtensionsSmoke(stamp) {
  const must = (res, action) => {
    if (res.status < 200 || res.status >= 300) throw Error(action+' '+res.status+' '+JSON.stringify(res.json));
    return res.json;
  };
  const create = async (path, body) => must(await api('POST', path, body), path);
  const base = await create('/bases', {name:'扩展回归 '+stamp});
  try {
    const table = await create('/bases/'+base.id+'/tables', {name:'分析', primaryFieldName:'阶段',fields:[
      {name:'金额',type:'number'},{name:'数量',type:'number'},{name:'条码',type:'singleLineText',options:{format:'barcode'}},
      {name:'位置',type:'singleLineText',options:{format:'location'}},{name:'富文本',type:'singleLineText',options:{format:'markdown'}},
      {name:'生成',type:'singleLineText',options:{format:'ai'}}]});
    const F=Object.fromEntries(table.fields.map(f=>[f.name,f.id]));
    const rows=[];
    for (const [i,text] of ['下单','交付'].entries()){
      rows.push(await create('/tables/'+table.id+'/records',{data:{[F.阶段]:text,[F.金额]:i+10,[F.数量]:i+2,[F.条码]:'0036000291452',[F.位置]:'31,121',[F.富文本]:'**说明**'}}));
    }
    const write=await api('PATCH','/records/'+rows[0].id,{data:{[F.生成]:'普通写入'}});
    if (write.status<400) throw Error('AI 结果字段接受普通写入');
    const view=table.views[0].id;
    await go('/bases/'+base.id+'/'+table.id+'/'+view);
    await waitFor('document.querySelectorAll("[data-rownum]").length === 2');
    await evaluate('document.querySelector("[data-rownum]").dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowDown",altKey:true,bubbles:true}))');
    let moved=false;
    for(let retry=0;retry<50;retry++){
      const page=await api('GET','/views/'+view+'/records');
      if(page.json.records?.[0]?.id===rows[1].id){moved=true;break;}
      await sleep(100);
    }
    if (!moved) throw Error('网格移行未保存');
    const dashboard=await create('/bases/'+base.id+'/dashboards',{name:'四种图表'});
    const aggregate={fieldId:F.金额,fn:'sum'}, groupBy={fieldId:F.阶段}, tableId=table.id;
    const widgetIds = {};
    for(const [type,source] of Object.entries({
      gauge:{tableId,aggregate,min:0,max:100,thresholds:[30,70]},
      radar:{tableId,aggregate,groupBy,additionalAggregates:[{fieldId:F.金额,fn:'avg'},{fieldId:F.数量,fn:'count'}],
        axisRanges:[{min:0,max:20},null,{min:0,max:5}]},
      funnel:{tableId,aggregate,groupBy,stageOrder:['下单','交付']},
      scatter:{tableId,fieldIds:[F.金额,F.数量],scatterGroupFieldId:F.阶段,limit:100},
    })) widgetIds[type] = (await create('/dashboards/'+dashboard.id+'/widgets',{type,source,title:type})).id;
    await go('/bases/'+base.id+'/dashboards/'+dashboard.id);
    for (const type of ['gauge','radar','funnel','scatter']) await waitFor(sel('[data-widget-type="'+type+'"] canvas'),20000);
    await waitFor('document.querySelector("[aria-label=散点分组图例]")?.textContent.includes("下单") && document.querySelector("[aria-label=散点分组图例]")?.textContent.includes("交付")');
    for (const [label,title] of [['日报','我的仪表盘日报'],['只读分享','公开汇总报告']]) {
      await evaluate('[...document.querySelectorAll("button")].find(b=>b.innerText.replace(/\\s/g,"")==='+JSON.stringify(label)+').click()');
      await waitFor('document.body.innerText.includes('+JSON.stringify(title)+')');
      if (label === '日报') {
        await waitFor('document.body.innerText.includes("邮件提醒我")');
        await click(sel('.ant-modal .ant-btn-primary'));
        await waitFor('document.body.innerText.includes("日报设置已保存")');
        const saved = await api('GET','/dashboards/'+dashboard.id+'/daily');
        const ids = saved.json.subscription?.widgetIds;
        if (!ids || ids.length !== 4 || !ids.includes(widgetIds.scatter)) throw Error('日报组件选择有误');
      }
      await evaluate('document.querySelector(".ant-modal-wrap:not([style*=\\"display: none\\"]) .ant-modal-close").click()');
      await waitFor('!document.body.innerText.includes('+JSON.stringify(title)+')');
    }
    if (process.env.MT_E2E_DAILY_PDF === '1') {
      const dashPath = '/dashboards/' + dashboard.id + '/daily';
      const { subscription } = must(await api('GET', dashPath), '读取日报设置');
      must(await api('PUT', dashPath, { ...subscription, time: '00:00' }), '将日报设置为立即到期');
      let issue;
      for (let retry = 0; retry < 90; retry++) {
        issue = must(await api('GET', dashPath), '读取日报').issues.find(item => item.hasPdf);
        if (issue) break;
        await sleep(500);
      }
      if (!issue || issue.content?.snapshot?.widgets.length !== 4) throw Error('日报快照或 PDF 未生成');
      await go('/bases/'+base.id+'/dashboards/'+dashboard.id+'?report='+issue.day);
      for (const type of ['gauge','radar','funnel','scatter']) {
        await waitFor(sel('[data-dashboard-snapshot] [data-widget-type="'+type+'"] svg'),20000);
      }
      const pdfPath = '/api/v1' + dashPath + '/' + issue.day + '/pdf';
      if (!(await evaluate(`fetch(${JSON.stringify(pdfPath)}).then(async r =>
        r.ok && r.headers.get('content-type') === 'application/pdf' && (await r.text()).startsWith('%PDF-'))`))) {
        throw Error('日报 PDF 下载失败');
      }
    }
    await go('/bases/'+base.id+'/settings/api');
    await waitFor('document.body.innerText.includes("OpenAPI 3.1.0") && document.body.innerText.includes("move-record")');
    await go('/bases/'+base.id+'/settings/import-export');
    await waitFor('document.body.innerText.includes("下载迁移包")');
    const installed = await evaluate('navigator.serviceWorker.getRegistration().then(r=>!!r?.active)');
    if (!installed) throw Error('PWA 服务未激活');
    for (const [path,key,value] of [
      ['/records/'+rows[0].id,F.阶段,'下单'],
      ['/dashboards/'+dashboard.id,widgetIds.gauge,'21'],
    ]) {
      const link = await create(path+'/public-links',{fieldIds:[key]});
      const ctx = await cdpRef.send('Target.createBrowserContext',{});
      try {
        const target = await cdpRef.send('Target.createTarget',{url:'about:blank',browserContextId:ctx.browserContextId});
        const session = await cdpRef.send('Target.attachToTarget',{targetId:target.targetId,flatten:true});
        const guest = makePage((method,params)=>cdpRef.send(method,params,session.sessionId));
        await guest.init();
        await guest.go('/public/shares#token='+link.token);
        await guest.waitFor('document.querySelector("[data-public-share] section")?.innerText.includes('+JSON.stringify(value)+')');
        if (await guest.evaluate('!!location.hash || /0036000291452|scatter|radar/.test(document.body.innerText)')) throw Error('访客页泄露未选内容');
      } finally {
        await cdpRef.send('Target.disposeBrowserContext',{browserContextId:ctx.browserContextId}).catch(()=>{});
      }
    }
    console.log('✅ 扩展字段、网格键盘移行、四类图表、日报订阅、匿名仪表盘和记录分享、PWA、OpenAPI 与迁移入口');
  } finally { await api('DELETE','/bases/'+base.id); }
}

// V1 Gallery 画册（设计 docs/实施方案/08 #v1；合同 API-M2 §2.1）。MT_E2E_V1_ONLY=1 只跑这一段。
// 101 条记录跨游标分页；页面显示封面 / 卡片字段、加载下一页，卡片打开记录抽屉，375px 下不横向溢出。
const runGallerySmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const base = must(await api('POST', '/bases', { name: 'V1 Gallery ' + stamp }), '建 Base');
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', {
      name: '照片', primaryFieldName: '标题', fields: [
        { name: '照片', type: 'attachment' }, { name: '备注', type: 'singleLineText' },
      ],
    }), '建表');
    const F = Object.fromEntries(table.fields.map((f) => [f.name, f]));
    const gallery = must(await api('POST', '/tables/' + table.id + '/views', {
      type: 'gallery', name: '相册', config: { coverFieldId: F['照片'].id, cardFieldIds: [F['备注'].id] },
    }), '建画册');
    const inserts = Array.from({ length: 101 }, (_, i) => ({ data: {
      [F['标题'].id]: '画册记录 ' + String(i + 1).padStart(3, '0'),
      [F['备注'].id]: '卡片备注 ' + (i + 1),
    } }));
    must(await api('POST', '/tables/' + table.id + '/records/bulk', { inserts }), '写 101 条记录', [200, 201]);

    await go('/bases/' + base.id + '/' + table.id + '/' + gallery.id);
    await waitFor(sel('[data-gallery-card]'), 20000);
    await waitFor('document.querySelectorAll("[data-gallery-card]").length === 100', 20000);
    if (!(await evaluate('document.querySelector("[data-gallery-card]").textContent.includes("卡片备注")'))) throw new Error('卡片没有展示所选字段');
    await click(sel('[data-gallery-more]'));
    await waitFor('document.querySelectorAll("[data-gallery-card]").length === 101', 15000);
    await click(sel('[data-gallery-card]'));
    await waitFor(sel('[data-record-drawer]'), 10000);
    await press('Escape', 'Escape', 27);
    await send('Emulation.setDeviceMetricsOverride', { width: 375, height: 740, deviceScaleFactor: 1, mobile: true });
    await sleep(300);
    const narrow = await evaluate('document.documentElement.scrollWidth <= window.innerWidth + 1');
    await send('Emulation.clearDeviceMetricsOverride');
    if (!narrow) throw new Error('画册在 375px 下横向溢出');
    console.log('✅ Gallery：101 条记录跨页完整加载，卡片字段与详情抽屉可用，375px 不横向溢出');
  } finally {
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};

// A3 视图可见角色（设计 docs/实施方案/07 #a3；合同 API-M2 §2.1.3）。MT_E2E_A3_ONLY=1 只跑这一段。
// 管理员从菜单限制为 editor，查看者的表导航过滤、详情 / 记录搜索均不可读（404）；管理员仍可恢复。
const runViewVisibilitySmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const base = must(await api('POST', '/bases', { name: 'A3 视图可见性 ' + stamp }), '建 Base');
  let memberId = null;
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', { name: '任务' }), '建表');
    const grid = table.views[0];
    const invite = must(await api('POST', '/invites', { role: 'viewer' }), '邀请查看者');
    const joined = await apiWith('', 'POST', '/public/invites/' + invite.url.split('/').pop() + '/accept', {
      name: 'A3 查看者', email: 'a3-viewer-' + stamp + '@mtable.test', password: 'member-password-1',
    });
    if (joined.status !== 201) throw new Error('查看者加入失败：' + joined.status + ' ' + JSON.stringify(joined.json));
    memberId = joined.json.user.id;

    await go('/bases/' + base.id + '/' + table.id + '/' + grid.id);
    await waitFor(sel('[data-view-tabs] [data-view-id="' + grid.id + '"]'), 20000);
    const tab = 'document.querySelector(' + JSON.stringify('[data-view-tabs] [data-view-id="' + grid.id + '"]') + ')';
    await click(tab + '.querySelector("button[aria-label]")');
    await click(byText('.ant-dropdown-menu-item', '可见角色'));
    await waitFor(sel('[data-view-visibility]'), 10000);
    await click(byText('.ant-radio-wrapper', '只允许指定角色'));
    await click(byText('.ant-checkbox-wrapper', '编辑者'));
    await click(sel('.ant-modal .ant-btn-primary'));
    await waitFor('!document.querySelector("[data-view-visibility]")', 15000);

    const saved = must(await api('GET', '/views/' + grid.id), '读管理员视图');
    if (JSON.stringify(saved.visibleRoles) !== JSON.stringify(['editor'])) throw new Error('可见角色保存不对：' + JSON.stringify(saved.visibleRoles));
    const hiddenView = await apiWith(joined.cookie, 'GET', '/views/' + grid.id);
    if (hiddenView.status !== 404) throw new Error('受限视图详情应 404：' + hiddenView.status);
    const hiddenSearch = await apiWith(joined.cookie, 'POST', '/views/' + grid.id + '/records/search', {});
    if (hiddenSearch.status !== 404) throw new Error('受限视图记录搜索应 404：' + hiddenSearch.status);
    const duplicate = () => apiWith(joined.cookie, 'POST', '/views/' + grid.id + '/duplicate', { name: '副本', parts: [] });
    if ((await duplicate()).status !== 404) throw new Error('隐藏视图复制应 404');
    const viewerTable = must(await apiWith(joined.cookie, 'GET', '/tables/' + table.id), '查看者读表');
    if (viewerTable.views.some((view) => view.id === grid.id)) throw new Error('受限视图仍出现在表导航');
    must(await api('PUT', '/views/' + grid.id + '/visibility', { visibleRoles: [] }), '限制为管理员');
    const token = must(await api('POST', '/auth/tokens', { name: 'A3', scopes: ['read','write'], expiresAt: new Date(Date.now()+3600000).toISOString() }), '创建测试令牌');
    try {
      const headers = { authorization: 'Bearer ' + token.token, 'content-type':'application/json' };
      const invisible = await nodeFetch(BASE + '/api/v1/views/' + grid.id, {headers});
      if (invisible.status !== 404) throw new Error('owner 令牌权限上限不正确 ' + invisible.status);
      const patched = await nodeFetch(BASE + '/api/v1/tables/' + table.id,{method:'PATCH',headers,body:JSON.stringify({name:'改名'})});
      if (patched.status !== 200 || (await patched.json()).views.some(v=>v.id===grid.id)) throw new Error('改名不应公开隐藏视图');
    } finally { await api('DELETE','/auth/tokens/'+token.id); }
    must(await api('PUT', '/views/' + grid.id + '/visibility', { visibleRoles: null }), '管理员恢复视图');
    must(await api('PUT', '/views/' + grid.id + '/lock', { mode: 'locked' }), '锁定可见视图');
    must(await apiWith(joined.cookie, 'GET', '/views/' + grid.id), '锁定不影响读取');
    if ((await duplicate()).status !== 403) throw new Error('可见视图 viewer 复制应 403');
    must(await api('PUT', '/views/' + grid.id + '/lock', { mode: 'collaborative' }), '解锁');
    // 独立窗口保持在画册上，管理员先收回附件读权限，再收回视图可见性。
    const image = must(await api('POST','/tables/'+table.id+'/fields',{name:'照片',type:'attachment'}),'建封面字段');
    const form = new FormData();
    const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAEAAAAAwCAIAAAAuKetIAAAAY0lEQVR4nO3PQQkAMAzAwAqrfxUTMxF7HINABFzm7H7dcEEDWtCAFjSgBQ1oQQNa0IAWNKAFDWhBA1rQgBY0oAUNaEEDWtCAFjSgBQ1oQQNa0IAWNKAFDWhBA1rQgBY0oAWPXQsp8OKCSqicAAAAAElFTkSuQmCC','base64');
    form.append('file',new Blob([png],{type:'image/png'}),'封面.png');
    const upload = await nodeFetch(BASE+'/api/v1/tables/'+table.id+'/files',{method:'POST',headers:{origin:BASE,cookie},body:form});
    if (!upload.ok) throw Error('封面上传失败 '+upload.status);
    const file = await upload.json();
    must(await api('POST','/tables/'+table.id+'/records',{data:{[table.primaryFieldId]:'封面样本',[image.id]:[file]}}),'建带封面的记录');
    const gallery = must(await api('POST','/tables/'+table.id+'/views',{type:'gallery',name:'可收回画册',config:{coverFieldId:image.id}}),'建画册');
    const ctx = await cdpRef.send('Target.createBrowserContext',{});
    try {
      const target = await cdpRef.send('Target.createTarget',{url:'about:blank',browserContextId:ctx.browserContextId});
      const session = await cdpRef.send('Target.attachToTarget',{targetId:target.targetId,flatten:true});
      const viewer = makePage((method,params)=>cdpRef.send(method,params,session.sessionId));
      await viewer.init();
      const [name,value] = joined.cookie.split('=');
      await cdpRef.send('Network.setCookie',{name,value,url:BASE},session.sessionId);
      const path = '/bases/'+base.id+'/'+table.id+'/'+gallery.id;
      await viewer.go(path);
      await viewer.waitFor('document.querySelector("[data-gallery-cover] img")?.naturalWidth > 0',20000);
      must(await api('PUT','/bases/'+base.id+'/permissions',{
        tableId:table.id,role:'viewer',hiddenFieldIds:[image.id],readOnlyFieldIds:[],rowMode:'all',filter:null,revision:0,
      }),'隐藏封面字段');
      const status = await viewer.evaluate('fetch('+JSON.stringify('/api/v1/files/'+file.id)+').then(r=>r.status)');
      if (status !== 404) throw Error('收回封面权限后文件仍可读 '+status);
      await viewer.go(path);
      await viewer.waitFor('document.querySelector("[data-gallery-card]") && !document.querySelector("[data-gallery-cover] img")',20000);
      must(await api('PUT','/views/'+gallery.id+'/visibility',{visibleRoles:[]}), '收回画册可见性');
      await viewer.waitFor('location.pathname.endsWith('+JSON.stringify('/'+grid.id)+') && !document.querySelector("[data-gallery]")',20000);
      if (await viewer.evaluate('document.body.innerText.includes("可收回画册")')) throw Error('导航仍显示已隐藏的画册');
      console.log('✅ Gallery 封面撤权后原地址返回 404，跨窗口收回画册后自动切回网格');
    } finally {
      await cdpRef.send('Target.disposeBrowserContext',{browserContextId:ctx.browserContextId}).catch(()=>{});
    }
    console.log('✅ A3：管理员就地配置角色；查看者导航不显示视图，详情与记录搜索返回 404，管理员可恢复');
  } finally {
    if (memberId) await api('DELETE', '/members/' + memberId).catch(() => {});
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};

// T3 入站 Webhook（合同 docs/API-M12.md；设计 docs/实施方案/04 §T3）：页面上配触发器、发布、生成端点，
// 外部系统用凭据向公开地址 POST（没有浏览器 Origin、没有 Cookie）→ 去重入队 → worker 按规则写表；
// 停用后凭据作废，重新生成后换新凭据。MT_E2E_T3_ONLY=1 只跑这一段。
const runInboundWebhookSmoke = async (stamp) => {
  const must = (res, what, ok = [200, 201]) => {
    if (!ok.includes(res.status)) throw new Error(what + '失败：' + res.status + ' ' + JSON.stringify(res.json));
    return res.json;
  };
  const base = must(await api('POST', '/bases', { name: 'T3 入站 Webhook ' + stamp }), '建 Base');
  try {
    const table = must(await api('POST', '/bases/' + base.id + '/tables', {
      name: '入账', primaryFieldName: '标题',
      fields: [{ name: '金额', type: 'number', defaultValue: 0 }, { name: '状态', type: 'singleSelect', options: { choices: [{ name: '待确认' }, { name: '已确认' }] } }],
    }), '建表');
    const F = Object.fromEntries(table.fields.map((f) => [f.name, f.id]));
    const grid = table.views[0];
    const auto = must(await api('POST', '/bases/' + base.id + '/automations', {
      tableId: table.id, name: '短信入账',
      trigger: { type: 'webhook_received', config: {
        fields: [{ name: 'amount', type: 'number', required: true }, { name: 'memo', type: 'string', maxLength: 50 }],
        retentionDays: 7, sample: { eventId: 's-1', amount: 38.5, memo: '打车' },
      } },
      steps: [{ key: 'c', type: 'create_record', config: { tableId: table.id, fields: { [F['标题']]: '{{trigger.body.memo}}', [F['金额']]: '{{trigger.body.amount}}' } } }],
    }), '建自动化');
    const early = await api('POST', '/automations/' + auto.id + '/hook-endpoint', { mode: 'bearer' });
    if (early.status !== 409 || early.json.error?.code !== 'AUTOMATION_NOT_PUBLISHED') throw new Error('没发布就能建端点：' + early.status + ' ' + JSON.stringify(early.json));

    // 页面：触发器面板显示入站字段；发布后头部出现「入站端点」
    await go('/bases/' + base.id + '/automations/' + auto.id);
    await waitFor(sel('[data-canvas-node="__trigger"]'));
    await click(sel('[data-canvas-node="__trigger"]'));
    await waitFor(sel('[data-hook-fields]'), 10000);
    const fieldNames = await evaluate('[...document.querySelectorAll(\'[data-hook-fields] input[aria-label="字段名"]\')].map((e) => e.value).join(",")');
    if (fieldNames !== 'amount,memo') throw new Error('触发器面板没有显示入站字段：' + fieldNames);
    // 写入节点的模板下拉里有「入站数据」分组，只能选到声明的字段
    // 点节点标题的位置：节点正中恰好压在连线上，点上去选中的是连线
    const nodePoint = await evaluate('(() => { const r = document.querySelector(\'[data-canvas-node="c"]\').getBoundingClientRect(); return { x: r.left + 40, y: r.top + 14 }; })()');
    await send('Input.dispatchMouseEvent', { type: 'mousePressed', ...nodePoint, button: 'left', clickCount: 1 });
    await send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...nodePoint, button: 'left', clickCount: 1 });
    await waitFor(sel('[data-canvas-inspector] input'), 10000);
    await click(sel('.flow-template-input [aria-label="更多变量"]'));
    await waitFor(sel('.flow-variable-group'), 5000);
    const options = await evaluate('[...document.querySelectorAll(".flow-variable-group")].map((e) => e.textContent).join("|") + " :: " + [...document.querySelectorAll(".flow-variable-list button")].map((e) => e.textContent).join("|")');
    if (!options.includes('入站数据') || !options.includes('amount') || !options.includes('memo')) throw new Error('变量选择器不对：' + options);
    await click(sel('[data-publish]'));
    await waitFor('document.querySelector("[data-publish]")?.disabled && !document.querySelector("[data-run-now]")?.disabled', 20000);
    must(await api('PATCH', '/automations/' + auto.id, { active: true }), '启用自动化');
    console.log('✅ 入站 Webhook：触发器面板列出输入字段，模板选择器有「入站数据」分组，发布后才能建端点');

    // 页面生成端点：凭据只显示这一次
    await waitFor(sel('[data-hook-endpoint-open]'), 10000);
    await click(sel('[data-hook-endpoint-open]'));
    await waitFor(sel('[data-hook-endpoint-create]'), 10000);
    await click(sel('[data-hook-endpoint-create] [data-hook-create]'));
    await waitFor(sel('[data-hook-fresh]'), 15000);
    const url = await evaluate('document.querySelector("[data-hook-url]").value');
    const credential = await evaluate('document.querySelector("[data-hook-credential]").value');
    if (!/\/api\/v1\/public\/hooks\/[0-9a-f-]{36}$/.test(url)) throw new Error('端点地址不对：' + url);
    if (!credential.startsWith('mthk_')) throw new Error('凭据不是 mthk_ 开头：' + credential);
    await click(sel('[data-hook-fresh-done]'));
    await waitFor(sel('[data-hook-endpoint-info]'), 10000);
    if (await evaluate('document.querySelector(".ant-modal").innerText.includes(' + JSON.stringify(credential) + ')')) throw new Error('端点信息里不该再出现凭据');
    console.log('✅ 入站端点：页面上生成，地址与凭据只显示一次，完成后的弹窗只剩元数据');
    await press('Escape', 'Escape', 27);
    await noModal();

    // 外部投递：没有 Cookie、没有 Origin（服务端对 /public/hooks/ 免同源检查）
    const post = (body, headers = {}) => nodeFetch(url, {
      method: 'POST', headers: { 'content-type': 'application/json', ...headers },
      body: typeof body === 'string' ? body : JSON.stringify(body),
    });
    const read = async (p) => { const r = await p; return { status: r.status, json: await r.json() }; };
    const ev = 'ev-' + stamp;
    const first = await read(post({ eventId: ev, amount: 38.5, memo: '打车' }, { authorization: 'Bearer ' + credential }));
    if (first.status !== 202 || first.json.duplicate !== false || !/^[0-9a-f-]{36}$/.test(first.json.receipt)) throw new Error('首次投递应 202：' + JSON.stringify(first));
    const dup = await read(post({ eventId: ev, amount: 38.5, memo: '打车' }, { authorization: 'Bearer ' + credential }));
    if (dup.status !== 202 || dup.json.duplicate !== true || dup.json.receipt !== first.json.receipt) throw new Error('重投应返回原受理号：' + JSON.stringify(dup));
    const expectReject = async (what, res, status, code, field) => {
      if (res.status !== status || res.json.error?.code !== code || (field && res.json.error?.details?.field !== field)) throw new Error(what + ' 应 ' + status + ' ' + code + '：' + JSON.stringify(res));
    };
    await expectReject('同号异内容', await read(post({ eventId: ev, amount: 1, memo: 'x' }, { authorization: 'Bearer ' + credential })), 409, 'HOOK_EVENT_CONFLICT');
    await expectReject('缺凭据', await read(post({ eventId: ev + '-a', amount: 1, memo: 'x' })), 401, 'HOOK_CREDENTIAL_INVALID');
    await expectReject('凭据错', await read(post({ eventId: ev + '-b', amount: 1, memo: 'x' }, { authorization: 'Bearer mthk_wrong' })), 401, 'HOOK_CREDENTIAL_INVALID');
    await expectReject('金额是对象', await read(post({ eventId: ev + '-c', amount: { v: 38.5 }, memo: 'x' }, { authorization: 'Bearer ' + credential })), 400, 'VALIDATION_FAILED', 'body.amount');
    await expectReject('没声明的字段', await read(post({ eventId: ev + '-d', amount: 1, memo: 'x', status: '已确认' }, { authorization: 'Bearer ' + credential })), 400, 'VALIDATION_FAILED', 'body.status');
    await expectReject('缺事件号', await read(post({ amount: 1, memo: 'x' }, { authorization: 'Bearer ' + credential })), 400, 'VALIDATION_FAILED', 'body.eventId');
    await expectReject('请求过大', await read(post(JSON.stringify({ eventId: ev + '-e', amount: 1, memo: 'x'.repeat(70000) }), { authorization: 'Bearer ' + credential })), 413, 'PAYLOAD_TOO_LARGE');
    await expectReject('浏览器跨站 Cookie 不算凭据', await read(post({ eventId: ev + '-f', amount: 1, memo: 'x' }, { cookie, origin: BASE })), 401, 'HOOK_CREDENTIAL_INVALID');
    console.log('✅ 投递：202 + 受理号、重投回原号、同号异内容 409、缺/错凭据 401、类型不符与未知字段 400、过大 413');

    // 只有第一条入了队：worker 跑完写 1 行，状态列没被外部改
    const runs = must(await api('GET', '/automations/' + auto.id + '/runs'), '读运行列表');
    if ((runs.runs ?? runs.items ?? []).length !== 1) throw new Error('被拒的请求不该入队：' + JSON.stringify(runs).slice(0, 300));
    let rows = [];
    for (let i = 0; i < 60 && !rows.length; i += 1) {
      await sleep(500);
      const res = await api('GET', '/views/' + grid.id + '/records');
      rows = (res.json.list ?? res.json).records ?? [];
    }
    if (rows.length !== 1) throw new Error('入站事件应只写 1 行：' + rows.length);
    const row = rows[0].data;
    if (row[F['金额']] !== 38.5 || row[F['标题']] !== '打车' || row[F['状态']] != null) throw new Error('写入内容不对：' + JSON.stringify(row));
    const finished = must(await api('GET', '/automations/' + auto.id + '/runs'), '读运行列表');
    const done = (finished.runs ?? finished.items)[0];
    if (done.status !== 'success' || JSON.stringify(done).includes('mthk_')) throw new Error('运行状态不对或泄露凭据：' + JSON.stringify(done).slice(0, 300));
    // review F10：运行详情、端点审计日志里都没有原请求体文案（「打车」只在这条记录的标题里）
    const detail = must(await api('GET', '/automations/' + auto.id + '/runs/' + done.id), '读运行详情');
    if (JSON.stringify(detail).includes('打车')) throw new Error('运行详情不该带原请求体：' + JSON.stringify(detail).slice(0, 300));
    const audit = must(await api('GET', '/audit/logs?baseId=' + base.id + '&targetType=hook_endpoint&limit=100'), '读端点审计');
    if (JSON.stringify(audit).includes('打车') || JSON.stringify(audit).includes('mthk_')) throw new Error('审计日志不该带原请求体或凭据：' + JSON.stringify(audit).slice(0, 300));
    console.log('✅ 执行：只有合法事件入队，worker 写入 38.5 一行，状态列保持空（外部改不了）');

    // 停用（Popconfirm）→ 旧凭据 401；重新生成 → 新凭据可用
    await click(sel('[data-hook-endpoint-open]'));
    await waitFor(sel('[data-hook-disable]'), 10000);
    if (await evaluate('document.querySelector("[data-hook-endpoint-info]").innerText.includes(' + JSON.stringify(credential) + ')')) throw new Error('再打开的弹窗里不该有凭据');
    await click(sel('[data-hook-disable]'));
    await waitFor(sel('.ant-popconfirm-buttons'), 5000);
    await click(sel('.ant-popconfirm-buttons .ant-btn-dangerous'));
    await waitFor(sel('[data-hook-regenerate]'), 10000);
    await expectReject('停用后旧凭据', await read(post({ eventId: ev + '-g', amount: 1, memo: 'x' }, { authorization: 'Bearer ' + credential })), 401, 'HOOK_CREDENTIAL_INVALID');
    // 停用后被拒的投递不写记录、不入队
    const kept = must(await api('GET', '/views/' + grid.id + '/records'), '读记录');
    const keptRuns = must(await api('GET', '/automations/' + auto.id + '/runs'), '读运行列表');
    if (((kept.list ?? kept).records ?? []).length !== 1 || (keptRuns.runs ?? keptRuns.items).length !== 1) throw new Error('停用后被拒的投递不该写记录或入队');
    const errorsBefore = await evaluate(visibleErrors);
    await click('[...document.querySelectorAll("[data-hook-regenerate] button")].find((e) => e.textContent.replace(/\\s/g, "").includes("重新生成并启用"))');
    await waitForHookFresh('Bearer 重新生成并启用', errorsBefore);
    const credential2 = await evaluate('document.querySelector("[data-hook-credential]").value');
    if (credential2 === credential || !credential2.startsWith('mthk_')) throw new Error('重新生成后凭据没换');
    await click(sel('[data-hook-fresh-done]'));
    await waitFor(sel('[data-hook-endpoint-info]'), 10000);
    await press('Escape', 'Escape', 27);
    await noModal();
    const again = await read(post({ eventId: ev + '-h', amount: 2, memo: '饭' }, { authorization: 'Bearer ' + credential2 }));
    if (again.status !== 202 || again.json.duplicate) throw new Error('新凭据投递应 202：' + JSON.stringify(again));
    console.log('✅ 停用与重新生成：停用后旧凭据 401，重新生成换新凭据，新凭据能投递');

    // 签名模式（review F10）：页面上停用后按「HMAC 签名」重新生成，拿密钥；
    // 签名 = HMAC-SHA256(密钥, 时间戳 ⏎ 事件号 ⏎ 原始请求体)；篡改原文 401；停用后 401
    for (let i = 0; i < 60; i += 1) {
      await sleep(500);
      const res = await api('GET', '/views/' + grid.id + '/records');
      rows = (res.json.list ?? res.json).records ?? [];
      if (rows.length >= 2) break;
    }
    if (rows.length !== 2) throw new Error('第二条入站事件应写第 2 行：' + rows.length);
    await click(sel('[data-hook-endpoint-open]'));
    await waitFor(sel('[data-hook-disable]'), 10000);
    await click(sel('[data-hook-disable]'));
    await waitFor(sel('.ant-popconfirm-buttons'), 5000);
    await click(sel('.ant-popconfirm-buttons .ant-btn-dangerous'));
    await waitFor(sel('[data-hook-regenerate]'), 10000);
    await click('[...document.querySelectorAll("[data-hook-regenerate] .ant-segmented-item")].find((e) => e.textContent.includes("HMAC"))');
    await sleep(300);
    const errorsBeforeSign = await evaluate(visibleErrors);
    await click('[...document.querySelectorAll("[data-hook-regenerate] button")].find((e) => e.textContent.replace(/\\s/g, "").includes("重新生成并启用"))');
    await waitForHookFresh('签名模式重新生成并启用', errorsBeforeSign);
    const secret = await evaluate('document.querySelector("[data-hook-credential]").value');
    if (!secret || secret.startsWith('mthk_')) throw new Error('签名模式的凭据应是密钥本身：' + secret.slice(0, 6));
    await click(sel('[data-hook-fresh-done]'));
    await waitFor(sel('[data-hook-endpoint-info]'), 10000);
    if (!(await evaluate('document.querySelector("[data-hook-endpoint-info]").innerText.includes("HMAC")'))) throw new Error('端点信息应显示签名模式');
    await press('Escape', 'Escape', 27);
    await noModal();
    const sign = (eventId, raw, ts = Math.floor(Date.now() / 1000)) => ({ 'x-mt-timestamp': String(ts), 'x-mt-event-id': eventId, 'x-mt-signature': 'sha256=' + createHmac('sha256', secret).update(ts + '\n' + eventId + '\n' + raw).digest('hex') });
    const signedBody = JSON.stringify({ eventId: ev + '-sig', amount: 3, memo: '签名' });
    const signedOk = await read(post(signedBody, sign(ev + '-sig', signedBody)));
    if (signedOk.status !== 202 || signedOk.json.duplicate) throw new Error('签名投递应 202：' + JSON.stringify(signedOk));
    await expectReject('原文被改', await read(post(JSON.stringify({ eventId: ev + '-sig', amount: 300, memo: '签名' }), sign(ev + '-sig', signedBody))), 401, 'HOOK_CREDENTIAL_INVALID');
    await expectReject('签名头事件号不符', await read(post(signedBody, sign(ev + '-other', signedBody))), 401, 'HOOK_CREDENTIAL_INVALID');
    await expectReject('时间戳过期', await read(post(signedBody, sign(ev + '-sig', signedBody, Math.floor(Date.now() / 1000) - 600))), 401, 'HOOK_CREDENTIAL_INVALID');
    await expectReject('密钥当 Bearer 用', await read(post(signedBody, { authorization: 'Bearer ' + secret })), 401, 'HOOK_CREDENTIAL_INVALID');
    // 停用签名端点 → 正确签名也 401，不入队
    await click(sel('[data-hook-endpoint-open]'));
    await waitFor(sel('[data-hook-disable]'), 10000);
    await click(sel('[data-hook-disable]'));
    await waitFor(sel('.ant-popconfirm-buttons'), 5000);
    await click(sel('.ant-popconfirm-buttons .ant-btn-dangerous'));
    await waitFor(sel('[data-hook-regenerate]'), 10000);
    await press('Escape', 'Escape', 27);
    await noModal();
    const signedBody2 = JSON.stringify({ eventId: ev + '-sig2', amount: 4, memo: '签名' });
    await expectReject('停用后的正确签名', await read(post(signedBody2, sign(ev + '-sig2', signedBody2))), 401, 'HOOK_CREDENTIAL_INVALID');
    const lastRuns = must(await api('GET', '/automations/' + auto.id + '/runs'), '读运行列表');
    if ((lastRuns.runs ?? lastRuns.items).length !== 3) throw new Error('签名投递只该入队 1 次：' + JSON.stringify(lastRuns).slice(0, 300));
    console.log('✅ 签名模式：页面上生成签名端点，HMAC 投递 202，篡改原文 / 事件号不符 / 过期 / 当 Bearer 用都 401，停用后 401');
  } finally {
    await api('DELETE', '/bases/' + base.id).catch(() => {});
  }
};
const main = async () => {
  const ws = new WebSocket(await browserWs());
  await new Promise((r) => (ws.onopen = r));
  const cdp = new Cdp(ws);
  cdpRef = cdp;
  const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
  send = (m, p) => cdp.send(m, p, sessionId);
  cdp.listeners.push((msg) => {
    if (msg.sessionId !== sessionId) return;
    if (msg.method === 'Runtime.consoleAPICalled' && ['error', 'warning'].includes(msg.params.type)) {
      consoleLog.push('[console.' + msg.params.type + '] ' + msg.params.args.map((a) => a.value ?? a.description ?? '').join(' '));
    }
    if (msg.method === 'Runtime.exceptionThrown') {
      const d = msg.params.exceptionDetails;
      consoleLog.push('[exception] ' + (d.exception?.description ?? d.text));
    }
    if (msg.method === 'Network.loadingFailed' && !msg.params.canceled) {
      consoleLog.push('[network] ' + msg.params.type + ' ' + msg.params.errorText);
    }
  });
  await send('Page.enable');
  await send('Runtime.enable');
  await send('Network.enable');
  await send('Emulation.setDeviceMetricsOverride', { width: W, height: H, deviceScaleFactor: 1, mobile: false });
  page = makePage(send);

  const stamp = new Date().toISOString().slice(11, 19).replace(/:/g, '');
  const BASE_PATH = '/^\\/bases\\/[0-9a-f-]{36}$/.test(location.pathname)';

  // ---------- 0. 首次设置（新库）或登录 ----------
  await go('/');
  const SETUP = 'document.querySelector("[data-setup-form]")';
  const LOGIN = 'document.querySelector("[data-login-form]")';
  const HOME = bodyHas('新建数据空间');
  const initialAuth = await api('GET', '/auth/status');
  if (initialAuth.status !== 200) throw new Error('读取初始化状态失败：' + initialAuth.status);
  await waitFor((initialAuth.json.setupRequired ? SETUP : LOGIN) + ' || ' + HOME, 20000);
  if (await evaluate('Boolean(' + SETUP + ')')) {
    await click(sel('[data-setup-email]'));
    await insertText(EMAIL);
    await click(sel('[data-setup-name]'));
    await insertText('冒烟管理员');
    await click(sel('[data-setup-password]'));
    await insertText(PASSWORD);
    await click(sel('[data-setup-confirm]'));
    await insertText(PASSWORD);
    await click(sel('[data-setup-form] .ant-btn-primary'));
    await waitFor(HOME);
    console.log('✅ 首次设置：设好管理员账号并进入工作台');
  } else if (await evaluate('Boolean(' + LOGIN + ')')) {
    await click(sel('[data-login-email]'));
    await insertText(EMAIL);
    await click(sel('[data-login-password]'));
    await insertText(PASSWORD);
    await click(sel('[data-login-form] .ant-btn-primary'));
    await waitFor(HOME);
    console.log('✅ 登录：进入工作台');
  }
  // 接口调用也登录一份（拿会话 Cookie）
  const signed = await api('POST', '/auth/login', { email: EMAIL, password: PASSWORD });
  if (signed.status !== 200 || !cookie) throw new Error('接口登录失败：' + signed.status + ' ' + JSON.stringify(signed.json));

  if (process.env.MT_E2E_REVIEW_ONLY === '1') {
    await checkUndoContract(evaluate);
    await checkViewConsistency({ api, go, waitFor, evaluate, sel, stamp });
    const layoutTools = {
      base: BASE, page: send, evaluate, wait: waitFor, sleep,
      click: css => click(sel(css)), clickText: (text, css) => click(`[...document.querySelectorAll(${JSON.stringify(css)})].find(e => e.textContent.replace(/\\s/g, '') === ${JSON.stringify(text)})`),
      resize: async (width, height) => {
        await send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
        await sleep(250);
      },
    };
    await checkHomeLayout(layoutTools);
    await checkCompactLayout(layoutTools, { importOnly: true });
    await checkFilterLayout(layoutTools);
    console.log('✅ 真库窄屏筛选、跨日时间搜索与字段范围验证');
    await runReviewSmoke({ api, click, press, go, evaluate, sel, send, byText, waitFor, insertText, sleep, stamp });
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_WINDOW_ONLY === '1') {
    await runGridWindowSmoke(stamp, 1000);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_GRID_ONLY === '1') {
    await runGridEditingSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_TRANSFER_ONLY === '1') {
    await runAutomationTransferSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }

  if (process.env.MT_E2E_PLAN_ONLY === '1') {
    await runPlanSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_FORMAT_ONLY === '1') {
    await runNumberFormatSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_F3_ONLY === '1') {
    await runTextFormatSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_Q1_ONLY === '1') {
    await runDateRangeSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_FLOW_ONLY === '1') {
    await runDataFlowSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_P4_ONLY === '1') {
    await runAggFnsSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }

  // 成员、动态筛选与权限设置共用一张临时任务表。
  {
    const base = (await api('POST', '/bases', { name: '成员权限 ' + stamp })).json;
    const table = (await api('POST', '/bases/' + base.id + '/tables', {
      name: '任务', fields: [{ name: '负责人', type: 'collaborator' }, { name: '创建人', type: 'createdBy' }],
    })).json;
    const who = table.fields.find((f) => f.type === 'collaborator');
    const person = (await api('GET', '/auth/me')).json.user;
    const row = (await api('POST', '/tables/' + table.id + '/records', { data: { [table.primaryFieldId]: '我的任务' } })).json;
    const view = table.views[0].id;
    const url = '/bases/' + base.id + '/' + table.id + '/' + view;
    const cell = sel('[data-cell="' + row.id + ':' + who.id + '"]');
    await go(url);
    await waitFor(cell, 20000);
    await click(cell);
    await sleep(200);
    if (!(await evaluate('Boolean(document.querySelector("[data-cell] .ant-select"))'))) await press('Enter', 'Enter', 13);
    const option = byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', person.name);
    await waitFor(option, 10000);
    await click(option);
    await waitFor(cell + '?.textContent.includes(' + JSON.stringify(person.name) + ')', 10000);
    await sleep(400);
    const saved = await api('GET', '/records/' + row.id);
    if (saved.json.data[who.id]?.[0] !== person.id) throw new Error('网格成员保存失败');
    const filter = { conj: 'and', children: [{ fieldId: who.id, op: 'contains', value: { token: 'currentUser' } }] };
    const patch = await api('PATCH', '/views/' + view, { config: { filter } });
    if (patch.status !== 200) throw new Error(JSON.stringify(patch.json));
    await go(url);
    await waitFor(cell + '?.textContent.includes(' + JSON.stringify(person.name) + ')', 15000);
    await go('/bases/' + base.id + '/settings/permissions');
    await waitFor(byText('button', '保存权限'), 15000);
    await click(byText('button', '保存权限'));
    await waitFor(bodyHas('已保存权限'), 10000);
    const policies = (await api('GET', '/bases/' + base.id + '/permissions')).json.items;
    if (policies[0]?.revision !== 1 || policies[0]?.role !== 'editor') throw new Error('权限保存失败');
    await api('DELETE', '/bases/' + base.id);
    console.log('✅ 成员选择、当前用户视图与权限保存');
    await go('/');
    await waitFor(HOME);
  }
  if (process.env.MT_E2E_PERMISSIONS_ONLY === '1') {
    const invited = await api('POST', '/invites', { role: 'editor' });
    const joined = await apiWith('', 'POST', '/public/invites/' + invited.json.url.split('/').pop() + '/accept', {
      name: '权限编辑者', email: 'permission-' + stamp + '@mtable.test', password: 'member-password-1',
    });
    try {
      await checkPermissionExport(stamp, signed.json.user, joined.json.user.id, joined.cookie);
    } finally {
      await api('DELETE', '/members/' + joined.json.user.id);
    }
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_FORMULA_ONLY === '1') {
    await runFormulaFunctionsSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_SHARE_ONLY === '1') {
    await runPublicShareSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_X2_ONLY === '1') {
    await runFormBrandingSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_X1_ONLY === '1') {
    await runIcsExportSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_V2_ONLY === '1') {
    await runGanttDependencySmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_V3_ONLY === '1') {
    await runViewDuplicateSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_V4_ONLY === '1') {
    await runViewLockSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  const suites = [
    [process.env.MT_E2E_EXTENSIONS_ONLY, runExtensionsSmoke],
    [process.env.MT_E2E_A3_ONLY, runViewVisibilitySmoke],
    [process.env.MT_E2E_V1_ONLY, runGallerySmoke],
  ].filter(([flag]) => flag === '1');
  if (suites.length) {
    for (const [, runSuite] of suites) await runSuite(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_T3_ONLY === '1') {
    await runInboundWebhookSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  if (process.env.MT_E2E_C1_ONLY === '1') {
    await runUndoSmoke(stamp);
    await send('Browser.close').catch(() => {});
    return;
  }
  const anon = await nodeFetch(BASE + '/api/v1/bases');
  if (anon.status !== 401) throw new Error('没登录居然能访问业务接口：' + anon.status);

  // ---------- A. 新建数据空间 ----------
  await click(byText('button', '新建数据空间'));
  await waitFor('document.querySelector(".ant-modal input")');
  await insertText('冒烟 ' + stamp);
  await click('[...document.querySelectorAll(".ant-modal button")].find((b) => b.textContent.trim() === "💰")');
  await click(sel('.ant-modal .ant-btn-primary'));
  await waitFor(BASE_PATH);
  baseId = await evaluate('location.pathname.split("/")[2]');
  console.log('✅ 新建数据空间：' + baseId);

  // ---------- B. 新建表（带一个预置字段「金额」）----------
  await noModal();
  await waitFor(bodyHas('新建表'));
  await click(byText('button', '新建表'));
  await waitFor('document.querySelector(".ant-modal input")');
  await insertText('冒烟表');
  await click(byText('.ant-modal button', '添加字段'));
  await waitFor('document.querySelector(".ant-modal input[placeholder=\\"字段名\\"]")');
  await click(sel('.ant-modal input[placeholder="字段名"]'));
  await insertText('金额');
  await click(sel('.ant-modal .ant-btn-primary'));
  await waitFor('/^\\/bases\\/[^/]+\\/[0-9a-f-]{36}\\/[0-9a-f-]{36}$/.test(location.pathname)');
  await noModal();
  await waitFor(bodyHas('共 0 条记录'));
  const gridPath = await evaluate('location.pathname');
  const tableId = gridPath.split('/')[3];
  const viewId = gridPath.split('/')[4];
  console.log('✅ 新建表：' + tableId);

  // ---------- C. 新增记录并录入两列 ----------
  const cols = await evaluate('document.querySelectorAll("[data-col]").length');
  const draftFieldIds = await evaluate('[...document.querySelectorAll("[data-col]")].map((el) => el.dataset.col)');
  const cell = (row, col) => 'document.querySelectorAll("[data-cell]")[' + (row * cols + col) + ']';
  if (draftFieldIds.length !== 2) throw new Error('冒烟表列数不对：' + draftFieldIds.length);
  await fillNewDraft([[draftFieldIds[0], '第一条'], [draftFieldIds[1], '一百']]);
  await waitFor(bodyHas('共 1 条记录'));
  await go(gridPath);
  await waitFor('document.querySelectorAll("[data-cell]").length >= ' + cols);
  await waitFor(bodyHas('第一条'));
  const saved = await evaluate(cell(0, 1) + '.textContent');
  if (!saved.includes('一百')) throw new Error('刷新后第二列没有保存下来，单元格内容：' + saved);
  console.log('✅ 录入两列，刷新后仍在');

  // ---------- C2. 侧栏切表：点第二张表要真的切过去（别被「没有视图就回第一张」弹回来）----------
  const secondTable = await api('POST', '/bases/' + baseId + '/tables', { name: '第二张表', primaryFieldName: '名称' });
  if (secondTable.status !== 201) throw new Error('建第二张表失败：' + secondTable.status + ' ' + JSON.stringify(secondTable.json));
  const secondId = secondTable.json.id;
  await go(gridPath);
  await waitFor('[...document.querySelectorAll("nav [role=link]")].some((e) => e.textContent.includes("第二张表"))');
  await evaluate('[...document.querySelectorAll("nav [role=link]")].find((e) => e.textContent.includes("第二张表")).click(); true');
  await waitFor('location.pathname.split("/")[3] === ' + JSON.stringify(secondId), 8000);
  await sleep(500);
  if ((await evaluate('location.pathname.split("/")[3]')) !== secondId) throw new Error('点第二张表被弹回了：' + (await evaluate('location.pathname')));
  await evaluate('[...document.querySelectorAll("nav [role=link]")].find((e) => e.textContent.includes("冒烟表")).click(); true');
  await waitFor('location.pathname.split("/")[3] === ' + JSON.stringify(tableId), 8000);
  // 切回来要等表格重新画好，后面那步才点得到工具栏
  await waitFor('[...document.querySelectorAll("button")].some((e) => e.textContent.trim().startsWith("筛选"))', 10000);
  await waitFor('document.querySelectorAll("[data-cell]").length > 0', 10000);
  console.log('✅ 侧栏切表：点第二张表切得过去，再点回来也对');

  // ---------- D. 筛选 ----------
  await click(byText('button', '筛选'));
  const dd = '.ant-dropdown:not(.ant-dropdown-hidden) ';
  await waitFor('document.querySelector("' + dd.trim() + '")');
  await click(byText(dd + 'button', '添加条件'));
  await sleep(500);
  await click(sel(dd + '.ant-select'));
  await click('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find((o) => o.textContent.trim() === "标题")');
  await sleep(500);
    // 值输入框：下拉里唯一的普通输入框（其余是分段控件的单选框和下拉选择器的输入）
  const valueInput = sel(dd + 'input.ant-input');
  await typeIntoInput(valueInput, '第一');
  await waitFor(bodyHas('筛选后'), 8000);
  await waitFor(bodyHas('共 1 条记录'), 8000);
  await typeIntoInput(valueInput, '不存在');
  await waitFor(bodyHas('共 0 条记录'), 8000);
  console.log('✅ 筛选：命中 1 条 → 换个词 0 条');
  await press('Escape', 'Escape', 27);
  await sleep(300);

  // ---------- E. 站内通知 + 深链接：新建记录触发自动化发通知；/bases/:baseId/:tableId?record=<id> 应补上视图并弹出这条记录 ----------
  const table = await api('GET', '/tables/' + tableId);
  const primary = table.json.fields.find((f) => f.isPrimary);
  const amount = table.json.fields.find((f) => f.name === '金额');
  const auto = await api('POST', '/bases/' + baseId + '/automations', {
    name: '冒烟通知',
    tableId,
    trigger: { type: 'record_created', config: {} },
    steps: [{ key: 'n1', type: 'send_notification', config: { to: { kind: 'base' }, title: '有新记录：{{' + primary.id + '}}', recordId: '{{record.id}}' } }],
  });
  if (auto.status !== 201) throw new Error('建自动化失败：' + auto.status + ' ' + JSON.stringify(auto.json));
  await api('POST', '/automations/' + auto.json.id + '/publish');
  await api('PATCH', '/automations/' + auto.json.id, { active: true });
  const rec = await api('POST', '/tables/' + tableId + '/records', { data: { [primary.id]: '第二条' } });
  if (rec.status !== 201) throw new Error('接口新建记录失败：' + rec.status + ' ' + JSON.stringify(rec.json));
  const recordId = rec.json.id;
  // 库是复用的：先把主账号以前（上一轮评论那一步）留下的通知清掉，铃铛数从 0 开始
  for (const n of (await api('GET', '/notifications?limit=100')).json.items ?? []) await api('DELETE', '/notifications/' + n.id);
  let unread = 0;
  for (let i = 0; i < 60 && unread < 1; i += 1) {
    unread = (await api('GET', '/notifications/unread-count')).json.count;
    if (unread < 1) await sleep(250);
  }
  if (unread < 1) throw new Error('等了 15 秒，执行器没有发出站内通知');
  await go('/bases/' + baseId + '/' + tableId + '?record=' + recordId);
  await waitFor(bodyHas('第二条'));
  await waitFor('document.querySelector(".ant-drawer-open")');
  await waitFor('/^\\/bases\\/[^/]+\\/[^/]+\\/[^/]+$/.test(location.pathname) && new URLSearchParams(location.search).get("record") === ' + JSON.stringify(recordId));
  await waitFor(sel('[data-notification-bell]') + '.dataset.unreadCount === "1"');
  await closeDrawer();
  await waitFor('!new URLSearchParams(location.search).has("record")');
  console.log('✅ 站内通知：深链接落到视图并打开记录，铃铛未读 1');
  for (const n of (await api('GET', '/notifications')).json.items) if (n.recordId === recordId) await api('DELETE', '/notifications/' + n.id);

  // ---------- F. 接口复核 + 清理 ----------
  const hit = await api('POST', '/views/' + viewId + '/records/search', { filter: { conj: 'and', children: [{ fieldId: primary.id, op: 'contains', value: '第一' }] }, limit: 50 });
  if (hit.json.page.total !== 1 || hit.json.records[0].data[primary.id] !== '第一条' || hit.json.records[0].data[amount.id] !== '一百') {
    throw new Error('接口查到的和界面录入的不一致：' + JSON.stringify(hit.json));
  }
  // 公式、矩形粘贴、批量修改和跨表搜索走真实接口与界面。
  {
    const made = await api('POST', '/bases/' + baseId + '/tables', { name: '批量测试', primaryFieldName: '名称' });
    if (made.status !== 201) throw new Error('建批量测试表失败：' + JSON.stringify(made.json));
    const t = made.json;
    const addField = async (name) => {
      const r = await api('POST', '/tables/' + t.id + '/fields', { name, type: 'number' });
      if (r.status !== 201) throw new Error('创建数字字段失败：' + JSON.stringify(r.json));
      return r.json;
    };
    const price = await addField('单价');
    const qty = await addField('数量');
    const initial = await api('POST', '/tables/' + t.id + '/records', { data: { [t.primaryFieldId]: '初始', [price.id]: 2, [qty.id]: 3 } });
    if (initial.status !== 201) throw new Error('创建初始记录失败');
    const grid = '/bases/' + baseId + '/' + t.id + '/' + t.views[0].id;
    await go(grid);
    await waitFor(sel('[aria-label="新建字段"]'));
    await click(sel('[aria-label="新建字段"]'));
    await waitFor(sel('#field-drawer-name'));
    await typeIntoInput(sel('#field-drawer-name'), '金额公式');
    await click(sel('button[aria-label="公式"]'));
    await waitFor(sel('#formula-expression'));
    await typeIntoInput(sel('#formula-expression'), '[单价] * [数量]');
    await click(byText('.ant-drawer-open button', '创建字段'));
    await waitFor('!document.querySelector(".ant-drawer-open")');
    const schema = (await api('GET', '/tables/' + t.id)).json;
    const formula = schema.fields.find((f) => f.name === '金额公式');
    if (!formula) throw new Error('公式字段未保存：' + JSON.stringify(schema.fields));
    const first = sel('[data-cell="' + initial.json.id + ':' + t.primaryFieldId + '"]');
    await waitFor(first);
    await click(first);
    await evaluate('(() => { const d = new DataTransfer(); d.setData("text/plain", "批量甲\\t2\\t3\\n批量乙\\t4\\t5\\n批量丙\\t6\\t7"); ' +
      first + '.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, clipboardData: d })); return true; })()');
    await waitFor(bodyHas('共 3 条记录'), 15000);
    const found = await api('POST', '/tables/' + t.id + '/records/search', {
      filter: { conj: 'and', children: [{ fieldId: formula.id, op: 'gt', value: 10 }] },
      sort: [{ fieldId: formula.id, direction: 'desc' }], limit: 10,
    });
    if (found.status !== 200 || found.json.records.length !== 2 || found.json.records[0].derived[formula.id] !== 42)
      throw new Error('公式筛选排序失败：' + JSON.stringify(found.json));
    const stats = await api('POST', '/views/' + t.views[0].id + '/stats', { aggregates: [{ fieldId: formula.id, fn: 'sum' }] });
    if (stats.status !== 200 || stats.json.groups[0].values['0'] !== 68)
      throw new Error('公式统计失败：' + JSON.stringify(stats.json));
    const grouped = await api('POST', '/views/' + t.views[0].id + '/stats', {
      groupBy: [formula.id], aggregates: [{ fieldId: formula.id, fn: 'sum' }],
    });
    const group = grouped.json?.groups?.find((g) => g.count === 1 && g.values?.['0'] === 20);
    if (grouped.status !== 200 || !group?.filter) throw new Error('公式分组失败：' + JSON.stringify(grouped.json));
    const drill = await api('POST', '/tables/' + t.id + '/records/search', { filter: { conj: 'and', children: [group.filter] }, limit: 10 });
    if (drill.status !== 200 || drill.json.records.length !== 1 || drill.json.records[0].derived[formula.id] !== 20)
      throw new Error('公式下钻失败：' + JSON.stringify(drill.json));
    await click(sel('[aria-label="搜索记录"]'));
    await waitFor(sel('[aria-label="搜索记录内容"]'));
    await typeIntoInput(sel('[aria-label="搜索记录内容"]'), '第二张表专用');
    const other = await api('POST', '/tables/' + secondId + '/records', { data: { [secondTable.json.primaryFieldId]: '第二张表专用' } });
    if (other.status !== 201) throw new Error('创建跨表搜索记录失败');
    await click(sel('.ant-modal .ant-select'));
    await click(byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', '所有表'));
    const result = byText('.ant-modal button', '第二张表专用');
    await waitFor(result, 15000);
    await click(result);
    await waitFor('location.pathname.split("/")[3] === ' + JSON.stringify(secondId) + ' && document.querySelector(".ant-drawer-open")', 15000);
    await closeDrawer();
    await go(grid);
    await waitFor(sel('[aria-label="选择已加载的所有记录"]'));
    await click(sel('[aria-label="选择已加载的所有记录"]'));
    await click(byText('button', '批量修改'));
    await waitFor(sel('.ant-modal .ant-select'));
    await click(sel('.ant-modal .ant-select'));
    await click(byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', '数量'));
    await typeIntoInput(sel('.ant-modal .ant-input-number-input'), '4');
    await click(sel('.ant-modal .ant-btn-primary'));
    await noModal();
    const changed = await api('POST', '/tables/' + t.id + '/records/search', { limit: 10 });
    if (changed.json.records.length !== 3 || changed.json.records.some((r) => r.data[qty.id] !== 4))
      throw new Error('批量修改失败：' + JSON.stringify(changed.json));
    await waitFor(sel('[aria-label="选择已加载的所有记录"]'));
    await click(sel('[aria-label="选择已加载的所有记录"]'));
    await click(byText('button', '批量删除'));
    await waitFor(sel('.ant-modal-confirm-btns .ant-btn-dangerous'));
    await click(sel('.ant-modal-confirm-btns .ant-btn-dangerous'));
    await noModal();
    await waitFor(bodyHas('共 0 条记录'), 15000);
    console.log('✅ 公式计算与筛选统计、矩形粘贴、跨表搜索、批量修改及删除');
  }
  const del = await api('DELETE', '/bases/' + baseId);
  if (del.status !== 204) throw new Error('删除测试 Base 失败：' + del.status);
  baseId = null;
  console.log('✅ 接口复核一致，测试数据已删除');

  // ---------- G. 退出登录 → 回登录页 → 再登录 ----------
  await go('/');
  await waitFor(HOME);
  await click(sel('[data-account-menu]'));
  await click(byText('.ant-dropdown:not(.ant-dropdown-hidden) .ant-dropdown-menu-item', '退出登录'));
  await waitFor(LOGIN);
  if ((await evaluate('location.pathname')) !== '/login') throw new Error('退出后没回到登录页：' + (await evaluate('location.pathname')));
  await click(sel('[data-login-email]'));
  await insertText(EMAIL);
  await click(sel('[data-login-password]'));
  await insertText(PASSWORD);
  await click(sel('[data-login-form] .ant-btn-primary'));
  await waitFor(HOME);
  console.log('✅ 退出登录后回登录页，重新登录成功');

  // ---------- H. 实时：接口建 Base / 表 / 记录；第二个标签页改一格，这个页面不刷新也要在 1 秒内跟上 ----------
  baseId = (await api('POST', '/bases', { name: '实时 ' + stamp, icon: '⚡' })).json.id;
  const apiDoc = await api('GET', '/bases/' + baseId + '/openapi.json');
  if (apiDoc.status !== 200) throw new Error('无法读取实服 OpenAPI');
  const { checkPreviewRoutes } = await import('./preview-routes.mjs');
  await checkPreviewRoutes(apiDoc.json);
  const liveTable = (await api('POST', '/bases/' + baseId + '/tables', { name: '实时表', fields: [] })).json;
  const liveView = liveTable.views[0];
  const livePrimary = liveTable.fields.find((f) => f.isPrimary);
  await api('POST', '/tables/' + liveTable.id + '/records', { data: { [livePrimary.id]: '旧标题' } });
  const livePath = '/bases/' + baseId + '/' + liveTable.id + '/' + liveView.id;
  await go(livePath);
  await waitFor(bodyHas('旧标题'));
  // 标记一下：等下靠它证明这个页面没有整个刷新
  await evaluate('window.__mtMarker = 1; true');
  const liveTab = await cdp.send('Target.createTarget', { url: 'about:blank' });
  const liveTabSession = await cdp.send('Target.attachToTarget', { targetId: liveTab.targetId, flatten: true });
  const tab2 = makePage((m, q) => cdp.send(m, q, liveTabSession.sessionId));
  await cdp.send('Target.activateTarget', { targetId: liveTab.targetId });
  await tab2.init();
  await tab2.go(livePath);
  await tab2.waitFor(bodyHas('旧标题'));
  const cols2 = await tab2.evaluate('document.querySelectorAll("[data-col]").length');
  await tab2.click('document.querySelectorAll("[data-cell]")[' + 0 * cols2 + 0 + ']');
  await sleep(200);
  if (!(await tab2.evaluate('Boolean(document.querySelector("[data-cell] input"))'))) await tab2.press('Enter', 'Enter', 13);
  await tab2.waitFor('document.querySelector("[data-cell] input")');
  await tab2.evaluate('document.querySelector("[data-cell] input").select()');
  await tab2.insertText('实时改的');
  const liveStart = Date.now();
  await tab2.press('Enter', 'Enter', 13);
  await tab2.waitFor('[...document.querySelectorAll("[data-cell]")].some(c => c.textContent.trim() === "实时改的")', 10000);
  await cdp.send('Target.activateTarget', { targetId });
  await waitFor('[...document.querySelectorAll("[data-cell]")].some((c) => c.textContent.includes("实时改的"))', 5000);
  const liveTook = Date.now() - liveStart;
  if (!(await evaluate('window.__mtMarker === 1'))) throw new Error('页面整个刷新了，不算实时');
  console.log('✅ 实时：另一个标签页改了一格，这边 ' + liveTook + ' 毫秒内跟上（页面没有刷新）');
  await cdp.send('Target.closeTarget', { targetId: liveTab.targetId }).catch(() => {});
  const liveDel = await api('DELETE', '/bases/' + baseId);
  if (liveDel.status !== 204) throw new Error('删除实时测试 Base 失败：' + liveDel.status);
  baseId = null;

  // ---------- I. 成员与邀请：头像菜单进管理页 → 生成链接 → 新账号经链接加入 → 改角色 → 移出；再走一遍未登录的邀请页 ----------
  // 库是复用的：先清掉上次没清干净的测试成员，再记下现在几个人
  for (const m of (await api('GET', '/members')).json.members) {
    if (m.email && /^(member|commenter)-/.test(m.email) && m.role !== 'owner') await api('DELETE', '/members/' + m.userId);
  }
  await click(sel('[data-account-menu]'));
  await click(byText('.ant-dropdown:not(.ant-dropdown-hidden) .ant-dropdown-menu-item', '成员与邀请'));
  await waitFor('document.querySelector("[data-members]")');
  const before = await evaluate('document.querySelectorAll("[data-member-row]").length');
  if (before < 1) throw new Error('成员列表是空的');
  if ((await evaluate('location.pathname')) !== '/members') throw new Error('没进成员页：' + (await evaluate('location.pathname')));
  await click(sel('[data-invite-create]'));
  await waitFor(sel('[data-invite-url]') + '?.textContent.includes("/invite/")');
  await waitFor('document.querySelectorAll("[data-invite-row]").length === 1');
  const token = (await evaluate(sel('[data-invite-url]') + '.textContent')).split('/').pop();
  const memberEmail = 'member-' + stamp + '@mtable.test';
  const accepted = await apiWith('', 'POST', '/public/invites/' + token + '/accept', { name: '冒烟成员', email: memberEmail, password: 'member-password-1' });
  if (accepted.status !== 201 || accepted.json.workspace?.role !== 'editor') throw new Error('新账号经链接加入失败：' + accepted.status + ' ' + JSON.stringify(accepted.json));
  const memberCookie = accepted.cookie;
  const memberId = accepted.json.user.id;
  await go('/members');
  await waitFor('document.querySelectorAll("[data-member-row]").length === ' + (before + 1));
  const inRow = (suffix) => 'document.querySelector(' + JSON.stringify('[data-member-row][data-user-id="' + memberId + '"]' + suffix) + ')';
  const row = inRow('');
  if (!(await evaluate(row + '.textContent.includes("' + memberEmail + '")'))) throw new Error('成员列表里没有新成员的邮箱');
  // antd 6 的 Select 没有 .ant-select-selector 了，直接点 .ant-select
  await click(inRow(' .ant-select'));
  await click(byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option', '只读成员'));
  await waitFor(row + '.dataset.role === "viewer"', 8000);
  const asViewer = await apiWith(memberCookie, 'GET', '/auth/me');
  if (asViewer.json.workspace?.role !== 'viewer') throw new Error('改角色没生效：' + JSON.stringify(asViewer.json));
  const denied = await apiWith(memberCookie, 'POST', '/bases', { name: '只读成员想建 Base' });
  if (denied.status !== 403) throw new Error('只读成员居然能建 Base：' + denied.status);
  await click(inRow(' [data-member-remove]'));
  await click(byText('.ant-popover:not(.ant-popover-hidden) .ant-btn-primary', '移'));
  await waitFor('document.querySelectorAll("[data-member-row]").length === ' + before, 8000);
  const gone = await apiWith(memberCookie, 'GET', '/auth/me');
  if (gone.json.workspace !== null) throw new Error('移出后还在空间里：' + JSON.stringify(gone.json));
  // 未登录的浏览器走一遍邀请页
  const second = await api('POST', '/invites', { role: 'commenter' });
  const commenterEmail = 'commenter-' + stamp + '@mtable.test';
  await go('/');
  await waitFor(HOME);
  await click(sel('[data-account-menu]'));
  await click(byText('.ant-dropdown:not(.ant-dropdown-hidden) .ant-dropdown-menu-item', '退出登录'));
  await waitFor(LOGIN);
  await go('/invite/' + second.json.url.split('/').pop());
  await waitFor('document.querySelector("[data-invite-form]")');
  await click(sel('[data-invite-name]'));
  await insertText('冒烟评论者');
  await click(sel('[data-invite-email]'));
  await insertText(commenterEmail);
  await click(sel('[data-invite-password]'));
  await insertText('commenter-password-1');
  await click(sel('[data-invite-form] .ant-btn-primary'));
  await waitFor(sel('#workspace-title'));
  if (await evaluate(HOME)) throw new Error('评论者不应有新建数据空间的入口');
  const joined = await evaluate('fetch("/api/v1/auth/me").then((r) => r.json())');
  if (joined.workspace?.role !== 'commenter') throw new Error('邀请页加入后身份不对：' + JSON.stringify(joined));
  console.log('✅ 成员与邀请：链接加入、改角色（只读成员建 Base 被拒 403）、移出、未登录走邀请页加入');
  // 清理：把评论者移出（接口身份是所有者）
  const cleanup = await api('DELETE', '/members/' + joined.user.id);
  if (cleanup.status !== 204) throw new Error('清理测试成员失败：' + cleanup.status);

  // ---------- J. 评论与关注：界面上就某一格写评论 @别人；对方（接口）收 mention；自己关注后对方改记录，铃铛实时 +1；角标挂在对应的格子；解决后消失 ----------
  // 上一段界面还登着刚被移出的评论者（停在「你还没有加入任何空间」），这里点页面上的退出登录换回主账号
  await go('/');
  await waitFor('document.body.innerText.includes("退出登录")');
  await evaluate('[...document.querySelectorAll("a, button")].find((e) => e.textContent.trim() === "退出登录").click(); true');
  await waitFor(LOGIN);
  await click(sel('[data-login-email]'));
  await insertText(EMAIL);
  await click(sel('[data-login-password]'));
  await insertText(PASSWORD);
  await click(sel('[data-login-form] .ant-btn-primary'));
  await waitFor(HOME);
  const me = (await api('GET', '/auth/me')).json;
  // 第二个账号：接口经邀请链接加入
  const inviteC = await api('POST', '/invites', { role: 'editor' });
  const acceptedC = await apiWith('', 'POST', '/public/invites/' + inviteC.json.url.split('/').pop() + '/accept', { name: '冒烟小王', email: 'member-c-' + stamp + '@mtable.test', password: 'member-password-1' });
  if (acceptedC.status !== 201) throw new Error('第二个账号加入失败：' + acceptedC.status + ' ' + JSON.stringify(acceptedC.json));
  const cookieC = acceptedC.cookie;
  const userIdC = acceptedC.json.user.id;
  baseId = (await api('POST', '/bases', { name: '评论 ' + stamp, icon: '💬' })).json.id;
  const cTable = (await api('POST', '/bases/' + baseId + '/tables', { name: '流水', fields: [{ name: '金额', type: 'number' }] })).json;
  const cPrimary = cTable.fields.find((f) => f.isPrimary);
  const cAmount = cTable.fields.find((f) => f.name === '金额');
  const cRecord = (await api('POST', '/tables/' + cTable.id + '/records', { data: { [cPrimary.id]: '聚餐', [cAmount.id]: 300 } })).json;
  const cPath = '/bases/' + baseId + '/' + cTable.id;
  await go(cPath + '?record=' + cRecord.id);
  await waitFor('document.querySelector(".ant-drawer-open .ant-segmented-item")');
  await evaluate('[...document.querySelectorAll(".ant-drawer-open .ant-segmented-item")].find((e) => e.textContent.trim() === "评论").click(); true');
  await waitFor(sel('[data-record-comments]') + ' && ' + sel('[data-comments-empty]'));
  // 评论框左边的下拉：这篇评的是「金额」这一格（antd 的下拉用键盘打开最稳）
  await evaluate(sel('.ant-drawer-open [data-comment-scope] .ant-select-input') + '.focus(); true');
  await press('ArrowDown', 'ArrowDown', 40);
  await waitFor('document.querySelector(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")');
  await evaluate('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find((e) => e.textContent.trim() === "金额").click(); true');
  await waitFor(sel('.ant-drawer-open [data-comment-scope]') + '.dataset.scope === ' + JSON.stringify(cAmount.id), 8000);
  await click(sel('[data-comment-input]'));
  await insertText('@冒烟小王 发票在你那');
  await click(sel('[data-comment-send]'));
  await waitFor(sel('[data-comment-body]') + '?.textContent.includes("发票") && document.querySelector("[data-comment-body] .text-primary")?.textContent === "@冒烟小王"', 8000);
  if (!(await evaluate(sel('[data-comment-field]') + '?.textContent.includes("金额")'))) throw new Error('评论没标出是关于哪个字段');
  await click(sel('[aria-label="表情回应"]'));
  await waitFor(sel('[data-emoji="👍"]'));
  await click(sel('[data-emoji="👍"]'));
  await waitFor(sel('[data-reaction="👍"]') + '?.textContent.includes("1")', 8000);
  await evaluate('if (document.querySelector(".ant-popover:not(.ant-popover-hidden)")) ' + sel('[aria-label="表情回应"]') + '.click(); true');
  // 小王这边（接口）：收到了 mention；他回一条 @老板
  let cNotices = [];
  for (let i = 0; i < 40 && cNotices.length === 0; i += 1) {
    cNotices = (await apiWith(cookieC, 'GET', '/notifications')).json.items.filter((n) => n.kind === 'mention');
    if (cNotices.length === 0) await sleep(250);
  }
  if (cNotices.length !== 1 || !cNotices[0].title.includes('提到了你')) throw new Error('小王没收到提及通知：' + JSON.stringify(cNotices));
  const reply = await apiWith(cookieC, 'POST', '/records/' + cRecord.id + '/comments', { body: '@' + me.user.name + ' 收到，明天给', mentionUserIds: [me.user.id] });
  if (reply.status !== 201) throw new Error('小王评论失败：' + reply.status + ' ' + JSON.stringify(reply.json));
  // 用评论 ID 找到这次生成的通知，避免收件箱刷新时点到以前的提及。
  const replyNotices = await api('GET', '/notifications?limit=100');
  const replyNotice = replyNotices.json.items?.find((n) => n.kind === 'mention' && n.recordId === cRecord.id && n.commentId === reply.json.id);
  if (!replyNotice) throw new Error('没找到本次评论的提及通知：' + reply.json.id);
  // 老板的铃铛不刷新就 +1（实时推的 notifications.changed）
  await waitFor(sel('[data-notification-bell]') + '.dataset.unreadCount === "1"', 10000);
  // 抽屉开着时铃铛在遮罩后面：先关抽屉
  await closeDrawer();
  await waitFor('!document.querySelector(".ant-drawer-open")', 8000);
  await click(sel('[data-notification-bell]'));
  // 回复里又 @ 了一次：按「提到了你」发（同一条评论里同一个人只发一条）
  const replyRow = sel('[data-notification-id="' + replyNotice.id + '"]');
  await waitFor(replyRow + '?.textContent.includes("提到了你")', 8000);
  const inspectReplyRow = () => evaluate(`(() => {
    const el = ${replyRow};
    const rect = el?.getBoundingClientRect();
    const hit = rect && document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
    return {
      rect: rect && { x: rect.x, y: rect.y, width: rect.width, height: rect.height },
      hit: hit?.outerHTML.slice(0, 300) ?? null,
      visible: !!el && !!hit && el.contains(hit),
      panel: document.querySelector('[data-notification-panel]')?.textContent.slice(0, 250) ?? null,
      path: location.pathname, search: location.search
    };
  })()`);
  const beforeClick = await inspectReplyRow();
  await click(replyRow);
  const afterClick = await inspectReplyRow();
  try {
    await waitFor('[...document.querySelectorAll(".ant-drawer-open [data-record-comments] [data-comment-body]")].some((el) => el.textContent.includes("明天给"))', 10000);
    const target = '[data-thread="' + reply.json.id + '"], [data-comment-id="' + reply.json.id + '"]';
    await waitFor('[...document.querySelectorAll(' + JSON.stringify(target) + ')].some((el) => el.closest("[data-thread]")?.classList.contains("ring-2"))', 10000);
  } catch (err) {
    const state = await evaluate('({ path: location.pathname, search: location.search, drawer: document.querySelector(".ant-drawer-open")?.textContent.slice(0, 400) ?? null })');
    throw new Error('提及通知没有打开对应评论：' + JSON.stringify({ notificationId: replyNotice.id, commentId: reply.json.id, beforeClick, afterClick, ...state }) + '；' + err.message);
  }
  // 关注这条记录；小王（接口）改金额 → 铃铛再 +1，是「关注的记录」
  await waitFor(sel('[data-watch="off"]'));
  // 关注按钮裹在 Tooltip 里，坐标点击不稳：直接点它
  await evaluate(sel('[data-watch]') + '.click(); true');
  await waitFor(sel('[data-watch="on"]'), 8000);
  const bumped = await apiWith(cookieC, 'PATCH', '/records/' + cRecord.id, { data: { [cAmount.id]: 999 } });
  if (bumped.status !== 200) throw new Error('小王改记录失败：' + bumped.status + ' ' + JSON.stringify(bumped.json));
  await waitFor(sel('[data-notification-bell]') + '.dataset.unreadCount === "1"', 30000);
  await closeDrawer();
  // 角标：金额那格 1（关于金额的那串），主字段 1（小王新开的那串，评的是整条记录）
  await waitFor(sel('[data-cell="' + cRecord.id + ':' + cAmount.id + '"] [data-comment-count]') + '?.textContent.includes("1")', 8000);
  await waitFor(sel('[data-cell="' + cRecord.id + ':' + cPrimary.id + '"] [data-comment-count]') + '?.textContent.includes("1")', 8000);
  await click(sel('[data-notification-bell]'));
  await waitFor(sel('[data-kind="record_updated"]') + '?.textContent.includes("改了")', 8000);
  if (!(await evaluate(sel('[data-kind="record_updated"]') + '.textContent.includes("300 → 999")'))) throw new Error('「被改了」正文没带变化：' + (await evaluate(sel('[data-kind="record_updated"]') + '.textContent')));
  await click(sel('[data-notification-bell]'));
  // 打开记录 → 标记解决 → 角标消失
  await click(sel('[data-cell="' + cRecord.id + ':' + cPrimary.id + '"] [data-comment-count]'));
  await waitFor(sel('[data-comment-resolve]'), 8000);
  // 解决的是评「整条记录」的那串（小王新开的）：串里没有「关于字段」标记的就是它
  await evaluate('[...document.querySelectorAll(".ant-drawer-open [data-thread]")].find((t) => !t.querySelector("[data-comment-field]")).querySelector("[data-comment-resolve]").click(); true');
  await waitFor(sel('[data-resolved="true"]'), 8000);
  await closeDrawer();
  // 解决的那串不再数：主字段的角标消失；金额那格的角标（关于金额的那串）还在
  await waitFor('!' + sel('[data-cell="' + cRecord.id + ':' + cPrimary.id + '"] [data-comment-count]'), 8000);
  await waitFor(sel('[data-cell="' + cRecord.id + ':' + cAmount.id + '"] [data-comment-count]') + '?.textContent.includes("1")', 8000);
  // 点金额那格的角标：打开评论页签，评论框默认就评这一格
  await click(sel('[data-cell="' + cRecord.id + ':' + cAmount.id + '"] [data-comment-count]'));
  await waitFor('document.querySelector(".ant-drawer-open [data-record-comments]")', 8000);
  await waitFor(sel('.ant-drawer-open [data-comment-scope]') + '.dataset.scope === ' + JSON.stringify(cAmount.id), 8000);
  await closeDrawer();
  console.log('✅ 评论与关注：评某一格并 @提及对方立刻收到、对方回复自己铃铛实时 +1、关注后被改也 +1、角标挂在对应的格子、点角标默认评这一格、解决后消失');

  // 已删除记录的链接应结束在表页，抽屉清理链接参数。
  const removed = await api('POST', '/tables/' + cTable.id + '/records', { data: { [cPrimary.id]: '已删除' } });
  if (removed.status !== 201) throw new Error('创建删除测试记录失败：' + removed.status);
  const removedResult = await api('DELETE', '/records/' + removed.json.id);
  if (removedResult.status !== 204) throw new Error('删除测试记录失败：' + removedResult.status);
  await go(cPath + '?record=' + removed.json.id + '&comments=1');
  await waitFor(bodyHas('记录已删除或无权查看'), 15000);
  await waitFor('!new URLSearchParams(location.search).has("record") && !document.querySelector(".ant-drawer-open")', 15000);

  // ⑪ 导出：CSV 立刻下载；Excel 转后台 → 任务页看它做完 → 下载；通知落地到「导入导出」；删文件后行还在
  rmSync(DL, { recursive: true, force: true });
  mkdirSync(DL, { recursive: true });
  await send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: DL });
  await go(cPath);
  await waitFor(sel('[data-cell="' + cRecord.id + ':' + cPrimary.id + '"]'), 10000);
  await click(byText('button', '导出'));
  await waitFor(sel('[data-export-panel]'));
  await click(sel('[data-export-run]'));
  const csv = await waitDownload([]);
  const csvText = readFileSync(csv, 'utf8');
  if (!csvText.startsWith('\uFEFF') || !csvText.includes('标题,金额') || !csvText.includes('聚餐,999.00')) throw new Error('导出的 CSV 不对：' + JSON.stringify(csvText));
  await waitFor('document.body.textContent.includes("已导出 1 行")', 5000);
  // Excel：转后台，提示里能直接跳任务页
  const unreadBefore = Number(await evaluate(sel('[data-notification-bell]') + '.dataset.unreadCount'));
  await click(byText('button', '导出'));
  await waitFor(sel('[data-export-panel]'));
  await evaluate('[...document.querySelectorAll("[data-export-panel] .ant-radio-wrapper")].find((e) => e.textContent.includes("Excel")).click(); true');
  await click(sel('[data-export-run]'));
  await waitFor('document.body.textContent.includes("转后台处理")', 5000);
  await evaluate(byText('.ant-message-notice button', '查看任务') + '.click(); true');
  await waitFor('location.pathname.endsWith("/settings/import-export")', 10000);
  await waitFor(sel('[data-jobs-list] [data-job]') + ' && [...document.querySelectorAll("[data-job-name]")].some((e) => e.textContent.endsWith(".xlsx"))', 10000);
  const xlsxRow = '[...document.querySelectorAll("[data-job]")].find((e) => e.querySelector("[data-job-name]").textContent.endsWith(".xlsx"))';
  for (let i = 0; i < 100 && (await evaluate(xlsxRow + '.dataset.jobStatus')) !== 'done'; i += 1) await sleep(300);
  if ((await evaluate(xlsxRow + '.dataset.jobStatus')) !== 'done') throw new Error('Excel 导出 30 秒没做完：' + (await evaluate(xlsxRow + '.textContent')));
  await evaluate(xlsxRow + '.querySelector("[data-job-download]").click(); true');
  const xlsx = await waitDownload([csv.split('/').pop()]);
  if (readFileSync(xlsx).subarray(0, 2).toString('latin1') !== 'PK') throw new Error('下载的不是 XLSX');
  // 做完的通知（实时 +1），点开落到「导入导出」
  await waitFor(sel('[data-notification-bell]') + '.dataset.unreadCount === ' + JSON.stringify(String(unreadBefore + 1)), 30000);
  await click(sel('[data-notification-bell]'));
  await waitFor(sel('[data-kind="export_ready"]'), 8000);
  await evaluate(sel('[data-kind="export_ready"]') + '.click(); true');
  await waitFor('location.pathname.endsWith("/settings/import-export")', 10000);
  // 删文件：行留着当日志，显示「文件已删除」，不能再下
  await evaluate(xlsxRow + '.querySelector("[data-job-delete]").click(); true');
  await click(byText('.ant-popconfirm-buttons button', '删除文件'));
  await waitFor(xlsxRow + '.textContent.includes("文件已删除") && !' + xlsxRow + '.querySelector("[data-job-download]")', 8000);
  console.log('✅ 导出：CSV 立刻下载（BOM、内容对）、Excel 转后台、任务页实时做完并下载、通知落地到导入导出、删文件后行还在');

  // ⑫ 导入：从表里点开默认导到这张表（同名列自动对上）→ 当场导完 → 网格实时多出一行 → 任务页有记录
  await go(cPath);
  await waitFor(sel('[data-cell="' + cRecord.id + ':' + cPrimary.id + '"]'), 10000);
  const rowsBefore = await evaluate('document.querySelectorAll(' + JSON.stringify('[data-cell$=":' + cPrimary.id + '"]') + ').length');
  await click(byText('button', '导入'));
  await waitFor(sel('[data-import-wizard]'));
  await evaluate('(() => { const input = document.querySelector("[data-import-file]"); const dt = new DataTransfer(); dt.items.add(new File(["标题,金额\\r\\n导入的甲,12.5\\r\\n导入的乙,abc\\r\\n"], "联调.csv", { type: "text/csv" })); input.files = dt.files; input.dispatchEvent(new Event("change", { bubbles: true })); return true; })()');
  await waitFor(sel('[data-import-drop]') + '.textContent.includes("联调.csv")');
  await click(sel('[data-import-analyze]'));
  await waitFor(sel('[data-import-map]'), 20000);
  const importMode = await evaluate(sel('[data-import-table] .ant-select-content') + '.getAttribute("title")');
  if (importMode !== '流水') throw new Error('从表里点开导入默认没导到这张表：' + importMode);
  await click(sel('[data-import-next]'));
  await waitFor(sel('[data-import-options]'));
  await click(sel('[data-import-start]'));
  await waitFor(sel('[data-import-result]'), 30000);
  const importResult = await evaluate(sel('[data-import-result]') + '.innerText');
  if (!importResult.includes('导入 1 行') || !importResult.includes('跳过 1 行')) throw new Error('导入结果不对：' + importResult);
  await evaluate('[...document.querySelectorAll(".ant-modal-footer button")].find((e) => e.textContent.split(" ").join("") === "完成").click(); true');
  await noModal();
  await waitFor('document.body.innerText.includes("导入的甲")', 10000);
  if ((await evaluate('document.querySelectorAll(' + JSON.stringify('[data-cell$=":' + cPrimary.id + '"]') + ').length')) !== rowsBefore + 1) throw new Error('导入后网格行数没 +1');
  await go('/bases/' + baseId + '/settings/import-export');
  await waitFor(sel('[data-jobs-list]') + ' && [...document.querySelectorAll("[data-job]")].some((e) => e.querySelector("[data-job-name]").textContent === "联调.csv" && e.getAttribute("data-job-status") === "done")', 10000);
  const importRow = '[...document.querySelectorAll("[data-job]")].find((e) => e.querySelector("[data-job-name]").textContent === "联调.csv")';
  if (!(await evaluate(importRow + '.textContent')).includes('导入 1 行，跳过 1 行')) throw new Error('任务页那一行不对：' + (await evaluate(importRow + '.textContent')));
  console.log('✅ 导入：从表里点开默认导到这张表、同名列自动对上、当场导完、网格实时多出一行、任务页记一笔');

  // ⑫b 多个 sheet 导进同一张表、同名列类型不一样：先问人，不替人决定
  await go(cPath);
  await waitFor(sel('[data-cell="' + cRecord.id + ':' + cPrimary.id + '"]'), 10000);
  await click(byText('button', '导入'));
  await waitFor(sel('[data-import-wizard]'));
  const clashXlsx = readFileSync(new URL('./fixtures/two-sheets-clash.xlsx', import.meta.url)).toString('base64');
  await evaluate('(() => { const input = document.querySelector("[data-import-file]"); const dt = new DataTransfer(); dt.items.add(new File([Uint8Array.from(atob(' + JSON.stringify(clashXlsx) + '), (c) => c.charCodeAt(0))], "两月.xlsx", { type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" })); input.files = dt.files; input.dispatchEvent(new Event("change", { bubbles: true })); return true; })()');
  await waitFor(sel('[data-import-drop]') + '.textContent.includes("两月.xlsx")');
  await click(sel('[data-import-analyze]'));
  await waitFor(sel('[data-import-map]'), 20000);
  await waitFor(sel('[data-import-clash]'), 10000);
  const clashText = await evaluate(sel('[data-import-clash]') + '.innerText');
  if (!clashText.includes('都叫「备注」，类型不一样')) throw new Error('同名不同型没提示：' + clashText);
  if (!(await evaluate('document.body.innerText.includes("先定一下合不合并")'))) throw new Error('同名不同型没拦住提交');
  await click(sel('[data-import-clash-merge]'));
  await waitFor('!' + sel('[data-import-clash]'), 8000);
  await click(sel('[data-import-next]'));
  await waitFor(sel('[data-import-options]'));
  await click(sel('[data-import-start]'));
  await waitFor(sel('[data-import-result]'), 30000);
  const clashResult = await evaluate(sel('[data-import-result]') + '.innerText');
  // 结果按目标表汇总，同一张表只有一行，同时核对导入数和只创建一次的字段。
  const resultRows = await evaluate('document.querySelectorAll("[data-import-table-result]").length');
  if (resultRows !== 1 || !clashResult.includes('导入 2 行') || !clashResult.includes('新建 1 个字段')
    || /回滚|跳过/.test(clashResult)) throw new Error('两个 sheet 合并后的分表结果不对：' + clashResult);
  await evaluate('[...document.querySelectorAll(".ant-modal-footer button")].find((e) => e.textContent.split(" ").join("") === "完成").click(); true');
  await noModal();
  // 两行都进了同一张表、落在同一个「备注」上，且类型是第一张 sheet 的单行文本
  const clashFields = (await api('GET', '/tables/' + cTable.id)).json.fields;
  const notes = clashFields.filter((f) => f.name === '备注');
  // 第一张 sheet 的「备注」样本是短文本，建议的是单行文本；合并后跟它走（不是数字）
  if (notes.length !== 1 || notes[0].type !== 'singleLineText') throw new Error('合并后的「备注」不对：' + JSON.stringify(notes));
  const clashRecs = (await api('POST', '/views/' + cTable.views[0].id + '/records/search', { limit: 100 })).json.records;
  const noteValues = clashRecs.map((r) => r.data[notes[0].id]).filter((v) => v !== null && v !== undefined).sort();
  if (noteValues.length !== 2 || !noteValues.includes('文本') || !noteValues.includes('22')) throw new Error('两个 sheet 的值没落到同一列：' + JSON.stringify(noteValues));
  console.log('✅ 多 sheet 同名不同型：先摆出冲突、拦住提交，选「合成一个字段」后两行都落进同一个列（跟第一个 sheet 的类型）');

  await runPlanSmoke(stamp);
  await runDataFlowSmoke(stamp);
  await runAutomationTransferSmoke(stamp);
  await runPublicShareSmoke(stamp);
  await runInboundWebhookSmoke(stamp);
  await runGridEditingSmoke(stamp);
  await runGridWindowSmoke(stamp);
  await runTextFormatSmoke(stamp);
  await runDateRangeSmoke(stamp);
  await runGanttDependencySmoke(stamp);
  await runAggFnsSmoke(stamp);

  // ⑬ 附件：建附件字段 → 记录抽屉里拖文件进去 → 保存 → 格子里是缩略图 → 点开看大图；.exe 接口 415
  const attField = (await api('POST', '/tables/' + cTable.id + '/fields', { name: '票据', type: 'attachment' })).json;
  const imported = (await api('POST', '/views/' + cTable.views[0].id + '/records/search', { limit: 100 })).json.records.find((r) => r.data[cPrimary.id] === '导入的甲');
  await go(cPath + '?record=' + imported.id);
  await waitFor(sel('.ant-drawer-open [data-attachment-field]'), 10000);
  await evaluate('(() => { const input = document.querySelector("[data-attachment-field] input[data-attachment-input]"); const dt = new DataTransfer(); dt.items.add(new File([Uint8Array.from(atob("iVBORw0KGgoAAAANSUhEUgAAAEAAAAAwCAIAAAAuKetIAAAAY0lEQVR4nO3PQQkAMAzAwAqrfxUTMxF7HINABFzm7H7dcEEDWtCAFjSgBQ1oQQNa0IAWNKAFDWhBA1rQgBY0oAUNaEEDWtCAFjSgBQ1oQQNa0IAWNKAFDWhBA1rQgBY0oAWPXQsp8OKCSqicAAAAAElFTkSuQmCC"), (c) => c.charCodeAt(0))], "红图.png", { type: "image/png" })); dt.items.add(new File(["%PDF-1.4 x"], "合同.pdf", { type: "application/pdf" })); input.files = dt.files; input.dispatchEvent(new Event("change", { bubbles: true })); return true; })()');
  await waitFor('document.querySelectorAll(".ant-drawer-open [data-file-item]").length === 2 && !document.querySelector("[data-file-uploading]")', 20000);
  const drawerFiles = await evaluate('[...document.querySelectorAll(".ant-drawer-open [data-file-item]")].map((e) => e.textContent.replace(/\\s+/g, " ").trim()).join(" | ")');
  if (!drawerFiles.includes('红图.png') || !drawerFiles.includes('合同.pdf')) throw new Error('抽屉里的附件不对：' + drawerFiles);
  await evaluate('[...document.querySelectorAll(".ant-drawer-open button")].find((e) => e.textContent.split(" ").join("").startsWith("保存")).click(); true');
  await waitFor(sel('[data-cell="' + imported.id + ':' + attField.id + '"] [data-attachments="2"]'), 30000);
  const thumb = await evaluate('(() => { const c = document.querySelector(' + JSON.stringify('[data-cell="' + imported.id + ':' + attField.id + '"]') + '); return { src: c.querySelector("img")?.getAttribute("src") ?? "", links: [...c.querySelectorAll("[data-file-open]")].map((a) => a.getAttribute("href") + " " + (a.download || "inline")).join(" | ") }; })()');
  if (!thumb.src.startsWith('/api/v1/files/')) throw new Error('格子里没有缩略图：' + JSON.stringify(thumb));
  const fileHead = await evaluate('fetch(' + JSON.stringify(thumb.src) + ').then(async (r) => r.headers.get("content-type") + " " + r.headers.get("content-disposition").split(";")[0] + " " + (await r.arrayBuffer()).byteLength)');
  if (!fileHead.startsWith('image/png inline ')) throw new Error('下载图片的头不对：' + fileHead);
  const stored = (await api('GET', '/records/' + imported.id)).json.data[attField.id];
  // 两个文件并发上传，先后顺序不定：按类型找，不按下标
  const png = stored.find((f) => f.mimeType === 'image/png');
  if (stored.length !== 2 || !png || png.width !== 64 || png.height !== 48) throw new Error('记录里的清单不对：' + JSON.stringify(stored));
  await closeDrawer();
  await waitFor('!document.querySelector(".ant-drawer-open")');
  await click(sel('[data-cell="' + imported.id + ':' + attField.id + '"] .ant-image'));
  await waitFor('document.querySelector(".ant-image-preview-img")', 5000);
  await press('Escape');
  await sleep(300);
  const exeRes = await nodeFetch(BASE + '/api/v1/tables/' + cTable.id + '/files', { method: 'POST', headers: { origin: BASE, cookie }, body: (() => { const f = new FormData(); f.append('file', new Blob(['MZ123']), 'setup.exe'); return f; })() });
  if (exeRes.status !== 415 || (await exeRes.json()).error.code !== 'FILE_TYPE_BLOCKED') throw new Error('.exe 没被挡：' + exeRes.status);
  console.log('✅ 附件：抽屉里传两个文件、保存后格子是缩略图（' + fileHead + '）、点开看大图、.exe 被挡 415');

  // ⑭ 回收站：删一个字段 → 数据空间设置的回收站里看到 → 恢复 → 字段带着原 id 回来 → 再删 → 彻底删除要输入名字
  const noteResult = await api('POST', '/tables/' + cTable.id + '/fields', { name: '回收站备注', type: 'singleLineText' });
  if (noteResult.status !== 201) throw new Error('创建回收站测试字段失败：' + JSON.stringify(noteResult.json));
  const note = noteResult.json;
  const deleted = await api('DELETE', '/fields/' + note.id);
  if (deleted.status !== 204) throw new Error('删除回收站测试字段失败：' + JSON.stringify(deleted.json));
  await go('/bases/' + baseId + '/settings/trash');
  // 列表容器也会在加载时渲染，等到这条字段实际出现。
  await waitFor(sel('[data-trash-kind="field"][data-trash-id="' + note.id + '"]'), 15000);
  const myName = (await api('GET', '/auth/me')).json.user.name;
  const item = await evaluate('(() => { const el = document.querySelector(' + JSON.stringify('[data-trash-kind="field"][data-trash-id="' + note.id + '"]') + '); return el ? { name: el.querySelector("[data-trash-name]").textContent, who: el.textContent } : null; })()');
  if (!item || item.name !== '回收站备注' || !item.who.includes(myName + ' 删除于')) throw new Error('回收站里没有这个字段：' + JSON.stringify(item));
  await evaluate('document.querySelector(' + JSON.stringify('[data-trash-kind="field"][data-trash-id="' + note.id + '"] [data-trash-restore]') + ').click(); true');
  await waitFor('!document.querySelector(' + JSON.stringify('[data-trash-kind="field"][data-trash-id="' + note.id + '"]') + ')', 10000);
  const back = (await api('GET', '/tables/' + cTable.id)).json.fields.find((f) => f.id === note.id);
  if (!back || back.name !== '回收站备注') throw new Error('恢复后字段没回来：' + JSON.stringify(back));
  await api('DELETE', '/fields/' + note.id);
  await waitFor(sel('[data-trash-kind="field"][data-trash-id="' + note.id + '"]'), 10000);
  await evaluate('document.querySelector(' + JSON.stringify('[data-trash-kind="field"][data-trash-id="' + note.id + '"] [data-trash-purge]') + ').click(); true');
  await waitFor(sel('.ant-modal [aria-label=输入名字确认]'), 5000);
  await typeIntoInput(sel('.ant-modal [aria-label=输入名字确认]'), '回收站备注');
  await evaluate('[...document.querySelectorAll(".ant-modal-footer button")].find((e) => !e.disabled && e.textContent.split(" ").join("") === "彻底删除").click(); true');
  await waitFor('!document.querySelector(".ant-modal-wrap")', 10000);
  const noteGone = (await api('GET', '/tables/' + cTable.id)).json.fields.some((f) => f.id === note.id);
  if (noteGone) throw new Error('彻底删除后字段还在');
  console.log('✅ 回收站：删掉的字段在回收站里（谁删的、什么时候都在）→ 恢复带原 id 回来 → 彻底删除要输入名字');

  // ⑮ MCP：数据空间设置里建一个 key（明文只出现一次）→ 用它走一遍 initialize / tools/list / 查字段 / 建记录
  //     → 界面上不刷新也能看到 → 越界的表被拒 → 撤销后立刻失效
  await go('/bases/' + baseId + '/settings/mcp');
  await waitFor(sel('[data-mcp-panel]'), 10000);
  if (!(await evaluate(sel('[data-mcp-empty]') + '?.textContent.includes("还没有密钥")'))) throw new Error('MCP 页签没有空态');
  await evaluate(sel('[data-mcp-key-new]') + '.click(); true');
  await waitFor(sel('[data-mcp-key-name-input]'), 5000);
  await typeIntoInput(sel('[data-mcp-key-name-input]'), '冒烟智能体');
  // 能力选「可读写」（默认只读）：antd 的下拉要先聚焦再用方向键展开
  await evaluate(sel('.ant-modal [data-mcp-scope] .ant-select-input') + '.focus(); true');
  await press('ArrowDown', 'ArrowDown', 40);
  await waitFor(sel('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option'), 5000);
  await evaluate('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find((e) => e.textContent.trim() === "可读写").click(); true');
  await sleep(300);
  await evaluate('[...document.querySelectorAll(".ant-modal-footer button")].find((e) => e.textContent.split(" ").join("") === "创建").click(); true');
  await waitFor(sel('[data-mcp-token]'), 10000);
  const mcpToken = await evaluate(sel('[data-mcp-token]') + '.textContent.trim()');
  if (!mcpToken.startsWith('mtk_')) throw new Error('明文不是 mtk_ 开头：' + mcpToken);
  if (!(await evaluate(sel('[data-mcp-snippet]') + '?.textContent.includes("/api/v1/mcp")'))) throw new Error('没给出配置片段');
  await waitFor(sel('[data-mcp-key]'), 10000);
  const mcpKeyId = await evaluate(sel('[data-mcp-key]') + '.dataset.mcpKey');
  const mcpRpc = async (body) => {
    const res = await nodeFetch(BASE + '/api/v1/mcp', { method: 'POST', headers: { 'content-type': 'application/json', 'x-api-key': mcpToken }, body: JSON.stringify(body) });
    return { status: res.status, json: await res.json() };
  };
  const mcpInit = await mcpRpc({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-11-25' } });
  if (mcpInit.json.result?.protocolVersion !== '2025-11-25' || mcpInit.json.result?.serverInfo?.name !== 'mtable') throw new Error('initialize 不对：' + JSON.stringify(mcpInit.json));
  const mcpTools = await mcpRpc({ jsonrpc: '2.0', id: 2, method: 'tools/list' });
  if (mcpTools.json.result?.tools?.length !== 15) throw new Error('工具不是 15 个：' + JSON.stringify(mcpTools.json.result));
  const mcpCall = async (name, args) => {
    const reply = await mcpRpc({ jsonrpc: '2.0', id: 20, method: 'tools/call', params: { name, arguments: args } });
    if (reply.json.result?.isError !== false) throw new Error(name + ' 失败：' + JSON.stringify(reply.json));
    return reply.json.result.structuredContent;
  };
  const mcpTable = await mcpCall('createTable', { name: 'MCP账户', primaryFieldName: '账户名' });
  await mcpCall('updateTable', { table: mcpTable.table.id, changes: { name: 'MCP客户', description: '结构冒烟' } });
  const mcpField = await mcpCall('createField', { table: mcpTable.table.id, field: { name: '余额', type: 'number' } });
  await mcpCall('updateField', { table: mcpTable.table.id, field: mcpField.field.id, changes: { name: '账户余额' } });
  const mcpStructure = await mcpCall('getTableSchema', { table: mcpTable.table.id });
  if (mcpStructure.table.name !== 'MCP客户' || !mcpStructure.fields.some((f) => f.name === '账户余额')) throw new Error('MCP 结构更新未生效');
  const mcpSchema = await mcpRpc({ jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: 'getTableSchema', arguments: { table: cTable.name } } });
  const mcpFields = (mcpSchema.json.result?.structuredContent?.fields ?? []).map((f) => f.name);
  if (!mcpFields.includes('金额')) throw new Error('查不到金额字段：' + JSON.stringify(mcpSchema.json.result));
  const mcpCreated = await mcpRpc({ jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'createRecords', arguments: { table: cTable.name, records: [{ 金额: 66 }] } } });
  if (!mcpCreated.json.result?.structuredContent?.created?.[0]?.id) throw new Error('智能体没建出记录：' + JSON.stringify(mcpCreated.json.result));
  // 界面上不刷新也能看到（智能体写的就是普通记录，实时推送照常）
  await go('/bases/' + baseId + '/' + cTable.id + '/' + cTable.views[0].id);
  await waitFor('document.body.innerText.includes("66")', 30000);
  // 越界：另一个 Base 的表
  const otherBase = (await api('POST', '/bases', { name: 'MCP越界-' + Date.now().toString(36) })).json;
  const otherTable = (await api('POST', '/bases/' + otherBase.id + '/tables', { name: '别处', fields: [] })).json;
  const mcpCross = await mcpRpc({ jsonrpc: '2.0', id: 5, method: 'tools/call', params: { name: 'getTableSchema', arguments: { table: otherTable.id } } });
  if (mcpCross.json.result?.structuredContent?.code !== 'MCP_BASE_MISMATCH') throw new Error('越界没被拒：' + JSON.stringify(mcpCross.json.result));
  await api('DELETE', '/bases/' + otherBase.id);
  // 撤销：下一次调用就 401
  await go('/bases/' + baseId + '/settings/mcp');
  await waitFor(sel('[data-mcp-key="' + mcpKeyId + '"] [data-mcp-key-revoke]'), 10000);
  await evaluate(sel('[data-mcp-key="' + mcpKeyId + '"] [data-mcp-key-revoke]') + '.click(); true');
  await click(sel('.ant-popconfirm-buttons .ant-btn-primary'));
  await waitFor(sel('[data-mcp-key="' + mcpKeyId + '"]') + '?.dataset.mcpKeyState === "revoked"', 10000);
  const mcpAfter = await mcpRpc({ jsonrpc: '2.0', id: 6, method: 'ping' });
  if (mcpAfter.status !== 401 || mcpAfter.json?.error?.code !== 'MCP_KEY_INVALID') throw new Error('撤销后还能用：' + JSON.stringify(mcpAfter));
  console.log('✅ MCP：建 key → 创建和更新表与字段 → 写记录实时显示 → 越界被拒 → 撤销后立刻 401');

  // ⑯ 目录（LDAP）登录：只有这个部署接了目录才跑（CI 没接，跳过）
  //    看登录页的标签与提示语 → 用目录账号进 → 显示名取自目录 → 密码页签说由目录管理 → 换回主账号
  const authStatus = await (await nodeFetch(BASE + '/api/v1/auth/status')).json();
  if (!authStatus.ldap?.enabled) {
    console.log('（这个部署没接目录登录，跳过 LDAP 一步）');
  } else {
    const LDAP_LOGIN = process.env.MT_E2E_LDAP_LOGIN || 'zhangsan';
    const LDAP_PASSWORD = process.env.MT_E2E_LDAP_PASSWORD || 'zhangsan-pw';
    const LDAP_NAME = process.env.MT_E2E_LDAP_NAME || '张三';
    await go('/');
    await waitFor(HOME);
    await click(sel('[data-account-menu]'));
    await click(byText('.ant-dropdown:not(.ant-dropdown-hidden) .ant-dropdown-menu-item', '退出登录'));
    await waitFor(LOGIN);
    const loginLabel = await evaluate(sel('[data-login-form] label') + '.textContent.trim()');
    if (!loginLabel.startsWith('账号或邮箱')) throw new Error('接了目录，登录页标签还不是「账号或邮箱」：' + loginLabel);
    if (!(await evaluate('Boolean(document.querySelector("[data-login-hint]"))'))) throw new Error('接了目录，登录页没有提示语');
    await click(sel('[data-login-email]'));
    await insertText(LDAP_LOGIN);
    await click(sel('[data-login-password]'));
    await insertText(LDAP_PASSWORD);
    await click(sel('[data-login-form] .ant-btn-primary'));
    await waitFor(HOME);
    const ldapMe = await evaluate('fetch("/api/v1/auth/me").then((r) => r.json())');
    if (ldapMe?.user?.source !== 'ldap') throw new Error('目录账号的 source 不是 ldap：' + JSON.stringify(ldapMe));
    if (ldapMe?.user?.name !== LDAP_NAME) throw new Error('显示名没取自目录：' + ldapMe?.user?.name);
    // 密码页签：整块换成说明文字，不发请求
    await click(sel('[data-account-menu]'));
    await waitFor(sel('.ant-dropdown:not(.ant-dropdown-hidden)'));
    await evaluate('(() => { const el = ' + byText('.ant-dropdown-menu-item', '账号设置') + '; if (el) el.click(); return true; })()');
    await waitFor(sel('.ant-drawer-open'), 10000);
    await evaluate('(() => { const el = ' + byText('.ant-drawer-open .ant-tabs-tab', '密码') + '; if (el) el.click(); return true; })()');
    await waitFor(sel('[data-account-password-ldap]'), 10000);
    if (await evaluate('Boolean(document.querySelector("[data-account-password]"))')) throw new Error('目录账号还显示着改密码的表单');
    await closeDrawer();
    // 换回主账号：后面的清理与收尾都按 owner 走
    await click(sel('[data-account-menu]'));
    await click(byText('.ant-dropdown:not(.ant-dropdown-hidden) .ant-dropdown-menu-item', '退出登录'));
    await waitFor(LOGIN);
    await click(sel('[data-login-email]'));
    await insertText(EMAIL);
    await click(sel('[data-login-password]'));
    await insertText(PASSWORD);
    await click(sel('[data-login-form] .ant-btn-primary'));
    await waitFor(HOME);
    console.log('✅ 目录登录：登录页是「账号或邮箱」+ 提示语 → 目录账号直接进（显示名取自目录、source=ldap）→ 密码页签说由目录管理 → 换回主账号');
  }

  // ---------- ⑰ M7 关联字段：真后端双向镜像——picker 挂链、对端立现、删记录两端摘链 ----------
  {
    const m7Base = (await api('POST', '/bases', { name: 'M7冒烟 ' + stamp })).json;
    const accT = (await api('POST', '/bases/' + m7Base.id + '/tables', { name: '账户', primaryFieldName: '户名' })).json;
    const flowT = (await api('POST', '/bases/' + m7Base.id + '/tables', { name: '流水', fields: [{ name: '金额', type: 'number' }] })).json;
    const accName = accT.fields.find((f) => f.isPrimary);
    const flowPrimary = flowT.fields.find((f) => f.isPrimary);
    const flowAmount = flowT.fields.find((f) => f.name === '金额');
    const cardAcc = (await api('POST', '/tables/' + accT.id + '/records', { data: { [accName.id]: '工资卡' } })).json;
    await api('POST', '/tables/' + accT.id + '/records', { data: { [accName.id]: '现金' } });
    const buyRec = (await api('POST', '/tables/' + flowT.id + '/records', { data: { [flowPrimary.id]: '买菜', [flowAmount.id]: 300 } })).json;
    await api('POST', '/tables/' + flowT.id + '/records', { data: { [flowPrimary.id]: '加油', [flowAmount.id]: 50 } });
    // 双向关联：流水.账户 ↔ 账户.<反向字段>（反向字段应自动建出并回填 reverseFieldId）
    const linkField = (await api('POST', '/tables/' + flowT.id + '/fields', { name: '账户', type: 'link', options: { tableId: accT.id, bidirectional: true } })).json;
    const accSchema = (await api('GET', '/tables/' + accT.id)).json;
    const back = accSchema.fields.find((f) => f.type === 'link');
    if (!back || back.options?.reverseFieldId !== linkField.id) throw new Error('反向字段没有自动建出：' + JSON.stringify(accSchema.fields.map((f) => ({ n: f.name, t: f.type }))));

    const gridReady = async () => {
      await waitFor('document.querySelectorAll("[data-cell]").length > 0', 30000);
      await waitFor('document.querySelectorAll("[data-col]").length > 0', 10000);
      return await evaluate('document.querySelectorAll("[data-col]").length');
    };
    const cellAt = (row, col) => 'document.querySelectorAll("[data-cell]")[' + (row * colCount + col) + ']';
    let colCount = 0;

    // 流水表：给「买菜」挂「工资卡」（格子 → 搜索下拉 → 选择）
    await go('/bases/' + m7Base.id + '/' + flowT.id + '/' + flowT.views[0].id);
    colCount = await gridReady();
    if (colCount !== 3) throw new Error('流水表列数不对（标题/金额/账户）：' + colCount);
    await click(cellAt(0, 2));
    await sleep(200);
    if (!(await evaluate('Boolean(document.querySelector("[data-link-select]"))'))) await press('Enter', 'Enter', 13);
    await waitFor(sel('[data-link-select]'), 10000);
    await waitFor('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].some((e) => e.textContent.includes("工资卡"))', 10000);
    await click('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find((e) => e.textContent.includes("工资卡"))');
    // 多选可连续选择，离开单元格后保存。
    await click(sel('[data-col]'));
    await waitFor('!document.querySelector("[data-cell] [data-link-select]")', 10000);
    await sleep(600);
    await waitFor(cellAt(0, 2) + '?.textContent.includes("工资卡")', 15000);

    // 对端账户表：「工资卡」行镜像出现「买菜」chip（同事务镜像写）
    await go('/bases/' + m7Base.id + '/' + accT.id + '/' + accT.views[0].id);
    colCount = await gridReady();
    if (colCount !== 2) throw new Error('账户表列数不对（户名/流水记录）：' + colCount);
    await waitFor(cellAt(0, 1) + '?.textContent.includes("买菜")', 15000);
    const mirrored = (await api('GET', '/records/' + cardAcc.id)).json;
    if (mirrored.data?.[back.id]?.[0] !== buyRec.id) throw new Error('对端记录没有镜像挂链：' + JSON.stringify(mirrored.data));
    console.log('✅ M7 关联：picker 挂链上 chip，对端账户行镜像立现（接口验证同事务镜像写）');

    // 删掉流水记录 → 两端摘链（D4）
    await api('DELETE', '/records/' + buyRec.id);
    await go('/bases/' + m7Base.id + '/' + accT.id + '/' + accT.views[0].id);
    colCount = await gridReady();
    await waitFor('!' + cellAt(0, 1) + '?.textContent.includes("买菜")', 15000);
    const cleared = (await api('GET', '/records/' + cardAcc.id)).json;
    const leftIds = cleared.data?.[back.id] ?? [];
    if (leftIds.includes(buyRec.id)) throw new Error('删记录后对端还挂着链：' + JSON.stringify(leftIds));
    console.log('✅ M7 摘链：删记录后对端 chip 消失（D4）');
    await api('POST', '/tables/' + flowT.id + '/records', { data: { [flowPrimary.id]: '测试流水', [flowAmount.id]: 25, [linkField.id]: [cardAcc.id] } });
    const roll = await api('POST', '/tables/' + accT.id + '/fields', { name: '流水汇总', type: 'rollup',
      options: { linkFieldId: back.id, targetFieldId: flowAmount.id, agg: 'sum' } });
    if (roll.status !== 201) throw new Error('创建汇总失败：' + JSON.stringify(roll.json));
    const remaining = await api('POST', '/tables/' + accT.id + '/fields', { name: '剩余预算', type: 'formula',
      options: { expression: '100 - {' + roll.json.id + '}', resultType: 'number' } });
    if (remaining.status !== 201) throw new Error('创建汇总公式失败：' + JSON.stringify(remaining.json));
    const withRollup = (await api('GET', '/records/' + cardAcc.id)).json;
    if (withRollup.derived?.[roll.json.id] !== 25 || withRollup.derived?.[remaining.json.id] !== 75)
      throw new Error('公式没有读取关联汇总：' + JSON.stringify(withRollup));
    await api('DELETE', '/bases/' + m7Base.id);
  }

  // ---------- 关联级联：客户决定项目候选 ----------
  {
    const base = (await api('POST', '/bases', { name: '级联冒烟 ' + stamp })).json;
    const table = async (name) => (await api('POST', '/bases/' + base.id + '/tables', { name })).json;
    const customers = await table('客户');
    const projects = await table('项目');
    const contracts = await table('合同');
    const link = async (tableId, name, target, filter) => (await api('POST', '/tables/' + tableId + '/fields', {
      name, type: 'link', options: { tableId: target, multiple: false, bidirectional: false, ...(filter ? { filter } : {}) },
    })).json;
    const customer = await link(contracts.id, '客户', customers.id);
    const projectCustomer = await link(projects.id, '所属客户', customers.id);
    const project = await link(contracts.id, '项目', projects.id, { sourceFieldId: customer.id, targetFieldId: projectCustomer.id });
    const insert = async (tableId, data) => (await api('POST', '/tables/' + tableId + '/records', { data })).json;
    const a = await insert(customers.id, { [customers.primaryFieldId]: '客户甲' });
    const b = await insert(customers.id, { [customers.primaryFieldId]: '客户乙' });
    const projectA = await insert(projects.id, { [projects.primaryFieldId]: '项目甲', [projectCustomer.id]: [a.id] });
    await insert(projects.id, { [projects.primaryFieldId]: '项目乙', [projectCustomer.id]: [b.id] });
    const contract = await insert(contracts.id, { [contracts.primaryFieldId]: '合同一', [customer.id]: [a.id] });
    await go('/bases/' + base.id + '/' + contracts.id + '/' + contracts.views[0].id);
    const cell = sel('[data-cell="' + contract.id + ':' + project.id + '"]');
    await waitFor(cell, 30000);
    await click(cell);
    await sleep(200);
    if (!(await evaluate('Boolean(document.querySelector("[data-link-select]"))'))) await press('Enter', 'Enter', 13);
    const options = '[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")]';
    await waitFor(options + '.some(e => e.textContent.includes("项目甲"))', 15000);
    if (await evaluate(options + '.some(e => e.textContent.includes("项目乙"))')) throw new Error('级联候选包含其他客户的项目');
    await press('Escape', 'Escape', 27);
    await waitFor('!document.querySelector("[data-link-select]")', 8000);
    await click(sel('[data-import-open]'));
    await waitFor(sel('[data-import-file]'));
    await evaluate('(() => { const input = document.querySelector("[data-import-file]"); const dt = new DataTransfer(); dt.items.add(new File([' +
      JSON.stringify('标题,项目,客户\n合同导入,项目甲,客户甲\n错误合同,项目乙,客户甲\n') +
      '], "级联.csv", { type: "text/csv" })); input.files = dt.files; input.dispatchEvent(new Event("change", { bubbles: true })); return true; })()');
    await click(sel('[data-import-analyze]'));
    await waitFor(sel('[data-import-map]'), 20000);
    await click(sel('[data-import-next]'));
    await waitFor(sel('[data-import-options]'));
    await click(sel('[data-import-start]'));
    await waitFor(sel('[data-import-result]'), 30000);
    const imported = await api('POST', '/views/' + contracts.views[0].id + '/records/search', { limit: 100 });
    const importedContract = imported.json.records.find((r) => r.data[contracts.primaryFieldId] === '合同导入');
    if (!importedContract || importedContract.data[project.id]?.[0] !== projectA.id ||
      importedContract.data[customer.id]?.[0] !== a.id ||
      imported.json.records.some((r) => r.data[contracts.primaryFieldId] === '错误合同')) {
      throw new Error('级联导入的关联或错误行处理不正确：' + JSON.stringify(imported.json));
    }
    await click(sel('[data-import-done]'));
    await waitFor('!document.querySelector("[data-import-wizard]")');
    await click(sel('[data-import-open]'));
    await waitFor(sel('[data-import-file]'));
    await evaluate('(() => { const input = document.querySelector("[data-import-file]"); const dt = new DataTransfer(); dt.items.add(new File([' +
      JSON.stringify('标题,项目,客户\n新增合同,新项目,新客户\n重复合同,新项目,新客户\n') +
      '], "新增级联.csv", { type: "text/csv" })); input.files = dt.files; input.dispatchEvent(new Event("change", { bubbles: true })); return true; })()');
    await click(sel('[data-import-analyze]'));
    await waitFor(sel('[data-import-map]'), 20000);
    await click(sel('[data-import-next]'));
    await waitFor(sel('[data-import-new-linked]'));
    await click(sel('[data-import-new-linked]'));
    await click(sel('[data-import-start]'));
    await waitFor(sel('[data-import-result]'), 30000);
    const search = async (table) => (await api('POST', '/views/' + table.views[0].id + '/records/search', { limit: 100 })).json.records;
    const newCustomers = (await search(customers)).filter((r) => r.data[customers.primaryFieldId] === '新客户');
    const newProjects = (await search(projects)).filter((r) => r.data[projects.primaryFieldId] === '新项目');
    const newContracts = (await search(contracts)).filter((r) => ['新增合同', '重复合同'].includes(r.data[contracts.primaryFieldId]));
    if (newCustomers.length !== 1 || newProjects.length !== 1 || newContracts.length !== 2 ||
      newProjects[0].data[projectCustomer.id]?.[0] !== newCustomers[0].id ||
      newContracts.some((r) => r.data[customer.id]?.[0] !== newCustomers[0].id || r.data[project.id]?.[0] !== newProjects[0].id)) {
      throw new Error('自动新增的级联数据不正确：' + JSON.stringify({ newCustomers, newProjects, newContracts }));
    }
    await click(sel('[data-import-done]'));
    await waitFor('!document.querySelector("[data-import-wizard]")');
    const importedCell = sel('[data-cell="' + newContracts[0].id + ':' + project.id + '"]');
    await waitFor(importedCell + '?.textContent.includes("新项目")', 20000);
    const dash = (await api('POST', '/bases/' + base.id + '/dashboards', { name: '关联名称仪表盘' })).json;
    const aggregate = { fieldId: contracts.primaryFieldId, fn: 'count' };
    const makeWidget = async (type, source) => {
      const result = await api('POST', '/dashboards/' + dash.id + '/widgets', { type, title: type, source });
      if (result.status !== 201) throw new Error('创建关联仪表盘组件失败：' + JSON.stringify(result.json));
      return result.json;
    };
    const pie = await makeWidget('pie', { tableId: contracts.id, groupBy: { fieldId: project.id }, aggregate });
    const pivot = await makeWidget('pivot', { tableId: contracts.id, rowFieldId: project.id, colFieldId: customer.id, aggregate });
    const tabular = await makeWidget('table', { tableId: contracts.id });
    await go('/bases/' + base.id + '/dashboards/' + dash.id);
    const widgetHas = (id, name) => sel('[data-widget-id="' + id + '"]') + '?.textContent.includes(' + JSON.stringify(name) + ')';
    for (const widget of [pie, pivot, tabular]) await waitFor(widgetHas(widget.id, '新项目'), 20000);
    const renamed = await api('PATCH', '/records/' + newProjects[0].id + '?expectedVersion=' + newProjects[0].version,
      { data: { [projects.primaryFieldId]: '新项目改名' } });
    if (renamed.status !== 200) throw new Error('关联记录改名失败：' + JSON.stringify(renamed.json));
    for (const widget of [pie, pivot, tabular]) await waitFor(widgetHas(widget.id, '新项目改名'), 20000);
    const multiDash = (await api('POST', '/bases/' + base.id + '/dashboards', { name: '多维仪表盘' })).json;
    const multi = (await api('POST', '/dashboards/' + multiDash.id + '/widgets', {
      type: 'bar', title: '项目统计', source: { tableId: contracts.id, groupBy: { fieldId: project.id }, aggregate },
    })).json;
    await go('/bases/' + base.id + '/dashboards/' + multiDash.id);
    await click('[...document.querySelectorAll("button")].find(e => e.textContent.replace(/\\s/g, "") === "编辑")');
    await waitFor(sel('[data-dashboard-filter-add]'));
    await click(sel('[data-dashboard-filter-add]'));
    await waitFor(sel('.ant-drawer-open'));
    await click('[...document.querySelectorAll(".ant-drawer-open button")].find(e => e.textContent.replace(/\\s/g, "") === "取消")');
    await waitFor('!document.querySelector(".ant-drawer-open")');
    await click('[...document.querySelectorAll("button")].find(e => e.textContent.replace(/\\s/g, "") === "完成")');
    await click(sel('[data-widget-id="' + multi.id + '"] [aria-label="组件菜单"]'));
    await waitFor('[...document.querySelectorAll(".ant-dropdown-menu-item")].find(e => e.textContent.includes("编辑组件"))');
    await click('[...document.querySelectorAll(".ant-dropdown-menu-item")].find(e => e.textContent.includes("编辑组件"))');
    await waitFor(sel('[data-chart-series-select] .ant-select'));
    await click(sel('[data-chart-series-select] .ant-select'));
    const customerOption = '[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find(e => e.textContent.trim() === "客户")';
    await waitFor(customerOption);
    await click(customerOption);
    await waitFor('!document.querySelector(".ant-select-dropdown:not(.ant-select-dropdown-hidden)")');
    await click('[...document.querySelectorAll(".ant-drawer-open button")].find(e => e.textContent.replace(/\\s/g, "") === "添加汇总项")');
    await click('[...document.querySelectorAll(".ant-drawer-open button")].find(e => e.textContent.replace(/\\s/g, "") === "保存")');
    await waitFor('!document.querySelector(".ant-drawer-open")', 20000);
    await waitFor(widgetHas(multi.id, '新客户'), 20000);
    const multiData = (await api('GET', '/dashboards/' + multiDash.id + '/data')).json.widgets[0].data;
    const customerKeys = new Set(multiData.series.map((s) => s.dimensions[0].key));
    const measureIndices = new Set(multiData.series.map((s) => s.aggregateIndex));
    if (multiData.seriesTotal !== 4 || !customerKeys.has(a.id) || !customerKeys.has(newCustomers[0].id) ||
      !measureIndices.has(0) || !measureIndices.has(1)) {
      throw new Error('多维图表数据不正确：' + JSON.stringify(multiData));
    }
    const twoDimensions = { tableId: contracts.id, groupBy: { fieldId: project.id },
      seriesBy: [{ fieldId: customer.id }], aggregate };
    const createDual = async (type) => {
      const result = await api('POST', '/dashboards/' + multiDash.id + '/widgets', { type, title: type, source: twoDimensions });
      if (result.status !== 201) throw new Error('创建双维图表失败：' + JSON.stringify(result.json));
      return result.json;
    };
    const pie2 = await createDual('pie');
    const line2 = await createDual('line');
    await go('/bases/' + base.id + '/dashboards/' + multiDash.id);
    await waitFor(sel('[data-widget-id="' + pie2.id + '"] [data-chart-dual-pie] canvas'), 20000);
    await waitFor(sel('[data-widget-id="' + line2.id + '"] canvas'), 20000);
    await click(sel('[data-widget-id="' + line2.id + '"] [aria-label="组件菜单"]'));
    await waitFor('[...document.querySelectorAll(".ant-dropdown-menu-item")].find(e => e.textContent.includes("编辑组件"))');
    await click('[...document.querySelectorAll(".ant-dropdown-menu-item")].find(e => e.textContent.includes("编辑组件"))');
    await waitFor(sel('[data-chart-stacked] [role="switch"]'));
    await click(sel('[data-chart-stacked] [role="switch"]'));
    await click('[...document.querySelectorAll(".ant-drawer-open button")].find(e => e.textContent.replace(/\\s/g, "") === "保存")');
    await waitFor('!document.querySelector(".ant-drawer-open")', 20000);
    const savedLine = (await api('GET', '/dashboards/' + multiDash.id)).json.widgets.find((w) => w.id === line2.id);
    if (savedLine?.source.stacked !== true) throw new Error('堆叠设置未保存');
    const widgets = (await api('GET', '/dashboards/' + multiDash.id + '/data')).json.widgets;
    const pieData = widgets.find((w) => w.id === pie2.id).data;
    const lineData = widgets.find((w) => w.id === line2.id).data;
    if (!pieData.axisTotals?.some((p) => p.key === newProjects[0].id) ||
      !pieData.series?.some((s) => s.dimensions[0]?.key === a.id) ||
      !lineData.series?.some((s) => s.points.some((p) => p.key === newProjects[0].id))) {
      throw new Error('双维图表数据不正确：' + JSON.stringify({ pieData, lineData }));
    }
    console.log('✅ 仪表盘：双维度柱图、分类折线、内外环及多个汇总项配置');
    console.log('✅ 导入关联名称：网格、仪表盘图表、交叉表和表格显示名称，目标改名实时更新');
    await api('DELETE', '/bases/' + base.id);
    console.log('✅ 关联级联：按客户过滤、跳过不匹配行、选择自动新增并复用关联');
  }

  // ---------- ⑱ M7-C 条件汇总（家庭场景剧本）：不建关联，账户.余额 = sum(流水.金额 where 账户名 = 本行.户名)，记一笔立刻变 ----------
  {
    const m7cBase = (await api('POST', '/bases', { name: 'M7C家庭 ' + stamp })).json;
    const accT = (await api('POST', '/bases/' + m7cBase.id + '/tables', { name: '账户', primaryFieldName: '户名' })).json;
    const flowT = (await api('POST', '/bases/' + m7cBase.id + '/tables', { name: '流水', fields: [{ name: '金额', type: 'number' }, { name: '账户名', type: 'singleLineText' }] })).json;
    const accName = accT.fields.find((f) => f.isPrimary);
    const flowAmount = flowT.fields.find((f) => f.name === '金额');
    const flowAccName = flowT.fields.find((f) => f.name === '账户名');
    await api('POST', '/tables/' + accT.id + '/records', { data: { [accName.id]: '工资卡' } });
    await api('POST', '/tables/' + accT.id + '/records', { data: { [accName.id]: '现金' } });
    await api('POST', '/tables/' + flowT.id + '/records', { data: { [flowAccName.id]: '工资卡', [flowAmount.id]: 300 } });
    await api('POST', '/tables/' + flowT.id + '/records', { data: { [flowAccName.id]: '现金', [flowAmount.id]: 50 } });
    // 条件汇总：筛选值用本行模板（自动化同款 {{字段Id}}），整表聚合不用 link
    const balance = await api('POST', '/tables/' + accT.id + '/fields', {
      name: '余额',
      type: 'conditionalRollup',
      options: { tableId: flowT.id, targetFieldId: flowAmount.id, agg: 'sum', filter: { conj: 'and', children: [{ fieldId: flowAccName.id, op: 'eq', value: '{{' + accName.id + '}}' }] } },
    });
    if (balance.status !== 201) throw new Error('建条件汇总字段失败：' + balance.status + ' ' + JSON.stringify(balance.json));

    const gridReady2 = async () => {
      await waitFor('document.querySelectorAll("[data-cell]").length > 0', 30000);
      await waitFor('document.querySelectorAll("[data-col]").length > 0', 10000);
      return await evaluate('document.querySelectorAll("[data-col]").length');
    };
    const cellAt2 = (row, col) => 'document.querySelectorAll("[data-cell]")[' + (row * colCount2 + col) + ']';
    let colCount2 = 0;

    // 账户表余额列：工资卡 300 / 现金 50
    await go('/bases/' + m7cBase.id + '/' + accT.id + '/' + accT.views[0].id);
    colCount2 = await gridReady2();
    if (colCount2 !== 2) throw new Error('账户表列数不对（户名/余额）：' + colCount2);
    await waitFor(cellAt2(0, 1) + '?.textContent.includes("300")', 15000);
    await waitFor(cellAt2(1, 1) + '?.textContent.includes("50")', 15000);
    console.log('✅ M7-C 条件汇总：余额列现算（工资卡 300 / 现金 50），没建任何关联');

    // 界面上记一笔：流水新行 账户名=工资卡、金额=1000 → 回账户表余额变 1300
    await go('/bases/' + m7cBase.id + '/' + flowT.id + '/' + flowT.views[0].id);
    colCount2 = await gridReady2();
    if (colCount2 !== 3) throw new Error('流水表列数不对（标题/金额/账户名）：' + colCount2);
    await fillNewDraft([[flowAmount.id, '1000'], [flowAccName.id, '工资卡']]);
    await waitFor('document.querySelectorAll("[data-cell]").length >= ' + 3 * colCount2, 10000);
    await go('/bases/' + m7cBase.id + '/' + accT.id + '/' + accT.views[0].id);
    colCount2 = await gridReady2();
    await waitFor(cellAt2(0, 1) + '?.textContent.includes("1300")', 15000);
    console.log('✅ M7-C 记一笔立刻变：界面新记 1000，工资卡余额 300→1300');
    const budget = await api('POST', '/tables/' + accT.id + '/fields', { name: '预算余额', type: 'formula',
      options: { expression: '2000 - {' + balance.json.id + '}', resultType: 'number' } });
    if (budget.status !== 201) throw new Error('创建条件汇总公式失败：' + JSON.stringify(budget.json));
    const accounts = (await api('POST', '/tables/' + accT.id + '/records/search', { limit: 10 })).json.records;
    const salary = accounts.find((r) => r.data[accName.id] === '工资卡');
    if (salary?.derived?.[budget.json.id] !== 700) throw new Error('公式没有读取条件汇总：' + JSON.stringify(accounts));

    // 仪表盘日期筛选同时作用于条件汇总指标，查看者改值保存在链接里。
    const created = await api('POST', '/tables/' + accT.id + '/fields', { name: '创建时间', type: 'createdAt' });
    if (created.status !== 201) throw new Error('创建时间字段失败：' + JSON.stringify(created.json));
    const dashboard = (await api('POST', '/bases/' + m7cBase.id + '/dashboards', { name: '余额仪表盘' })).json;
    const metric = (await api('POST', '/dashboards/' + dashboard.id + '/widgets', {
      type: 'metric', title: '余额合计', source: { tableId: accT.id, aggregate: { fieldId: balance.json.id, fn: 'sum' } },
    })).json;
    const filter = await api('POST', '/dashboards/' + dashboard.id + '/filters', {
      label: '日期范围', kind: 'date', bindings: { [accT.id]: created.json.id }, value: { preset: 'this_month' },
      options: [{ preset: 'this_month' }, { preset: 'last_month' }, { preset: 'this_year' }],
    });
    if (filter.status !== 201) throw new Error('创建仪表盘筛选失败：' + JSON.stringify(filter.json));
    await go('/bases/' + m7cBase.id + '/dashboards/' + dashboard.id);
    const card = sel('[data-widget-id="' + metric.id + '"]');
    await waitFor(card + '?.querySelector(\'[data-metric-value][title="1,350.00"]\')', 20000);
    const filterSelect = sel('[data-dashboard-filter="' + filter.json.id + '"] .ant-select');
    await click(filterSelect);
    await waitFor('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].some(e => e.textContent.trim() === "上月")');
    if (await evaluate('!![...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find(e => e.textContent.trim() === "昨天")')) throw new Error('显示了未配置的日期选项');
    if (await evaluate('!!document.querySelector(\'[aria-label="配置日期范围"],[data-dashboard-filter-add]\')')) throw new Error('查看态出现筛选编辑入口');
    const lastMonth = '[...document.querySelectorAll(".ant-select-item-option")].find(e => e.textContent.trim() === "上月")';
    await waitFor(lastMonth);
    await click(lastMonth);
    await waitFor('new URL(location.href).searchParams.has("f")');
    await waitFor(card + '?.querySelector(\'[data-metric-value][title="0.00"],[data-metric-value][title="-"]\')', 20000);
    const encoded = await evaluate('new URL(location.href).searchParams.get("f")');
    const filtered = await api('GET', '/dashboards/' + dashboard.id + '/data?f=' + encoded);
    if (filtered.json.widgets[0].data.value === 1350 || !filtered.json.widgets[0].filter) throw new Error('仪表盘日期筛选未生效');
    const saved = await api('GET', '/dashboards/' + dashboard.id);
    if (saved.json.filters[0].value.preset !== 'this_month') throw new Error('临时筛选修改了默认值');
    await click('[...document.querySelectorAll("button")].find(e => e.textContent.replace(/\\s/g, "") === "编辑")');
    await click(sel('[aria-label="配置日期范围"]'));
    await waitFor(sel('[data-filter-options-config] .ant-select'));
    await click(sel('[data-filter-options-config] .ant-select'));
    // 虚拟滚动的选项可能在视口外，先搜索再选择。
    await insertText('上月');
    await waitFor('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find(e => e.textContent.trim() === "上月")');
    await click('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find(e => e.textContent.trim() === "上月")');
    await click('[...document.querySelectorAll(".ant-drawer-open button")].find(e => e.textContent.replace(/\\s/g, "") === "保存")');
    await waitFor('!document.querySelector(".ant-drawer-open")');
    const configured = (await api('GET', '/dashboards/' + dashboard.id)).json.filters[0];
    if (configured.options.length !== 2 || configured.options.some((o) => o.preset === 'last_month')) throw new Error('日期选项未保存');
    await click('[...document.querySelectorAll("button")].find(e => e.textContent.replace(/\\s/g, "") === "完成")');
    await click(filterSelect);
    await waitFor('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find(e => e.textContent.trim() === "本年")');
    if (await evaluate('!![...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find(e => e.textContent.trim() === "上月")')) throw new Error('已移除的日期选项仍显示');
    await click('[...document.querySelectorAll(".ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option")].find(e => e.textContent.trim() === "本年")');
    console.log('✅ 仪表盘日期筛选：条件汇总随选择变化，默认值保持不变');
    // 表格组件及其下钻都应显示服务端计算的条件汇总。
    const tableWidget = await api('POST', '/dashboards/' + dashboard.id + '/widgets', {
      type: 'table', title: '账户明细', source: { tableId: accT.id },
    });
    if (tableWidget.status !== 201) throw new Error('创建账户明细组件失败：' + JSON.stringify(tableWidget.json));
    const tableCard = sel('[data-widget-id="' + tableWidget.json.id + '"]');
    const openAll = tableCard + ' && [...' + tableCard + '.querySelectorAll("button")].find(e => e.textContent.trim() === "查看全部")';
    await waitFor(openAll, 20000);
    await click(openAll);
    await waitFor('[...document.querySelectorAll(".ant-drawer-open tbody tr")].some(e => e.textContent.includes("工资卡") && e.textContent.includes("1300"))', 20000);
    await waitFor('[...document.querySelectorAll(".ant-drawer-open tbody tr")].some(e => e.textContent.includes("现金") && e.textContent.includes("50"))', 20000);
    console.log('✅ 仪表盘下钻：条件汇总显示真实计算值');
    await api('DELETE', '/bases/' + m7cBase.id);
  }

  // 看板默认配置可能省略 cardFieldIds，打开和设置卡片字段都应正常。
  {
    const base = (await api('POST', '/bases', { name: '看板冒烟 ' + stamp })).json;
    const table = (await api('POST', '/bases/' + base.id + '/tables', { name: '任务' })).json;
    const status = (await api('POST', '/tables/' + table.id + '/fields', { name: '状态', type: 'singleSelect',
      options: { choices: [{ name: '待办' }] } })).json;
    const note = (await api('POST', '/tables/' + table.id + '/fields', { name: '备注', type: 'singleLineText' })).json;
    const record = await api('POST', '/tables/' + table.id + '/records', { data: {
      [table.primaryFieldId]: '看板任务', [status.id]: status.options.choices[0].id, [note.id]: '卡片备注',
    } });
    if (record.status !== 201) throw new Error('创建看板记录失败：' + JSON.stringify(record.json));
    const view = await api('POST', '/tables/' + table.id + '/views', { type: 'kanban', name: '看板' });
    if (view.status !== 201) throw new Error('创建看板失败：' + JSON.stringify(view.json));
    await go('/bases/' + base.id + '/' + table.id + '/' + view.json.id);
    await waitFor('[...document.querySelectorAll("[data-card]")].some(e => e.textContent.includes("看板任务"))', 20000);
    await click(byText('button', '卡片字段'));
    await waitFor(byText('button', '备注'));
    await click(byText('button', '备注'));
    await waitFor('[...document.querySelectorAll("[data-card]")].some(e => e.textContent.includes("卡片备注"))', 20000);
    // 日期时间字段需要按浏览器时区查询，日历与甘特视图都应能打开。
    const dateTime = await api('POST', '/tables/' + table.id + '/fields', { name: '时间', type: 'dateTime' });
    const amount = await api('POST', '/tables/' + table.id + '/fields', { name: '金额', type: 'number' });
    const dated = await api('PATCH', '/records/' + record.json.id, { data: { [dateTime.json.id]: new Date().toISOString(), [amount.json.id]: 42 } });
    if (dateTime.status !== 201 || dated.status !== 200) throw new Error('设置日期时间失败：' + JSON.stringify(dated.json));
    for (const [type, selector] of [['calendar', 'data-cal-event'], ['gantt', 'data-gantt-bar']]) {
      const datedView = await api('POST', '/tables/' + table.id + '/views', { type, name: type });
      if (datedView.status !== 201) throw new Error('创建日期视图失败：' + JSON.stringify(datedView.json));
      await go('/bases/' + base.id + '/' + table.id + '/' + datedView.json.id);
      await waitFor(sel('[' + selector + '="' + record.json.id + '"]'), 20000);
      if (type === 'calendar') {
        await click(sel('[data-event-settings="title"]'));
        await waitFor(sel('[data-event-title-editor]'));
        await click(sel('[data-event-title-editor] .ant-select'));
        await click(byText('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option-content', '备注'));
        await click('document.querySelector("[data-event-title-editor]")?.closest(".ant-modal")?.querySelector(".ant-modal-footer .ant-btn-primary")');
        await waitFor(sel('[data-cal-event="' + record.json.id + '"]') + '?.textContent.includes("看板任务 · 卡片备注")', 20000);
        await click(sel('[data-event-settings="daily"]'));
        await click(byText('[data-daily-summary-editor] button', '添加统计'));
        await click(byText('[data-daily-summary-editor] button', '添加统计'));
        await click('document.querySelector("[data-daily-summary-editor]")?.closest(".ant-modal")?.querySelector(".ant-modal-footer .ant-btn-primary")');
        await waitFor('[...document.querySelectorAll("[data-cal-daily-stats]")].some(e => e.textContent.includes("记录数 1") && e.textContent.includes("金额合计 42"))', 20000);
      }
    }
    await api('DELETE', '/bases/' + base.id);
    console.log('✅ 看板默认配置可加载，卡片字段可选择并显示；日期时间日历与甘特可加载');
  }

  // 单向关联的反向条件汇总，以及从界面新建表格组件。
  {
    const base = (await api('POST', '/bases', { name: '反向汇总冒烟 ' + stamp })).json;
    const account = (await api('POST', '/bases/' + base.id + '/tables', { name: '账户' })).json;
    const flow = (await api('POST', '/bases/' + base.id + '/tables', { name: '流水' })).json;
    const amount = (await api('POST', '/tables/' + flow.id + '/fields', { name: '金额', type: 'number' })).json;
    const link = (await api('POST', '/tables/' + flow.id + '/fields', { name: '账户关联', type: 'link',
      options: { tableId: account.id, multiple: false, bidirectional: false } })).json;
    const first = (await api('POST', '/tables/' + account.id + '/records', { data: { [account.primaryFieldId]: '同名' } })).json;
    const second = (await api('POST', '/tables/' + account.id + '/records', { data: { [account.primaryFieldId]: '同名' } })).json;
    for (const [id, n] of [[first.id, 10], [second.id, 20], [first.id, 5]]) {
      const r = await api('POST', '/tables/' + flow.id + '/records', { data: { [link.id]: [id], [amount.id]: n } });
      if (r.status !== 201) throw new Error('创建单向关联流水失败：' + JSON.stringify(r.json));
    }
    const options = (value) => ({ tableId: flow.id, targetFieldId: amount.id, agg: 'sum',
      filter: { conj: 'and', children: [{ fieldId: link.id, op: 'contains', value }] } });
    const total = await api('POST', '/tables/' + account.id + '/fields', { name: '反向合计', type: 'conditionalRollup',
      options: options('{{' + account.primaryFieldId + '}}') });
    if (total.status !== 201) throw new Error('创建反向汇总失败：' + JSON.stringify(total.json));
    for (const [id, n] of [[first.id, 15], [second.id, 20]]) {
      const r = await api('GET', '/records/' + id);
      if (r.status !== 200 || r.json.derived?.[total.json.id] !== n) throw new Error('反向汇总不正确：' + JSON.stringify(r.json));
    }
    const patched = await api('PATCH', '/fields/' + total.json.id, { options: options('{{record.id}}') });
    if (patched.status !== 200) throw new Error('修改反向筛选失败：' + JSON.stringify(patched.json));
    const dash = (await api('POST', '/bases/' + base.id + '/dashboards', { name: '反向汇总面板' })).json;
    await go('/bases/' + base.id + '/dashboards/' + dash.id);
    await waitFor(byText('button', '添加组件'), 15000);
    await click(byText('button', '添加组件'));
    await click(byText('.ant-dropdown-menu-item', '表格'));
    await waitFor(sel('.ant-drawer-open [data-table-widget]'), 20000);
    await waitFor('[...document.querySelectorAll(".ant-drawer-open [data-table-widget] tbody tr")].some(r => r.textContent.includes("15"))', 20000);
    await click('[...document.querySelectorAll(".ant-drawer-open button")].find(e => e.textContent.replace(/\\s/g, "") === "保存")');
    await waitFor('!document.querySelector(".ant-drawer-open")');
    await waitFor('document.querySelector("[data-widget-id] [data-table-widget]")?.textContent.includes("15")', 20000);
    const data = await api('GET', '/dashboards/' + dash.id + '/data');
    if (!data.json.widgets?.[0]?.data?.records?.some((r) => r.derived?.[total.json.id] === 15))
      throw new Error('表格面板数据错误：' + JSON.stringify(data.json));
    await api('DELETE', '/bases/' + base.id);
    console.log('✅ 单向关联反向汇总、旧筛选兼容、表格组件添加与预览');
  }

  // 系统设置页（合同 API-M9）：存储页签能测当前后端；MCP 页签改个数字保存，接口要看到新值、版本 +1、修改记录；旧版本再保存 412。
  {
    const before = await api('GET', '/settings');
    if (before.status !== 200 || before.json.doc?.storage?.backend !== 'local' || !before.json.activeStorage?.startsWith('local:'))
      throw new Error('读系统设置失败：' + JSON.stringify(before.json));
    await go('/settings/storage');
    await waitFor(sel('[data-settings-active-storage]') + '?.textContent.includes(' + JSON.stringify(before.json.activeStorage) + ')', 15000);
    await click(sel('[data-settings-storage-test-btn]'));
    await waitFor(sel('[data-settings-storage-test-result="ok"]'), 20000);
    await go('/settings/mcp');
    await typeIntoInput(sel('[data-setting="mcp.ratePerMin"] input'), '77');
    await waitFor(sel('[data-settings-savebar]') + '?.textContent.includes("1 处改动")', 10000);
    await click(sel('[data-settings-save]'));
    await waitFor('!document.querySelector("[data-settings-savebar]")', 15000);
    const after = await api('GET', '/settings');
    if (after.json.doc?.mcp?.ratePerMin !== 77 || after.json.version !== before.json.version + 1)
      throw new Error('保存系统设置没生效：' + JSON.stringify(after.json.doc?.mcp) + ' v' + after.json.version);
    if (!after.json.recent?.some((r) => r.version === after.json.version && r.changedPaths.includes('mcp.ratePerMin')))
      throw new Error('修改记录缺这一条：' + JSON.stringify(after.json.recent));
    const stale = await api('PUT', '/settings?expectedVersion=' + before.json.version, before.json.doc);
    if (stale.status !== 412 || stale.json.error?.details?.current !== after.json.version)
      throw new Error('旧版本保存应该 412 并带 current：' + stale.status + ' ' + JSON.stringify(stale.json));
    // 改回去，不影响下次
    const restored = await api('PUT', '/settings?expectedVersion=' + after.json.version, {
      ...after.json.doc, mcp: { ...after.json.doc.mcp, ratePerMin: before.json.doc.mcp.ratePerMin },
    });
    if (restored.status !== 200) throw new Error('恢复系统设置失败：' + JSON.stringify(restored.json));
    console.log('✅ 系统设置：存储测试连接、页面改 MCP 限速保存后接口生效且版本 +1、修改记录、旧版本保存 412');
  }

  await checkPermissionExport(stamp, me.user, userIdC, cookieC);

  const delC = await api('DELETE', '/bases/' + baseId);
  if (delC.status !== 204) throw new Error('删除评论测试 Base 失败：' + delC.status);
  if (delC.status !== 204) throw new Error('删除评论测试 Base 失败：' + delC.status);
  baseId = null;
  const rmC = await api('DELETE', '/members/' + userIdC);
  if (rmC.status !== 204) throw new Error('清理第二个账号失败：' + rmC.status);

  await send('Browser.close').catch(() => {});
};

main()
  .catch(async (e) => {
    console.error('❌ 联调冒烟失败: ' + e.message);
    const errs = consoleLog.filter((l) => !l.includes('favicon'));
    if (errs.length) console.error('控制台:\n  ' + errs.join('\n  '));
    try {
      const { data } = await send('Page.captureScreenshot', { format: 'png' });
      writeFileSync(failScreenshot, Buffer.from(data, 'base64'));
      console.error('截图: ' + failScreenshot);
    } catch {
      /* 截不了就算了 */
    }
    if (baseId) await api('DELETE', '/bases/' + baseId).catch(() => {});
    process.exitCode = 1;
  })
  .finally(() => {
    chrome.kill('SIGKILL');
  });
