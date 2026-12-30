import { defineConfig } from 'vitest/config';
import { fileURLToPath, URL } from 'node:url';

export default defineConfig({
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
  test: {
    environment: 'jsdom',
    include: ['src/**/*.test.{ts,tsx}'],
    // 重型组件用例（抽屉 / 向导 / 面板）在满载 8 核或慢 CI 机器上要 6–15 s，默认 5 s 会把真通过的用例判成失败；
    // 20 s 仍能兜住真正的挂死。
    testTimeout: 20000,
    hookTimeout: 20000,
  },
});
