// 任务 store（真 IPC）：tasks_list 拿 rows/order/aggregate（后端 ui-logic 权威投影），
// listen progress/batch/tasks 事件做 rAF/300ms 合并 patch——不重播动画、不在前端算业务语义。
// 前端只保留交互态：搜索防抖 250ms、筛选/排序选择、表切换（进行中/已完成两张表）。
// 冻结行序的触发与调和在 TasksView（D2：指针在表/遮罩打开→冻结，新行插前驱后）。
// 浏览器预览（!isTauri）经 demo mock 后端走完全相同的路径。
import { computed, reactive, ref, watch } from "vue";
import { asCommandError, invoke, isTauri, listen } from "../ipc/client";
import type {
  AggregateProgress,
  BatchProgress,
  CleanResult,
  ControlResult,
  ControlScope,
  Filter,
  SortKey,
  SortSpec,
  TaskRow,
  TasksChangedEvent,
  TasksListResult,
  TaskStatus,
  UiBatchEvent,
  UiProgressEvent,
} from "../ipc/types";
import { pushToast } from "./toast";

/** 首帧占位聚合（refresh 落地前的空态；数值随后全部来自后端）。 */
const EMPTY_AGGREGATE: AggregateProgress = {
  total: 0, finished: 0, running: 0, failed: 0, paused: 0, queued: 0,
  downloaded_bytes: 0, total_bytes: 0, percent: 0,
  percent_text: "0.0%", downloaded_text: "0 B", total_text: "0 B", summary_text: "暂无任务",
};

/** 批量进度条信息（batch 事件累积；summary 后标记结束）。 */
export interface BatchInfo {
  batchId: string;
  listName: string | null;
  progress: BatchProgress;
  finished: boolean;
}

export const taskState = reactive({
  rows: {} as Record<string, TaskRow>,
  order: [] as string[],
  aggregate: { ...EMPTY_AGGREGATE },
  batches: {} as Record<string, BatchInfo>,
  loading: false,
  error: "",
});

/** 运行中任务数（导航徽标/状态栏；后端口径 running = 解析/下载/合并）。 */
export const activeCount = computed(() => taskState.aggregate.running);

/** 当前行的状态计数（筛选选项装饰；进度聚合仍用后端 aggregate）。 */
export const statusCounts = computed<Record<string, number>>(() => {
  const c: Record<string, number> = {};
  for (const row of Object.values(taskState.rows)) c[row.status] = (c[row.status] ?? 0) + 1;
  return c;
});

// ---------- 查询交互态（防抖/筛选/排序/表切换） ----------

export const searchInput = ref("");
export const search = ref("");
let searchTimer: number | undefined;
watch(searchInput, (v) => {
  window.clearTimeout(searchTimer);
  searchTimer = window.setTimeout(() => {
    search.value = v.trim();
  }, 250);
});

export const statusFilter = ref<TaskStatus | "all">("all");
export const sortKey = ref<SortKey>("created-at");
export const sortDir = ref<"asc" | "desc">("desc");
/** 后端两张表：进行中（含失败/暂停）/ 已完成。 */
export const completedTable = ref(false);

/** 点击列头：首次激活升序，重复点击切换方向（sortable-table 指南）。 */
export function toggleSort(key: SortKey): void {
  if (sortKey.value === key) {
    sortDir.value = sortDir.value === "asc" ? "desc" : "asc";
  } else {
    sortKey.value = key;
    sortDir.value = "asc";
  }
}

export function clearFilters(): void {
  statusFilter.value = "all";
  searchInput.value = "";
  search.value = "";
}

function currentFilter(): Filter {
  return {
    statuses: statusFilter.value === "all" ? [] : [statusFilter.value],
    keyword: search.value,
  };
}

function currentSort(): SortSpec {
  return { key: sortKey.value, descending: sortDir.value === "desc" };
}

// ---------- 拉取（300ms 合并；last-request-wins） ----------

let refreshTimer: number | undefined;
let identityTimer: number | undefined;
let refreshToken = 0;

export async function refreshTasks(): Promise<void> {
  const token = ++refreshToken;
  taskState.loading = true;
  try {
    const result = await invoke<TasksListResult>("tasks_list", {
      completed: completedTable.value,
      filter: currentFilter(),
      sort: currentSort(),
    });
    if (token !== refreshToken) return;
    const map: Record<string, TaskRow> = {};
    for (const row of result.rows) map[row.task_id] = row;
    taskState.rows = map;
    taskState.order = result.order.task_ids;
    taskState.aggregate = result.aggregate;
    taskState.error = "";
  } catch (error) {
    if (token === refreshToken) taskState.error = asCommandError(error).message;
  } finally {
    if (token === refreshToken) taskState.loading = false;
  }
}

/** 事件驱动的刷新合并（300ms trailing；progress 数值 patch 不经过这里）。 */
export function scheduleRefresh(): void {
  window.clearTimeout(refreshTimer);
  refreshTimer = window.setTimeout(() => void refreshTasks(), 300);
}

/** 身份缓存（重复检测/已下载置灰用后端身份 bvid+qn+status）：两张表全量行。 */
export const identityRows = ref<TaskRow[]>([]);

export async function refreshIdentity(): Promise<void> {
  try {
    const [active, done] = await Promise.all([
      invoke<TasksListResult>("tasks_list", { completed: false }),
      invoke<TasksListResult>("tasks_list", { completed: true }),
    ]);
    identityRows.value = [...active.rows, ...done.rows];
  } catch {
    // 身份缓存失败不阻塞主流程（下次 tasks 事件再补）。
  }
}

export function scheduleIdentityRefresh(): void {
  window.clearTimeout(identityTimer);
  identityTimer = window.setTimeout(() => void refreshIdentity(), 300);
}

// 显式用户意图（搜索/筛选/排序/切表）→ 立即重拉。
watch([search, statusFilter, sortKey, sortDir, completedTable], () => {
  void refreshTasks();
});

// ---------- 事件 patch（rAF 合并；seq 丢弃乱序；阶段迁移才重拉） ----------

const lastSeq = new Map<string, number>();
const lastStage = new Map<string, string>();
const pendingPatches = new Map<string, UiProgressEvent>();
let patchRaf = 0;

function onProgress(ev: UiProgressEvent): void {
  const prev = lastSeq.get(ev.task_id) ?? -1;
  if (ev.seq !== 0 && ev.seq <= prev) return;
  lastSeq.set(ev.task_id, ev.seq);
  pendingPatches.set(ev.task_id, ev);
  const stageChanged = lastStage.get(ev.task_id) !== ev.stage;
  lastStage.set(ev.task_id, ev.stage);
  // 阶段迁移（merge/completed/paused/…）→ 重拉权威行（status_text/tone 由后端投影）。
  if (stageChanged && ev.stage !== "download") scheduleRefresh();
  if (!patchRaf) patchRaf = requestAnimationFrame(flushPatches);
}

/** 只刷数值/展示字符串（后端已投影），不动行序、不重播动画。 */
function flushPatches(): void {
  patchRaf = 0;
  for (const [id, ev] of pendingPatches) {
    const row = taskState.rows[id];
    if (!row) continue;
    const v = ev.view;
    row.percent = v.percent;
    row.percent_text = v.percent_text;
    row.downloaded_bytes = v.downloaded_bytes;
    row.downloaded_text = v.downloaded_text;
    row.total_bytes = v.total_bytes;
    row.total_text = v.total_text;
    row.speed_bps = v.speed_bps;
    row.speed_text = v.speed_text;
  }
  pendingPatches.clear();
}

function onBatch(ev: UiBatchEvent): void {
  const info: BatchInfo = taskState.batches[ev.batch_id] ?? {
    batchId: ev.batch_id, listName: null, progress: ev.progress, finished: false,
  };
  info.progress = ev.progress;
  if (ev.list_name) info.listName = ev.list_name;
  if (ev.kind === "summary") {
    if (!info.finished) pushToast("info", "批量下载结束", ev.progress.summary_text);
    info.finished = true;
    scheduleRefresh();
    scheduleIdentityRefresh();
  } else if (ev.kind === "item-finished") {
    scheduleRefresh();
    scheduleIdentityRefresh();
  }
  taskState.batches[ev.batch_id] = info;
}

function onTasksChanged(ev: TasksChangedEvent): void {
  scheduleRefresh();
  scheduleIdentityRefresh();
  if (ev.reason === "failed" && ev.message) {
    pushToast("error", "下载失败", ev.message);
  } else if (ev.reason === "finished") {
    const title =
      (ev.task_id ? taskState.rows[ev.task_id]?.title : undefined) ??
      identityRows.value.find((r) => r.task_id === ev.task_id)?.title;
    pushToast("success", "下载完成", title);
  } else if (ev.reason === "batch-failed") {
    pushToast("error", "批量下载失败", ev.message ?? undefined);
  }
}

// ---------- 控制（进程级全局语义；UI 明示「全部」） ----------

export async function controlAll(
  action: "pause" | "resume" | "cancel",
  scope: ControlScope = { scope: "all" },
): Promise<void> {
  try {
    const result = await invoke<ControlResult>(action, { request: { scope } });
    const suffix = result.applied === "task" ? "任务" : "全部";
    const label =
      action === "pause" ? `已暂停${suffix}` :
      action === "resume" ? `已恢复${suffix}` : `已取消${suffix}`;
    pushToast("info", label, result.note ?? undefined);
    scheduleRefresh();
    scheduleIdentityRefresh();
  } catch (error) {
    pushToast("error", "控制失败", asCommandError(error).message);
  }
}

// ---------- 清理 / 重试 / 打开路径 ----------

export async function cleanTasks(ids: string[]): Promise<void> {
  try {
    const result = await invoke<CleanResult>("tasks_clean", { request: { task_ids: ids } });
    if (result.failed.length > 0 || result.errors.length > 0) {
      const detail = [...result.failed.map((f) => f.message), ...result.errors].join("；");
      pushToast("error", `已删除 ${result.removed} 条，${result.failed.length} 条失败`, detail);
    } else {
      pushToast("info", `已删除 ${result.removed} 条记录`);
    }
    scheduleRefresh();
    scheduleIdentityRefresh();
  } catch (error) {
    pushToast("error", "删除失败", asCommandError(error).message);
  }
}

export async function retryTask(id: string): Promise<void> {
  try {
    await invoke("tasks_retry", { request: { task_id: id } });
    pushToast("info", "已重新加入队列");
    scheduleRefresh();
    scheduleIdentityRefresh();
  } catch (error) {
    pushToast("error", "重试失败", asCommandError(error).message);
  }
}

export async function openPath(path: string, reveal = false): Promise<void> {
  if (!isTauri) {
    pushToast("info", "打开路径", "浏览器演示：需在桌面端调用系统打开");
    return;
  }
  if (!path) {
    pushToast("info", "暂无可用路径");
    return;
  }
  try {
    await invoke("open_path", { request: { path, reveal } });
  } catch (error) {
    pushToast("error", "打开失败", asCommandError(error).message);
  }
}

/** 演示专用：重置夹具数据（真 IPC 模式不暴露）。 */
export async function resetDemo(): Promise<void> {
  if (isTauri) return;
  await invoke("demo_reset");
  await refreshTasks();
  await refreshIdentity();
  pushToast("info", "演示数据已重置");
}

// ---------- 初始化（App onMounted 调用一次） ----------

let initialized = false;
export async function initTasksStore(): Promise<void> {
  if (initialized) return;
  initialized = true;
  await listen<UiProgressEvent>("progress", onProgress);
  await listen<UiBatchEvent>("batch", onBatch);
  await listen<TasksChangedEvent>("tasks", onTasksChanged);
  if (!isTauri) await invoke("demo_snapshot");
  await refreshTasks();
  await refreshIdentity();
}
