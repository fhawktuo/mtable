import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';

// 同时运行实服 OpenAPI 和预览的注册逻辑。路径变量名称可以不同，方法和路径层级必须一致。
export async function checkPreviewRoutes(spec) {
  const root = fileURLToPath(new URL('../', import.meta.url));
  const server = await createServer({
    root, configFile: false, server: { middlewareMode: true, hmr: false, ws: false, watch: null },
    optimizeDeps: { noDiscovery: true }, appType: 'custom', logLevel: 'error',
  });
  try {
    const { createMockRouter } = await server.ssrLoadModule('/mock/plugin.ts');
    const { createDb } = await server.ssrLoadModule('/mock/db.ts');
    const router = createMockRouter(createDb());
    const missing = [];
    let total = 0;
    for (const [path, verbs] of Object.entries(spec.paths)) {
      for (const method of Object.keys(verbs).filter((k) => /^(get|put|post|patch|delete)$/.test(k))) {
        const matched = router.resolve(method.toUpperCase(), path.replace(/\{[^}]+\}/g, 'sample'));
        if (!('route' in matched) || matched.route.pattern.replace(/:[^/]+/g, '{}') !== path.replace(/\{[^}]+\}/g, '{}')) {
          missing.push(method.toUpperCase() + ' ' + path);
        }
        total++;
      }
    }
    assert.ok(total > 0, 'OpenAPI 缺少操作列表');
    assert.deepEqual(missing, [], '预览缺失接口，请实现或声明仅真实环境可用');
    console.log('✅ 预览接口与实服的 ' + total + ' 个操作逐一匹配');
  } finally {
    await server.close();
  }
}
