// 浏览器降级后端（仅 !isTauri 时由 App 动态 import 并 install()）。
// 职责：用夹具数据 + 固定节奏引擎模拟 G3 后端的命令/事件契约，让 pnpm dev 浏览器预览
// 走与真 IPC 完全相同的 stores/views 代码路径（demo 仍可看、可交互）。
// 纪律：本文件内的排序/筛选/格式化/聚合是「隔离的 mock 后端等价语义」，
// 生产路径（isTauri）绝不经过这里——真实语义一律由 Rust ui-logic 投影。
import { mockEmit, registerMockBackend } from "../ipc/client";
import type {
  AggregateProgress,
  BatchProgress,
  CleanResult,
  ConfigRow,
  ControlResult,
  ControlScope,
  DownloadOptions,
  DownloadStarted,
  Filter,
  ListItemView,
  LoginStatusView,
  QrPollView,
  ResolveListView,
  ResolvePreview,
  SortSpec,
  TaskRow,
  TasksListResult,
  TaskStatus,
  UiBatchEvent,
  UiProgressEvent,
} from "../ipc/types";
import { batchManifest, downloadedPreview, singlePreview, type QualityTier } from "../fixtures/resolve";
import { buildTaskFixtures } from "../fixtures/tasks";
import { demoToday, formatBytes, formatDuration, formatPercent, formatSpeed, qualityName, renderDemoName } from "./format";
import type { DemoStatus, DemoTask } from "./types";

const MiB = 1024 * 1024;
const TICK_MS = 300;

/** ?static=1：引擎不推进（截图/像素对照用固定数据）。 */
export const demoStatic = new URLSearchParams(window.location.search).get("static") === "1";

// ---------- 内部状态 ----------

let tasks: Record<string, DemoTask> = buildTaskFixtures();
let idSeq = 100;
let engineConcurrency = 3;
let engineTimer: number | undefined;
const taskSeq = new Map<string, number>();
const prevStatus = new Map<string, DemoStatus>();
const summarySent = new Set<string>();

let account: LoginStatusView = { logged_in: false, uname: "", mid: null };

interface QrFlow {
  id: string;
  state: "waiting-scan" | "waiting-confirmation";
  startedAt: number;
  scannedAt: number;
}
let qrFlow: QrFlow | null = null;
let qrSeed = 20261206;

const CONFIG_KEYS = ["proxy", "limit_rate", "qn", "codec", "audio", "output_dir", "ffmpeg_path", "vault", "on_conflict"] as const;
type ConfigKey = (typeof CONFIG_KEYS)[number];
const configValues: Partial<Record<ConfigKey, unknown>> = {};

function configDefault(key: ConfigKey): unknown {
  switch (key) {
    case "proxy": return "none";
    case "limit_rate": return 0;
    case "codec": return "auto";
    case "audio": return "auto";
    case "output_dir": return "D:\\Videos\\bilidd";
    case "vault": return "file";
    case "on_conflict": return "rename";
    default: return null;
  }
}

function configDisplay(key: ConfigKey, value: unknown): string {
  if (key === "limit_rate") {
    const rate = typeof value === "number" ? value : 0;
    return rate <= 0 ? "0（不限）" : `${formatBytes(rate)}/s`;
  }
  if (key === "qn") return value == null ? "自动（最高可用）" : String(value);
  if (key === "ffmpeg_path") return value == null ? "自动探测（bundled → 系统 PATH）" : String(value);
  if (key === "proxy") return value === "none" ? "none（直连）" : value === "system" ? "system（跟随系统）" : String(value);
  if (key === "vault") return value === "keyring" ? "keyring（系统密钥库）" : "file（本地加密文件）";
  if (key === "on_conflict") return value === "overwrite" ? "overwrite（覆盖）" : "rename（保留两者，自动加 (n)）";
  if (key === "codec") return value === "auto" ? "auto（AV1 > HEVC > AVC）" : String(value);
  if (key === "audio") return value === "auto" ? "auto（Hi-Res > 杜比 > 常规最高）" : String(value);
  return String(value ?? "");
}

function configRow(key: ConfigKey): ConfigRow {
  const has = key in configValues && configValues[key] !== undefined;
  const value = has ? configValues[key] : configDefault(key);
  return { key, value, display: configDisplay(key, value), source: has ? "file" : "default" };
}

// ---------- 投影（mock 的 ui-logic 等价） ----------

const STATUS_MAP: Record<DemoStatus, TaskStatus> = {
  queued: "Queued", downloading: "Downloading", paused: "Paused",
  merging: "Merging", completed: "Completed", failed: "Failed",
};
const STATUS_TEXT: Record<DemoStatus, string> = {
  queued: "排队中", downloading: "下载中", paused: "已暂停",
  merging: "合并中", completed: "已完成", failed: "失败",
};
const STATUS_TONE: Record<DemoStatus, TaskRow["tone"]> = {
  queued: "queued", downloading: "active", paused: "paused",
  merging: "merging", completed: "completed", failed: "failed",
};

function demoPercent(t: DemoTask): number | null {
  if (t.status === "merging") return t.mergeProgress;
  if (t.total == null || t.total <= 0) return null;
  return Math.min(100, (t.downloaded / t.total) * 100);
}

function toRow(t: DemoTask): TaskRow {
  const percent = demoPercent(t);
  const parent = t.parentId ? tasks[t.parentId] : undefined;
  let sub: string | null = null;
  if (t.status === "failed") {
    sub = t.autoRetryIn != null
      ? `自动重试 ${Math.max(1, Math.ceil(t.autoRetryIn))}s`
      : (t.failReason ?? "下载失败");
  } else if (t.status === "merging") sub = "正在合成音视频";
  else if (t.status === "paused") sub = "断点已保留";
  else if (t.status === "queued") sub = "等待并发槽位";
  else if (t.status === "downloading" && t.total == null) sub = "总量未知";
  const speed = t.status === "downloading" ? t.speed : null;
  return {
    task_id: t.id,
    title: t.title,
    owner: t.up,
    bvid: t.bvid || null,
    status: STATUS_MAP[t.status],
    status_text: STATUS_TEXT[t.status],
    status_sub_text: sub,
    tone: STATUS_TONE[t.status],
    percent,
    percent_text: percent == null ? "—" : formatPercent(percent),
    downloaded_bytes: Math.round(t.downloaded),
    downloaded_text: formatBytes(t.downloaded),
    total_bytes: t.total,
    total_text: formatBytes(t.total),
    speed_bps: speed,
    speed_text: formatSpeed(speed),
    qn: t.qn,
    quality: t.qnName || qualityName(t.qn),
    container: t.container,
    created_at: Math.floor(t.createdAt / 1000),
    finished_at: t.completedAt == null ? null : Math.floor(t.completedAt / 1000),
    list_name: parent ? parent.title : null,
    error: t.failReason ?? null,
    cover_url: null,
    // mock 交付路径：完成项给假路径（让「打开文件」按钮在演示里也可点，openPath 只弹提示）。
    path: t.status === "completed" ? `${t.dir}\\${t.filename}` : null,
  };
}

function leafTasks(): DemoTask[] {
  return Object.values(tasks).filter((t) => t.kind === "single");
}

function childrenOf(t: DemoTask): DemoTask[] {
  return t.childIds.map((id) => tasks[id]).filter((x): x is DemoTask => Boolean(x));
}

const STATUS_RANK: Record<TaskStatus, number> = {
  Downloading: 0, Parsing: 1, Merging: 2, Queued: 3, Paused: 4, Failed: 5, Completed: 6,
};
const collator = new Intl.Collator("zh-CN", { numeric: true, sensitivity: "base" });

function cmpNull(a: number | null, b: number | null, dir: number): number {
  if (a == null && b == null) return 0;
  if (a == null) return 1;
  if (b == null) return -1;
  return dir * (a - b);
}

function sortRows(rows: TaskRow[], sort: SortSpec): TaskRow[] {
  const dir = sort.descending ? -1 : 1;
  return [...rows].sort((a, b) => {
    let r = 0;
    switch (sort.key) {
      case "title": r = dir * collator.compare(a.title, b.title); break;
      case "progress": r = cmpNull(a.percent, b.percent, dir); break;
      case "size": r = cmpNull(a.total_bytes, b.total_bytes, dir); break;
      case "speed": r = cmpNull(a.speed_bps, b.speed_bps, dir); break;
      case "status": r = dir * (STATUS_RANK[a.status] - STATUS_RANK[b.status]); break;
      case "quality": r = dir * (a.qn - b.qn); break;
      case "container": r = dir * collator.compare(a.container, b.container); break;
      default: r = dir * (a.created_at - b.created_at);
    }
    if (r !== 0) return r;
    const byName = collator.compare(a.title, b.title);
    if (byName !== 0) return byName;
    return b.created_at - a.created_at;
  });
}

function filterRows(rows: TaskRow[], filter: Filter): TaskRow[] {
  const q = filter.keyword.trim().toLowerCase();
  return rows.filter((row) => {
    if (filter.statuses.length > 0 && !filter.statuses.includes(row.status)) return false;
    if (!q) return true;
    return `${row.title} ${row.owner} ${row.bvid ?? ""}`.toLowerCase().includes(q);
  });
}

function aggregateRows(rows: TaskRow[]): AggregateProgress {
  const a: AggregateProgress = {
    total: rows.length, finished: 0, running: 0, failed: 0, paused: 0, queued: 0,
    downloaded_bytes: 0, total_bytes: 0, percent: 0,
    percent_text: "0.0%", downloaded_text: "0 B", total_text: "0 B", summary_text: "暂无任务",
  };
  for (const row of rows) {
    if (row.status === "Completed") a.finished++;
    else if (row.status === "Failed") a.failed++;
    else if (row.status === "Paused") a.paused++;
    else if (row.status === "Queued") a.queued++;
    else a.running++;
    if (row.total_bytes != null && row.total_bytes > 0) {
      a.downloaded_bytes += Math.min(row.downloaded_bytes, row.total_bytes);
      a.total_bytes += row.total_bytes;
    }
  }
  a.percent = a.total_bytes > 0 ? Math.round((a.downloaded_bytes / a.total_bytes) * 1000) / 10 : 0;
  a.percent_text = formatPercent(a.percent);
  a.downloaded_text = formatBytes(a.downloaded_bytes);
  a.total_text = formatBytes(a.total_bytes);
  if (a.total === 0) a.summary_text = "暂无任务";
  else if (a.running === 0) a.summary_text = `共 ${a.total} 项 · 已完成 ${a.finished} 项`;
  else if (a.running === 1) {
    const active = rows.find((r) => r.status === "Downloading" || r.status === "Merging" || r.status === "Parsing");
    a.summary_text = `正在下载 1 项${active?.percent != null ? ` · ${formatPercent(active.percent)}` : ""}`;
  } else if (a.running <= 3) a.summary_text = `正在下载 ${a.running} 项 · 共 ${a.total} 项`;
  else a.summary_text = `正在下载 ${a.running} 项 · 总进度 ${formatPercent(a.percent)}`;
  return a;
}

/** 批量组 → BatchProgress（mock 等价 ui-logic::aggregate_batch）。 */
function batchProgress(parent: DemoTask): BatchProgress {
  const cs = childrenOf(parent);
  const p: BatchProgress = {
    total: cs.length, finished: 0, running: 0, succeeded: 0, failed: 0, skipped: 0,
    unsupported: 0, paused: 0, cancelled: 0, downloaded_bytes: 0, total_bytes: null,
    percent: 0, percent_text: "0.0%", downloaded_text: "0 B", total_text: "未知",
    current: null, summary_text: "",
  };
  let totalKnown = cs.length > 0;
  let totalSum = 0;
  for (const c of cs) {
    if (c.status === "completed") p.succeeded++;
    else if (c.status === "failed") p.failed++;
    else if (c.status === "paused") p.paused++;
    else if (c.status === "downloading" || c.status === "merging") p.running++;
    p.downloaded_bytes += Math.round(c.downloaded);
    if (c.total == null) totalKnown = false;
    else totalSum += c.total;
  }
  p.finished = p.succeeded + p.failed + p.skipped + p.unsupported;
  p.total_bytes = totalKnown ? totalSum : null;
  p.percent = totalKnown && totalSum > 0
    ? Math.round((Math.min(p.downloaded_bytes, totalSum) / totalSum) * 1000) / 10
    : p.total > 0 ? Math.round((Math.min(p.finished, p.total) / p.total) * 1000) / 10 : 0;
  p.percent_text = formatPercent(p.percent);
  p.downloaded_text = formatBytes(p.downloaded_bytes);
  p.total_text = formatBytes(p.total_bytes);
  const running = cs.find((c) => c.status === "downloading" || c.status === "merging");
  if (running) {
    const percent = demoPercent(running);
    p.current = {
      index: cs.indexOf(running), title: running.title, percent,
      percent_text: percent == null ? "—" : formatPercent(percent),
      downloaded_text: formatBytes(running.downloaded), total_text: formatBytes(running.total),
      speed_text: formatSpeed(running.status === "downloading" ? running.speed : null),
    };
  }
  let text = `总进度 ${p.finished}/${p.total}（成功 ${p.succeeded} · 失败 ${p.failed} · 跳过 ${p.skipped}`;
  if (p.unsupported > 0) text += ` · 不支持 ${p.unsupported}`;
  if (p.paused > 0) text += ` · 暂停 ${p.paused}`;
  if (p.cancelled > 0) text += ` · 取消 ${p.cancelled}`;
  p.summary_text = text + "）";
  return p;
}

// ---------- 事件发射（与真后端同名同形状） ----------

function nextSeq(id: string): number {
  const n = (taskSeq.get(id) ?? 0) + 1;
  taskSeq.set(id, n);
  return n;
}

function stageOf(status: DemoStatus): UiProgressEvent["stage"] {
  switch (status) {
    case "downloading": return "download";
    case "merging": return "merge";
    case "completed": return "completed";
    case "failed": return "failed";
    case "paused": return "paused";
    default: return "download";
  }
}

function emitProgress(t: DemoTask, stageOverride?: UiProgressEvent["stage"]): void {
  const percent = demoPercent(t);
  const speed = t.status === "downloading" ? t.speed : null;
  const payload: UiProgressEvent = {
    task_id: t.id,
    batch_id: t.parentId,
    seq: nextSeq(t.id),
    stage: stageOverride ?? stageOf(t.status),
    message: STATUS_TEXT[t.status],
    view: {
      task_id: t.id, status: STATUS_MAP[t.status], percent,
      percent_text: percent == null ? "—" : formatPercent(percent),
      downloaded_bytes: Math.round(t.downloaded), downloaded_text: formatBytes(t.downloaded),
      total_bytes: t.total, total_text: formatBytes(t.total),
      speed_bps: speed, speed_text: formatSpeed(speed),
    },
    percent: percent ?? 0,
  };
  mockEmit("progress", payload);
}

function emitTasks(reason: string, taskId?: string, batchId?: string, message?: string): void {
  mockEmit("tasks", { reason, task_id: taskId ?? null, batch_id: batchId ?? null, message: message ?? null });
}

function emitBatch(parent: DemoTask, kind: UiBatchEvent["kind"], extra: Partial<UiBatchEvent> = {}): void {
  const payload: UiBatchEvent = {
    batch_id: parent.id, kind, index: null, title: null, task_id: null,
    outcome: null, error: null, list_name: parent.title, progress: batchProgress(parent),
    ...extra,
  };
  mockEmit("batch", payload);
}

function emitLogin(source: string): void {
  mockEmit("login", { source, status: { ...account } });
}

// ---------- 夹具引擎（300ms tick；状态迁移发 tasks 事件，进度发 progress 事件） ----------

function tick(): void {
  const now = Date.now();
  let active = leafTasks().filter((t) => t.status === "downloading" || t.status === "merging").length;
  const queued = leafTasks().filter((t) => t.status === "queued").sort((a, b) => a.createdAt - b.createdAt);
  for (const t of queued) {
    if (active >= engineConcurrency) break;
    t.status = "downloading";
    t.speed = t.baseSpeed;
    active++;
  }
  for (const t of leafTasks()) {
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
      }
    } else if (t.status === "failed" && t.autoRetryIn != null) {
      t.autoRetryIn -= TICK_MS / 1000;
      if (t.autoRetryIn <= 0) {
        t.autoRetryIn = null;
        t.failReason = undefined;
        t.status = "queued";
        t.retries++;
      }
    }
  }
  // 事件发射：进度每 tick；状态迁移补 tasks 事件（真实后端同语义）。
  for (const t of leafTasks()) {
    const prev = prevStatus.get(t.id);
    if (t.status === "downloading" || t.status === "merging") emitProgress(t);
    if (prev !== t.status) {
      if (t.status === "completed") { emitProgress(t); emitTasks("finished", t.id, t.parentId ?? undefined); }
      else if (t.status === "failed") { emitProgress(t); emitTasks("failed", t.id, t.parentId ?? undefined, t.failReason); }
      else if (t.status === "queued" && prev !== undefined) emitTasks("queued", t.id, t.parentId ?? undefined);
      else if (t.status === "merging" || t.status === "paused") emitProgress(t);
      prevStatus.set(t.id, t.status);
    }
  }
  // 批量组：item-progress / item-finished / summary。
  for (const parent of Object.values(tasks).filter((t) => t.kind === "batch")) {
    const cs = childrenOf(parent);
    if (cs.length === 0) continue;
    for (const c of cs) {
      const prev = prevStatus.get(`batch:${parent.id}:${c.id}`);
      const terminal = c.status === "completed" || c.status === "failed";
      if (prev !== c.status && terminal) {
        emitBatch(parent, "item-finished", {
          index: cs.indexOf(c), title: c.title, task_id: c.id,
          outcome: c.status === "completed" ? "completed" : "failed", error: c.failReason ?? null,
        });
      }
      prevStatus.set(`batch:${parent.id}:${c.id}`, c.status);
    }
    const allTerminal = cs.every((c) => c.status === "completed" || c.status === "failed");
    if (allTerminal && !summarySent.has(parent.id)) {
      summarySent.add(parent.id);
      emitBatch(parent, "summary");
      emitTasks("batch-finished", undefined, parent.id);
    } else if (!allTerminal) {
      const running = cs.find((c) => c.status === "downloading" || c.status === "merging");
      emitBatch(parent, "item-progress", running ? { index: cs.indexOf(running), title: running.title, task_id: running.id } : {});
    }
  }
}

// ---------- 入队（mock download_start / download_many_start 共用） ----------

interface EnqueueInput {
  bvid: string; title: string; up: string; duration: number;
  qn: number; qnName: string; codec: string; container: string;
  total: number; dir: string; filename: string; parentId?: string;
}

function addTask(input: EnqueueInput): DemoTask {
  const id = `t-${++idSeq}`;
  const t: DemoTask = {
    id, kind: "single", status: "queued", downloaded: 0, speed: 0,
    baseSpeed: (4 + Math.random() * 8) * MiB, retries: 0, createdAt: Date.now(),
    completedAt: null, parentId: input.parentId ?? null, childIds: [], mergeProgress: 0,
    coverSeed: input.bvid || id, ...input,
  };
  tasks[id] = t;
  return t;
}

function addBatch(listTitle: string, inputs: EnqueueInput[]): DemoTask {
  const id = `batch-${++idSeq}`;
  const parent: DemoTask = {
    id, kind: "batch", bvid: "", title: listTitle, up: `${inputs.length} 个视频`,
    coverSeed: listTitle, duration: 0, status: "queued", downloaded: 0, total: null,
    speed: 0, baseSpeed: 0, qn: 0, qnName: "多档位", codec: "—", container: "mp4",
    dir: String(configRow("output_dir").value), filename: listTitle, retries: 0,
    createdAt: Date.now(), completedAt: null, parentId: null, childIds: [], mergeProgress: 0,
  };
  tasks[id] = parent;
  for (const inp of inputs) {
    const c = addTask({ ...inp, parentId: id });
    parent.childIds.push(c.id);
  }
  return parent;
}

function outDirOf(opts: DownloadOptions): string {
  return opts.out_dir?.trim() || String(configRow("output_dir").value);
}

function nameOf(opts: DownloadOptions, ctx: { title: string; owner: string; qn: number; bvid: string; taskId: string }): string {
  const template = opts.name_template?.trim() || "{title} - {owner} [{qn}]";
  return renderDemoName(template, { ...ctx, date: demoToday(), task_id: ctx.taskId });
}

function tiersOf(bvid: string): QualityTier[] {
  return (bvid === "BV1demo001" ? downloadedPreview : singlePreview).tiers;
}

/** mock 命名上下文（与 ipc/types NamingContextView 同形；仅演示路径使用）。 */
interface DemoNamingCtx {
  title?: string;
  owner?: string;
  qn?: number;
  pubdate?: number | null;
  bvid?: string | null;
  task_id?: string;
}

/** mock 命名预览：白名单/花括号校验对齐 driver::naming，渲染用 demo 等价实现。 */
function demoNamingStem(request: { template?: string; ctx?: DemoNamingCtx }): string {
  const template = String(request.template ?? "").trim();
  if (!template) {
    throw { kind: "fatal", code: 0, message: "命名模板非法：命名模板不能为空（默认 {title}）" };
  }
  const allowed = ["title", "owner", "qn", "date", "bvid", "task_id"];
  let rest = template;
  for (;;) {
    const start = rest.indexOf("{");
    if (start < 0) break;
    const after = rest.slice(start + 1);
    const end = after.indexOf("}");
    if (end < 0) {
      throw { kind: "fatal", code: 0, message: `命名模板非法：命名模板花括号不配对（缺少 }）：${template}` };
    }
    const name = after.slice(0, end);
    if (!allowed.includes(name)) {
      throw { kind: "fatal", code: 0, message: `命名模板非法：命名模板含未知占位符 {${name}}` };
    }
    rest = after.slice(end + 1);
  }
  const ctx = request.ctx ?? {};
  const date = ctx.pubdate ? new Date(ctx.pubdate * 1000).toISOString().slice(0, 10) : "";
  return renderDemoName(template, {
    title: ctx.title ?? "", owner: ctx.owner ?? "", qn: ctx.qn ?? 0,
    bvid: ctx.bvid ?? "", date, task_id: ctx.task_id ?? "",
  });
}

// ---------- 解析投影（夹具 → ResolvePreview / ResolveListView） ----------

function previewOf(input: string): ResolvePreview {
  const bv = /BV[0-9A-Za-z]+/.exec(input)?.[0] ?? "BV1city4K";
  const fixture = bv === "BV1demo001" ? downloadedPreview : { ...singlePreview, bvid: bv };
  const tier = fixture.tiers[0]; // 演示取最高档（真实后端按启动配置选流）
  const codecid = tier.codec === "HEVC" ? 12 : tier.codec === "AV1" ? 13 : 7;
  const duration = fixture.duration;
  const bandwidth = Math.round((tier.bytes * 8) / Math.max(1, duration));
  return {
    input: bv, kind: "video", title: fixture.title, owner: fixture.up,
    cover_url: null, duration, duration_text: formatDuration(duration),
    qn: tier.qn, quality: tier.name, codecid, codec: tier.codec,
    audio_id: 30251, audio_name: "Hi-Res 无损", is_drm: false,
    quality_hint: tier.needVip ? "该档位通常需要大会员；无权益时解析结果会自动回退到可用档位" : null,
    files: [
      {
        role: "video", qn: tier.qn, quality: tier.name, codecid, codec: tier.codec,
        codecs: codecid === 12 ? "hev1.1.6.L120.90" : "avc1.640032",
        bandwidth_bps: bandwidth, size_bytes: null, size_text: "未知",
        estimated_bytes: tier.bytes, estimated_text: formatBytes(tier.bytes),
      },
      {
        role: "audio", qn: 30251, quality: "Hi-Res 无损", codecid: 0, codec: "—",
        codecs: "flac", bandwidth_bps: null, size_bytes: null, size_text: "未知",
        estimated_bytes: null, estimated_text: "未知",
      },
    ],
    estimated_bytes: tier.bytes, estimated_text: formatBytes(tier.bytes), pages: [],
  };
}

function listOf(input: string): ResolveListView {
  const items: ListItemView[] = batchManifest.items.map((it, i) => ({
    index: i, kind: it.supported ? "video" : "unsupported", bvid: it.bvid,
    aid: null, ep_id: null, season_id: null, title: it.title, owner: it.up,
    duration: it.duration, duration_text: formatDuration(it.duration),
    pubdate: null, date_text: "", unsupported_reason: it.supported ? null : (it.reason ?? "暂不支持"),
    input: it.supported ? it.bvid : null, supported: it.supported,
  }));
  return {
    input, title: batchManifest.listTitle, total: items.length + batchManifest.failures.length,
    items, supported: items.filter((i) => i.supported).length,
    unsupported: items.filter((i) => !i.supported).length,
    warnings: batchManifest.failures.map((f) => `第 ${f.index} 项「${f.title}」：${f.reason}`),
  };
}

// ---------- 占位二维码（canvas → PNG data URL；仅浏览器演示） ----------

function placeholderQrDataUrl(): string {
  const n = 25;
  const scale = 8;
  const canvas = document.createElement("canvas");
  canvas.width = n * scale;
  canvas.height = n * scale;
  const ctx = canvas.getContext("2d");
  if (!ctx) return "";
  ctx.fillStyle = "#ffffff";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  qrSeed = (qrSeed * 1103515245 + 12345) >>> 0;
  let s = qrSeed >>> 0;
  const rnd = () => { s = (s * 1664525 + 1013904223) >>> 0; return s / 4294967296; };
  const m: boolean[][] = Array.from({ length: n }, () => Array<boolean>(n).fill(false));
  for (let y = 0; y < n; y++) for (let x = 0; x < n; x++) m[y][x] = rnd() < 0.44;
  const finder = (ox: number, oy: number) => {
    for (let y = -1; y <= 7; y++) for (let x = -1; x <= 7; x++) {
      const gy = oy + y; const gx = ox + x;
      if (gy < 0 || gx < 0 || gy >= n || gx >= n) continue;
      const edge = x === 0 || x === 6 || y === 0 || y === 6;
      const core = x >= 2 && x <= 4 && y >= 2 && y <= 4;
      m[gy][gx] = x >= 0 && x <= 6 && y >= 0 && y <= 6 ? edge || core : false;
    }
  };
  finder(0, 0); finder(n - 7, 0); finder(0, n - 7);
  ctx.fillStyle = "#1b1b1b";
  for (let y = 0; y < n; y++) for (let x = 0; x < n; x++) if (m[y][x]) ctx.fillRect(x * scale, y * scale, scale, scale);
  return canvas.toDataURL("image/png");
}

// ---------- 命令处理器（与 G3 commands.rs 同名同形状） ----------

function controlResult(action: string, scope: ControlScope): ControlResult {
  let note: string | null = null;
  if (scope.scope === "task") {
    note = `driver 的暂停/恢复/取消为进程级共享控制（作用于全部任务）；task_id=${scope.value} 仅用于前端定位`;
  } else if (scope.scope === "batch") {
    note = "driver 的暂停/恢复/取消为进程级共享控制（作用于全部任务）；batch_id 仅用于前端定位";
  }
  return { action, applied: "all", scope, note };
}

function globalPause(): void {
  for (const t of leafTasks()) {
    if (t.status === "downloading" || t.status === "queued") {
      t.status = "paused";
      t.speed = 0;
      emitProgress(t);
      prevStatus.set(t.id, t.status);
    }
  }
}

function globalResume(): void {
  for (const t of leafTasks()) {
    if (t.status === "paused") {
      t.status = "queued";
      prevStatus.set(t.id, t.status);
      emitTasks("queued", t.id, t.parentId ?? undefined);
    }
  }
}

function globalCancel(): void {
  for (const t of leafTasks()) {
    if (t.status === "queued" || t.status === "downloading" || t.status === "paused" || t.status === "merging") {
      emitProgress(t, "cancelled");
      delete tasks[t.id];
    }
  }
  for (const p of Object.values(tasks).filter((t) => t.kind === "batch")) {
    p.childIds = p.childIds.filter((id) => tasks[id]);
    if (p.childIds.length === 0) delete tasks[p.id];
  }
  emitTasks("removed");
}

const handlers: Record<string, (args: Record<string, any>) => unknown> = {
  ping: () => "pong (demo)",

  // 登录
  login_status: () => ({ ...account }),
  login_qr_start: () => {
    qrFlow = { id: `demo-flow-${++idSeq}`, state: "waiting-scan", startedAt: Date.now(), scannedAt: 0 };
    return {
      flow_id: qrFlow.id, qr_png_data_url: placeholderQrDataUrl(),
      expires_in_seconds: 30, poll_interval_ms: 2000,
    };
  },
  login_qr_poll: (args): QrPollView => {
    const flowId = String(args.flow_id ?? "");
    if (!qrFlow || qrFlow.id !== flowId) throw { kind: "fatal", code: 0, message: "扫码流程不存在或已过期，请刷新二维码" };
    const now = Date.now();
    if (qrFlow.state === "waiting-scan" && now - qrFlow.startedAt > 30_000) {
      qrFlow = null;
      return { state: "expired", status: { logged_in: false, uname: "", mid: null } };
    }
    if (qrFlow.state === "waiting-confirmation" && now - qrFlow.scannedAt > 3000) {
      qrFlow = null;
      account = { logged_in: true, uname: "演示用户", mid: 23500 };
      emitLogin("qr");
      return { state: "success", status: { ...account } };
    }
    return { state: qrFlow.state, status: { logged_in: false, uname: "", mid: null } };
  },
  demo_qr_scan: () => {
    if (qrFlow && qrFlow.state === "waiting-scan") {
      qrFlow.state = "waiting-confirmation";
      qrFlow.scannedAt = Date.now();
    }
    return null;
  },
  login_cookie: (args) => {
    const raw = String(args.raw ?? "");
    if (!/SESSDATA/i.test(raw)) throw { kind: "fatal", code: 0, message: "未找到 SESSDATA：请粘贴包含 SESSDATA 的 Cookie 字符串" };
    account = { logged_in: true, uname: "演示用户", mid: 23500 };
    emitLogin("cookie");
    return { ...account };
  },
  refresh: () => ({ state: "not-needed", message: null }),
  import_credentials: (args) => {
    const request = (args.request ?? {}) as { cookies?: Record<string, string>; refresh_token?: string };
    const cookies = request.cookies ?? {};
    const imported = Object.keys(cookies).length;
    if (imported === 0) throw { kind: "fatal", code: 0, message: "凭证包 cookies 为空" };
    account = { logged_in: true, uname: "演示用户", mid: 23500 };
    emitLogin("import");
    return { imported, has_refresh_token: Boolean(request.refresh_token?.trim()) };
  },
  logout: () => {
    account = { logged_in: false, uname: "", mid: null };
    emitLogin("logout");
    return { ...account };
  },

  // 解析
  resolve_preview: (args) => previewOf(String(args.input ?? "")),
  resolve_list: (args) => listOf(String(args.input ?? "")),

  // 命名（driver::naming 的演示等价实现；真后端走 Rust 同一套函数）
  naming_preview: (args) => ({
    stem: demoNamingStem((args.request ?? {}) as { template?: string; ctx?: DemoNamingCtx }),
  }),

  // 下载
  download_start: (args): DownloadStarted => {
    const request = (args.request ?? {}) as { input?: string; opts?: DownloadOptions };
    const input = String(request.input ?? "").trim();
    if (!input) throw { kind: "fatal", code: 0, message: "请输入视频链接或 BV/av/ep/ss 号" };
    const opts = request.opts ?? {};
    const bv = /BV[0-9A-Za-z]+/.exec(input)?.[0] ?? "BV1city4K";
    const fixture = bv === "BV1demo001" ? downloadedPreview : { ...singlePreview, bvid: bv };
    const tiers = tiersOf(bv);
    let tier = tiers[0];
    let warning: string | null = null;
    if (opts.qn != null) {
      const hit = tiers.find((t) => t.qn === opts.qn);
      if (hit) tier = hit;
      else warning = `请求 qn=${opts.qn}，本次实际解析 qn=${tier.qn}（该档位不可用，已回落可用档）`;
    }
    const id = `t-${idSeq + 1}`;
    const title = fixture.title;
    addTask({
      bvid: bv, title, up: fixture.up, duration: fixture.duration,
      qn: tier.qn, qnName: tier.name, codec: tier.codec, container: "mp4", total: tier.bytes,
      dir: outDirOf(opts),
      filename: nameOf(opts, { title, owner: fixture.up, qn: tier.qn, bvid: bv, taskId: id }) + ".mp4",
    });
    emitTasks("queued", id);
    return { task_id: id, qn: tier.qn, quality: tier.name, title, warning };
  },
  download_many_start: (args) => {
    const request = (args.request ?? {}) as { list_url?: string; list?: { title?: string | null; items?: ListItemView[] }; opts?: DownloadOptions };
    const opts = request.opts ?? {};
    const payload = request.list;
    if (!payload?.items?.length) throw { kind: "fatal", code: 0, message: "缺少列表输入：请传 list_url 或 resolve_list 返回的 list" };
    const listTitle = payload.title?.trim() || "批量列表";
    engineConcurrency = Math.min(3, Math.max(1, opts.concurrency ?? 2));
    const tiers = tiersOf("");
    const supportedItems = payload.items.filter((it) => it.supported);
    const inputs: EnqueueInput[] = supportedItems.map((it, i) => {
      const bv = it.bvid ?? "";
      const tier = (opts.qn != null ? tiers.find((t) => t.qn === opts.qn) : undefined) ?? tiers[0];
      const id = `t-${idSeq + 1 + i}`;
      return {
        bvid: bv, title: it.title, up: it.owner, duration: it.duration ?? 600,
        qn: tier.qn, qnName: tier.name, codec: tier.codec, container: "mp4", total: tier.bytes,
        dir: outDirOf(opts),
        filename: nameOf(opts, { title: it.title, owner: it.owner, qn: tier.qn, bvid: bv, taskId: id }) + ".mp4",
      };
    });
    const parent = addBatch(listTitle, inputs);
    emitTasks("queued", undefined, parent.id);
    emitBatch(parent, "item-started", { index: 0, title: inputs[0]?.title ?? null });
    return { batch_id: parent.id, list_name: listTitle, total: inputs.length };
  },

  // 控制（进程级全局语义，与真后端一致）
  pause: (args) => { globalPause(); return controlResult("pause", ((args.request ?? {}) as { scope: ControlScope }).scope); },
  resume: (args) => { globalResume(); return controlResult("resume", ((args.request ?? {}) as { scope: ControlScope }).scope); },
  cancel: (args) => { globalCancel(); return controlResult("cancel", ((args.request ?? {}) as { scope: ControlScope }).scope); },

  // 任务
  tasks_list: (args): TasksListResult => {
    const completed = Boolean(args.completed);
    const filter = (args.filter ?? { statuses: [], keyword: "" }) as Filter;
    const sort = (args.sort ?? { key: "created-at", descending: true }) as SortSpec;
    let rows = leafTasks().map(toRow);
    rows = rows.filter((r) => (completed ? r.status === "Completed" : r.status !== "Completed"));
    rows = sortRows(filterRows(rows, filter), sort);
    const limit = typeof args.limit === "number" ? args.limit : undefined;
    if (limit != null) rows = rows.slice(0, limit);
    return {
      rows, order: { task_ids: rows.map((r) => r.task_id) },
      aggregate: aggregateRows(rows), completed,
    };
  },
  tasks_clean: (args): CleanResult => {
    const request = (args.request ?? {}) as { task_ids?: string[] };
    let removed = 0;
    const failed: CleanResult["failed"] = [];
    for (const id of request.task_ids ?? []) {
      const t = tasks[id];
      if (!t) { failed.push({ task_id: id, message: "任务不存在（可能已被清理）" }); continue; }
      for (const c of childrenOf(t)) delete tasks[c.id];
      delete tasks[id];
      removed++;
    }
    for (const p of Object.values(tasks).filter((t) => t.kind === "batch")) {
      p.childIds = p.childIds.filter((id) => tasks[id]);
      if (p.childIds.length === 0) delete tasks[p.id];
    }
    emitTasks("removed");
    return { removed, failed, errors: [] };
  },
  tasks_retry: (args) => {
    const request = (args.request ?? {}) as { task_id?: string };
    const id = String(request.task_id ?? "");
    const t = tasks[id];
    if (!t) throw { kind: "fatal", code: 0, message: `任务不存在：${id}` };
    t.status = "queued";
    t.downloaded = 0;
    t.completedAt = null;
    t.mergeProgress = 0;
    t.speed = 0;
    t.failReason = undefined;
    t.autoRetryIn = null;
    prevStatus.set(id, t.status);
    emitTasks("queued", id);
    return { task_id: id };
  },

  // 配置（演示不落盘；真后端 config_set 原子写 + 重启生效）
  config_show: () => CONFIG_KEYS.map(configRow),
  config_set: (args) => {
    const request = (args.request ?? {}) as { key?: string; value?: unknown };
    const key = String(request.key ?? "") as ConfigKey;
    if (!CONFIG_KEYS.includes(key)) throw { kind: "fatal", code: 0, message: `未知配置键 ${key}` };
    if (request.value == null) delete configValues[key];
    else configValues[key] = request.value;
    return configRow(key);
  },
  config_path: () => ({ data_dir: "（浏览器演示数据根）", config_path: "（浏览器演示不落盘）" }),

  // 杂项
  open_path: () => null,
  pick_dir: () => ({ path: null }),

  // 演示专用
  demo_snapshot: () => {
    // stores 监听注册完成后补发批量快照（install 时监听尚未就绪）。
    for (const parent of Object.values(tasks).filter((t) => t.kind === "batch")) {
      emitBatch(parent, "item-progress");
    }
    return null;
  },
  demo_reset: () => {
    tasks = buildTaskFixtures();
    taskSeq.clear();
    prevStatus.clear();
    summarySent.clear();
    seedPrevStatus();
    emitTasks("removed");
    for (const parent of Object.values(tasks).filter((t) => t.kind === "batch")) {
      emitBatch(parent, "item-progress");
    }
    return null;
  },
};

/** 初始状态入 prev 表：只有真实迁移才发事件（启动即失败的夹具不补发失败 toast）。 */
function seedPrevStatus(): void {
  for (const t of Object.values(tasks)) {
    if (t.kind === "single") prevStatus.set(t.id, t.status);
    else for (const c of childrenOf(t)) prevStatus.set(`batch:${t.id}:${c.id}`, c.status);
  }
}

/** 安装浏览器降级后端：注册命令处理器 + 启动夹具引擎（?static=1 不推进）。 */
export function install(): void {
  registerMockBackend(handlers);
  seedPrevStatus();
  // 初始批量快照（静态截图模式下也有批量进度条）。
  for (const parent of Object.values(tasks).filter((t) => t.kind === "batch")) {
    emitBatch(parent, "item-progress");
  }
  if (!demoStatic && engineTimer === undefined) {
    engineTimer = window.setInterval(tick, TICK_MS);
  }
}
