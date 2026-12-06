// 通知 store：视觉 toast 栈 + 单例 role=status polite 播报（设计 §4/Web#4）。
// 失败常驻（手动关闭）、完成定时消失；悬停/聚焦时暂停消失计时。
// 播播报合并防抖：300ms 内多条只播最新一条，表格本身不加 aria-live。
import { ref } from "vue";

export type ToastKind = "success" | "error" | "info";

export interface Toast {
  id: number;
  kind: ToastKind;
  title: string;
  detail?: string;
  persistent: boolean;
}

export const toasts = ref<Toast[]>([]);
/** 单例 polite 播报文本（Toaster 内 visually-hidden role=status 消费）。 */
export const announceText = ref("");

let nextId = 1;
let announceTimer: number | undefined;
const dismissTimers = new Map<number, number>();

export function pushToast(kind: ToastKind, title: string, detail?: string, persistent = kind === "error"): void {
  const t: Toast = { id: nextId++, kind, title, detail, persistent };
  // 栈上限 4：优先淘汰最旧的非持久通知，失败常驻不被挤掉。
  if (toasts.value.length >= 4) {
    const idx = toasts.value.findIndex((x) => !x.persistent);
    removeToast((idx >= 0 ? toasts.value[idx] : toasts.value[0]).id);
  }
  toasts.value = [...toasts.value, t];
  if (!persistent) armDismiss(t.id, 4500);
  window.clearTimeout(announceTimer);
  announceTimer = window.setTimeout(() => {
    announceText.value = detail ? `${title}：${detail}` : title;
  }, 300);
}

function armDismiss(id: number, ms: number): void {
  window.clearTimeout(dismissTimers.get(id));
  dismissTimers.set(id, window.setTimeout(() => removeToast(id), ms));
}

/** 悬停/聚焦暂停自动消失。 */
export function holdToast(id: number): void {
  window.clearTimeout(dismissTimers.get(id));
}

/** 离开后重新计时（聚焦在关闭按钮上时不会突然消失）。 */
export function releaseToast(id: number): void {
  const t = toasts.value.find((x) => x.id === id);
  if (t && !t.persistent) armDismiss(id, 2500);
}

export function removeToast(id: number): void {
  window.clearTimeout(dismissTimers.get(id));
  dismissTimers.delete(id);
  toasts.value = toasts.value.filter((t) => t.id !== id);
}
