import { fileURLToPath, URL } from 'node:url';
import { defineConfig } from 'vite';
import vue from '@vitejs/plugin-vue';

// 官网已从 Next.js 迁移为 Vue 3 + Vite 多页静态站（首页 + 三个法务页）。
// 产物仍然输出到 out/，并刻意把带哈希的静态资源放进 _next/static/：
// 这样 server.js 里既有的「_next/static 永久缓存」规则无需改动即可继续生效。
export default defineConfig({
  base: '/',
  plugins: [vue()],
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
    },
  },
  build: {
    outDir: 'out',
    emptyOutDir: true,
    assetsDir: '_next/static',
    cssCodeSplit: false,
    target: ['chrome111', 'edge111', 'firefox128', 'safari17'],
    rollupOptions: {
      input: {
        main: fileURLToPath(new URL('./index.html', import.meta.url)),
        privacy: fileURLToPath(new URL('./privacy/index.html', import.meta.url)),
        terms: fileURLToPath(new URL('./terms/index.html', import.meta.url)),
        disclaimer: fileURLToPath(new URL('./disclaimer/index.html', import.meta.url)),
      },
    },
  },
});
