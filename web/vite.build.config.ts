import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { readFileSync } from 'node:fs';
import { fileURLToPath, URL } from 'node:url';

// 与 .env.example 的 MT_BIND 一致。连接 Compose 应用时显式指定 MT_API_TARGET。
const apiTarget = process.env.MT_API_TARGET ?? 'http://127.0.0.1:8080';

export default defineConfig({
  define: { 'import.meta.env.MT_PREVIEW': JSON.stringify(false) },
  plugins: [
    react(),
    tailwindcss(),
    {
      // 源码镜像和 CI 镜像都复制 dist，声明随产物分发，不进入 JS 包。
      name: 'mtable-licenses',
      apply: 'build',
      generateBundle() {
        for (const name of ['LICENSE', 'NOTICE', 'THIRD_PARTY_NOTICES.txt']) {
          const source = readFileSync(new URL(`../${name}`, import.meta.url));
          const fileName = 'licenses/' + (name.endsWith('.txt') ? name : name + '.txt');
          this.emitFile({ type: 'asset', fileName, source });
        }
      },
    },
  ],
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
  server: {
    port: 5173,
    // 有后端时 /api 代理到 Rust 服务（合同 §4）。
    // changeOrigin 必须是 false：后端拿 Host / Origin 做跨站检查（API-M4 §0.4），
    // 改了 Host 会让它看到的 Origin（localhost:5199）和 Host（127.0.0.1:8181）对不上，写请求全被 403。
    proxy: { '/api': { target: apiTarget, changeOrigin: false } },
  },
  build: {
    outDir: 'dist',
    sourcemap: false,
    manifest: true,
    // antd / react 体积大，单独分块便于浏览器缓存
    rollupOptions: {
      preserveEntrySignatures: 'allow-extension',
      output: {
        strictExecutionOrder: true,
        codeSplitting: {
          includeDependenciesRecursively: false,
          groups: [
            { name: 'vendor-charts', test: /node_modules[\\/](echarts|zrender)[\\/]/, priority: 4 },
            { name: 'vendor-dashboard-layout', test: /node_modules[\\/](react-grid-layout|react-resizable|react-draggable)[\\/]/, priority: 4 },
            { name: 'vendor-antd', test: (id) => id.includes('node_modules') && (id.includes('antd') || id.includes('@ant-design') || id.includes('rc-')), priority: 3 },
            { name: 'vendor-data', test: (id) => id.includes('node_modules') && (id.includes('@tanstack') || id.includes('zustand')), priority: 3 },
            { name: 'vendor-react', test: /node_modules/, priority: 1 },
          ],
        },
      },
    },
  },
});
