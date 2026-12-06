<script setup lang="ts">
// 底部状态栏：连接态/账号 · ffmpeg 来源 · 全局限速 · 运行任务数 + 主题切换。
// 真 IPC：ffmpeg/限速读 config_show 生效值；运行数 = 后端 aggregate.running。
// 浏览器预览：demo mock 后端同口径（夹具数据）。
import { computed } from "vue";
import Icon from "./Icon.vue";
import ThemeToggle from "./ThemeToggle.vue";
import { isTauri } from "../ipc/client";
import { account } from "../stores/account";
import { configState } from "../stores/settings";
import { activeCount } from "../stores/tasks";

const limitText = computed(() => configState.rows.limit_rate?.display ?? "不限速");
const ffmpegText = computed(() => {
  const row = configState.rows.ffmpeg_path;
  if (!row) return "自动探测";
  return row.value == null ? "自动探测" : "自定义路径";
});
</script>

<template>
  <footer class="statusbar">
    <span class="sb-item">
      <span class="sb-dot" aria-hidden="true"></span>
      {{ isTauri ? "已连接后端 · 真 IPC" : "浏览器预览 · 夹具数据" }}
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
  color: var(--ink-2);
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
