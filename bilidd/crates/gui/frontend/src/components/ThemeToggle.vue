<script setup lang="ts">
// 主题三态切换（浅色 / 深色 / 跟随系统）。
// G4-demo 改造：状态收敛到 stores/theme.ts（与 NConfigProvider / 设置页共享同一真相源），
// 机制不变：显式选择写 <html data-theme>，跟随系统移除属性交还 light-dark()；
// 偏好 localStorage["bilidd-theme"] 记忆，跨标签页 storage 同步在 store 内处理。
import { computed } from "vue";
import { NButton, NButtonGroup } from "naive-ui";
import type { ThemeMode } from "../styles/tokens";
import { setTheme, systemDark, themeMode } from "../stores/theme";

interface ThemeOption {
  value: ThemeMode;
  label: string;
}

const options = computed<ThemeOption[]>(() => [
  { value: "light", label: "浅色主题" },
  { value: "dark", label: "深色主题" },
  { value: "system", label: `跟随系统（当前${systemDark.value ? "深色" : "浅色"}）` },
]);

function select(next: ThemeMode): void {
  setTheme(next);
}
</script>

<template>
  <NButtonGroup class="theme-toggle" size="tiny" role="group" aria-label="主题切换">
    <NButton
      v-for="option in options"
      :key="option.value"
      quaternary
      :aria-label="option.label"
      :aria-pressed="themeMode === option.value"
      :title="option.label"
      @click="select(option.value)"
    >
      <template #icon>
        <!-- 太阳 -->
        <svg
          v-if="option.value === 'light'"
          width="14" height="14" viewBox="0 0 24 24"
          fill="none" stroke="currentColor" stroke-width="2"
          stroke-linecap="round" stroke-linejoin="round"
          aria-hidden="true" focusable="false"
        >
          <circle cx="12" cy="12" r="4" />
          <path d="M12 2v2m0 16v2M4.93 4.93l1.41 1.41m11.32 11.32 1.41 1.41M2 12h2m16 0h2M4.93 19.07l1.41-1.41m11.32-11.32 1.41-1.41" />
        </svg>
        <!-- 月亮 -->
        <svg
          v-else-if="option.value === 'dark'"
          width="14" height="14" viewBox="0 0 24 24"
          fill="none" stroke="currentColor" stroke-width="2"
          stroke-linecap="round" stroke-linejoin="round"
          aria-hidden="true" focusable="false"
        >
          <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
        </svg>
        <!-- 显示器（跟随系统） -->
        <svg
          v-else
          width="14" height="14" viewBox="0 0 24 24"
          fill="none" stroke="currentColor" stroke-width="2"
          stroke-linecap="round" stroke-linejoin="round"
          aria-hidden="true" focusable="false"
        >
          <rect x="2" y="3" width="20" height="14" rx="2" />
          <path d="M8 21h8m-4-4v4" />
        </svg>
      </template>
    </NButton>
  </NButtonGroup>
</template>

<style scoped>
/* 颜色/动效全部消费 tokens.css 变量。Naive UI 把 --n-* 写在按钮内联 style 上，
   故用 !important 覆盖为设计令牌；其余属性靠选择器特异性即可覆盖。 */
.theme-toggle {
  display: inline-flex;
  align-items: center;
  gap: 2px;
}

.theme-toggle :deep(.n-button) {
  --n-color: transparent !important;
  --n-color-hover: var(--hover) !important;
  --n-color-pressed: var(--press) !important;
  --n-color-focus: var(--hover) !important;
  --n-text-color: var(--ink-3) !important;
  --n-text-color-hover: var(--ink) !important;
  --n-text-color-pressed: var(--ink) !important;
  --n-text-color-focus: var(--ink) !important;
  --n-border: none !important;
  --n-border-hover: none !important;
  --n-border-pressed: none !important;
  --n-border-focus: none !important;
  --n-border-radius: 6px !important;
  --n-bezier: var(--motion-ease-out) !important;
  transition:
    background-color var(--motion-t-med) var(--motion-ease-out),
    color var(--motion-t-med) var(--motion-ease-out),
    box-shadow var(--motion-t-med) var(--motion-ease-out);
}

/* 选中态：accent 图标 + control 底 + stroke 内描边（浅深两套令牌自动适配）。 */
.theme-toggle :deep(.n-button[aria-pressed="true"]) {
  --n-color: var(--control) !important;
  --n-color-hover: var(--control-hover) !important;
  --n-color-pressed: var(--press) !important;
  --n-color-focus: var(--control-hover) !important;
  --n-text-color: var(--accent) !important;
  --n-text-color-hover: var(--accent) !important;
  --n-text-color-pressed: var(--accent) !important;
  --n-text-color-focus: var(--accent) !important;
  box-shadow: inset 0 0 0 1px var(--stroke);
}

/* naive 基础样式 outline:none，这里补回令牌焦点环（键盘可见）。 */
.theme-toggle :deep(.n-button:focus-visible) {
  outline: 2px solid var(--focus-ring);
  outline-offset: 2px;
}

/* Windows 高对比度（设计 §5 必做项）：选中态用系统 Highlight 标识。 */
@media (forced-colors: active) {
  .theme-toggle :deep(.n-button[aria-pressed="true"]) {
    outline: 1px solid Highlight;
  }
}
</style>
