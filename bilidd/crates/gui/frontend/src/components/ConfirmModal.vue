<script setup lang="ts">
// 破坏性操作二次确认（NModal preset=card → role=dialog + aria-modal）。
// 指南要求：命名对话框（aria-label）、初始焦点落在安全动作（取消）上。
import { nextTick, ref, watch } from "vue";
import { NButton, NModal } from "naive-ui";
import { setOverlay } from "../stores/ui";
import { fixCardHeadingLevel } from "../utils/a11y";

const props = withDefaults(
  defineProps<{
    show: boolean;
    title: string;
    body: string;
    hint?: string;
    confirmText?: string;
    cancelText?: string;
    danger?: boolean;
    overlayKey?: string;
  }>(),
  { hint: "", confirmText: "确认", cancelText: "取消", danger: false, overlayKey: "confirm" },
);

const emit = defineEmits<{
  (e: "update:show", v: boolean): void;
  (e: "confirm"): void;
  (e: "cancel"): void;
}>();

const cancelRef = ref<{ $el?: HTMLElement } | null>(null);

watch(
  () => props.show,
  async (v) => {
    setOverlay(props.overlayKey, v);
    if (v) {
      await nextTick();
      cancelRef.value?.$el?.focus();
    }
  },
);

function close(): void {
  emit("update:show", false);
  emit("cancel");
}
function confirm(): void {
  emit("update:show", false);
  emit("confirm");
}
</script>

<template>
  <NModal
    :show="show"
    preset="card"
    :title="title"
    :aria-label="title"
    :style="{ width: '400px' }"
    :bordered="false"
    :mask-closable="false"
    :auto-focus="false"
    size="small"
    @update:show="close"
    @after-enter="fixCardHeadingLevel()"
  >
    <p class="confirm-body">{{ body }}</p>
    <p v-if="hint" class="confirm-hint">{{ hint }}</p>
    <template #footer>
      <div class="confirm-footer">
        <NButton ref="cancelRef" size="small" @click="close">{{ cancelText }}</NButton>
        <NButton size="small" :type="danger ? 'error' : 'primary'" @click="confirm">{{ confirmText }}</NButton>
      </div>
    </template>
  </NModal>
</template>

<style scoped>
.confirm-body {
  margin: 0;
  font-size: 13px;
  color: var(--ink);
  overflow-wrap: anywhere;
}
.confirm-hint {
  margin: 8px 0 0;
  font-size: 11.5px;
  color: var(--ink-2);
}
.confirm-footer {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}
</style>
