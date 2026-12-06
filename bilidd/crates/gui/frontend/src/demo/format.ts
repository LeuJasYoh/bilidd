// 浏览器降级专用：夹具 mock 后端的「ui-logic 等价」格式化（隔离在 demo/ 内）。
// 生产路径（isTauri）一律直渲后端 TaskRow.*_text / aggregate / order，
// 本文件不参与真 IPC 渲染——它只是让浏览器预览能离线演示同一套视图模型。
// 语义对齐 Rust ui-logic::format（KiB 1024 进制、1 位小数、未知→「未知」、速度带 /s）。

const KIB = 1024;

export function formatBytes(n: number | null | undefined): string {
  if (n == null) return "未知";
  if (n < KIB) return `${Math.round(n)} B`;
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let v = n / KIB;
  let i = 0;
  while (v >= KIB && i < units.length - 1) {
    v /= KIB;
    i++;
  }
  return `${v.toFixed(1)} ${units[i]}`;
}

export function formatSpeed(bps: number | null | undefined): string {
  if (bps == null || bps <= 0) return "—";
  return `${formatBytes(bps)}/s`;
}

export function formatDuration(sec: number): string {
  const s = Math.max(0, Math.round(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = s % 60;
  const mm = h > 0 ? String(m).padStart(2, "0") : String(m);
  return h > 0 ? `${h}:${mm}:${String(ss).padStart(2, "0")}` : `${mm}:${String(ss).padStart(2, "0")}`;
}

export function formatPercent(p: number): string {
  return `${p.toFixed(1)}%`;
}

/** 画质 qn → 展示名（ui-logic::quality_name 的演示副本）。 */
export function qualityName(qn: number): string {
  const table: Record<number, string> = {
    200: "自动", 127: "8K", 126: "杜比视界", 125: "HDR", 122: "4K SDR", 120: "4K",
    116: "1080P60", 112: "1080P+", 100: "AI", 80: "1080P", 64: "720P", 32: "480P", 16: "360P", 6: "240P",
  };
  if (qn === 0) return "—";
  return table[qn] ?? `qn${qn}`;
}

/** 命名模板渲染（driver::naming 的演示副本；占位符白名单与后端一致）。 */
export interface DemoNameContext {
  title: string;
  owner: string;
  qn: number;
  bvid: string;
  date: string;
  task_id: string;
}

export function renderDemoName(template: string, ctx: DemoNameContext): string {
  const raw = template.replace(/\{(title|owner|qn|bvid|date|task_id)\}/g, (_, k: string) =>
    String(ctx[k as keyof DemoNameContext] ?? ""),
  );
  const clean = raw.replace(/[\\/:*?"<>|]/g, "_").replace(/\s+/g, " ").trim();
  return clean || ctx.task_id || "未命名";
}

/** 今天日期 YYYY-MM-DD（演示 {date}；后端为 pubdate UTC，无 pubdate 渲染空串）。 */
export function demoToday(): string {
  const d = new Date();
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}
