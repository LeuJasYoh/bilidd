<script setup lang="ts">
// G1 根组件占位：自绘标题栏 + 四屏导航骨架 + 状态栏。
// 已接入 Vue 3 + Naive UI（NConfigProvider/NButton 冒烟）；主题定制 themeOverrides
// 注入设计令牌是 G4 的事（令牌见 src/styles/tokens.css，由 gen-theme 生成）。
// G4 换成 vue-router（+ keep-alive 页面常驻只切显隐）与 Pinia 状态；业务数据来自 Tauri IPC。
import { computed, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { NButton, NConfigProvider } from "naive-ui";

type ViewId = "download" | "tasks" | "login" | "settings";

interface ViewDef {
  id: ViewId;
  label: string;
  hint: string;
}

// 导航顺序与 Rust ui-logic::views::View::ALL 对齐（下载/任务/登录/设置）。
const views: readonly ViewDef[] = [
  { id: "download", label: "下载", hint: "链接输入 → 解析预览 → 入队（G4 实现）" },
  { id: "tasks", label: "任务", hint: "任务表 / 进度 / 控制 / 批量聚合（G4 实现）" },
  { id: "login", label: "登录", hint: "二维码 / Cookie 兜底（G4 实现）" },
  { id: "settings", label: "设置", hint: "输出目录 / 限速 / 代理 / 主题与动画（G4 实现）" },
];

// 浏览器直接预览（pnpm dev 不开窗口）时没有 Tauri IPC，降级为提示文案。
const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

const current = ref<ViewId>("download");
const backend = ref<string>("IPC 检测中…");

const activeView = computed<ViewDef>(() => views.find((view) => view.id === current.value) ?? views[0]);

async function refreshBackend(): Promise<void> {
  if (!isTauri) {
    backend.value = "浏览器预览：无 Tauri IPC";
    return;
  }
  try {
    backend.value = `IPC 就绪 · ${await invoke<string>("ping")}`;
  } catch (error) {
    backend.value = `IPC 失败：${String(error)}`;
  }
}

async function windowAction(action: "minimize" | "toggleMaximize" | "close"): Promise<void> {
  if (!isTauri) return;
  try {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    const appWindow = getCurrentWindow();
    if (action === "minimize") await appWindow.minimize();
    else if (action === "toggleMaximize") await appWindow.toggleMaximize();
    else await appWindow.close();
  } catch (error) {
    console.warn("窗口操作失败", error);
  }
}

onMounted(refreshBackend);
</script>

<template>
  <NConfigProvider>
    <div class="app-shell">
      <header class="titlebar" data-tauri-drag-region>
        <span class="titlebar__brand" data-tauri-drag-region>bilidd</span>
        <span class="titlebar__spacer" data-tauri-drag-region />
        <div class="titlebar__caption">
          <button type="button" class="caption-btn" aria-label="最小化" title="最小化" @click="windowAction('minimize')">
            <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="M1 5h8" stroke="currentColor" stroke-width="1" /></svg>
          </button>
          <button type="button" class="caption-btn" aria-label="最大化" title="最大化" @click="windowAction('toggleMaximize')">
            <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><rect x="1.5" y="1.5" width="7" height="7" fill="none" stroke="currentColor" stroke-width="1" /></svg>
          </button>
          <button type="button" class="caption-btn caption-btn--close" aria-label="关闭" title="关闭" @click="windowAction('close')">
            <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="m1.5 1.5 7 7m0-7-7 7" stroke="currentColor" stroke-width="1" /></svg>
          </button>
        </div>
      </header>

      <div class="workspace">
        <nav class="sidebar" aria-label="主导航">
          <ul class="nav-list">
            <li v-for="view in views" :key="view.id">
              <a
                class="nav-link"
                :href="'#' + view.id"
                :aria-current="view.id === current ? 'page' : undefined"
                @click.prevent="current = view.id"
              >
                {{ view.label }}
              </a>
            </li>
          </ul>
        </nav>

        <main class="content">
          <section class="page" :data-view="activeView.id">
            <p class="page__badge">G1 脚手架</p>
            <h1 class="page__title">{{ activeView.label }}</h1>
            <p class="page__hint">{{ activeView.hint }}</p>
            <p class="page__demo">
              <NButton size="small" type="primary" secondary @click="refreshBackend">重新 ping 后端</NButton>
            </p>
          </section>
        </main>
      </div>

      <footer class="statusbar">
        <span class="statusbar__item">{{ backend }}</span>
        <span class="statusbar__item">bilidd GUI 脚手架 · Vue 3 + Naive UI · 令牌管线已接入</span>
      </footer>
    </div>
  </NConfigProvider>
</template>
