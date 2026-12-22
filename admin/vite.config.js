import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import { viteSingleFile } from 'vite-plugin-singlefile'

export default defineConfig({
  base: './',
  plugins: [react(), viteSingleFile()],
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    assetsInlineLimit: 100000000,
    cssCodeSplit: false,
  },
  server: {
    proxy: {
      '/admin/api': 'http://127.0.0.1:8096',
      '/Users': 'http://127.0.0.1:8096',
      '/Items': 'http://127.0.0.1:8096',
    },
  },
})
