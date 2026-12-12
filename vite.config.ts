import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";
import { resolve } from "path";

// @ts-expect-error process is a nodejs global
const host = process.env.TAURI_DEV_HOST;

// https://vite.dev/config/
export default defineConfig(async () => ({
  plugins: [vue()],

  // Multi-entry build configuration
  build: {
    rollupOptions: {
      // Cache the Vue runtime separately. The HUD uses plain TypeScript.
      output: {
        manualChunks(id) {
          if (/\/node_modules\/(@vue|vue|vue-router|pinia)\//.test(id)) return 'vue'
        },
      },
      input: {
        main: resolve(__dirname, 'index.html'),
        hud: resolve(__dirname, 'src/hud/index.html'),
        'permission-guide': resolve(__dirname, 'src/permission-guide/index.html'),
      },
    },
  },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1520,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
        protocol: "ws",
        host,
        port: 1521,
      }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));
