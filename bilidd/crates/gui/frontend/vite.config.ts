import vue from "@vitejs/plugin-vue";
import { defineConfig } from "vite";

// Tauri dev 固定端口（strictPort，避免 devUrl 指向错误端口）；构建产物 dist 供 tauri frontendDist。
// G4：页面常驻 v-show 切显隐 + 模块单例 stores；manualChunks 拆 naive/vendor/tauri 降主包体积。
export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    watch: {
      // tauri 目录由 Tauri CLI 自己 watch，避免 Vite 重复触发；
      // *.tmpdir 为编辑器原子写临时目录（Windows 下 watch 会 EBUSY 崩溃）。
      ignored: ["**/src-tauri/**", "**/*.tmpdir/**"],
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    // WebView2 为 Chromium 内核，可直接用现代目标。
    target: "es2022",
    sourcemap: false,
    rollupOptions: {
      output: {
        // code-split：Naive UI 单独成块（组件库大头）；Vue 运行时等第三方进 vendor；
        // @tauri-apps/api 仅真 IPC 动态 import → tauri 块浏览器预览不加载。
        manualChunks(id) {
          if (id.includes("node_modules")) {
            if (id.includes("naive-ui")) return "naive";
            if (id.includes("@tauri-apps")) return "tauri";
            return "vendor";
          }
        },
      },
    },
  },
});
