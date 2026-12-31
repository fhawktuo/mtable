// Run against the shipping HTML in an isolated Chrome profile. No third-party test runtime.
import test from 'node:test';
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { execFileSync } from 'node:child_process';

function exercise() {
  const get = selector => document.querySelector(selector);
  const check = (value, message) => { if (!value) throw new Error(message); };
  const click = selector => get(selector).click();
  try {
    check(document.documentElement.scrollWidth <= innerWidth, 'horizontal overflow');
    check(document.querySelectorAll('.row input').length === 8, 'seed');
    const title = get('.row input');
    title.focus();
    title.value = '<b>Test</b>';
    title.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }));
    const status = get('.row select');
    status.value = '3';
    status.dispatchEvent(new Event('change'));
    click('#board');
    check(document.querySelectorAll('.lane.s3 article').length === 3, 'board sync');
    check(get('.lane.s3 input').value === '<b>Test</b>' && !get('b'), 'text only');
    const dataTransfer = new DataTransfer();
    get('.lane.s3 article').dispatchEvent(new DragEvent('dragstart', { dataTransfer }));
    get('.lane.s0').dispatchEvent(new DragEvent('drop', { dataTransfer }));
    check(document.querySelectorAll('.lane.s0 article').length === 3, 'drag');
    click('#chart');
    check(get('.summary h2').textContent.endsWith('25%'), 'completion rate');
    click('.bar.s0');
    check(document.querySelectorAll('.row input').length === 3, 'drill down');
    get('#search').value = 'Test';
    get('#search').dispatchEvent(new Event('input'));
    check(document.querySelectorAll('.row input').length === 1, 'search');
    click('#clear');
    click('#add');
    check(document.querySelectorAll('.row input').length === 9, 'new task');
    click('#reset');
    click('#confirm');
    get('dialog').dispatchEvent(new Event('close'));
    check(document.querySelectorAll('.row input').length === 8, 'reset');
    check(!performance.getEntriesByType('resource').some(r => /^https?:/.test(r.name)), 'network');
    document.body.textContent = 'demo checks passed ' + document.documentElement.lang;
  } catch (error) {
    document.body.textContent = error.stack;
  }
}

for (const [lang, width] of [['zh-CN', 1366], ['en', 390]]) {
  test('interactive demo ' + lang, () => {
    const tmp = mkdtempSync(join(tmpdir(), 'mtable-demo-'));
    try {
      const site = join(tmp, 'mtable');
      cpSync(new URL('../demo/', import.meta.url), site, { recursive: true });
      const page = join(site, 'index.html');
      writeFileSync(page, readFileSync(page, 'utf8').replace('</head>', '<script src="test.js" defer></script></head>'));
      writeFileSync(join(site, 'test.js'), '(' + exercise.toString() + ')()');
      const result = execFileSync(process.env.CHROME || 'google-chrome', [
        '--headless=new', '--disable-dev-shm-usage', '--disable-gpu', '--no-first-run',
        '--user-data-dir=' + join(tmp, 'profile'), '--window-size=' + width + ',850',
        '--dump-dom', pathToFileURL(page).href + '?lang=' + lang,
      ], { timeout: 45000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
      assert.ok(result.includes('demo checks passed ' + lang), result.slice(-800));
    } finally {
      rmSync(tmp, { force: true, recursive: true, maxRetries: 3 });
    }
  });
}
