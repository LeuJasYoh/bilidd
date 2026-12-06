<script setup lang="ts">
// 任务行：直渲后端 TaskRow（status_text/status_sub_text/tone/percent_text/downloaded_text/
// total_text/speed_text/quality/container），前端不做格式化/状态文案等价实现。
// 封面 cover_url 有则真图否则占位；完成时间由前端 Intl 渲染（设计 §2 分工）。
// 状态→按钮映射；控制按钮为进程级全局语义（视图层弹「全部」确认）。
// 行 DOM 由父级 keyed v-for 保持身份（不重建）；单元格值随 store 响应式刷新。
import { computed } from "vue";
import { NButton, NCheckbox, NTag, NTooltip } from "naive-ui";
import CoverPlaceholder from "./CoverPlaceholder.vue";
import Icon from "./Icon.vue";
import ProgressBar from "./ProgressBar.vue";
import type { TaskRow } from "../ipc/types";
import { toneTextVar, toneVar } from "../utils/status";
import { clockFromUnix } from "../utils/datetime";

export type RowAction =
  | "pause" | "resume" | "cancel" | "retry"
  | "open-file" | "open-dir" | "redownload" | "remove";

const props = defineProps<{
  task: TaskRow;
  checked?: boolean;
}>();

const emit = defineEmits<{
  (e: "toggle-check", v: boolean): void;
  (e: "action", kind: RowAction): void;
}>();

const colorVar = computed(() => toneVar(props.task.tone));

const sizeText = computed(() => {
  const t = props.task;
  if (t.status === "Completed") return t.total_text;
  return `${t.downloaded_text} / ${t.total_text}`;
});

/** 状态列副文案：后端 status_sub_text 优先；完成行补本地完成时间（Intl）。 */
const statusSub = computed(() => {
  const t = props.task;
  if (t.status_sub_text) {
    return { text: t.status_sub_text, reason: t.status === "Failed" };
  }
  if (t.status === "Completed" && t.finished_at != null) {
    return { text: clockFromUnix(t.finished_at), reason: false };
  }
  return null;
});

interface ActionDef {
  kind: RowAction;
  icon: string;
  label: string;
  disabled?: boolean;
}

/** 状态→操作按钮（控制类为全局语义，视图层确认时明示）。 */
const actions = computed<ActionDef[]>(() => {
  const t = props.task;
  const cancel: ActionDef = { kind: "cancel", icon: "x", label: "取消（全部运行任务）" };
  switch (t.status) {
    case "Downloading":
    case "Parsing":
    case "Queued":
      return [{ kind: "pause", icon: "pause", label: "暂停（全部运行任务）" }, cancel];
    case "Paused":
      return [{ kind: "resume", icon: "play", label: "恢复（全部任务）" }, cancel];
    case "Failed":
      return [{ kind: "retry", icon: "retry", label: "重试" }, cancel];
    case "Merging":
      return [cancel];
    case "Completed":
      return [
        {
          kind: "open-file", icon: "file", label: "打开文件",
          // 只有后端回填了交付路径（本次下载完成）才启用；重启后缓存清空。
          disabled: !t.path,
        },
        { kind: "open-dir", icon: "folder", label: "打开输出目录" },
        { kind: "redownload", icon: "retry", label: "重新下载" },
        { kind: "remove", icon: "trash", label: "删除记录" },
      ];
    default:
      return [cancel];
  }
});

const openFileTip = computed(() => {
  const t = props.task;
  if (!t.path) {
    return "交付路径仅在本次下载完成后可用（重启清空），可用「打开输出目录」定位";
  }
  return `打开文件：${t.path}`;
});
</script>

<template>
  <tr :class="['task-row', { 'task-row--checked': checked }]" :data-status="task.status">
    <td class="col-check">
      <NCheckbox
        :checked="checked"
        :aria-label="`选择 ${task.title}`"
        @update:checked="(v: boolean) => emit('toggle-check', v)"
        @click.stop
      />
    </td>
    <td class="col-cover">
      <CoverPlaceholder :seed="task.task_id" :src="task.cover_url" :w="72" :h="60" />
    </td>
    <td class="col-title">
      <div class="title-line">
        <span class="task-title" :title="task.title">{{ task.title }}</span>
        <NTag v-if="task.list_name" size="small" :bordered="false" class="list-tag" :title="task.list_name">
          {{ task.list_name }}
        </NTag>
      </div>
      <div class="task-sub">
        {{ task.owner }} · {{ task.quality }} · {{ task.container }}
      </div>
    </td>
    <td class="col-progress">
      <div class="progress-cell">
        <ProgressBar
          :value="task.percent"
          :color="colorVar"
          :height="5"
          :label="`${task.title} 进度 ${task.percent_text}`"
          class="row-progress"
        />
        <span class="percent tabular">{{ task.percent_text }}</span>
      </div>
    </td>
    <td class="col-size tabular">{{ sizeText }}</td>
    <td class="col-speed tabular">{{ task.speed_text }}</td>
    <td class="col-status">
      <div class="status-line">
        <span class="status-dot" :style="{ background: colorVar }" aria-hidden="true"></span>
        <span class="status-label" :style="{ color: toneTextVar(task.tone) }">{{ task.status_text }}</span>
      </div>
      <NTooltip v-if="statusSub && statusSub.reason" trigger="hover">
        <template #trigger>
          <div class="status-sub status-sub--reason">{{ statusSub.text }}</div>
        </template>
        {{ task.error ?? statusSub.text }}
      </NTooltip>
      <div v-else-if="statusSub" class="status-sub">{{ statusSub.text }}</div>
    </td>
    <td class="col-actions">
      <div class="actions">
        <NTooltip v-for="a in actions" :key="a.kind" trigger="hover">
          <template #trigger>
            <NButton
              quaternary
              size="tiny"
              class="row-btn"
              :disabled="a.disabled"
              :aria-label="a.label"
              @click="emit('action', a.kind)"
            >
              <template #icon><Icon :name="a.icon" :size="14" /></template>
            </NButton>
          </template>
          {{ a.kind === "open-file" && a.disabled ? openFileTip : a.label }}
        </NTooltip>
      </div>
    </td>
  </tr>
</template>

<style scoped>
.task-row {
  border-bottom: 1px solid var(--stroke);
  transition: background-color var(--motion-t-med) var(--motion-ease-out);
}

.task-row:hover {
  background: var(--hover);
}

.task-row--checked {
  background: color-mix(in srgb, var(--accent) 7%, var(--layer));
}

.task-row td {
  padding: 5px 8px;
  vertical-align: middle;
}

.col-check {
  width: 36px;
  padding-left: 12px !important;
}

.col-cover {
  width: 84px;
}

.col-title {
  min-width: 120px;
}

.title-line {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.task-title {
  overflow: hidden;
  font-size: 13px;
  font-weight: 500;
  color: var(--ink);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.list-tag {
  flex: none;
  max-width: 140px;
  color: var(--accent-ink);
  background: color-mix(in srgb, var(--accent) 10%, transparent);
}

.list-tag :deep(.n-tag__content) {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.task-sub {
  margin-top: 2px;
  overflow: hidden;
  font-size: 11px;
  color: var(--ink-2);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.col-progress {
  width: 160px;
}

.progress-cell {
  display: flex;
  align-items: center;
  gap: 8px;
}

.row-progress {
  flex: 1;
  min-width: 0;
}

.percent {
  flex: none;
  width: 48px;
  font-size: 11.5px;
  color: var(--ink-2);
  text-align: right;
}

.col-size {
  width: 150px;
  font-size: 11.5px;
  color: var(--ink-2);
  white-space: nowrap;
}

.col-speed {
  width: 95px;
  font-size: 11.5px;
  color: var(--ink-2);
  white-space: nowrap;
}

.col-status {
  width: 140px;
}

.status-line {
  display: flex;
  align-items: center;
  gap: 6px;
}

.status-dot {
  width: 7px;
  height: 7px;
  flex: none;
  border-radius: 50%;
}

.status-label {
  font-size: 12px;
  font-weight: 500;
}

.status-sub {
  margin-top: 2px;
  overflow: hidden;
  font-size: 10.5px;
  color: var(--ink-2);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.status-sub--reason {
  color: var(--status-failed);
  cursor: help;
}

.col-actions {
  width: 120px;
}

.actions {
  display: flex;
  align-items: center;
  gap: 2px;
}

.row-btn {
  width: 26px;
  height: 26px;
  color: var(--ink-2);
}

.row-btn:hover {
  color: var(--ink);
}

@media (forced-colors: active) {
  .task-row {
    border-color: CanvasText;
  }
  .status-dot {
    border: 1px solid CanvasText;
    forced-color-adjust: none;
  }
  .task-row--checked {
    outline: 1px solid Highlight;
    outline-offset: -1px;
  }
}
</style>
