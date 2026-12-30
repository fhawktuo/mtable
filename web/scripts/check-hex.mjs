#!/usr/bin/env node
// 校验：src 下除 tokens.css 与 antdTheme.ts 外，不得出现 6 位 / 3 位十六进制色值。
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const srcDir = join(root, 'src');
const allow = new Set(['src/theme/tokens.css', 'src/theme/antdTheme.ts']);
const exts = new Set(['.ts', '.tsx', '.css']);
// 6 位或 3 位十六进制（后面不能再跟十六进制字符）
const HEX = /#(?:[0-9a-fA-F]{8}|[0-9a-fA-F]{6}|[0-9a-fA-F]{3,4})(?![0-9a-fA-F])/g;

function walk(dir, out = []) {
  for (const name of readdirSync(dir)) {
    const full = join(dir, name);
    const st = statSync(full);
    if (st.isDirectory()) walk(full, out);
    else if (exts.has(name.slice(name.lastIndexOf('.')))) out.push(full);
  }
  return out;
}

let bad = 0;
for (const file of walk(srcDir)) {
  const rel = relative(root, file);
  if (allow.has(rel)) continue;
  const lines = readFileSync(file, 'utf8').split('\n');
  lines.forEach((line, i) => {
    const m = line.match(HEX);
    if (m) {
      bad += 1;
      console.error(`${rel}:${i + 1}: 发现色值 ${m[0]} → 请改用 tokens.css 里的 --mt-* 变量`);
    }
  });
}
if (bad) {
  console.error(`check-hex: ${bad} 处违规`);
  process.exit(1);
}
console.log('check-hex: 通过（src 下无裸色值）');
