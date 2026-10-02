import { URL, fileURLToPath } from 'node:url'

import { defineConfig, type Plugin } from 'vite'
import vue from '@vitejs/plugin-vue'
import vueJsx from '@vitejs/plugin-vue-jsx'
import wasm from "vite-plugin-wasm"
// import vueDevTools from 'vite-plugin-vue-devtools'

// the wasm package lives outside the project root: reload the page when wasm-pack rebuilds it,
// otherwise the dev server keeps serving stale JS glue for the new .wasm binary.
const wasmPkgReload = (): Plugin => ({
  name: 'wasm-pkg-reload',
  apply: 'serve',
  configureServer(server) {
    const pkg = fileURLToPath(new URL('../wasm/pkg', import.meta.url))
    let timer: ReturnType<typeof setTimeout> | undefined

    server.watcher.add(pkg)
    server.watcher.on('all', (_event, file) => {
      if (!file.startsWith(pkg)) return
      clearTimeout(timer)
      timer = setTimeout(() => {
        server.moduleGraph.invalidateAll()
        server.ws.send({ type: 'full-reload' })
      }, 500)
    })
  },
})

// https://vite.dev/config/
export default defineConfig({
  plugins: [
    vue(),
    vueJsx(),
    wasm(),
    wasmPkgReload(),
    // vueDevTools(),
  ],
  assetsInclude: ['**/*.wasm'],
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url))
    },
  },
  build: {
    target: 'esnext',
  },
  // dev proxy
  server: {
    proxy: {
      '/ws': {
        target: 'http://localhost:9000',
        ws: true,
        changeOrigin: true,
      },
      '/ensembles': {
        target: 'http://localhost:9001',
        changeOrigin: true,
      },
    },
  },
})
