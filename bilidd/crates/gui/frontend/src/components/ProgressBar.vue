<script setup lang="ts">
// 原生 <progress>（modern-web-guidance progress：语义 progressbar，读屏内置播报）。
// 全自定义样式：appearance:none + ::-webkit-progress-value / ::-moz-progress-bar 分写不合并。
// 数值变化从当前值过渡（inline-size transition），进度 patch 不重播动画；
// data-motion=off 时令牌时长归零 → 直接切换。未知总量（value=null）显示空轨道 + 调用方「—」文案，
// 不伪造百分比、不做循环动画（设计 §6 无循环动效）。
withDefaults(
  defineProps<{
    /** 0-100；null = 未知总量。 */
    value: number | null;
    color?: string;
    height?: number;
    label?: string;
  }>(),
  { color: "var(--accent)", height: 5, label: undefined },
);
</script>

<template>
  <progress
    :class="['bar', { 'bar--unknown': value == null }]"
    :value="value ?? 0"
    :max="100"
    :style="{ '--bar-fill': color, '--bar-height': height + 'px' }"
    :aria-label="label"
  />
</template>

<style scoped>
.bar {
  appearance: none;
  display: block;
  width: 100%;
  height: var(--bar-height);
  border: 0 solid;
  border-radius: 1e5px;
  overflow: clip;
  background: var(--progress-track);
}

.bar::-webkit-progress-bar {
  background: transparent;
}

.bar::-webkit-progress-value {
  background: var(--bar-fill);
  border-radius: 1e5px;
  transition: inline-size var(--motion-t-med) var(--motion-ease-out);
}

.bar::-moz-progress-bar {
  background: var(--bar-fill);
  border-radius: 1e5px;
  transition: inline-size var(--motion-t-med) var(--motion-ease-out);
}

.bar--unknown {
  opacity: 0.55;
}

@media (forced-colors: active) {
  /* 高对比度交还系统色（原生 progress 自动适配），补一圈边界保证可见。 */
  .bar {
    border: 1px solid CanvasText;
  }
}
</style>
