// 状态渲染辅助：tone → 语义色令牌（前端职责，设计 §5）+ 筛选/偏好选项的 UI 文案。
// 行内状态文案/副文案一律用后端 TaskRow.status_text / status_sub_text，这里不做等价映射。
import type { SortKey, StatusTone, TaskStatus } from "../ipc/types";

/** 语义色角色 → CSS 变量（浅深两套由 tokens.css light-dark() 自动适配）。 */
export function toneVar(tone: StatusTone): string {
  return `var(--status-${tone})`;
}

/** 状态「文字」用文本安全色（styles.css 派生，达 WCAG AA）；圆点等图形仍用 toneVar 原色。 */
export function toneTextVar(tone: StatusTone): string {
  return `var(--status-${tone}-ink)`;
}

/** 状态筛选选项（UI 文案；计数来自后端 aggregate/当前行）。 */
export const STATUS_FILTERS: { value: TaskStatus; label: string }[] = [
  { value: "Queued", label: "排队中" },
  { value: "Parsing", label: "解析中" },
  { value: "Downloading", label: "下载中" },
  { value: "Paused", label: "已暂停" },
  { value: "Merging", label: "合并中" },
  { value: "Completed", label: "已完成" },
  { value: "Failed", label: "失败" },
];

export function statusLabel(status: TaskStatus): string {
  return STATUS_FILTERS.find((s) => s.value === status)?.label ?? status;
}

/** 画质偏好选项（UI 文案副本，与 ui-logic::quality_name 同义；仅用于选择器，
 * 行内画质名仍直渲后端 TaskRow.quality / ResolvePreview.quality）。 */
export const QN_OPTIONS: { value: number; label: string }[] = [
  { value: 127, label: "8K 超高清" },
  { value: 126, label: "杜比视界" },
  { value: 125, label: "HDR 真彩" },
  { value: 122, label: "4K SDR" },
  { value: 120, label: "4K 超清" },
  { value: 116, label: "1080P 60帧" },
  { value: 112, label: "1080P 高码率" },
  { value: 80, label: "1080P" },
  { value: 64, label: "720P" },
  { value: 32, label: "480P" },
  { value: 16, label: "360P" },
];

export const CODEC_OPTIONS = [
  { value: "auto", label: "自动（AV1 > HEVC > AVC）" },
  { value: "avc", label: "AVC (H.264)" },
  { value: "hevc", label: "HEVC (H.265)" },
  { value: "av1", label: "AV1" },
];

export const AUDIO_OPTIONS = [
  { value: "auto", label: "自动（Hi-Res > 杜比 > 最高）" },
  { value: "hires", label: "Hi-Res 无损" },
  { value: "dolby", label: "杜比全景声" },
  { value: "highest", label: "常规最高" },
];

/** 排序键 → 列头文案（aria-sort 交互态用）。 */
export const SORT_LABELS: Record<SortKey, string> = {
  "created-at": "创建时间",
  title: "任务",
  status: "状态",
  progress: "进度",
  size: "大小",
  speed: "速度",
  quality: "画质",
  container: "容器",
};
