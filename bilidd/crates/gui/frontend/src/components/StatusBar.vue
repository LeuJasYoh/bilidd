<script setup lang="ts">
// 底部状态栏：连接/账号 · ffmpeg 来源 · 全局限速 · 运行任务数 + 主题切换。
// demo 占位口径：浏览器预览=夹具数据；isTauri 时也先走 mock（G4 接真 IPC）。
import { computed } from "vue";
import Icon from "./Icon.vue";
import ThemeToggle from "./ThemeToggle.vue";
import { account } from "../stores/account";
import { settings } from "../stores/settings";
import { activeCount } from "../stores/tasks";

const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

const limitText = computed(() => (settings.speedLimit > 0 ? `${settings.speedLimit} MiB/s` : "不限速"));
const ffmpegText = computed(() =>
  settings.ffmpegSource === "bundled" ? "内置（演示）" : settings.ffmpegSource === "path" ? "PATH" : "自定义",
);
</script>

<template>
  <footer class="statusbar">
    <span class="sb-item">
      <span class="sb-dot" aria-hidden="true"></span>
      {{ isTauri ? "夹具演示 · IPC 未接入" : "浏览器预览 · 夹具数据" }}
    </span>
    <span class="sb-sep" aria-hidden="true"></span>
    <span class="sb-item"><Icon name="user" :size="12" />{{ account.loggedIn ? account.uname : "未登录" }}</span>
    <span class="sb-sep" aria-hidden="true"></span>
    <span class="sb-item"><Icon name="drive" :size="12" />ffmpeg：{{ ffmpegText }}</span>
    <span class="sb-sep" aria-hidden="true"></span>
    <span class="sb-item"><Icon name="gauge" :size="12" />限速：{{ limitText }}</span>
    <span class="sb-spacer"></span>
    <span class="sb-item tabular">运行 {{ activeCount }} 项</span>
    <ThemeToggle />
  </footer>
</template>

<style scoped>
.statusbar {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 4px 12px;
  border-top: 1px solid var(--stroke);
  background: var(--layer);
  color: var(--ink-3);
  font-size: 11.5px;
  font-variant-numeric: tabular-nums;
}

.sb-item {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  white-space: nowrap;
}

.sb-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--status-completed);
}

.sb-sep {
  width: 1px;
  height: 12px;
  background: var(--stroke);
}

.sb-spacer {
  flex: 1;
}

@media (max-width: 860px) {
  .sb-sep,
  .sb-item:nth-of-type(n + 3) {
    display: none;
  }
}

@media (forced-colors: active) {
  .statusbar {
    border-color: CanvasText;
  }
  .sb-dot {
    border: 1px solid CanvasText;
  }
}
</style>
