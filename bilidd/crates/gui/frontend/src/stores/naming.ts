// 命名模板真预览（后端权威）：调 naming_preview（driver::naming 同一套校验/渲染/净化），
// 前端不做模板语义等价实现；输入防抖 250ms，非法模板展示后端错误文案（不静默吞掉）。
// 下载页/设置页共用；扩展名由 mux 容器决策，预览只展示主干 + 常见 .mp4 提示。
import { ref, watch, type Ref } from "vue";
import { asCommandError, invoke } from "../ipc/client";
import type { NamingContextView, NamingPreviewView } from "../ipc/types";

/** 命名上下文（预览用；task_id 传空串 = 真实入队时才生成）。 */
export type NamingPreviewContext = NamingContextView;

export interface NamingPreview {
  /** 后端渲染并净化后的文件名主干（空串 = 无预览）。 */
  stem: Ref<string>;
  /** 后端错误文案（非法模板等；空串 = 无错误）。 */
  error: Ref<string>;
}

/** 防抖 250ms 调后端渲染；上下文变化（解析结果/勾选/偏好）也重渲染。 */
export function useNamingPreview(
  template: Ref<string>,
  context: () => NamingPreviewContext | null,
): NamingPreview {
  const stem = ref("");
  const error = ref("");
  let timer: number | undefined;
  let token = 0;

  async function render(): Promise<void> {
    const ctx = context();
    const value = template.value.trim();
    if (!ctx || !value) {
      stem.value = "";
      error.value = "";
      return;
    }
    const current = ++token;
    try {
      const view = await invoke<NamingPreviewView>("naming_preview", {
        request: { template: value, ctx },
      });
      if (current !== token) return;
      stem.value = view.stem;
      error.value = "";
    } catch (e) {
      if (current !== token) return;
      stem.value = "";
      error.value = asCommandError(e).message;
    }
  }

  watch(
    [template, () => context()],
    () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void render(), 250);
    },
    { immediate: true, deep: true },
  );

  return { stem, error };
}
