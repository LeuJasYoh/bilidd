<script setup lang="ts">
// 任务行（原生 tr + 令牌样式；行结构参考 stanzhai：封面/标题+UP/进度/大小/速度/140px状态列/操作）。
// 状态→按钮映射：下载中→暂停/取消；暂停→恢复/取消；失败→重试/取消（原因可见）；
// 合并中→取消；完成→打开文件/打开目录/重新下载；排队→取消。批量组行→整批控制。
// 单元格值随 store 响应式刷新；行 DOM 由父级 keyed v-for 保持身份（不重建）。
import { computed } from "vue";
import { NButton, NCheckbox, NProgress, NTag, NTooltip } from "naive-ui";
import CoverPlaceholder from "./CoverPlaceholder.vue";
import Icon from "./Icon.vue";
import { childrenOf, taskPercent, type Task } from "../stores/tasks";
import { STATUS_META } from "../utils/status";
import { formatBytes, formatClock, formatPercent, formatSpeed } from "../utils/format";

export type RowAction = "pause" | "resume" | "cancel" | "retry" | "open-file" | "open-dir" | "redownload" | "remove";

const props = defineProps<{
  task: Task;
  isChild?: boolean;
  checked?: boolean;
  indeterminate?: boolean;
  expanded?: boolean;
}>();

const emit = defineEmits<{
  (e: "toggle-check", v: boolean): void;
  (e: "toggle-expand"): void;
  (e: "action", kind: RowAction): void;
}>();

const meta = computed(() => STATUS_META[props.task.status]);
const percent = computed(() => taskPercent(props.task));
const percentText = computed(() => (percent.value == null ? "—" : formatPercent(percent.value)));

const sizeText = computed(() => {
  const t = props.task;
  if (t.status === "completed") return formatBytes(t.total ?? t.downloaded);
  return `${formatBytes(t.downloaded)} / ${formatBytes(t.total)}`;
});

const speedText = computed(() => (props.task.status === "downloading" ? formatSpeed(props.task.speed) : "—"));

const batchDone = computed(() => childrenOf(props.task).filter((c) => c.status === "completed").length);

/** 状态列副文案：失败原因/自动重试倒计时/阶段/完成时间。 */
const statusSub = computed(() => {
  const t = props.task;
  if (t.status === "failed") {
    if (t.autoRetryIn != null) return { text: `自动重试 ${Math.max(1, Math.ceil(t.autoRetryIn))}s`, tone: "retry" as const };
    return { text: t.failReason ?? "下载失败", tone: "reason" as const };
  }
  if (t.status === "merging") return { text: "正在合成音视频", tone: "plain" as const };
  if (t.status === "paused") return { text: "断点已保留", tone: "plain" as const };
  if (t.status === "queued") return { text: "等待并发槽位", tone: "plain" as const };
  if (t.status === "completed" && t.completedAt) return { text: formatClock(t.completedAt), tone: "plain" as const };
  if (t.status === "downloading" && t.total == null) return { text: "总量未知", tone: "plain" as const };
  return null;
});

interface ActionDef {
  kind: RowAction;
  icon: string;
  label: string;
}

/** 状态→操作按钮（含批量组整批语义）。 */
const actions = computed<ActionDef[]>(() => {
  const t = props.task;
  const cancel: ActionDef = { kind: "cancel", icon: "x", label: t.kind === "batch" ? "取消整批" : "取消" };
  if (t.kind === "batch") {
    if (t.status === "completed") {
      return [
        { kind: "open-dir", icon: "folder", label: "打开目录" },
        { kind: "remove", icon: "trash", label: "删除记录" },
      ];
    }
    if (t.status === "paused") return [{ kind: "resume", icon: "play", label: "恢复整批" }, cancel];
    if (t.status === "failed") return [{ kind: "retry", icon: "retry", label: "重试失败项" }, cancel];
    return [{ kind: "pause", icon: "pause", label: "暂停整批" }, cancel];
  }
  switch (t.status) {
    case "downloading":
      return [{ kind: "pause", icon: "pause", label: "暂停" }, cancel];
    case "paused":
      return [{ kind: "resume", icon: "play", label: "恢复" }, cancel];
    case "failed":
      return [{ kind: "retry", icon: "retry", label: "重试" }, cancel];
    case "merging":
      return [cancel];
    case "completed":
      return [
        { kind: "open-file", icon: "file", label: "打开文件" },
        { kind: "open-dir", icon: "folder", label: "打开目录" },
        { kind: "redownload", icon: "retry", label: "重新下载" },
      ];
    default:
      return [cancel];
  }
});
</script>

<template>
  <tr :class="['task-row', { 'task-row--child': isChild, 'task-row--checked': checked }]" :data-status="task.status">
    <td class="col-check">
      <NCheckbox
        :checked="checked"
        :indeterminate="indeterminate"
        :aria-label="`选择 ${task.title}`"
        @update:checked="(v: boolean) => emit('toggle-check', v)"
        @click.stop
      />
    </td>
    <td class="col-cover">
      <CoverPlaceholder :seed="task.coverSeed" :duration="task.kind === 'batch' ? 0 : task.duration" :w="72" :h="60" />
    </td>
    <td class="col-title">
      <div class="title-line">
        <button
          v-if="task.kind === 'batch'"
          type="button"
          class="expand-btn"
          :aria-expanded="expanded"
          :aria-label="expanded ? '收起批量组' : '展开批量组'"
          @click="emit('toggle-expand')"
        >
          <Icon :name="expanded ? 'chevron-down' : 'chevron-right'" :size="14" />
        </button>
        <span class="task-title" :title="task.title">{{ task.title }}</span>
        <NTag v-if="task.kind === 'batch'" size="small" :bordered="false" class="batch-tag tabular">
          批量 {{ batchDone }}/{{ task.childIds.length }}
        </NTag>
      </div>
      <div class="task-sub">
        {{ task.up }} · {{ task.qnName }}<template v-if="task.kind === 'single'"> · {{ task.codec }}</template>
        <template v-if="task.kind === 'batch'"> · {{ task.childIds.length }} 个视频</template>
      </div>
    </td>
    <td class="col-progress">
      <div class="progress-cell">
        <NProgress
          type="line"
          :percentage="percent ?? 0"
          :height="5"
          :border-radius="3"
          :show-indicator="false"
          :color="meta.colorVar"
          :aria-label="`${task.title} 进度 ${percentText}`"
          class="row-progress"
        />
        <span class="percent tabular">{{ percentText }}</span>
      </div>
    </td>
    <td class="col-size tabular">{{ sizeText }}</td>
    <td class="col-speed tabular">{{ speedText }}</td>
    <td class="col-status">
      <div class="status-line">
        <span class="status-dot" :style="{ background: meta.colorVar }" aria-hidden="true"></span>
        <span class="status-label" :style="{ color: meta.colorVar }">{{ meta.label }}</span>
      </div>
      <NTooltip v-if="statusSub && statusSub.tone === 'reason'" trigger="hover">
        <template #trigger>
          <div class="status-sub status-sub--reason">{{ statusSub.text }}</div>
        </template>
        {{ statusSub.text }}
      </NTooltip>
      <div v-else-if="statusSub" :class="['status-sub', { 'status-sub--retry tabular': statusSub.tone === 'retry' }]">
        {{ statusSub.text }}
      </div>
    </td>
    <td class="col-actions">
      <div class="actions">
        <NTooltip v-for="a in actions" :key="a.kind" trigger="hover">
          <template #trigger>
            <NButton quaternary size="tiny" class="row-btn" :aria-label="a.label" @click="emit('action', a.kind)">
              <template #icon><Icon :name="a.icon" :size="14" /></template>
            </NButton>
          </template>
          {{ a.label }}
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

.expand-btn {
  display: grid;
  place-items: center;
  width: 20px;
  height: 20px;
  flex: none;
  border: 0;
  border-radius: 4px;
  background: transparent;
  color: var(--ink-3);
  cursor: pointer;
  transition: background-color var(--motion-t-med) var(--motion-ease-out);
}

.expand-btn:hover {
  background: var(--hover-strong);
  color: var(--ink);
}

.task-title {
  overflow: hidden;
  font-size: 13px;
  font-weight: 500;
  color: var(--ink);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.task-row--child .col-title {
  padding-left: 60px;
}

.task-row--child .task-title {
  font-weight: 400;
  font-size: 12.5px;
}

.batch-tag {
  flex: none;
  color: var(--accent);
  background: color-mix(in srgb, var(--accent) 10%, transparent);
}

.task-sub {
  margin-top: 2px;
  overflow: hidden;
  font-size: 11px;
  color: var(--ink-3);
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
  color: var(--ink-3);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.status-sub--reason {
  color: var(--status-failed);
  cursor: help;
}

.status-sub--retry {
  color: var(--status-paused);
}

.col-actions {
  width: 110px;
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
