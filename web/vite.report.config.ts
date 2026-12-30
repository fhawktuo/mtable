import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { fileURLToPath, URL } from 'node:url';

// Chromium renders the saved snapshot from a private temporary directory.
export default defineConfig({
  define: {
    'import.meta.env.MT_PREVIEW': 'false',
    'process.env.NODE_ENV': JSON.stringify('production'),
  },
  plugins: [react(), tailwindcss()],
  resolve: { alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) } },
  build: {
    outDir: 'dist/report',
    emptyOutDir: true,
    lib: { entry: 'src/report.tsx', name: 'MtableReport', formats: ['iife'], fileName: () => 'report.js', cssFileName: 'report' },
  },
});
