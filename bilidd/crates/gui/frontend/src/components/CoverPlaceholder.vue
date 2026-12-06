<script setup lang="ts">
// 封面占位（72×60 任务行 / 160×100 预览卡）：种子哈希决定渐变配色。
// 颜色由令牌 color-mix 派生（不写死）；时长徽标不透明底（BiliDesk：压在封面上的控件必须不透明）。
import { computed } from "vue";
import Icon from "./Icon.vue";
import { formatDuration } from "../utils/format";

const props = withDefaults(defineProps<{ seed: string; w?: number; h?: number; duration?: number }>(), {
  w: 72,
  h: 60,
  duration: 0,
});

const palette = ["--accent", "--brand", "--status-merging", "--status-active", "--status-paused", "--status-completed"];

function hash(s: string): number {
  let h = 0;
  for (const ch of s) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
  return h;
}

const style = computed<Record<string, string>>(() => {
  const hv = hash(props.seed);
  const c1 = palette[hv % palette.length];
  const c2 = palette[(hv >> 3) % palette.length];
  return {
    width: `${props.w}px`,
    height: `${props.h}px`,
    "--cv1": `var(${c1})`,
    "--cv2": `var(${c2})`,
  };
});

const iconSize = computed(() => Math.round(Math.min(props.w, props.h) * 0.36));
</script>

<template>
  <div class="cover" :style="style" aria-hidden="true">
    <Icon name="film" :size="iconSize" class="cover-icon" />
    <span v-if="duration > 0" class="cover-duration tabular">{{ formatDuration(duration) }}</span>
  </div>
</template>

<style scoped>
.cover {
  position: relative;
  display: grid;
  place-items: center;
  flex: none;
  overflow: hidden;
  border-radius: 6px;
  background: linear-gradient(
    135deg,
    color-mix(in srgb, var(--cv1) 24%, var(--layer-strong)),
    color-mix(in srgb, var(--cv2) 12%, var(--layer))
  );
  box-shadow: inset 0 0 0 1px var(--stroke);
}

.cover-icon {
  color: var(--ink-3);
  opacity: 0.65;
}

.cover-duration {
  position: absolute;
  right: 4px;
  bottom: 4px;
  padding: 0 4px;
  border-radius: 4px;
  background: var(--layer);
  color: var(--ink-2);
  font-size: 10px;
  line-height: 16px;
  box-shadow: 0 0 0 1px var(--stroke);
}

@media (forced-colors: active) {
  .cover {
    border: 1px solid CanvasText;
  }
  .cover-duration {
    border: 1px solid CanvasText;
  }
}
</style>
