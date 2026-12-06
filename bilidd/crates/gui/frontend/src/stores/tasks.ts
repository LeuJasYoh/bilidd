// 任务 mock store：夹具数据 + 固定节奏引擎（300ms tick，即「进度更新 300ms 节流」）。
// 真实项目：行与 order 由 Rust ui-logic 计算（D2），前端只决定「何时采用新序」；
// demo 在前端实现等价子集：liveIds（新序）持续计算，displayOrder 由视图按冻结规则采用。
// 速度 EMA 平滑（stanzhai issue 42）、暂停保留断点（issue 43）、取消≠失败、自动重试倒计时。
import { computed, reactive, ref, watch } from "vue";
import { buildTaskFixtures } from "../fixtures/tasks";
import { pushToast } from "./toast";
import { settings } from "./settings";

export type TaskStatus = "queued" | "downloading" | "paused" | "merging" | "completed" | "failed";

export interface Task {
  id: string;
  kind: "single" | "batch";
  bvid: string;
  title: string;
  up: string;
  coverSeed: string;
  /** 秒；批量组为 0。 */
  duration: number;
  status: TaskStatus;
  downloaded: number;
  /** null = 总量未知（不伪造百分比）。 */
  total: number | null;
  /** B/s，EMA 平滑后的展示速度。 */
  speed: number;
  /** 基准速度（夹具引擎用）。 */
  baseSpeed: number;
  qn: number;
  qnName: string;
  codec: string;
  container: string;
  dir: string;
  filename: string;
  failReason?: string;
  /** 自动重试倒计时（秒）；null/undefined = 不自动重试。 */
  autoRetryIn?: number | null;
  retries: number;
  createdAt: number;
  completedAt: number | null;
  parentId: string | null;
  childIds: string[];
  /** 合并阶段进度 0-100。 */
  mergeProgress: number;
  /** 夹具脚本：到 70% 失败一次（演示网络错误 + 自动重试）。 */
  scriptFail?: boolean;
}

const MiB = 1024 * 1024;
const TICK_MS = 300;

export const taskState = reactive({
  tasks: buildTaskFixtures() as Record<string, Task>,
  seq: 100,
});

/** ?static=1：引擎不推进（截图/像素对照用固定数据）。 */
export const demoStatic = new URLSearchParams(window.location.search).get("static") === "1";

// ---------- 派生视图 ----------

export const allTasks = computed(() => Object.values(taskState.tasks));
/** 叶子任务（单任务 + 批量子任务）：计数/聚合口径。 */
export const leafTasks = computed(() => allTasks.value.filter((t) => t.kind === "single"));
export const topLevelTasks = computed(() => allTasks.value.filter((t) => t.parentId === null));

export function childrenOf(t: Task): Task[] {
  return t.childIds.map((id) => taskState.tasks[id]).filter((x): x is Task => Boolean(x));
}

export const activeCount = computed(
  () => leafTasks.value.filter((t) => t.status === "downloading" || t.status === "merging").length,
);

export const statusCounts = computed(() => {
  const c: Record<TaskStatus, number> = { queued: 0, downloading: 0, paused: 0, merging: 0, completed: 0, failed: 0 };
  for (const t of leafTasks.value) c[t.status]++;
  return c;
});

/** 批量聚合总进度（未知总量任务不计入字节口径，不伪造百分比）。 */
export const aggregate = computed(() => {
  let downloaded = 0;
  let total = 0;
  let finished = 0;
  for (const t of leafTasks.value) {
    if (t.total != null) {
      downloaded += Math.min(t.downloaded, t.total);
      total += t.total;
    }
    if (t.status === "completed") finished++;
  }
  return { downloaded, total, percent: total > 0 ? (downloaded / total) * 100 : 0, finished, count: leafTasks.value.length };
});

/** 汇总文案规则（BiliDesk）：1 个 / 2-3 个 / >3 个。 */
export const summaryText = computed(() => {
  const a = activeCount.value;
  const agg = aggregate.value;
  const total = leafTasks.value.length;
  if (total === 0) return "暂无任务";
  if (a === 0) return `共 ${total} 项 · 已完成 ${agg.finished} 项`;
  if (a === 1) {
    const t = leafTasks.value.find((x) => x.status === "downloading" || x.status === "merging");
    const p = t ? taskPercent(t) : null;
    return `正在下载 1 项${p != null ? ` · ${p.toFixed(1)}%` : ""}`;
  }
  if (a <= 3) return `正在下载 ${a} 项 · 共 ${total} 项`;
  return `正在下载 ${a} 项 · 总进度 ${agg.percent.toFixed(1)}%`;
});

/** 行内进度百分比；null = 未知（显示「—」）。合并阶段显示合成进度。 */
export function taskPercent(t: Task): number | null {
  if (t.status === "merging") return t.mergeProgress;
  if (t.total == null || t.total <= 0) return null;
  return Math.min(100, (t.downloaded / t.total) * 100);
}

// ---------- 搜索（防抖）/ 筛选 / 排序 ----------

export const searchInput = ref("");
export const search = ref("");
let searchTimer: number | undefined;
watch(searchInput, (v) => {
  window.clearTimeout(searchTimer);
  searchTimer = window.setTimeout(() => {
    search.value = v.trim();
  }, 250);
});

export type StatusFilter = "all" | TaskStatus;
export const statusFilter = ref<StatusFilter>("all");

export type SortKey = "created" | "title" | "progress" | "size" | "speed" | "status";
export const sortKey = ref<SortKey>("created");
export const sortDir = ref<"asc" | "desc">("desc");

/** 点击列头：首次激活升序，重复点击切换方向（sortable-table 指南）。 */
export function toggleSort(key: SortKey): void {
  if (sortKey.value === key) {
    sortDir.value = sortDir.value === "asc" ? "desc" : "asc";
  } else {
    sortKey.value = key;
    sortDir.value = "asc";
  }
}

const STATUS_RANK: Record<TaskStatus, number> = { downloading: 0, merging: 1, queued: 2, paused: 3, failed: 4, completed: 5 };
const collator = new Intl.Collator("zh-CN", { numeric: true, sensitivity: "base" });

/** 缺失值最后（不随方向翻转）；同值按名字升序兜底（Argus process_rows 语义）。 */
function cmpNull(a: number | null, b: number | null, dir: number): number {
  if (a == null && b == null) return 0;
  if (a == null) return 1;
  if (b == null) return -1;
  return dir * (a - b);
}

function compareTasks(a: Task, b: Task): number {
  const dir = sortDir.value === "asc" ? 1 : -1;
  let r = 0;
  switch (sortKey.value) {
    case "title":
      r = dir * collator.compare(a.title, b.title);
      break;
    case "progress":
      r = cmpNull(taskPercent(a), taskPercent(b), dir);
      break;
    case "size":
      r = cmpNull(a.total, b.total, dir);
      break;
    case "speed":
      r = cmpNull(a.status === "downloading" ? a.speed : null, b.status === "downloading" ? b.speed : null, dir);
      break;
    case "status":
      r = dir * (STATUS_RANK[a.status] - STATUS_RANK[b.status]);
      break;
    default:
      r = dir * (a.createdAt - b.createdAt);
  }
  if (r !== 0) return r;
  const byName = collator.compare(a.title, b.title);
  if (byName !== 0) return byName;
  return b.createdAt - a.createdAt;
}

function matchesFilter(t: Task): boolean {
  if (statusFilter.value !== "all" && t.status !== statusFilter.value) return false;
  const q = search.value.toLowerCase();
  if (!q) return true;
  if (`${t.title} ${t.up} ${t.bvid}`.toLowerCase().includes(q)) return true;
  // 批量组：任一子任务命中也保留组行。
  return t.kind === "batch" && childrenOf(t).some((c) => `${c.title} ${c.up} ${c.bvid}`.toLowerCase().includes(q));
}

/** 「新序」：随进度/排序/筛选持续重算。视图决定何时采用（冻结规则）。 */
export const liveIds = computed(() =>
  topLevelTasks.value
    .filter(matchesFilter)
    .sort(compareTasks)
    .map((t) => t.id),
);

// ---------- 控制动作（取消≠失败；暂停保留断点） ----------

function targetsOf(t: Task): Task[] {
  return t.kind === "batch" ? childrenOf(t) : [t];
}

export function pauseTask(id: string): void {
  const t = taskState.tasks[id];
  if (!t) return;
  for (const x of targetsOf(t)) {
    if (x.status === "downloading" || x.status === "queued") {
      x.status = "paused";
      x.speed = 0;
    }
  }
  if (t.kind === "batch") aggregateBatch(t);
}

export function resumeTask(id: string): void {
  const t = taskState.tasks[id];
  if (!t) return;
  for (const x of targetsOf(t)) {
    if (x.status === "paused") x.status = "queued";
  }
  if (t.kind === "batch") aggregateBatch(t);
}

export function cancelTask(id: string): void {
  const t = taskState.tasks[id];
  if (!t) return;
  for (const c of targetsOf(t)) delete taskState.tasks[c.id];
  delete taskState.tasks[id];
  pushToast("info", "已取消", t.title);
}

export function retryTask(id: string): void {
  const t = taskState.tasks[id];
  if (!t || t.status !== "failed") return;
  t.status = "queued";
  t.failReason = undefined;
  t.autoRetryIn = null;
  t.speed = 0;
}

export function redownloadTask(id: string): void {
  const t = taskState.tasks[id];
  if (!t) return;
  t.status = "queued";
  t.downloaded = 0;
  t.completedAt = null;
  t.mergeProgress = 0;
  t.speed = 0;
  pushToast("info", "已重新加入队列", t.title);
}

export function removeTasks(ids: string[]): void {
  let n = 0;
  for (const id of ids) {
    const t = taskState.tasks[id];
    if (!t) continue;
    for (const c of targetsOf(t)) {
      if (taskState.tasks[c.id]) {
        delete taskState.tasks[c.id];
        n++;
      }
    }
    delete taskState.tasks[id];
    n++;
  }
  pushToast("info", `已删除 ${n} 条记录`, "演示：不会删除真实文件");
}

export function resetDemo(): void {
  taskState.tasks = buildTaskFixtures();
  pushToast("info", "演示数据已重置");
}

// ---------- 入队 API（下载页调用） ----------

export interface EnqueueInput {
  bvid: string;
  title: string;
  up: string;
  coverSeed: string;
  duration: number;
  qn: number;
  qnName: string;
  codec: string;
  container: string;
  total: number;
  dir: string;
  filename: string;
  parentId?: string;
}

export function addTask(input: EnqueueInput): Task {
  const id = `t-${++taskState.seq}`;
  const t: Task = {
    id,
    kind: "single",
    status: "queued",
    downloaded: 0,
    speed: 0,
    baseSpeed: (4 + Math.random() * 8) * MiB,
    retries: 0,
    createdAt: Date.now(),
    completedAt: null,
    parentId: input.parentId ?? null,
    childIds: [],
    mergeProgress: 0,
    ...input,
  };
  taskState.tasks[id] = t;
  return t;
}

export function addBatch(listTitle: string, inputs: EnqueueInput[]): Task {
  const id = `batch-${++taskState.seq}`;
  const parent: Task = {
    id,
    kind: "batch",
    bvid: "",
    title: listTitle,
    up: `${inputs.length} 个视频`,
    coverSeed: listTitle,
    duration: 0,
    status: "queued",
    downloaded: 0,
    total: null,
    speed: 0,
    baseSpeed: 0,
    qn: 0,
    qnName: "多档位",
    codec: "—",
    container: "mp4",
    dir: settings.outDir,
    filename: listTitle,
    retries: 0,
    createdAt: Date.now(),
    completedAt: null,
    parentId: null,
    childIds: [],
    mergeProgress: 0,
  };
  taskState.tasks[id] = parent;
  for (const inp of inputs) {
    const c = addTask({ ...inp, parentId: id });
    parent.childIds.push(c.id);
  }
  aggregateBatch(parent);
  return parent;
}

/** 重复下载检测：同 BV 且非失败任务存在 → ask/skip/continue（stanzhai 规则）。 */
export function findDuplicate(bvid: string): Task | undefined {
  return leafTasks.value.find((t) => t.bvid === bvid && t.status !== "failed");
}

/** 已下载档位检测：同 BV 同 qn 已完成 → 单选卡置灰。 */
export function isTierDownloaded(bvid: string, qn: number): boolean {
  return leafTasks.value.some((t) => t.bvid === bvid && t.qn === qn && t.status === "completed");
}

// ---------- 夹具引擎 ----------

let engineTimer: number | undefined;

export function startEngine(): void {
  if (engineTimer !== undefined || demoStatic) return;
  engineTimer = window.setInterval(tick, TICK_MS);
}

function tick(): void {
  const now = Date.now();
  let active = activeCount.value;
  // 队列调度：并发槽位空出时按创建顺序启动排队任务。
  const queued = leafTasks.value.filter((t) => t.status === "queued").sort((a, b) => a.createdAt - b.createdAt);
  for (const t of queued) {
    if (active >= settings.concurrency) break;
    t.status = "downloading";
    t.speed = t.baseSpeed;
    active++;
  }
  for (const t of allTasks.value) {
    if (t.kind !== "single") continue;
    if (t.status === "downloading") {
      const inst = t.baseSpeed * (0.8 + Math.random() * 0.4);
      t.speed = t.speed * 0.6 + inst * 0.4; // EMA 平滑，防 2Hz 闪烁
      t.downloaded += t.speed * (TICK_MS / 1000);
      if (t.scriptFail && t.retries === 0 && t.total != null && t.downloaded >= t.total * 0.7) {
        t.scriptFail = false;
        t.status = "failed";
        t.speed = 0;
        t.failReason = "网络错误：CDN 连接超时";
        t.autoRetryIn = 8;
        pushToast("error", "下载失败", `${t.title}：网络错误，8 秒后自动重试`);
        continue;
      }
      const cap = t.total ?? 96 * MiB; // 未知总量：夹具到 96MiB 封顶进入合成
      if (t.downloaded >= cap) {
        t.downloaded = t.total ?? cap;
        t.status = "merging";
        t.mergeProgress = 0;
        t.speed = 0;
      }
    } else if (t.status === "merging") {
      t.mergeProgress = Math.min(100, t.mergeProgress + 14);
      if (t.mergeProgress >= 100) {
        t.status = "completed";
        t.completedAt = now;
        pushToast("success", "下载完成", t.title);
      }
    } else if (t.status === "failed" && t.autoRetryIn != null) {
      t.autoRetryIn -= TICK_MS / 1000;
      if (t.autoRetryIn <= 0) {
        t.autoRetryIn = null;
        t.failReason = undefined;
        t.status = "queued";
        t.retries++;
        pushToast("info", "自动重试", `${t.title}（第 ${t.retries} 次）`);
      }
    }
  }
  for (const t of allTasks.value) {
    if (t.kind === "batch") aggregateBatch(t);
  }
}

/** 批量组聚合（真实项目在 ui-logic::progress；demo 等价子集）。 */
export function aggregateBatch(p: Task): void {
  const cs = childrenOf(p);
  if (cs.length === 0) return;
  p.downloaded = cs.reduce((s, c) => s + c.downloaded, 0);
  p.total = cs.every((c) => c.total != null) ? cs.reduce((s, c) => s + (c.total ?? 0), 0) : null;
  p.speed = cs.reduce((s, c) => s + (c.status === "downloading" ? c.speed : 0), 0);
  const has = (st: TaskStatus) => cs.some((c) => c.status === st);
  p.status = has("downloading") ? "downloading" : has("merging") ? "merging" : has("queued") ? "queued" : has("failed") ? "failed" : has("paused") ? "paused" : "completed";
  p.completedAt = p.status === "completed" ? (p.completedAt ?? Date.now()) : null;
}
