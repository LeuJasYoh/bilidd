<script setup lang="ts">
// bilidd GUI shell：自绘标题栏 48px + 图标轨导航 + 页面常驻（v-show 切显隐）+ 状态栏。
// NConfigProvider 消费 naive-theme.ts（令牌注入，浅深两套）；主题/动画三态见 stores/theme.ts。
// 匿名可用：未登录也能看下载/任务页；登录走模态（账号胶囊触发）。
// G4：isTauri → 真 IPC（stores 统一走 invoke/listen）；浏览器预览 → 动态加载 demo mock 后端（夹具降级）。
import { onMounted, ref } from "vue";
import { darkTheme, dateZhCN, NConfigProvider, NInput, zhCN } from "naive-ui";
import ConfirmModal from "./components/ConfirmModal.vue";
import Icon from "./components/Icon.vue";
import LoginModal from "./components/LoginModal.vue";
import NavRail from "./components/NavRail.vue";
import StatusBar from "./components/StatusBar.vue";
import Toaster from "./components/Toaster.vue";
import { isTauri } from "./ipc/client";
import { darkOverrides, lightOverrides } from "./naive-theme";
import { initAccount } from "./stores/account";
import { initSettings } from "./stores/settings";
import { effectiveDark } from "./stores/theme";
import { activeCount, controlAll, initTasksStore, searchInput } from "./stores/tasks";
import { currentView, navigate } from "./stores/ui";
import DownloadView from "./views/DownloadView.vue";
import SettingsView from "./views/SettingsView.vue";
import TasksView from "./views/TasksView.vue";

const closeConfirmShow = ref(false);

async function forceCloseWindow(): Promise<void> {
  if (!isTauri) return;
  try {
    if (activeCount.value > 0) {
      await controlAll("pause", { scope: "all" });
    }
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().close();
  } catch (error) {
    console.warn("关闭窗口失败", error);
  }
}

async function windowAction(action: "minimize" | "toggleMaximize" | "close"): Promise<void> {
  if (!isTauri) return;
  if (action === "close" && activeCount.value > 0) {
    closeConfirmShow.value = true;
    return;
  }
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

/** 双击标题栏拖动区最大化（D4）；按钮/输入区不触发。 */
function onTitleDblClick(e: MouseEvent): void {
  const target = e.target as HTMLElement;
  if (target.closest("button, .n-input, .titlebar-caption")) return;
  void windowAction("toggleMaximize");
}

/** 标题栏全局搜索：输入即跳任务页（共用防抖搜索状态）。 */
function onTitleSearch(v: string): void {
  if (v && currentView.value !== "tasks") navigate("tasks");
}

/** 标题栏搜索 Enter：IME 安全（isComposing || keyCode===229）。 */
function onTitleSearchKey(e: KeyboardEvent): void {
  if (e.key !== "Enter") return;
  if (e.isComposing || e.keyCode === 229) return;
  navigate("tasks");
}

onMounted(async () => {
  // 浏览器降级：先装 mock 后端（命令/事件与真后端同契约），stores 再初始化。
  if (!isTauri) {
    const demo = await import("./demo/backend");
    demo.install();
  }
  await Promise.all([initSettings(), initAccount(), initTasksStore()]);
});
</script>

<template>
  <NConfigProvider
    :theme="effectiveDark ? darkTheme : undefined"
    :theme-overrides="effectiveDark ? darkOverrides : lightOverrides"
    :locale="zhCN"
    :date-locale="dateZhCN"
  >
    <div class="app-shell">
      <header class="titlebar" data-tauri-drag-region @dblclick="onTitleDblClick">
        <div class="titlebar-brand" data-tauri-drag-region>
          <img class="brand-icon" src="/brand.png" alt="" width="18" height="18" />
          <span class="brand-name" data-tauri-drag-region>bilidd</span>
          <span v-if="!isTauri" class="brand-tag">demo</span>
        </div>
        <div class="titlebar-search">
          <NInput
            v-model:value="searchInput"
            size="small"
            clearable
            placeholder="搜索任务"
            aria-label="全局搜索任务"
            @update:value="onTitleSearch"
            @keydown="onTitleSearchKey"
          >
            <template #prefix><Icon name="search" :size="13" /></template>
          </NInput>
        </div>
        <span class="titlebar-spacer" data-tauri-drag-region />
        <div class="titlebar-caption">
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
        <NavRail />
        <main class="content">
          <!-- 页面常驻：v-show 只切显隐不重建（BiliDesk 实测 11ms vs 176ms）。 -->
          <DownloadView v-show="currentView === 'download'" />
          <TasksView v-show="currentView === 'tasks'" />
          <SettingsView v-show="currentView === 'settings'" />
        </main>
      </div>

      <StatusBar />
    </div>

    <ConfirmModal
      v-model:show="closeConfirmShow"
      title="确认退出 bilidd"
      :body="`当前有 ${activeCount} 个任务正在下载或合并`"
      hint="退出前会先暂停任务并保存断点进度，下次启动可继续下载。"
      confirm-label="暂停并退出"
      danger
      @confirm="forceCloseWindow"
    />
    <LoginModal />
    <Toaster />
  </NConfigProvider>
</template>
