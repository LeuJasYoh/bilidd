// 下载流 mock store：链接识别 → 解析预览（夹具）→ 确认入队。
// 真实项目走 resolve_preview / resolve_list / download_start / download_many_start IPC。
// 规则（BiliDesk/stanzhai）：只列真实档位；默认档=可用的最高档（降级优先）；
// 重复下载 ask/skip/continue；已下载档位置灰；确认才入队；入队 toast + 跳任务页。
import { computed, reactive } from "vue";
import {
  batchManifest,
  downloadedPreview,
  genericItem,
  singlePreview,
  type BatchItem,
  type BatchManifest,
  type BatchTier,
  type QualityTier,
  type SinglePreview,
} from "../fixtures/resolve";
import { account } from "./account";
import { settings } from "./settings";
import { addBatch, addTask, findDuplicate, isTierDownloaded } from "./tasks";
import { pushToast } from "./toast";
import { navigate } from "./ui";
import { formatBytes, renderName, today } from "../utils/format";

export type DlMode = "none" | "single" | "batch";

export const dl = reactive({
  input: "",
  parsing: false,
  error: "",
  mode: "none" as DlMode,
  single: null as SinglePreview | null,
  batch: null as BatchManifest | null,
  selectedQn: 80,
  selectedPart: 1,
  batchChecked: [] as string[],
  /** 逐行画质覆盖（bilidowndown 优点）。 */
  batchQn: {} as Record<string, number>,
});

/** 演示样例：一键填充输入框（用户可立即看到两条下载流）。 */
export const samples = [
  { label: "单视频", text: "https://www.bilibili.com/video/BV1city4K" },
  { label: "已下载的视频", text: "https://www.bilibili.com/video/BV1demo001" },
  { label: "收藏夹列表", text: "https://space.bilibili.com/23500/favlist?fid=1234567" },
  { label: "多行批量", text: "https://www.bilibili.com/video/BV1week01\nhttps://www.bilibili.com/video/BV1week02\nhttps://www.bilibili.com/video/BV1week03" },
];

const BV_RE = /BV[0-9A-Za-z]+/g;

function delay(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}

function clone<T>(v: T): T {
  return JSON.parse(JSON.stringify(v)) as T;
}

/** 解析入口（Enter/按钮共用）。识别：列表链接 / 多行 BV / 单视频。 */
export async function resolve(): Promise<void> {
  const text = dl.input.trim();
  dl.error = "";
  if (!text) {
    dl.error = "请先粘贴链接";
    return;
  }
  dl.parsing = true;
  dl.mode = "none";
  dl.single = null;
  dl.batch = null;
  await delay(600); // 夹具解析延迟（真实项目为 IPC 往返）
  try {
    if (/favlist|medialist|\/lists\/|series/i.test(text)) {
      dl.batch = clone(batchManifest);
      initBatchSelection();
      dl.mode = "batch";
      return;
    }
    const unique = [...new Set(text.match(BV_RE) ?? [])];
    if (unique.length > 1) {
      const known = new Map(batchManifest.items.map((it) => [it.bvid, it]));
      dl.batch = {
        listTitle: `多行链接（${unique.length} 个视频）`,
        items: unique.map((bv, i) => {
          const hit = known.get(bv);
          return hit ? { ...clone(hit), index: i + 1 } : genericItem(bv, i + 1);
        }),
        failures: [],
      };
      initBatchSelection();
      dl.mode = "batch";
      return;
    }
    if (unique.length === 1 || /b23\.tv|av\d+/i.test(text)) {
      const bv = unique[0] ?? "BV1city4K";
      dl.single = bv === "BV1demo001" ? clone(downloadedPreview) : { ...clone(singlePreview), bvid: bv };
      dl.selectedQn = defaultQn(dl.single);
      dl.selectedPart = 1;
      dl.mode = "single";
      return;
    }
    dl.error = "无法识别的链接：请粘贴 bilibili 视频 / 合集 / 收藏夹链接";
  } finally {
    dl.parsing = false;
  }
}

// ---------- 单视频预览 ----------

/** 档位可用性：会员档未登录/非会员不可用；已下载档位置灰。 */
export function tierDisabled(bvid: string, t: QualityTier): boolean {
  if (t.needVip && (!account.loggedIn || !account.vip)) return true;
  return isTierDownloaded(bvid, t.qn);
}

export function tierTag(bvid: string, t: QualityTier): string | null {
  if (isTierDownloaded(bvid, t.qn)) return "已下载";
  if (t.needVip && !account.loggedIn) return "登录后可用";
  if (t.needVip && !account.vip) return "大会员专享";
  return null;
}

/** 默认档规则：当前 qn → 不高于它的最高档 → 可用最高档（demo 无播放上下文，取可用最高）。 */
export function defaultQn(s: SinglePreview): number {
  const usable = s.tiers.filter((t) => !t.needVip || (account.loggedIn && account.vip));
  const pool = usable.length > 0 ? usable : s.tiers;
  return pool.reduce((m, t) => Math.max(m, t.qn), 0);
}

export const selectedTier = computed<QualityTier | null>(() => {
  const s = dl.single;
  if (!s) return null;
  return s.tiers.find((t) => t.qn === dl.selectedQn) ?? null;
});

export const partOptions = computed(() => {
  const s = dl.single;
  if (!s) return [];
  return Array.from({ length: s.parts }, (_, i) => ({ label: `P${i + 1} · ${s.title}`, value: i + 1 }));
});

/** 命名模板实时预览（含扩展名）。 */
export const filenamePreview = computed(() => {
  const s = dl.single;
  const t = selectedTier.value;
  if (!s || !t) return "";
  const title = s.parts > 1 ? `${s.title} P${dl.selectedPart}` : s.title;
  const name = renderName(settings.nameTemplate, { title, up: s.up, qn: t.name, bv: s.bvid, p: dl.selectedPart, date: today() });
  return `${name}.mp4`;
});

/** 入队（确认才入队）。返回 duplicate 时视图弹 ask/skip/continue 模态。 */
export function enqueueSingle(force: boolean): "ok" | "duplicate" {
  const s = dl.single;
  const t = selectedTier.value;
  if (!s || !t) return "ok";
  if (!force && findDuplicate(s.bvid)) return "duplicate";
  const title = s.parts > 1 ? `${s.title} P${dl.selectedPart}` : s.title;
  addTask({
    bvid: s.bvid,
    title,
    up: s.up,
    coverSeed: s.coverSeed,
    duration: s.duration,
    qn: t.qn,
    qnName: t.name,
    codec: t.codec,
    container: "mp4",
    total: t.bytes,
    dir: settings.outDir,
    filename: filenamePreview.value,
  });
  pushToast("success", "已加入队列", title);
  navigate("tasks");
  return "ok";
}

// ---------- 批量清单 ----------

export function initBatchSelection(): void {
  const b = dl.batch;
  if (!b) return;
  dl.batchQn = Object.fromEntries(b.items.map((it) => [it.id, it.defaultQn]));
  dl.batchChecked = b.items
    .filter((it) => it.supported && !(it.downloaded && settings.skipCompleted))
    .map((it) => it.id);
}

/** 「跳过已完成」开关变化时重算勾选（已下载项禁用/可选）。 */
export function recheckDownloaded(): void {
  const b = dl.batch;
  if (!b) return;
  for (const it of b.items) {
    if (!it.downloaded) continue;
    const has = dl.batchChecked.includes(it.id);
    if (settings.skipCompleted && has) dl.batchChecked = dl.batchChecked.filter((x) => x !== it.id);
    if (!settings.skipCompleted && !has && it.supported) dl.batchChecked = [...dl.batchChecked, it.id];
  }
}

export function currentTier(it: BatchItem): BatchTier {
  const qn = dl.batchQn[it.id] ?? it.defaultQn;
  return it.tiers.find((t) => t.qn === qn) ?? it.tiers[0];
}

export function tierOptions(it: BatchItem): { label: string; value: number }[] {
  return it.tiers.map((t) => ({ label: `${t.name} · ${t.codec} · ${formatBytes(t.bytes)}`, value: t.qn }));
}

export const batchCounts = computed(() => {
  const b = dl.batch;
  if (!b) return { supported: 0, unsupported: 0, failed: 0, checked: 0, totalBytes: 0, skipped: 0 };
  const supported = b.items.filter((it) => it.supported).length;
  const checkedItems = b.items.filter((it) => dl.batchChecked.includes(it.id) && it.supported);
  return {
    supported,
    unsupported: b.items.length - supported,
    failed: b.failures.length,
    checked: checkedItems.length,
    totalBytes: checkedItems.reduce((s, it) => s + currentTier(it).bytes, 0),
    skipped: b.items.filter((it) => it.downloaded && settings.skipCompleted).length,
  };
});

/** 批量命名预览（取第一个已选条目）。 */
export const batchFilenamePreview = computed(() => {
  const b = dl.batch;
  if (!b) return "";
  const first = b.items.find((it) => dl.batchChecked.includes(it.id) && it.supported);
  if (!first) return "（未选择条目）";
  const t = currentTier(first);
  const name = renderName(settings.nameTemplate, { title: first.title, up: first.up, qn: t.name, bv: first.bvid, p: 1, date: today() });
  return `${name}.${settings.batchType === "audio" ? "m4a" : "mp4"}`;
});

export function batchDir(): string {
  if (!settings.listSubdir || !dl.batch) return settings.outDir;
  const sub = dl.batch.listTitle.replace(/[\\/:*?"<>|]/g, "_").trim();
  return `${settings.outDir}\\${sub}`;
}

/** 批量入队（确认模态通过后调用）：建批量组 + 子任务。 */
export function enqueueBatch(): void {
  const b = dl.batch;
  if (!b) return;
  const chosen = b.items.filter((it) => dl.batchChecked.includes(it.id) && it.supported);
  if (chosen.length === 0) return;
  const dir = batchDir();
  const inputs = chosen.map((it) => {
    const t = currentTier(it);
    const name = renderName(settings.nameTemplate, { title: it.title, up: it.up, qn: t.name, bv: it.bvid, p: 1, date: today() });
    return {
      bvid: it.bvid,
      title: it.title,
      up: it.up,
      coverSeed: it.coverSeed,
      duration: it.duration,
      qn: t.qn,
      qnName: t.name,
      codec: t.codec,
      container: settings.batchType === "audio" ? "m4a" : "mp4",
      total: t.bytes,
      dir,
      filename: `${name}.${settings.batchType === "audio" ? "m4a" : "mp4"}`,
    };
  });
  addBatch(b.listTitle, inputs);
  const skipped = batchCounts.value.skipped;
  pushToast("success", `已入队 ${inputs.length} 项`, skipped > 0 ? `跳过 ${skipped} 个已完成` : undefined);
  navigate("tasks");
}
