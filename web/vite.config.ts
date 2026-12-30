import { defineConfig } from 'vite';
import production from './vite.build.config.js';
import { mockApiPlugin } from './mock/plugin.js';

// 预览中间件只由开发入口加载。生产构建独立于预览依赖，也不受 MT_MOCK 环境变量影响。
export default defineConfig(process.env.MT_MOCK === '1' ? {
  ...production,
  define: { ...production.define, 'import.meta.env.MT_PREVIEW': JSON.stringify(true) },
  plugins: [...(production.plugins ?? []), mockApiPlugin()],
  server: { ...production.server, proxy: undefined },
} : production);
