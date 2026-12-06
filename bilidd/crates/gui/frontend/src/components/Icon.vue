<script setup lang="ts">
// 统一线性图标集（手写 lucide 风格路径，不用 emoji/Unicode 字形当图标）。
// 装饰性图标一律 aria-hidden + currentColor；图标按钮的语义由按钮 aria-label 提供。
import { computed } from "vue";

interface Prim {
  tag: "path" | "circle" | "rect" | "line" | "polyline";
  attrs: Record<string, string | number>;
}

const p = (d: string, extra: Record<string, string | number> = {}): Prim => ({ tag: "path", attrs: { d, ...extra } });

const icons: Record<string, Prim[]> = {
  download: [p("M12 3v12"), p("m7 10 5 5 5-5"), p("M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2")],
  tasks: [p("M8 6h13M8 12h13M8 18h13"), p("M3 6h.01M3 12h.01M3 18h.01", { "stroke-width": 2.6 })],
  settings: [
    { tag: "circle", attrs: { cx: 12, cy: 12, r: 3 } },
    p("M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"),
  ],
  search: [{ tag: "circle", attrs: { cx: 11, cy: 11, r: 7 } }, p("m20 20-3.5-3.5")],
  user: [{ tag: "circle", attrs: { cx: 12, cy: 8, r: 4 } }, p("M4 21v-1a6 6 0 0 1 6-6h4a6 6 0 0 1 6 6v1")],
  pause: [p("M9 5v14M15 5v14", { "stroke-width": 2.2 })],
  play: [p("M7 4.5v15l12-7.5z", { fill: "currentColor", stroke: "none" })],
  x: [p("M6 6l12 12M18 6L6 18")],
  retry: [p("M3 12a9 9 0 1 0 3-6.7L3 8"), p("M3 3v5h5")],
  folder: [p("M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z")],
  file: [{ tag: "rect", attrs: { x: 4, y: 3, width: 16, height: 18, rx: 2 } }, p("M10 9l5 3-5 3z", { fill: "currentColor", stroke: "none" })],
  trash: [p("M4 7h16"), p("M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2"), p("M6 7l1 13a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1l1-13")],
  "chevron-down": [p("m6 9 6 6 6-6")],
  "chevron-right": [p("m9 6 6 6-6 6")],
  check: [p("m5 13 4 4L19 7")],
  alert: [p("M12 3 2.5 20h19z"), p("M12 9v5M12 17.5h.01")],
  info: [{ tag: "circle", attrs: { cx: 12, cy: 12, r: 9 } }, p("M12 11v5M12 8h.01")],
  link: [p("M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7"), p("M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7")],
  plus: [p("M12 5v14M5 12h14")],
  minus: [p("M5 12h14")],
  tv: [{ tag: "rect", attrs: { x: 2, y: 7, width: 20, height: 14, rx: 3 } }, p("m7 3 5 4 5-4")],
  crown: [p("M3 8l4 4 5-7 5 7 4-4-2 11H5z", { fill: "currentColor", stroke: "none" })],
  clock: [{ tag: "circle", attrs: { cx: 12, cy: 12, r: 9 } }, p("M12 7v5l3 2")],
  filter: [p("M3 5h18l-7 8v6l-4-2v-4z")],
  refresh: [p("M21 12a9 9 0 1 1-3-6.7L21 8"), p("M21 3v5h-5")],
  qr: [
    { tag: "rect", attrs: { x: 3, y: 3, width: 7, height: 7, rx: 1 } },
    { tag: "rect", attrs: { x: 14, y: 3, width: 7, height: 7, rx: 1 } },
    { tag: "rect", attrs: { x: 3, y: 14, width: 7, height: 7, rx: 1 } },
    p("M14 14h3v3h-3zM20 14v1M14 20h1M18 18h3v3h-3z"),
  ],
  cookie: [{ tag: "circle", attrs: { cx: 12, cy: 12, r: 9 } }, p("M9 9h.01M15 10h.01M10 15h.01M16 15h.01M12 12h.01", { "stroke-width": 2.6 })],
  external: [p("M14 4h6v6M20 4l-9 9"), p("M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5")],
  lock: [{ tag: "rect", attrs: { x: 5, y: 11, width: 14, height: 10, rx: 2 } }, p("M8 11V7a4 4 0 0 1 8 0v4")],
  list: [p("M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01", { "stroke-width": 2 })],
  film: [{ tag: "rect", attrs: { x: 2, y: 4, width: 20, height: 16, rx: 2 } }, p("M7 4v16M17 4v16M2 9h5M2 15h5M17 9h5M17 15h5")],
  inbox: [p("M3 13h5l2 3h4l2-3h5"), p("M5 5h14l2 8v6a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-6z")],
  more: [p("M5 12h.01M12 12h.01M19 12h.01", { "stroke-width": 3 })],
  gauge: [p("M4 18a9 9 0 1 1 16 0"), p("M12 14l4-4")],
  drive: [p("M3 13h18"), p("M5 13l2-8h10l2 8v6a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1z"), p("M7 17h.01M11 17h.01", { "stroke-width": 2.4 })],
  shield: [p("M12 3l8 3v6c0 4.5-3.5 7.5-8 9-4.5-1.5-8-4.5-8-9V6z")],
  globe: [{ tag: "circle", attrs: { cx: 12, cy: 12, r: 9 } }, p("M3 12h18"), p("M12 3a15 15 0 0 1 0 18 15 15 0 0 1 0-18")],
  palette: [p("M12 3a9 9 0 1 0 0 18h1.5a2.5 2.5 0 0 0 0-5H12a2 2 0 0 1 0-4h6.5A3.5 3.5 0 0 0 22 8.5C22 5 17.5 3 12 3z"), p("M7.5 10h.01M10 6.5h.01M15 6.5h.01", { "stroke-width": 2.4 })],
  monitor: [{ tag: "rect", attrs: { x: 2, y: 4, width: 20, height: 13, rx: 2 } }, p("M8 21h8M12 17v4")],
  logout: [p("M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"), p("M16 17l5-5-5-5M21 12H9")],
  "arrow-up": [p("M12 19V5m-6 6 6-6 6 6")],
  "arrow-down": [p("M12 5v14m6-6-6 6-6-6")],
  sort: [p("m8 9 4-4 4 4M8 15l4 4 4-4")],
};

const props = withDefaults(defineProps<{ name: string; size?: number; strokeWidth?: number }>(), {
  size: 16,
  strokeWidth: 1.8,
});

const prims = computed<Prim[]>(() => icons[props.name] ?? []);
</script>

<template>
  <svg
    :width="size"
    :height="size"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    :stroke-width="strokeWidth"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
    focusable="false"
    class="icon"
  >
    <component :is="prim.tag" v-for="(prim, i) in prims" :key="i" v-bind="prim.attrs" />
  </svg>
</template>

<style scoped>
.icon {
  display: block;
  flex: none;
}
</style>
