/// <reference types="vite/client" />

// .vue 单文件组件类型由 @vitejs/plugin-vue + vue-tsc 提供。
declare module "*.vue" {
  import type { DefineComponent } from "vue";
  const component: DefineComponent<Record<string, never>, Record<string, never>, unknown>;
  export default component;
}
