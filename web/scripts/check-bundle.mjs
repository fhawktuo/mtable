import { readFileSync } from 'node:fs';
import { gzipSync } from 'node:zlib';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export function inspectBundle(dist) {
  const manifest = JSON.parse(readFileSync(resolve(dist, '.vite/manifest.json'), 'utf8'));
  const entry = manifest['index.html'];
  if (!entry) throw new Error('找不到首页构建入口，请先执行 pnpm build');

  const visited = new Set();
  function visit(key) {
    if (visited.has(key)) return;
    const chunk = manifest[key];
    if (!chunk) throw new Error('找不到构建分块 ' + key);
    visited.add(key);
    for (const dependency of chunk.imports ?? []) visit(dependency);
  }
  visit('index.html');
  const files = [...visited].map((key) => manifest[key].file).filter((file) => file.endsWith('.js'));
  if (files.some((file) => /vendor-(charts|dashboard-layout)-/.test(file))) {
    throw new Error('首页静态依赖包含仪表盘专用代码');
  }
  // 基准 596.2 KiB，预留约 4% 的构建波动及增量。单独记录大依赖方便定位回归。
  const budgetKiB = 620;
  const chunks = [];
  let bytes = 0;
  let gzipBytes = 0;
  for (const file of files) {
    const content = readFileSync(resolve(dist, file));
    bytes += content.length;
    const gzip = gzipSync(content).length;
    gzipBytes += gzip;
    chunks.push({ file, gzip });
  }
  if (gzipBytes > budgetKiB * 1024) {
    throw new Error('首页静态 JS 超过 gzip ' + budgetKiB + ' KiB，请检查新增的静态依赖和分包');
  }
  return { files, bytes, gzipBytes, chunks };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { files, bytes, gzipBytes, chunks } = inspectBundle(resolve('dist'));
  console.log(`首页静态 JavaScript：${files.length} 个文件，${(bytes / 1024).toFixed(1)} KiB，gzip ${(gzipBytes / 1024).toFixed(1)} KiB`);
  for (const chunk of chunks.sort((a, b) => b.gzip - a.gzip).slice(0, 4)) {
    console.log(chunk.file, (chunk.gzip / 1024).toFixed(1), 'KiB gzip');
  }
}
