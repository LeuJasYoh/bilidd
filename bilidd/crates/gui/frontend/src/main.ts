// bilidd GUI 前端入口（Vue 3 + TS）。
// 约定（R8）：业务语义在 Rust ui-logic；前端只做渲染与交互状态，G4 接四屏。
import { createApp } from "vue";

import App from "./App.vue";
// 全局样式：基础排版 + 应用骨架；设计令牌由 gen-theme 生成到 src/styles/tokens.css。
import "./styles.css";

createApp(App).mount("#app");
