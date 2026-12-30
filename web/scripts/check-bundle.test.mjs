import { test } from 'node:test';
import assert from 'node:assert/strict';
import { inspectBundle } from './check-bundle.mjs';
import { randomBytes } from 'node:crypto';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

function check(t, name, body, lazy = false) {
  const cwd = mkdtempSync(join(tmpdir(), 'mt-bundle-'));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const out = join(cwd, 'dist');
  mkdirSync(join(out, '.vite'), { recursive: true });
  writeFileSync(join(out, '.vite/manifest.json'), JSON.stringify({
    'index.html': { file: 'entry.js', imports: ['shared', 'shared'] },
    shared: { file: 'shared.js', [lazy ? 'dynamicImports' : 'imports']: ['extra'] },
    extra: { file: name },
  }));
  for (const file of ['entry.js', 'shared.js']) writeFileSync(join(out, file), 'export {};');
  writeFileSync(join(out, name), body);
  return inspectBundle(out);
}

test('只累加去重后的静态依赖，动态分包不占首屏预算', (t) => {
  const result = check(t, 'vendor-charts-test.js', randomBytes(700 * 1024), true);
  assert.deepEqual(result.files, ['entry.js', 'shared.js']);
});

test('仪表盘依赖间接进入首屏时报错', (t) => {
  assert.throws(() => check(t, 'vendor-dashboard-layout-test.js', ''), /首页静态依赖包含仪表盘/);
});

test('以 gzip 体积判断超限', (t) => {
  assert.doesNotThrow(() => check(t, 'compressible.js', 'a'.repeat(700 * 1024)));
  assert.throws(() => check(t, 'large.js', randomBytes(700 * 1024)), /首页静态 JS 超过/);
});
