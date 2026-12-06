<script setup lang="ts">
// 任务页（重点屏）：直渲后端 TaskRow + aggregate（总进度/汇总文案全由 ui-logic 投影）。
// 冻结行序（D2/Argus holdOrderOnHover）：指针在表内或遮罩打开→只刷值不重排，
// 新行插「后端新序中的前驱」之后（前端等价调和 ui-logic::order::reconcile_ids），
// 离开后才采用后端新序；排序/筛选/切表是显式意图→立即采用。
// 控制为进程级全局语义：行/工具条按钮一律弹「全部」确认（v1 不做逐任务独立控制）。
// 表格不加 aria-live；完成/失败经 Toaster 单例 polite 播报；进度 rAF 合并 patch 不重播动画。
import { computed, reactive, ref, watch } from "vue";
import { NButton, NButtonGroup, NCheckbox, NEmpty, NInput, NSelect, NTooltip } from "naive-ui";
import BatchStrip from "../components/BatchStrip.vue";
import ConfirmModal from "../components/ConfirmModal.vue";
import Icon from "../components/Icon.vue";
import ProgressBar from "../components/ProgressBar.vue";
import TaskRow, { type RowAction } from "../components/TaskRow.vue";
import { isTauri } from "../ipc/client";
import type { ControlScope, SortKey, TaskRow as TaskRowModel } from "../ipc/types";
import {
  cleanTasks, clearFilters, completedTable, controlAll, openPath, resetDemo,
  retryTask, search, searchInput, sortDir, sortKey, statusCounts, statusFilter,
  taskState, toggleSort,
} from "../stores/tasks";
import { outDir } from "../stores/settings";
import { overlayActive, navigate, setOverlay } from "../stores/ui";
import { STATUS_FILTERS, toneVar } from "../utils/status";

// ---------- 冻结行序 ----------

const pointerInside = ref(false);
const frozen = computed(() => pointerInside.value || overlayActive.value);
/** 显式用户意图（筛选/搜索/排序/切表）→ 下一次后端新序立即采用。 */
let forceAdopt = false;

const displayOrder = ref<string[]>([...taskState.order]);

/** 前端等价调和（ui-logic::order::reconcile_ids）：保留既有相对顺序，新行插前驱后。 */
function reconcile(previous: string[], fresh: string[]): string[] {
  const keep = new Set(fresh);
  const next = previous.filter((id) => keep.has(id));
  for (let i = 0; i < fresh.length; i++) {
    const id = fresh[i];
    if (next.includes(id)) continue;
    let pos = 0;
    for (let j = i - 1; j >= 0; j--) {
      const k = next.indexOf(fresh[j]);
      if (k >= 0) {
        pos = k + 1;
        break;
      }
    }
    next.splice(pos, 0, id);
  }
  return next;
}

watch(() => taskState.order, (ids) => {
  if (!frozen.value || forceAdopt) {
    displayOrder.value = [...ids];
    forceAdopt = false;
    return;
  }
  displayOrder.value = reconcile(displayOrder.value, ids);
});

// 离开表/关闭遮罩 → 采用后端新序。
watch(frozen, (v) => {
  if (!v) displayOrder.value = [...taskState.order];
});

watch([statusFilter, search, sortKey, sortDir, completedTable], () => {
  forceAdopt = true;
});

const displayRows = computed<TaskRowModel[]>(() =>
  displayOrder.value.map((id) => taskState.rows[id]).filter((t): t is TaskRowModel => Boolean(t)),
);

/** 进行中的批量（batch 事件投影；summary 后 finished 移除）。 */
const activeBatches = computed(() => Object.values(taskState.batches).filter((b) => !b.finished));

// ---------- 多选 ----------

const checked = reactive(new Set<string>());

function toggleRow(id: string, v: boolean): void {
  if (v) checked.add(id);
  else checked.delete(id);
}

const allChecked = computed(
  () => displayRows.value.length > 0 && displayRows.value.every((t) => checked.has(t.task_id)),
);
const someChecked = computed(
  () => displayRows.value.some((t) => checked.has(t.task_id)) && !allChecked.value,
);

function toggleAll(v: boolean): void {
  for (const t of displayRows.value) {
    if (v) checked.add(t.task_id);
    else checked.delete(t.task_id);
  }
}

const selectedIds = computed(() => [...checked].filter((id) => taskState.rows[id]));

function clearSelection(): void {
  checked.clear();
}

// ---------- 破坏性/全局控制二次确认 ----------

const confirm = reactive({
  show: false,
  title: "",
  body: "",
  hint: "",
  confirmText: "确认",
  danger: true,
});
let pendingAction: (() => void) | null = null;

function ask(opts: { title: string; body: string; hint?: string; confirmText: string; danger?: boolean }, action: () => void): void {
  confirm.title = opts.title;
  confirm.body = opts.body;
  confirm.hint = opts.hint ?? "";
  confirm.confirmText = opts.confirmText;
  confirm.danger = opts.danger ?? true;
  pendingAction = action;
  confirm.show = true;
}

function onConfirm(): void {
  pendingAction?.();
  pendingAction = null;
}

/** 全局控制确认：UI 明示「全部」（driver 单进程共享控制，scope 仅定位）。 */
function askControl(action: "pause" | "resume" | "cancel", scope: ControlScope, triggerTitle?: string): void {
  const via = triggerTitle ? `「${triggerTitle}」的按钮触发进程级控制：` : "";
  if (action === "pause") {
    ask(
      {
        title: "暂停全部运行任务？",
        body: `${via}将暂停全部正在下载/排队的任务（断点保留，可随时恢复）。`,
        confirmText: "暂停全部",
        danger: false,
      },
      () => void controlAll("pause", scope),
    );
  } else if (action === "resume") {
    ask(
      {
        title: "恢复全部任务？",
        body: `${via}将恢复全部已暂停的任务，按并发槽位继续下载。`,
        confirmText: "恢复全部",
        danger: false,
      },
      () => void controlAll("resume", scope),
    );
  } else {
    ask(
      {
        title: "取消全部运行任务？",
        body: `${via}将取消全部进行中/排队/暂停的任务，已下载的部分会被删除。`,
        hint: "取消不等于失败；暂停可保留断点。",
        confirmText: "取消全部",
      },
      () => void controlAll("cancel", scope),
    );
  }
}

function askRemove(ids: string[]): void {
  ask(
    {
      title: `删除 ${ids.length} 条记录？`,
      body: "将从任务列表移除所选记录（tasks_clean）。",
      hint: "不会删除已下载的文件。",
      confirmText: "删除",
    },
    () => {
      void cleanTasks(ids);
      clearSelection();
    },
  );
}

// ---------- 行操作 ----------

function onAction(t: TaskRowModel, kind: RowAction): void {
  const scope: ControlScope = { scope: "task", value: t.task_id };
  switch (kind) {
    case "pause":
      askControl("pause", scope, t.title);
      break;
    case "resume":
      askControl("resume", scope, t.title);
      break;
    case "cancel":
      askControl("cancel", scope, t.title);
      break;
    case "retry":
    case "redownload":
      void retryTask(t.task_id);
      break;
    case "open-file":
      // 后端回填的交付路径（本次进程内缓存）；无值时回退输出目录。
      void openPath(t.path ?? outDir.value);
      break;
    case "open-dir":
      void openPath(outDir.value);
      break;
    case "remove":
      askRemove([t.task_id]);
      break;
  }
}

// ---------- 工具条 ----------

const statusOptions = computed(() => {
  const c = statusCounts.value;
  const all = { label: `全部状态`, value: "all" as const };
  if (completedTable.value) {
    return [all, { label: `已完成（${c.Completed ?? 0}）`, value: "Completed" as const }];
  }
  return [
    all,
    ...STATUS_FILTERS.filter((s) => s.value !== "Completed").map((s) => ({
      label: `${s.label}（${c[s.value] ?? 0}）`,
      value: s.value,
    })),
  ];
});

const filtering = computed(() => statusFilter.value !== "all" || search.value !== "");

const chips = computed(() => {
  const a = taskState.aggregate;
  return [
    { key: "queued", label: "排队中", count: a.queued, color: toneVar("queued") },
    { key: "active", label: "进行中", count: a.running, color: toneVar("active") },
    { key: "paused", label: "已暂停", count: a.paused, color: toneVar("paused") },
    { key: "failed", label: "失败", count: a.failed, color: toneVar("failed") },
    { key: "completed", label: "已完成", count: a.finished, color: toneVar("completed") },
  ].filter((x) => x.count > 0);
});

// ---------- 排序表头 ----------

function ariaSort(key: SortKey): "ascending" | "descending" | undefined {
  if (sortKey.value !== key) return undefined;
  return sortDir.value === "asc" ? "ascending" : "descending";
}
function sortIcon(key: SortKey): string {
  if (sortKey.value !== key) return "sort";
  return sortDir.value === "asc" ? "arrow-up" : "arrow-down";
}
</script>

<template>
  <section class="page tasks-page" aria-label="任务页">
    <header class="page-head">
      <div>
        <h1 class="page-title">任务</h1>
        <p class="page-sub tabular">{{ taskState.aggregate.summary_text }}</p>
      </div>
      <NTooltip v-if="!isTauri" trigger="hover">
        <template #trigger>
          <NButton quaternary size="small" @click="resetDemo">
            <template #icon><Icon name="refresh" :size="14" /></template>
            重置演示
          </NButton>
        </template>
        恢复初始夹具数据（引擎重新开始推进）
      </NTooltip>
    </header>

    <!-- 总进度（后端 aggregate：完成数/总数 + 字节口径 + 各状态计数） -->
    <div class="aggregate-card">
      <div class="aggregate-top">
        <span class="aggregate-label">总进度</span>
        <span class="aggregate-percent tabular">{{ taskState.aggregate.percent_text }}</span>
        <span class="aggregate-bytes tabular">{{ taskState.aggregate.downloaded_text }} / {{ taskState.aggregate.total_text }}</span>
        <span class="aggregate-done tabular">完成 {{ taskState.aggregate.finished }}/{{ taskState.aggregate.total }}</span>
      </div>
      <ProgressBar
        :value="taskState.aggregate.percent"
        :height="6"
        color="var(--accent)"
        label="全部任务总进度"
      />
      <div class="aggregate-chips">
        <span v-for="chip in chips" :key="chip.key" class="chip">
          <span class="chip-dot" :style="{ background: chip.color }" aria-hidden="true"></span>
          {{ chip.label }} <b class="tabular">{{ chip.count }}</b>
        </span>
      </div>
    </div>

    <!-- 批量进度（batch 事件；后端 BatchProgress 投影） -->
    <BatchStrip v-for="b in activeBatches" :key="b.batchId" :info="b" />

    <!-- 工具条：表切换 + 搜索（防抖 250ms）+ 状态筛选 + 全局控制 + 冻结提示 -->
    <div class="tasks-toolbar">
      <NButtonGroup size="small" role="group" aria-label="任务表切换">
        <NButton
          :type="completedTable ? 'default' : 'primary'"
          :secondary="completedTable"
          :aria-pressed="!completedTable"
          @click="completedTable = false"
        >
          进行中
        </NButton>
        <NButton
          :type="completedTable ? 'primary' : 'default'"
          :secondary="!completedTable"
          :aria-pressed="completedTable"
          @click="completedTable = true"
        >
          已完成
        </NButton>
      </NButtonGroup>
      <NInput
        v-model:value="searchInput"
        size="small"
        clearable
        placeholder="搜索标题 / UP / BV"
        class="tasks-search"
        aria-label="搜索任务"
      >
        <template #prefix><Icon name="search" :size="13" /></template>
      </NInput>
      <NSelect
        v-model:value="statusFilter"
        size="small"
        :options="statusOptions"
        class="tasks-filter"
        aria-label="按状态筛选"
        @update:show="(v: boolean) => setOverlay('status-filter', v)"
      />
      <Transition name="fade">
        <span v-if="frozen" class="freeze-pill">
          <Icon name="lock" :size="11" />
          行序冻结中 · 数值继续刷新
        </span>
      </Transition>
      <span class="toolbar-spacer"></span>
      <NTooltip trigger="hover">
        <template #trigger>
          <NButton size="tiny" secondary aria-label="暂停全部运行任务" @click="askControl('pause', { scope: 'all' })">
            <template #icon><Icon name="pause" :size="12" /></template>
            暂停全部
          </NButton>
        </template>
        进程级控制：暂停全部正在下载/排队的任务（断点保留）
      </NTooltip>
      <NTooltip trigger="hover">
        <template #trigger>
          <NButton size="tiny" secondary aria-label="恢复全部任务" @click="askControl('resume', { scope: 'all' })">
            <template #icon><Icon name="play" :size="12" /></template>
            恢复全部
          </NButton>
        </template>
        进程级控制：恢复全部已暂停的任务
      </NTooltip>
      <NTooltip trigger="hover">
        <template #trigger>
          <NButton size="tiny" secondary type="warning" aria-label="取消全部运行任务" @click="askControl('cancel', { scope: 'all' })">
            <template #icon><Icon name="x" :size="12" /></template>
            取消全部
          </NButton>
        </template>
        进程级控制：取消全部运行任务（删除半成品）
      </NTooltip>
    </div>

    <!-- 多选批量操作条 -->
    <Transition name="fade">
      <div v-if="selectedIds.length > 0" class="batch-bar">
        <span class="batch-count tabular">已选 {{ selectedIds.length }} 项</span>
        <NButton size="tiny" secondary type="error" @click="askRemove(selectedIds)">
          <template #icon><Icon name="trash" :size="12" /></template>
          删除记录
        </NButton>
        <NButton size="tiny" quaternary @click="clearSelection">清除选择</NButton>
        <span class="batch-hint">暂停/恢复/取消为进程级全局控制，请用工具条按钮</span>
      </div>
    </Transition>

    <!-- 任务表：指针在表内 → 冻结行序（holdOrderOnHover） -->
    <div
      class="table-wrap"
      role="region"
      aria-labelledby="tasks-caption"
      tabindex="0"
      @mouseenter="pointerInside = true"
      @mouseleave="pointerInside = false"
    >
      <table v-if="displayRows.length > 0" class="tasks-table">
        <caption id="tasks-caption" class="visually-hidden">下载任务列表，可排序，指针悬停时行序冻结</caption>
        <thead>
          <tr>
            <th scope="col" class="col-check">
              <NCheckbox
                :checked="allChecked"
                :indeterminate="someChecked"
                aria-label="全选当前可见任务"
                @update:checked="toggleAll"
              />
            </th>
            <th scope="col" class="col-cover"><span class="visually-hidden">封面</span></th>
            <th scope="col" class="col-title" :aria-sort="ariaSort('title')">
              <button type="button" class="th-btn" aria-description="可排序" @click="toggleSort('title')">
                任务
                <Icon :name="sortIcon('title')" :size="12" :class="['sort-icon', { active: sortKey === 'title' }]" />
              </button>
            </th>
            <th scope="col" class="col-progress" :aria-sort="ariaSort('progress')">
              <button type="button" class="th-btn" aria-description="可排序" @click="toggleSort('progress')">
                进度
                <Icon :name="sortIcon('progress')" :size="12" :class="['sort-icon', { active: sortKey === 'progress' }]" />
              </button>
            </th>
            <th scope="col" class="col-size" :aria-sort="ariaSort('size')">
              <button type="button" class="th-btn" aria-description="可排序" @click="toggleSort('size')">
                大小
                <Icon :name="sortIcon('size')" :size="12" :class="['sort-icon', { active: sortKey === 'size' }]" />
              </button>
            </th>
            <th scope="col" class="col-speed" :aria-sort="ariaSort('speed')">
              <button type="button" class="th-btn" aria-description="可排序" @click="toggleSort('speed')">
                速度
                <Icon :name="sortIcon('speed')" :size="12" :class="['sort-icon', { active: sortKey === 'speed' }]" />
              </button>
            </th>
            <th scope="col" class="col-status" :aria-sort="ariaSort('status')">
              <button type="button" class="th-btn" aria-description="可排序" @click="toggleSort('status')">
                状态
                <Icon :name="sortIcon('status')" :size="12" :class="['sort-icon', { active: sortKey === 'status' }]" />
              </button>
            </th>
            <th scope="col" class="col-actions"><span class="th-plain">操作</span></th>
          </tr>
        </thead>
        <tbody>
          <TaskRow
            v-for="row in displayRows"
            :key="row.task_id"
            :task="row"
            :checked="checked.has(row.task_id)"
            @toggle-check="(v: boolean) => toggleRow(row.task_id, v)"
            @action="(kind: RowAction) => onAction(row, kind)"
          />
        </tbody>
      </table>
      <NEmpty v-else :description="filtering ? '没有匹配的任务' : completedTable ? '还没有已完成的任务' : '还没有下载任务'" class="tasks-empty">
        <template #extra>
          <div class="empty-actions">
            <NButton v-if="filtering" size="small" @click="clearFilters">清除筛选</NButton>
            <NButton size="small" type="primary" secondary @click="navigate('download')">
              <template #icon><Icon name="download" :size="14" /></template>
              去下载
            </NButton>
          </div>
        </template>
      </NEmpty>
    </div>

    <p v-if="taskState.error" class="field-error" role="alert">{{ taskState.error }}</p>

    <ConfirmModal
      v-model:show="confirm.show"
      :title="confirm.title"
      :body="confirm.body"
      :hint="confirm.hint"
      :confirm-text="confirm.confirmText"
      cancel-text="再想想"
      :danger="confirm.danger"
      @confirm="onConfirm"
    />
  </section>
</template>

<style scoped>
.tasks-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.aggregate-card {
  padding: 14px 16px;
  border-radius: 8px;
  background: var(--layer);
  box-shadow: inset 0 0 0 1px var(--stroke);
}

.aggregate-top {
  display: flex;
  align-items: baseline;
  gap: 10px;
  margin-bottom: 8px;
}

.aggregate-label {
  font-size: 12px;
  color: var(--ink-2);
}

.aggregate-percent {
  font-size: 20px;
  font-weight: 600;
  color: var(--ink);
  line-height: 1;
}

.aggregate-bytes {
  font-size: 11.5px;
  color: var(--ink-2);
}

.aggregate-done {
  margin-left: auto;
  font-size: 11.5px;
  color: var(--ink-2);
}

.aggregate-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 14px;
  margin-top: 10px;
}

.chip {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-size: 11.5px;
  color: var(--ink-2);
}

.chip b {
  font-weight: 600;
  color: var(--ink);
}

.chip-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
}

.tasks-toolbar {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.tasks-search {
  width: 220px;
}

.tasks-filter {
  width: 150px;
}

.freeze-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--status-paused) 10%, transparent);
  color: var(--status-paused-ink);
  font-size: 11px;
  white-space: nowrap;
}

.toolbar-spacer {
  flex: 1;
}

.batch-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 7px 12px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--accent) 8%, var(--layer));
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--accent) 25%, var(--stroke));
}

.batch-count {
  font-size: 12px;
  font-weight: 600;
  color: var(--accent-ink);
  margin-right: 4px;
}

.batch-hint {
  margin-left: auto;
  font-size: 10.5px;
  color: var(--ink-2);
}

.table-wrap {
  overflow: auto;
  border-radius: 8px;
  background: var(--layer);
  box-shadow: inset 0 0 0 1px var(--stroke);
}

.tasks-table {
  width: 100%;
  min-width: 880px;
  border-collapse: collapse;
  font-variant-numeric: tabular-nums;
}

.tasks-table thead th {
  position: sticky;
  top: 0;
  z-index: 1;
  padding: 0;
  background: var(--layer-strong);
  border-bottom: 1px solid var(--stroke);
  text-align: left;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--ink-2);
  white-space: nowrap;
}

.th-btn {
  display: flex;
  align-items: center;
  gap: 4px;
  width: 100%;
  min-height: 32px;
  padding: 6px 8px;
  border: 0;
  background: transparent;
  color: inherit;
  font: inherit;
  cursor: pointer;
  transition: color var(--motion-t-med) var(--motion-ease-out);
}

.th-btn:hover {
  color: var(--ink);
}

.th-plain {
  display: block;
  padding: 6px 8px;
  min-height: 32px;
  line-height: 20px;
}

.sort-icon {
  opacity: 0.35;
  transition: opacity var(--motion-t-med) var(--motion-ease-out);
}

.th-btn:hover .sort-icon {
  opacity: 0.7;
}

.sort-icon.active {
  opacity: 1;
  color: var(--accent);
}

.col-check {
  width: 36px;
}

.tasks-table thead .col-check {
  padding-left: 12px;
}

.col-cover {
  width: 84px;
}

.col-progress {
  width: 160px;
}

.col-size {
  width: 150px;
}

.col-speed {
  width: 95px;
}

.col-status {
  width: 140px;
}

.col-actions {
  width: 120px;
}

.tasks-empty {
  padding: 48px 0;
}

.empty-actions {
  display: flex;
  gap: 8px;
  justify-content: center;
}

.fade-enter-active,
.fade-leave-active {
  transition: opacity var(--motion-t-med) var(--motion-ease-out);
}
.fade-enter-from,
.fade-leave-to {
  opacity: 0;
}

@media (forced-colors: active) {
  .aggregate-card,
  .table-wrap,
  .batch-bar {
    border: 1px solid CanvasText;
  }
  .tasks-table thead th {
    border-color: CanvasText;
  }
  .sort-icon.active {
    color: Highlight;
    forced-color-adjust: none;
  }
}
</style>
