<script setup lang="ts">
// 登录模态（账号胶囊触发；匿名可用，不设门禁）。
// QR：后端 login_qr_start 渲染的 PNG data URL 直接 <img>（前端不引 qrcode，Web#7）；
// 240×240 固定白卡（color-scheme:light 深色下强制浅色）+ 三态遮罩 + poll_interval_ms 轮询。
// Cookie 粘贴兜底（等价路径）+ 凭证包导入（与 CLI import JSON 同构）。不做短信/GeeTest。
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { NButton, NInput, NModal, NTabPane, NTabs } from "naive-ui";
import Icon from "./Icon.vue";
import { isTauri, whenBackendReady } from "../ipc/client";
import {
  cookieLogin, importCredentials, qr, simulateScan, startQr, stopQr,
} from "../stores/account";
import { loginOpen, setOverlay } from "../stores/ui";
import { fixCardHeadingLevel } from "../utils/a11y";

const tab = ref<"qr" | "cookie" | "import">("qr");
const cookieText = ref("");
const cookieError = ref("");
const cookieLoading = ref(false);
const importText = ref("");
const importError = ref("");
const importLoading = ref(false);

/** 等后端就绪再申请（?login=1 时模态可能早于 demo mock 安装）。 */
async function beginQr(): Promise<void> {
  await whenBackendReady();
  if (loginOpen.value && tab.value === "qr") void startQr();
}

watch(
  loginOpen,
  (v) => {
    setOverlay("login", v);
    if (v) {
      cookieError.value = "";
      importError.value = "";
      if (tab.value === "qr") void beginQr();
      else tab.value = "qr";
    } else {
      stopQr();
    }
  },
  { immediate: true },
);

// 切走扫码页停止轮询；切回重新申请（旧 flow 可能已过期）。
watch(tab, (v) => {
  if (!loginOpen.value) return;
  if (v === "qr") void beginQr();
  else stopQr();
});

onBeforeUnmount(stopQr);

async function onCookieLogin(): Promise<void> {
  cookieError.value = "";
  cookieLoading.value = true;
  cookieError.value = await cookieLogin(cookieText.value);
  cookieLoading.value = false;
  if (!cookieError.value) cookieText.value = "";
}

async function onImport(): Promise<void> {
  importError.value = "";
  importLoading.value = true;
  importError.value = await importCredentials(importText.value);
  importLoading.value = false;
  if (!importError.value) importText.value = "";
}

const hintText = computed(() => {
  switch (qr.state) {
    case "loading": return "正在获取二维码…";
    case "waiting-confirmation": return "扫描成功，请在手机上点击「确认登录」";
    case "expired": return "二维码已过期，请点击刷新";
    case "success": return "登录成功";
    case "error": return qr.error || "获取二维码失败";
    default: return "请使用哔哩哔哩 App 扫码登录";
  }
});

const qrNote = computed(() =>
  isTauri
    ? `二维码 ${qr.expiresInSeconds || 180} 秒有效 · 凭证仅保存在本地数据目录`
    : "演示二维码 · 非真实凭证 · 30 秒后过期",
);

// Naive NCard 头部 role="heading" 缺 aria-level（库缺陷）：进场后补，视觉零改动。
function onAfterEnter(): void {
  fixCardHeadingLevel();
}
</script>

<template>
  <NModal
    v-model:show="loginOpen"
    preset="card"
    title="登录哔哩哔哩"
    aria-label="登录哔哩哔哩"
    :style="{ width: '420px' }"
    :bordered="false"
    :mask-closable="false"
    size="small"
    @after-enter="onAfterEnter"
  >
    <NTabs v-model:value="tab" type="segment" size="small" animated>
      <NTabPane name="qr" tab="扫码登录">
        <div class="qr-wrap">
          <div class="qr-card">
            <img
              v-if="qr.dataUrl"
              class="qr-img"
              :src="qr.dataUrl"
              width="200"
              height="200"
              alt="登录二维码"
            />
            <div v-if="qr.state === 'loading'" class="qr-overlay">
              <p class="qr-overlay-title">正在获取二维码…</p>
            </div>
            <div v-else-if="qr.state === 'waiting-confirmation'" class="qr-overlay">
              <span class="qr-overlay-icon"><Icon name="check" :size="26" /></span>
              <p class="qr-overlay-title">扫描成功</p>
              <p class="qr-overlay-sub">请在手机上确认登录</p>
            </div>
            <div v-else-if="qr.state === 'expired'" class="qr-overlay">
              <p class="qr-overlay-title">二维码已过期</p>
              <NButton size="small" type="primary" secondary @click="startQr">
                <template #icon><Icon name="refresh" :size="14" /></template>
                点击刷新
              </NButton>
            </div>
            <div v-else-if="qr.state === 'error'" class="qr-overlay">
              <p class="qr-overlay-title">无法获取二维码</p>
              <p class="qr-overlay-sub qr-overlay-error">{{ qr.error }}</p>
              <NButton size="small" @click="startQr">
                <template #icon><Icon name="refresh" :size="14" /></template>
                重试
              </NButton>
            </div>
            <div v-else-if="qr.state === 'success'" class="qr-overlay">
              <span class="qr-overlay-icon"><Icon name="check" :size="26" /></span>
              <p class="qr-overlay-title">登录成功</p>
            </div>
          </div>
          <p class="qr-hint" role="status">{{ hintText }}</p>
          <NButton
            v-if="!isTauri && qr.state === 'waiting-scan'"
            quaternary
            size="tiny"
            class="qr-demo"
            @click="simulateScan"
          >
            演示：模拟手机扫码
          </NButton>
          <p class="qr-note">{{ qrNote }}</p>
        </div>
      </NTabPane>
      <NTabPane name="cookie" tab="Cookie 登录">
        <div class="cookie-wrap">
          <label class="field-label" for="cookie-input">粘贴 Cookie</label>
          <NInput
            id="cookie-input"
            v-model:value="cookieText"
            type="textarea"
            :autosize="{ minRows: 4, maxRows: 8 }"
            placeholder="粘贴包含 SESSDATA 的 Cookie 字符串（支持 JSON 或分号分隔格式）"
          />
          <p class="cookie-note">凭证仅保存在本地数据目录（不上传）。</p>
          <p v-if="cookieError" class="field-error" role="alert">{{ cookieError }}</p>
          <NButton type="primary" block :loading="cookieLoading" @click="onCookieLogin">登录</NButton>
        </div>
      </NTabPane>
      <NTabPane name="import" tab="导入凭证">
        <div class="cookie-wrap">
          <label class="field-label" for="import-input">凭证包 JSON（与 CLI bilidd import 同构）</label>
          <NInput
            id="import-input"
            v-model:value="importText"
            type="textarea"
            :autosize="{ minRows: 4, maxRows: 8 }"
            placeholder='{"cookies":{"SESSDATA":"…","bili_jct":"…"},"refresh_token":"…"}'
          />
          <p class="cookie-note">cookies 为 .bilibili.com 域名键值；refresh_token 可选。</p>
          <p v-if="importError" class="field-error" role="alert">{{ importError }}</p>
          <NButton type="primary" block :loading="importLoading" @click="onImport">导入</NButton>
        </div>
      </NTabPane>
    </NTabs>
  </NModal>
</template>

<style scoped>
.qr-wrap {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 10px;
  padding-top: 4px;
}

/* 240×240 固定白卡：color-scheme:light 使卡内 light-dark() 令牌恒取浅色值，
   深色主题下也强制白底（Web#7：二维码必须浅色保证可扫）。尺寸固定换码不跳。 */
.qr-card {
  position: relative;
  display: grid;
  place-items: center;
  width: 240px;
  height: 240px;
  border-radius: 8px;
  color-scheme: light;
  background: var(--layer);
  box-shadow: inset 0 0 0 1px var(--stroke);
}

.qr-img {
  display: block;
  width: 200px;
  height: 200px;
  image-rendering: pixelated;
}

.qr-overlay {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 12px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--layer) 92%, transparent);
  text-align: center;
}

.qr-overlay-icon {
  display: grid;
  place-items: center;
  width: 44px;
  height: 44px;
  border-radius: 50%;
  color: var(--status-completed);
  background: color-mix(in srgb, var(--status-completed) 14%, transparent);
}

.qr-overlay-title {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
  color: var(--ink);
}

.qr-overlay-sub {
  margin: 0;
  font-size: 12px;
  color: var(--ink-2);
  overflow-wrap: anywhere;
}

.qr-overlay-error {
  color: var(--danger);
}

.qr-hint {
  margin: 0;
  font-size: 12.5px;
  color: var(--ink-2);
}

.qr-demo {
  color: var(--accent-ink);
}

.qr-note {
  margin: 0;
  font-size: 11px;
  color: var(--ink-2);
}

.cookie-wrap {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding-top: 4px;
}

.cookie-note {
  margin: 0;
  font-size: 11.5px;
  color: var(--ink-2);
}

@media (forced-colors: active) {
  /* 高对比度下保持二维码可扫：opting out 系统色覆盖。 */
  .qr-card {
    forced-color-adjust: none;
    border: 1px solid CanvasText;
  }
}
</style>
