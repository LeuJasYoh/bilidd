<script setup lang="ts">
// 通知层：视觉 toast 栈（region）+ 单例 visually-hidden role=status polite 播报。
// 失败常驻、完成定时；悬停/聚焦暂停消失；表格不加 aria-live（Web#4）。
import { NButton } from "naive-ui";
import Icon from "./Icon.vue";
import { announceText, holdToast, releaseToast, removeToast, toasts } from "../stores/toast";

const iconName = { success: "check", error: "alert", info: "info" } as const;
</script>

<template>
  <div class="toaster" role="region" aria-label="通知">
    <TransitionGroup name="toast">
      <div
        v-for="t in toasts"
        :key="t.id"
        :class="['toast', `toast--${t.kind}`]"
        @mouseenter="holdToast(t.id)"
        @mouseleave="releaseToast(t.id)"
        @focusin="holdToast(t.id)"
        @focusout="releaseToast(t.id)"
      >
        <span class="toast-icon"><Icon :name="iconName[t.kind]" :size="15" /></span>
        <div class="toast-body">
          <p class="toast-title">{{ t.title }}</p>
          <p v-if="t.detail" class="toast-detail">{{ t.detail }}</p>
        </div>
        <NButton quaternary size="tiny" class="toast-close" aria-label="关闭通知" @click="removeToast(t.id)">
          <template #icon><Icon name="x" :size="12" /></template>
        </NButton>
      </div>
    </TransitionGroup>
    <!-- 单例 polite 播报：文本变化才朗读，不随 toast 栈重播。 -->
    <p class="visually-hidden" role="status" aria-live="polite">{{ announceText }}</p>
  </div>
</template>

<style scoped>
.toaster {
  position: fixed;
  right: 16px;
  bottom: 40px;
  z-index: 2000;
  display: flex;
  flex-direction: column;
  gap: 8px;
  width: min(340px, calc(100vw - 32px));
  pointer-events: none;
}

.toast {
  pointer-events: auto;
  display: flex;
  align-items: flex-start;
  gap: 10px;
  padding: 10px 12px;
  border-radius: 8px;
  background: var(--layer-strong);
  box-shadow:
    inset 0 0 0 1px var(--stroke),
    0 4px 16px rgb(0 0 0 / 0.12);
}

.toast-icon {
  display: grid;
  place-items: center;
  width: 22px;
  height: 22px;
  margin-top: 1px;
  border-radius: 6px;
  flex: none;
}

.toast--success .toast-icon {
  color: var(--status-completed);
  background: color-mix(in srgb, var(--status-completed) 12%, transparent);
}
.toast--error .toast-icon {
  color: var(--status-failed);
  background: color-mix(in srgb, var(--status-failed) 12%, transparent);
}
.toast--info .toast-icon {
  color: var(--accent);
  background: color-mix(in srgb, var(--accent) 12%, transparent);
}

.toast-body {
  flex: 1;
  min-width: 0;
}

.toast-title {
  margin: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--ink);
}

.toast-detail {
  margin: 2px 0 0;
  font-size: 11.5px;
  color: var(--ink-2);
  overflow-wrap: anywhere;
}

.toast-close {
  flex: none;
  margin-top: 1px;
}

/* 进出场从当前值过渡（无循环动画）；data-motion=off 时令牌时长为 0。 */
.toast-enter-active,
.toast-leave-active,
.toast-move {
  transition:
    opacity var(--motion-t-slow) var(--motion-ease-out),
    transform var(--motion-t-slow) var(--motion-ease-out);
}
.toast-enter-from {
  opacity: 0;
  transform: translateY(8px);
}
.toast-leave-to {
  opacity: 0;
  transform: translateX(16px);
}
.toast-leave-active {
  position: absolute;
  width: 100%;
}

@media (forced-colors: active) {
  .toast {
    border: 1px solid CanvasText;
  }
}
</style>
