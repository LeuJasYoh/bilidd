// 状态→语义色/文案映射（真实项目在 ui-logic::status_tone；demo 等价子集）。
// 颜色一律走 tokens.css 的 CSS 变量（light-dark() 自动适配浅深），不写死色值。
import type { TaskStatus } from "../stores/tasks";

export const STATUS_META: Record<TaskStatus, { label: string; colorVar: string }> = {
  queued: { label: "排队中", colorVar: "var(--status-queued)" },
  downloading: { label: "下载中", colorVar: "var(--status-active)" },
  paused: { label: "已暂停", colorVar: "var(--status-paused)" },
  merging: { label: "合并中", colorVar: "var(--status-merging)" },
  completed: { label: "已完成", colorVar: "var(--status-completed)" },
  failed: { label: "失败", colorVar: "var(--status-failed)" },
};
