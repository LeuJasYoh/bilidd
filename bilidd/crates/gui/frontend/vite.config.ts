import vue from "@vitejs/plugin-vue";
import { defineConfig } from "vite";

// Tauri dev 固定端口（strictPort，避免 devUrl 指向错误端口）；构建产物 dist 供 tauri frontendDist。
// G1 起即启用 Vue 3 单文件组件；路由（vue-router + keep-alive）与状态（Pinia）在 G4 接入。
export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    watch: {
      // tauri 目录由 Tauri CLI 自己 watch，避免 Vite 重复触发。
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    // WebView2 为 Chromium 内核，可直接用现代目标。
    target: "es2022",
    sourcemap: false,
  },
});
