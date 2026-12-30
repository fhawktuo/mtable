// 让预览和浏览器共享同一生命周期，自动选择本地空闲端口，失败时也关闭服务。
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { fileURLToPath } from 'node:url';
import { mkdtempSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { createServer } from 'vite';

process.env.MT_MOCK = '1';
const root = fileURLToPath(new URL('../', import.meta.url));
// 并行预览或隔离构建可能共用 node_modules。每次使用独立的依赖缓存，避免加载不同的 React 实例。
const cacheDir = mkdtempSync(join(root, 'node_modules/.vite-layout-'));
let server;
try {
  server = await createServer({
    root, cacheDir,
    server: { host: '127.0.0.1', port: 0, open: false, watch: null, hmr: false },
  });
  await server.listen();
  const address = server.httpServer?.address();
  if (!address || typeof address === 'string') throw new Error('未取得预览端口');
  const url = 'http://127.0.0.1:' + address.port;
  const child = spawn(process.execPath, ['scripts/layout-e2e.mjs', url], { cwd: root, stdio: 'inherit' });
  const [code, signal] = await once(child, 'exit');
  if (code !== 0) throw new Error('布局回归失败 ' + (signal ?? code));
} finally {
  await server?.close();
  rmSync(cacheDir, { recursive: true, force: true });
}
