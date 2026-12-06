<script setup lang="ts">
// 任务页（重点屏）：总进度聚合 + 工具条（搜索防抖/状态筛选）+ 多选批量条 +
// 原生任务表（冻结行序 D2/Argus holdOrderOnHover：指针在表内或遮罩打开→只刷值不重排，
// 新行插前驱后，离开后才采用新序；排序点击更新 aria-sort 但冻结期间行位置不动）。
// 表格不加 aria-live；完成/失败经 Toaster 单例 polite 播报；进度 300ms 节流不重播动画。
import { computed, reactive, ref, watch } from "vue";
import { NButton, NCheckbox, NEmpty, NInput, NProgress, NSelect, NTooltip } from "naive-ui";
import ConfirmModal from "../components/ConfirmModal.vue";
import Icon from "../components/Icon.vue";
import TaskRow, { type RowAction } from "../components/TaskRow.vue";
import {
  aggregate,
  cancelTask,
  childrenOf,
  liveIds,
  pauseTask,
  redownloadTask,
  removeTasks,
  resetDemo,
  resumeTask,
  retryTask,
  search,
  searchInput,
  sortDir,
  sortKey,
  statusCounts,
  statusFilter,
  summaryText,
  taskState,
  toggleSort,
  type SortKey,
  type Task,
} from "../stores/tasks";
import { overlayActive, navigate, setOverlay } from "../stores/ui";
import { pushToast } from "../stores/toast";
import { formatBytes, formatPercent } from "../utils/format";
import { STATUS_META } from "../utils/status";

// ---------- 冻结行序 ----------

const pointerInside = ref(false);
const frozen = computed(() => pointerInside.value || overlayActive.value);

/** 显示序（冻结时保持稳定）；单元格值直接读 store，持续刷新。 */
const displayOrder = ref<string[]>([...liveIds.value]);

watch(liveIds, (ids) => {
  if (!frozen.value) {
    displayOrder.value = [...ids];
    return;
  }
  // 冻结中：只增删，不重排。新行插到「新序中的前驱」之后（前驱不可见则向前找）。
  const keep = new Set(ids);
  const next = displayOrder.value.filter((id) => keep.has(id));
  for (let i = 0; i < ids.length; i++) {
    const id = ids[i];
    if (next.includes(id)) continue;
    let pos = 0;
    for (let j = i - 1; j >= 0; j--) {
      const k = next.indexOf(ids[j]);
      if (k >= 0) {
        pos = k + 1;
        break;
      }
    }
    next.splice(pos, 0, id);
  }
  displayOrder.value = next;
});

// 离开表/关闭遮罩 → 采用新序。
watch(frozen, (v) => {
  if (!v) displayOrder.value = [...liveIds.value];
});

// 筛选/搜索是显式用户意图：立即采用新序（不受冻结影响）。
watch([statusFilter, search], () => {
  displayOrder.value = [...liveIds.value];
});

const displayRows = computed<Task[]>(() =>
  displayOrder.value.map((id) => taskState.tasks[id]).filter((t): t is Task => Boolean(t)),
);

// ---------- 展开 / 多选 ----------

const expanded = reactive(new Set<string>(["batch-weekly"]));

function toggleExpand(id: string): void {
  if (expanded.has(id)) expanded.delete(id);
  else expanded.add(id);
}

const checked = reactive(new Set<string>());

function rowChecked(t: Task): boolean {
  if (t.kind === "batch") {
    const cs = childrenOf(t);
    return cs.length > 0 && cs.every((c) => checked.has(c.id));
  }
  return checked.has(t.id);
}

function rowIndeterminate(t: Task): boolean {
  if (t.kind !== "batch") return false;
  const cs = childrenOf(t);
  return cs.some((c) => checked.has(c.id)) && !cs.every((c) => checked.has(c.id));
}

function toggleRow(t: Task, v: boolean): void {
  const ids = t.kind === "batch" ? childrenOf(t).map((c) => c.id) : [t.id];
  for (const id of ids) {
    if (v) checked.add(id);
    else checked.delete(id);
  }
}

/** 可见叶子行（全选=当前筛选可见项，BiliDesk 语义）。 */
const visibleLeaves = computed<Task[]>(() => {
  const out: Task[] = [];
  for (const t of displayRows.value) {
    if (t.kind === "batch") {
      if (expanded.has(t.id)) out.push(...childrenOf(t));
    } else {
      out.push(t);
    }
  }
  return out;
});

const allChecked = computed(
  () => visibleLeaves.value.length > 0 && visibleLeaves.value.every((t) => checked.has(t.id)),
);
const someChecked = computed(
  () => visibleLeaves.value.some((t) => checked.has(t.id)) && !allChecked.value,
);

function toggleAll(v: boolean): void {
  for (const t of visibleLeaves.value) {
    if (v) checked.add(t.id);
    else checked.delete(t.id);
  }
}

const selectedLeaves = computed<Task[]>(() =>
  [...checked].map((id) => taskState.tasks[id]).filter((t): t is Task => Boolean(t) && t.kind === "single"),
);

function clearSelection(): void {
  checked.clear();
}

// ---------- 破坏性二次确认 ----------

const confirm = reactive({
  show: false,
  title: "",
  body: "",
  hint: "",
  confirmText: "确认",
  danger: true,
});
let pendingAction: (() => void) | null = null;

function ask(opts: { title: string; body: string; hint?: string; confirmText: string }, action: () => void): void {
  confirm.title = opts.title;
  confirm.body = opts.body;
  confirm.hint = opts.hint ?? "";
  confirm.confirmText = opts.confirmText;
  confirm.danger = true;
  pendingAction = action;
  confirm.show = true;
}

function onConfirm(): void {
  pendingAction?.();
  pendingAction = null;
}

function askCancel(t: Task): void {
  const n = t.kind === "batch" ? childrenOf(t).length : 1;
  ask(
    {
      title: n > 1 ? `取消 ${n} 个任务？` : "取消下载？",
      body: `「${t.title}」${n > 1 ? `及其 ${n} 个子任务` : ""}将被取消，已下载的部分会被删除。`,
      hint: "取消不等于失败；暂停可保留断点。",
      confirmText: "取消下载",
    },
    () => cancelTask(t.id),
  );
}

function askRemove(ids: string[]): void {
  ask(
    {
      title: `删除 ${ids.length} 条记录？`,
      body: "将从任务列表移除所选记录。",
      hint: "演示模式：不会删除真实文件。",
      confirmText: "删除",
    },
    () => {
      removeTasks(ids);
      clearSelection();
    },
  );
}

// ---------- 行操作 / 批量操作 ----------

function onAction(t: Task, kind: RowAction): void {
  switch (kind) {
    case "pause":
      pauseTask(t.id);
      break;
    case "resume":
      resumeTask(t.id);
      break;
    case "retry":
      if (t.kind === "batch") {
        for (const c of childrenOf(t)) if (c.status === "failed") retryTask(c.id);
      } else {
        retryTask(t.id);
      }
      break;
    case "cancel":
      askCancel(t);
      break;
    case "open-file":
      pushToast("info", "打开文件", "浏览器演示：需在桌面端调用系统打开");
      break;
    case "open-dir":
      pushToast("info", "打开目录", t.dir);
      break;
    case "redownload":
      redownloadTask(t.id);
      break;
    case "remove":
      askRemove([t.id]);
      break;
  }
}

function batchPause(): void {
  for (const t of selectedLeaves.value) pauseTask(t.id);
}
function batchResume(): void {
  for (const t of selectedLeaves.value) resumeTask(t.id);
}
function batchCancel(): void {
  const ids = selectedLeaves.value.map((t) => t.id);
  ask(
    {
      title: `取消 ${ids.length} 个任务？`,
      body: "所选任务将被取消，已下载的部分会被删除。",
      hint: "取消不等于失败；暂停可保留断点。",
      confirmText: "取消下载",
    },
    () => {
      for (const id of ids) cancelTask(id);
      clearSelection();
    },
  );
}
function batchRemove(): void {
  askRemove(selectedLeaves.value.map((t) => t.id));
}

// ---------- 工具条 ----------

const statusOptions = computed(() => {
  const c = statusCounts.value;
  return [
    { label: "全部状态", value: "all" },
    { label: `下载中（${c.downloading}）`, value: "downloading" },
    { label: `排队中（${c.queued}）`, value: "queued" },
    { label: `已暂停（${c.paused}）`, value: "paused" },
    { label: `合并中（${c.merging}）`, value: "merging" },
    { label: `已完成（${c.completed}）`, value: "completed" },
    { label: `失败（${c.failed}）`, value: "failed" },
  ];
});

const filtering = computed(() => statusFilter.value !== "all" || search.value !== "");

function clearFilters(): void {
  statusFilter.value = "all";
  searchInput.value = "";
  search.value = "";
}

const chips = computed(() =>
  (Object.keys(STATUS_META) as (keyof typeof STATUS_META)[])
    .map((k) => ({ key: k, ...STATUS_META[k], count: statusCounts.value[k] }))
    .filter((x) => x.count > 0),
);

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
        <p class="page-sub tabular">{{ summaryText }}</p>
      </div>
      <NTooltip trigger="hover">
        <template #trigger>
          <NButton quaternary size="small" @click="resetDemo">
            <template #icon><Icon name="refresh" :size="14" /></template>
            重置演示
          </NButton>
        </template>
        恢复初始夹具数据（引擎重新开始推进）
      </NTooltip>
    </header>

    <!-- 总进度（批量聚合：完成数/总数 + 字节口径 + 各状态计数） -->
    <div class="aggregate-card">
      <div class="aggregate-top">
        <span class="aggregate-label">总进度</span>
        <span class="aggregate-percent tabular">{{ formatPercent(aggregate.percent) }}</span>
        <span class="aggregate-bytes tabular">{{ formatBytes(aggregate.downloaded) }} / {{ formatBytes(aggregate.total) }}</span>
        <span class="aggregate-done tabular">完成 {{ aggregate.finished }}/{{ aggregate.count }}</span>
      </div>
      <NProgress
        type="line"
        :percentage="aggregate.percent"
        :height="6"
        :border-radius="3"
        :show-indicator="false"
        color="var(--accent)"
        aria-label="全部任务总进度"
      />
      <div class="aggregate-chips">
        <span v-for="chip in chips" :key="chip.key" class="chip">
          <span class="chip-dot" :style="{ background: chip.colorVar }" aria-hidden="true"></span>
          {{ chip.label }} <b class="tabular">{{ chip.count }}</b>
        </span>
      </div>
    </div>

    <!-- 工具条：搜索（防抖 250ms）+ 状态筛选 + 冻结提示 -->
    <div class="tasks-toolbar">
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
      <span class="visible-count tabular">{{ displayRows.length }} 组 / {{ visibleLeaves.length }} 项</span>
    </div>

    <!-- 多选批量操作条 -->
    <Transition name="fade">
      <div v-if="selectedLeaves.length > 0" class="batch-bar">
        <span class="batch-count tabular">已选 {{ selectedLeaves.length }} 项</span>
        <NButton size="tiny" secondary @click="batchPause">
          <template #icon><Icon name="pause" :size="12" /></template>
          暂停
        </NButton>
        <NButton size="tiny" secondary @click="batchResume">
          <template #icon><Icon name="play" :size="12" /></template>
          恢复
        </NButton>
        <NButton size="tiny" secondary type="warning" @click="batchCancel">
          <template #icon><Icon name="x" :size="12" /></template>
          取消
        </NButton>
        <NButton size="tiny" secondary type="error" @click="batchRemove">
          <template #icon><Icon name="trash" :size="12" /></template>
          删除
        </NButton>
        <NButton size="tiny" quaternary @click="clearSelection">清除选择</NButton>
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
          <template v-for="row in displayRows" :key="row.id">
            <TaskRow
              :task="row"
              :checked="rowChecked(row)"
              :indeterminate="rowIndeterminate(row)"
              :expanded="expanded.has(row.id)"
              @toggle-check="(v: boolean) => toggleRow(row, v)"
              @toggle-expand="toggleExpand(row.id)"
              @action="(kind: RowAction) => onAction(row, kind)"
            />
            <template v-if="row.kind === 'batch' && expanded.has(row.id)">
              <TaskRow
                v-for="child in childrenOf(row)"
                :key="child.id"
                :task="child"
                is-child
                :checked="checked.has(child.id)"
                @toggle-check="(v: boolean) => toggleRow(child, v)"
                @action="(kind: RowAction) => onAction(child, kind)"
              />
            </template>
          </template>
        </tbody>
      </table>
      <NEmpty v-else :description="filtering ? '没有匹配的任务' : '还没有下载任务'" class="tasks-empty">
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

    <ConfirmModal
      v-model:show="confirm.show"
      :title="confirm.title"
      :body="confirm.body"
      :hint="confirm.hint"
      :confirm-text="confirm.confirmText"
      cancel-text="再想想"
      danger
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
  color: var(--ink-3);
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
}

.tasks-search {
  width: 240px;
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
  color: var(--status-paused);
  font-size: 11px;
  white-space: nowrap;
}

.toolbar-spacer {
  flex: 1;
}

.visible-count {
  font-size: 11.5px;
  color: var(--ink-3);
  white-space: nowrap;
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
  color: var(--accent);
  margin-right: 4px;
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
  width: 110px;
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
