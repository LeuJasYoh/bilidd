<script setup lang="ts">
// 批量进度条（batch 事件投影，后端 BatchProgress 权威）：
// 列表名 + summary_text + 总进度 + 当前项。summary 后由父级移除（finished 标记）。
import ProgressBar from "./ProgressBar.vue";
import type { BatchInfo } from "../stores/tasks";

defineProps<{ info: BatchInfo }>();
</script>

<template>
  <div class="batch-strip">
    <div class="bs-head">
      <span class="bs-name" :title="info.listName ?? '批量任务'">{{ info.listName ?? "批量任务" }}</span>
      <span class="bs-summary tabular">{{ info.progress.summary_text }}</span>
      <span class="bs-percent tabular">{{ info.progress.percent_text }}</span>
    </div>
    <ProgressBar
      :value="info.progress.percent"
      :height="5"
      color="var(--accent)"
      :label="`${info.listName ?? '批量任务'} 总进度 ${info.progress.percent_text}`"
    />
    <p v-if="info.progress.current" class="bs-current">
      <span class="bs-current-title" :title="info.progress.current.title">{{ info.progress.current.title }}</span>
      <span class="tabular">{{ info.progress.current.percent_text }}</span>
      <span class="tabular bs-speed">{{ info.progress.current.speed_text }}</span>
    </p>
  </div>
</template>

<style scoped>
.batch-strip {
  padding: 10px 14px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--accent) 5%, var(--layer));
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--accent) 22%, var(--stroke));
  display: grid;
  gap: 7px;
}

.bs-head {
  display: flex;
  align-items: baseline;
  gap: 10px;
  min-width: 0;
}

.bs-name {
  flex: none;
  max-width: 220px;
  overflow: hidden;
  font-size: 12.5px;
  font-weight: 600;
  color: var(--ink);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.bs-summary {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  font-size: 11px;
  color: var(--ink-2);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.bs-percent {
  flex: none;
  font-size: 12px;
  font-weight: 600;
  color: var(--accent-ink);
}

.bs-current {
  display: flex;
  align-items: baseline;
  gap: 8px;
  margin: 0;
  font-size: 11px;
  color: var(--ink-2);
  min-width: 0;
}

.bs-current-title {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.bs-speed {
  flex: none;
}

@media (forced-colors: active) {
  .batch-strip {
    border: 1px solid CanvasText;
  }
}
</style>
