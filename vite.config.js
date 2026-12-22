import { defineConfig } from 'vite';

export default defineConfig({
  clearScreen: false,
  server: {
    port: 1423,
    strictPort: true,
    host: '127.0.0.1',
  },
  build: {
    target: 'es2021',
    minify: 'esbuild',
    outDir: 'dist',
    emptyOutDir: true,
  },
});
