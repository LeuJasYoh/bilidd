<script setup lang="ts">
// 登录模态（账号胶囊触发；匿名可用，不设门禁）。
// QR：240×240 固定白卡（color-scheme:light 强制浅色，Web#7）+ 三态遮罩 + 模拟轮询；
// Cookie 粘贴兜底（等价路径）。不做短信/GeeTest。纯夹具：二维码是占位图案，非真实凭证。
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { NButton, NInput, NModal, NTabPane, NTabs } from "naive-ui";
import Icon from "./Icon.vue";
import { loginSuccess } from "../stores/account";
import { loginOpen, setOverlay } from "../stores/ui";

type QrState = "waiting" | "scanned" | "expired";

const tab = ref<"qr" | "cookie">("qr");
const qrState = ref<QrState>("waiting");
const qrSeed = ref(20261206);
const cookieText = ref("");
const cookieError = ref("");
const cookieLoading = ref(false);

let expireTimer: number | undefined;
let confirmTimer: number | undefined;

function stopTimers(): void {
  window.clearTimeout(expireTimer);
  window.clearTimeout(confirmTimer);
}

/** 开始一轮模拟：30s 未扫码 → 过期（点击刷新重开）。 */
function startQr(): void {
  stopTimers();
  qrState.value = "waiting";
  qrSeed.value = (qrSeed.value * 1103515245 + 12345) >>> 0;
  expireTimer = window.setTimeout(() => {
    if (qrState.value === "waiting") qrState.value = "expired";
  }, 30_000);
}

/** 演示按钮：模拟手机扫码 → 3s 后模拟手机确认 → 登录成功自动关窗。 */
function simulateScan(): void {
  if (qrState.value !== "waiting") return;
  window.clearTimeout(expireTimer);
  qrState.value = "scanned";
  confirmTimer = window.setTimeout(() => {
    loginSuccess();
    loginOpen.value = false;
  }, 3000);
}

watch(
  loginOpen,
  (v) => {
    setOverlay("login", v);
    if (v) {
      tab.value = "qr";
      cookieError.value = "";
      startQr();
    } else {
      stopTimers();
    }
  },
  { immediate: true },
);

onBeforeUnmount(stopTimers);

async function cookieLogin(): Promise<void> {
  cookieError.value = "";
  if (!/SESSDATA/i.test(cookieText.value)) {
    cookieError.value = "未找到 SESSDATA：请粘贴包含 SESSDATA 的 Cookie 字符串";
    return;
  }
  cookieLoading.value = true;
  await new Promise((r) => setTimeout(r, 500));
  cookieLoading.value = false;
  loginSuccess();
  loginOpen.value = false;
  cookieText.value = "";
}

// 占位二维码：25×25 模块 + 三个定位图案（确定性伪随机，仅演示观感）。
const qrModules = computed<boolean[][]>(() => {
  const n = 25;
  const m: boolean[][] = Array.from({ length: n }, () => Array<boolean>(n).fill(false));
  let s = qrSeed.value >>> 0;
  const rnd = () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 4294967296;
  };
  for (let y = 0; y < n; y++) {
    for (let x = 0; x < n; x++) m[y][x] = rnd() < 0.44;
  }
  const finder = (ox: number, oy: number) => {
    for (let y = -1; y <= 7; y++) {
      for (let x = -1; x <= 7; x++) {
        const gy = oy + y;
        const gx = ox + x;
        if (gy < 0 || gx < 0 || gy >= n || gx >= n) continue;
        const edge = x === 0 || x === 6 || y === 0 || y === 6;
        const core = x >= 2 && x <= 4 && y >= 2 && y <= 4;
        m[gy][gx] = x >= 0 && x <= 6 && y >= 0 && y <= 6 ? edge || core : false;
      }
    }
  };
  finder(0, 0);
  finder(n - 7, 0);
  finder(0, n - 7);
  return m;
});

const hintText = computed(() => {
  if (qrState.value === "scanned") return "扫描成功，请在手机上点击「确认登录」";
  if (qrState.value === "expired") return "二维码已过期，请点击刷新";
  return "请使用哔哩哔哩 App 扫码登录";
});
</script>

<template>
  <NModal
    v-model:show="loginOpen"
    preset="card"
    title="登录哔哩哔哩"
    aria-label="登录哔哩哔哩"
    :style="{ width: '400px' }"
    :bordered="false"
    :mask-closable="false"
    size="small"
  >
    <NTabs v-model:value="tab" type="segment" size="small" animated>
      <NTabPane name="qr" tab="扫码登录">
        <div class="qr-wrap">
          <div class="qr-card">
            <svg viewBox="0 0 25 25" width="200" height="200" aria-label="登录二维码（演示占位）" role="img">
              <template v-for="(row, y) in qrModules" :key="y">
                <rect v-for="(on, x) in row" :key="x" v-show="on" :x="x" :y="y" width="1" height="1" fill="var(--ink)" />
              </template>
            </svg>
            <div v-if="qrState === 'scanned'" class="qr-overlay">
              <span class="qr-overlay-icon"><Icon name="check" :size="26" /></span>
              <p class="qr-overlay-title">扫描成功</p>
              <p class="qr-overlay-sub">请在手机上确认登录</p>
            </div>
            <div v-else-if="qrState === 'expired'" class="qr-overlay">
              <p class="qr-overlay-title">二维码已过期</p>
              <NButton size="small" type="primary" secondary @click="startQr">
                <template #icon><Icon name="refresh" :size="14" /></template>
                点击刷新
              </NButton>
            </div>
          </div>
          <p class="qr-hint" role="status">{{ hintText }}</p>
          <NButton v-if="qrState === 'waiting'" quaternary size="tiny" class="qr-demo" @click="simulateScan">
            演示：模拟手机扫码
          </NButton>
          <p class="qr-note">演示二维码 · 非真实凭证 · 30 秒后过期</p>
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
          <p class="cookie-note">凭证仅保存在本地（演示不上传、不落盘）。</p>
          <p v-if="cookieError" class="field-error" role="alert">{{ cookieError }}</p>
          <NButton type="primary" block :loading="cookieLoading" @click="cookieLogin">登录</NButton>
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

.qr-overlay {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--layer) 90%, transparent);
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
}

.qr-hint {
  margin: 0;
  font-size: 12.5px;
  color: var(--ink-2);
}

.qr-demo {
  color: var(--accent);
}

.qr-note {
  margin: 0;
  font-size: 11px;
  color: var(--ink-3);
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
  color: var(--ink-3);
}

@media (forced-colors: active) {
  /* 高对比度下保持二维码可扫： opting out 系统色覆盖。 */
  .qr-card {
    forced-color-adjust: none;
    border: 1px solid CanvasText;
  }
}
</style>
