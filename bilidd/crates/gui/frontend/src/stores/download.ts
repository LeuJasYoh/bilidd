// 下载流 store（真 IPC）：resolve_preview / resolve_list → 预览，确认才入队
// download_start / download_many_start（手选 qn/codec/audio 经 opts 发送，G3c 生效）。
// 重复检测/已下载置灰用后端身份（identityRows：TaskRow.bvid + qn + status）。
// 批量逐行画质：后端 v1 仅支持全局偏好 → 逐行选择器禁用 + 提示（不伪造逐行覆盖）。
// 浏览器预览经 demo mock 后端走同一路径（夹具样例仅演示模式显示）。
import { computed, reactive, watch } from "vue";
import { asCommandError, invoke } from "../ipc/client";
import type {
  BatchStarted,
  DownloadOptions,
  DownloadStarted,
  ListItemView,
  ResolveListView,
  ResolvePreview,
  TaskRow,
} from "../ipc/types";
import { identityRows, refreshIdentity } from "./tasks";
import { outDir, session } from "./settings";
import { pushToast } from "./toast";
import { navigate } from "./ui";

export type DlMode = "none" | "single" | "batch";

export const dl = reactive({
  input: "",
  parsing: false,
  error: "",
  mode: "none" as DlMode,
  preview: null as ResolvePreview | null,
  list: null as ResolveListView | null,
  /** true = 多行链接本地组装的清单（元数据以下载时解析为准）。 */
  localList: false,
  /** 手选画质偏好（null = 自动，跟随解析结果）；仅本次入队生效。 */
  prefQn: null as number | null,
  prefCodec: "auto",
  prefAudio: "auto",
  /** 仅下载音频轨。 */
  audioOnly: false,
  /** 显式放行试看片段下载（默认 false 拦截试看）。 */
  allowPreview: false,
  /** 勾选的条目 index 集合（交互态）。 */
  checked: [] as number[],
  enqueueing: false,
});

/** 演示样例（仅浏览器降级显示；真 IPC 不诱导假 BV）。 */
export const samples = [
  { label: "单视频", text: "https://www.bilibili.com/video/BV1city4K" },
  { label: "已下载的视频", text: "https://www.bilibili.com/video/BV1demo001" },
  { label: "收藏夹列表", text: "https://space.bilibili.com/23500/favlist?fid=1234567" },
  { label: "多行批量", text: "https://www.bilibili.com/video/BV1week01\nhttps://www.bilibili.com/video/BV1week02\nhttps://www.bilibili.com/video/BV1week03" },
];

/** 列表与整季链接识别：覆盖六类列表（收藏夹/合集/系列/UP空间/稍后再看/播放列表）+ 整季番剧 ss/md。 */
const LIST_RE =
  /favlist|medialist|\/lists\/|series|collectiondetail|watchlater|space\.bilibili\.com\/\d+|\/bangumi\/(?:play\/ss|media\/md)\d+|^(?:fav|ml|ss|md)\d+$/i;

function bvOf(text: string): string | null {
  return /BV[0-9A-Za-z]+/.exec(text)?.[0] ?? null;
}

/** 解析入口（Enter/按钮共用）：多行 → 本地清单；列表链接 → resolve_list；其余 → resolve_preview。 */
export async function resolve(): Promise<void> {
  const text = dl.input.trim();
  dl.error = "";
  if (!text) {
    dl.error = "请输入链接";
    return;
  }
  dl.parsing = true;
  dl.mode = "none";
  dl.preview = null;
  dl.list = null;
  dl.localList = false;
  try {
    const lines = text.split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
    if (lines.length > 1) {
      const items: ListItemView[] = lines.map((line, i) => {
        const bv = bvOf(line);
        return {
          index: i, kind: "video", bvid: bv, aid: null, ep_id: null, season_id: null,
          title: bv ?? line, owner: "", duration: null, duration_text: "—",
          pubdate: null, date_text: "", unsupported_reason: null, input: line, supported: true,
        };
      });
      dl.list = {
        input: text, title: `多行链接（${items.length} 个视频）`, total: items.length,
        items, supported: items.length, unsupported: 0, warnings: [],
      };
      dl.localList = true;
      initBatchSelection();
      dl.mode = "batch";
      return;
    }
    if (LIST_RE.test(text)) {
      dl.list = await invoke<ResolveListView>("resolve_list", { input: text });
      initBatchSelection();
      dl.mode = "batch";
      return;
    }
    dl.preview = await invoke<ResolvePreview>("resolve_preview", { input: text });
    dl.prefQn = null;
    dl.prefCodec = "auto";
    dl.prefAudio = "auto";
    dl.audioOnly = false;
    dl.allowPreview = false;
    dl.mode = "single";
  } catch (error) {
    dl.error = asCommandError(error).message;
  } finally {
    dl.parsing = false;
  }
}

/** 将当前多P 预览展开为批量清单（供逐P 勾选批量下载）。 */
export async function expandMultiPage(): Promise<void> {
  const input = dl.preview?.input;
  if (!input || dl.parsing) return;
  dl.parsing = true;
  dl.error = "";
  try {
    dl.list = await invoke<ResolveListView>("resolve_list", { input });
    dl.preview = null;
    dl.localList = false;
    initBatchSelection();
    dl.mode = "batch";
  } catch (error) {
    dl.error = asCommandError(error).message;
  } finally {
    dl.parsing = false;
  }
}

// ---------- 身份化检测（后端 TaskRow 身份，不再前端夹具匹配） ----------

/** 同 BV 且非失败任务存在 → 重复下载 ask/skip/continue。 */
export function findDuplicate(): TaskRow | undefined {
  const bv = dl.preview ? bvOf(dl.preview.input) ?? bvOf(dl.preview.title) : null;
  if (!bv) return undefined;
  return identityRows.value.find((r) => r.bvid === bv && r.status !== "Failed");
}

/** 单视频当前档位是否已下载（同 BV 同 qn 已完成）。 */
export const previewDownloaded = computed(() => {
  const p = dl.preview;
  if (!p) return false;
  const bv = bvOf(p.input);
  if (!bv) return false;
  const qn = dl.prefQn ?? p.qn;
  return identityRows.value.some((r) => r.bvid === bv && r.qn === qn && r.status === "Completed");
});

/** 批量条目是否已下载（单P 列表按同 BV 已完成判断；多P 条目不按同 BV 误判其它分P）。 */
export function itemDownloaded(it: ListItemView): boolean {
  if (!it.bvid || it.page != null) return false;
  return identityRows.value.some((r) => r.bvid === it.bvid && r.status === "Completed");
}

// ---------- 批量勾选（交互态） ----------

export function initBatchSelection(): void {
  const list = dl.list;
  if (!list) return;
  dl.checked = list.items
    .filter((it) => it.supported && !(itemDownloaded(it) && session.skipCompleted))
    .map((it) => it.index);
}

// 身份缓存晚到（启动竞态）→ 补摘已下载勾选（只减不增，尊重用户已做的选择）。
watch(identityRows, () => {
  if (dl.mode !== "batch" || !dl.list || !session.skipCompleted) return;
  const dropped = new Set(
    dl.list.items.filter((it) => dl.checked.includes(it.index) && itemDownloaded(it)).map((it) => it.index),
  );
  if (dropped.size > 0) dl.checked = dl.checked.filter((i) => !dropped.has(i));
});

/** 「跳过已完成」开关变化时重算勾选。 */
export function recheckDownloaded(): void {
  const list = dl.list;
  if (!list) return;
  for (const it of list.items) {
    if (!it.supported || !itemDownloaded(it)) continue;
    const has = dl.checked.includes(it.index);
    if (session.skipCompleted && has) dl.checked = dl.checked.filter((x) => x !== it.index);
    if (!session.skipCompleted && !has) dl.checked = [...dl.checked, it.index];
  }
}

export const batchCounts = computed(() => {
  const list = dl.list;
  if (!list) return { supported: 0, unsupported: 0, checked: 0, skipped: 0 };
  return {
    supported: list.supported,
    unsupported: list.unsupported,
    checked: dl.checked.length,
    skipped: list.items.filter((it) => it.supported && itemDownloaded(it) && session.skipCompleted).length,
  };
});

// ---------- opts 组装（手选偏好 + 会话默认 + 配置输出目录） ----------

function buildOpts(batch: boolean): DownloadOptions {
  const opts: DownloadOptions = {
    out_dir: outDir.value || null,
    name_template: session.nameTemplate.trim() || null,
  };
  if (dl.prefQn != null) opts.qn = dl.prefQn;
  if (dl.prefCodec !== "auto") opts.codec = dl.prefCodec;
  if (dl.prefAudio !== "auto") opts.audio = dl.prefAudio;
  if (dl.audioOnly) opts.audio_only = true;
  if (dl.allowPreview) opts.allow_preview = true;
  if (batch) {
    opts.concurrency = session.concurrency;
    opts.skip_completed = session.skipCompleted;
    opts.list_subdir = session.listSubdir;
    opts.owner_subdir = session.ownerSubdir;
  }
  return opts;
}

// ---------- 入队（确认才入队；入队 toast + 跳任务页） ----------

/** 单视频入队。返回 duplicate 时视图弹 ask/skip/continue 模态。 */
export async function enqueueSingle(force: boolean): Promise<"ok" | "duplicate" | "error"> {
  const p = dl.preview;
  if (!p || dl.enqueueing) return "ok";
  if (!force && findDuplicate()) return "duplicate";
  dl.enqueueing = true;
  try {
    const started = await invoke<DownloadStarted>("download_start", {
      request: { input: p.input, opts: buildOpts(false) },
    });
    pushToast("success", "已加入队列", `${started.title} · ${started.quality}`);
    if (started.warning) pushToast("info", "档位回落", started.warning);
    dl.mode = "none";
    dl.preview = null;
    dl.input = "";
    void refreshIdentity();
    navigate("tasks");
    return "ok";
  } catch (error) {
    pushToast("error", "入队失败", asCommandError(error).message);
    return "error";
  } finally {
    dl.enqueueing = false;
  }
}

/** 批量入队（确认模态通过后调用）：只回传勾选条目，避免重复解析。 */
export async function enqueueBatch(): Promise<void> {
  const list = dl.list;
  if (!list || dl.enqueueing) return;
  const chosen = list.items.filter((it) => dl.checked.includes(it.index) && it.supported);
  if (chosen.length === 0) return;
  dl.enqueueing = true;
  try {
    const started = await invoke<BatchStarted>("download_many_start", {
      request: {
        list: { title: list.title, total: list.total, items: chosen, warnings: list.warnings },
        opts: buildOpts(true),
      },
    });
    const skipped = batchCounts.value.skipped;
    pushToast(
      "success",
      `已入队 ${started.total} 项`,
      [started.list_name, skipped > 0 ? `跳过 ${skipped} 个已完成` : ""].filter(Boolean).join(" · ") || undefined,
    );
    dl.mode = "none";
    dl.list = null;
    dl.checked = [];
    dl.input = "";
    void refreshIdentity();
    navigate("tasks");
  } catch (error) {
    pushToast("error", "批量入队失败", asCommandError(error).message);
  } finally {
    dl.enqueueing = false;
  }
}
