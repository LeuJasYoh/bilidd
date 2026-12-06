/// <reference types="vite/client" />

// G5a：window.__BILIDD_TEST__ 的全局声明在 src/test-bridge/index.ts（include 后生效）。

// .vue 单文件组件类型由 @vitejs/plugin-vue + vue-tsc 提供。
declare module "*.vue" {
  import type { DefineComponent } from "vue";
  const component: DefineComponent<Record<string, never>, Record<string, never>, unknown>;
  export default component;
}
