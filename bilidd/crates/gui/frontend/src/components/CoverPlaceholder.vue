<script setup lang="ts">
// 封面：后端 cover_url 有则显示真图（加载失败回退占位），否则种子哈希渐变占位。
// 颜色由令牌 color-mix 派生（不写死）；时长徽标用后端 duration_text（不透明底，BiliDesk）。
import { computed, ref, watch } from "vue";
import Icon from "./Icon.vue";

const props = withDefaults(
  defineProps<{
    seed: string;
    w?: number;
    h?: number;
    src?: string | null;
    durationText?: string;
  }>(),
  { w: 72, h: 60, src: null, durationText: "" },
);

const failed = ref(false);
// B站 view 返回的封面是 http://i*.hdslb.com（明文）；WebView2 混合内容 + CSP 会拦截，
// 统一升级 https（图床支持 https），与 tauri.conf img-src https://*.hdslb.com 一致。
const normalizedSrc = computed(() => (props.src ? props.src.replace(/^http:/i, "https:") : null));
watch(normalizedSrc, () => { failed.value = false; });

const showImage = computed(() => Boolean(normalizedSrc.value) && !failed.value);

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
    <img
      v-if="showImage"
      class="cover-img"
      :src="normalizedSrc ?? undefined"
      alt=""
      loading="lazy"
      referrerpolicy="no-referrer"
      @error="failed = true"
    />
    <Icon v-else name="film" :size="iconSize" class="cover-icon" />
    <span v-if="durationText" class="cover-duration tabular">{{ durationText }}</span>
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

.cover-img {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  object-fit: cover;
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
