// 演示版格式化工具。真实项目中这些语义在 Rust ui-logic::format（D1/R8），
// 这里为静态 demo 实现等价子集：KiB 1024 进制、1 位小数、未知→「未知」、速度带 /s。
// 数字显示一律配合 .tabular（font-variant-numeric: tabular-nums）防抖动。

const KIB = 1024;

/** 字节→人话：B / KiB / MiB / GiB / TiB（1 位小数）。null/undefined → 「未知」。 */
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

/** 速度→人话；0/缺失显示占位符「—」（不伪造 0 B/s 闪烁）。 */
export function formatSpeed(bps: number | null | undefined): string {
  if (bps == null || bps <= 0) return "—";
  return `${formatBytes(bps)}/s`;
}

/** 秒→mm:ss / h:mm:ss。 */
export function formatDuration(sec: number): string {
  const s = Math.max(0, Math.round(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = s % 60;
  const mm = h > 0 ? String(m).padStart(2, "0") : String(m);
  return h > 0 ? `${h}:${mm}:${String(ss).padStart(2, "0")}` : `${mm}:${String(ss).padStart(2, "0")}`;
}

/** 百分比（1 位小数，对齐 ui-logic percent 语义）。 */
export function formatPercent(p: number): string {
  return `${p.toFixed(1)}%`;
}

/** unix 毫秒→本地 HH:mm（真实项目由前端 Intl 处理，ui-logic 只给时间戳）。 */
export function formatClock(ts: number): string {
  return new Intl.DateTimeFormat("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false }).format(ts);
}

/** 命名模板上下文。{date} 用本地日期（真实项目 UTC，demo 从简）。 */
export interface NameContext {
  title: string;
  up: string;
  qn: string;
  bv: string;
  p: number;
  date: string;
}

/** 渲染命名模板：替换 {title}/{up}/{qn}/{bv}/{p}/{date}，清洗 Windows 非法字符。 */
export function renderName(template: string, ctx: NameContext): string {
  const raw = template.replace(/\{(title|up|qn|bv|p|date)\}/g, (_, k: string) =>
    String(ctx[k as keyof NameContext] ?? ""),
  );
  const clean = raw
    .replace(/[\\/:*?"<>|]/g, "_")
    .replace(/\s+/g, " ")
    .trim();
  return clean || "未命名";
}

/** 今天日期 YYYYMMDD（命名模板 {date}）。 */
export function today(): string {
  const d = new Date();
  return `${d.getFullYear()}${String(d.getMonth() + 1).padStart(2, "0")}${String(d.getDate()).padStart(2, "0")}`;
}
