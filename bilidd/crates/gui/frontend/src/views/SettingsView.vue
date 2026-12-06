<script setup lang="ts">
// 设置页（demo 简版）：分组卡 + 行（标题/说明/右控件），15–20 行（stanzhai 版式、BiliDesk 行数）。
// 主题/动画三态是真切换（stores/theme.ts）；其余为夹具值，即时生效不落盘（G4 接 config_set）。
import { computed } from "vue";
import { NButton, NInput, NInputNumber, NPopover, NRadio, NRadioGroup, NSelect, NSwitch, NTag } from "naive-ui";
import Icon from "../components/Icon.vue";
import ThemeToggle from "../components/ThemeToggle.vue";
import { account, logout } from "../stores/account";
import { DEFAULT_OUT_DIR, presetDirs, settings } from "../stores/settings";
import { motionMode, setMotion } from "../stores/theme";
import { loginOpen, setOverlay } from "../stores/ui";
import { pushToast } from "../stores/toast";
import { renderName, today } from "../utils/format";
import type { MotionMode } from "../styles/tokens";

const namePreview = computed(
  () =>
    renderName(settings.nameTemplate, {
      title: "城市夜景延时摄影合集",
      up: "影像记录者",
      qn: "1080P",
      bv: "BV1demo001",
      p: 1,
      date: today(),
    }) + ".mp4",
);

const conflictOptions = [
  { label: "每次询问", value: "ask" },
  { label: "跳过", value: "skip" },
  { label: "继续（追加）", value: "continue" },
];
const credentialOptions = [
  { label: "本地文件", value: "file" },
  { label: "系统钥匙串", value: "keyring" },
];
const ffmpegOptions = [
  { label: "内置（bundled）", value: "bundled" },
  { label: "系统 PATH", value: "path" },
  { label: "自定义路径", value: "custom" },
];

const motionOptions: { value: MotionMode; label: string }[] = [
  { value: "system", label: "跟随系统" },
  { value: "on", label: "开" },
  { value: "off", label: "关" },
];

function openDir(): void {
  pushToast("info", "打开目录", "浏览器演示：需在桌面端调用系统打开");
}
</script>

<template>
  <section class="page settings-page" aria-label="设置页">
    <header class="page-head">
      <div>
        <h1 class="page-title">设置</h1>
        <p class="page-sub">分组卡片 · 即时生效（演示不落盘）· 主题与动画为真实切换</p>
      </div>
    </header>

    <!-- 下载 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="download" :size="14" />下载</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">输出目录</div>
          <div class="s-desc">只影响以后下载的视频，不搬走已下载的成品文件。</div>
          <code class="s-path">{{ settings.outDir }}</code>
        </div>
        <div class="s-control s-control-row">
          <NButton size="small" quaternary @click="openDir">打开</NButton>
          <NPopover trigger="click" placement="bottom-end" @update:show="(v: boolean) => setOverlay('s-dir', v)">
            <template #trigger><NButton size="small" quaternary>更改</NButton></template>
            <div class="dir-pop">
              <NButton
                v-for="d in presetDirs"
                :key="d"
                quaternary
                size="small"
                block
                :class="['dir-option', { active: d === settings.outDir }]"
                @click="settings.outDir = d"
              >
                {{ d }}
              </NButton>
            </div>
          </NPopover>
          <NButton size="small" quaternary @click="settings.outDir = DEFAULT_OUT_DIR">恢复默认</NButton>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">命名模板</div>
          <div class="s-desc">变量：{title} {up} {qn} {bv} {p} {date}；非法字符自动清洗。</div>
          <code class="s-path s-preview">{{ namePreview }}</code>
        </div>
        <div class="s-control"><NInput v-model:value="settings.nameTemplate" size="small" class="s-input" aria-label="命名模板" /></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">按列表建子目录</div>
          <div class="s-desc">批量下载时在输出目录下建列表同名子目录。</div>
        </div>
        <div class="s-control"><NSwitch v-model:value="settings.listSubdir" size="small" aria-label="按列表建子目录" /></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">按 UP 主建子目录</div>
          <div class="s-desc">单视频下载时按 UP 主名分层。</div>
        </div>
        <div class="s-control"><NSwitch v-model:value="settings.ownerSubdir" size="small" aria-label="按 UP 主建子目录" /></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">同时下载数（并发）</div>
          <div class="s-desc">队列按创建顺序补位；1–5。</div>
        </div>
        <div class="s-control"><NInputNumber v-model:value="settings.concurrency" size="small" :min="1" :max="5" class="s-num" aria-label="并发数" /></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">全局限速</div>
          <div class="s-desc">0 = 不限速；单位 MiB/s。</div>
        </div>
        <div class="s-control"><NInputNumber v-model:value="settings.speedLimit" size="small" :min="0" :max="100" class="s-num" aria-label="全局限速" /></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">重复下载策略</div>
          <div class="s-desc">检测到同视频已在任务列表时的默认行为。</div>
        </div>
        <div class="s-control">
          <NSelect v-model:value="settings.onConflict" size="small" :options="conflictOptions" class="s-select" aria-label="重复下载策略" @update:show="(v: boolean) => setOverlay('s-conflict', v)" />
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">批量跳过已完成</div>
          <div class="s-desc">批量清单中已下载的条目默认不勾选。</div>
        </div>
        <div class="s-control"><NSwitch v-model:value="settings.skipCompleted" size="small" aria-label="批量跳过已完成" /></div>
      </div>
    </div>

    <!-- 网络 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="globe" :size="14" />网络</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">代理模式</div>
          <div class="s-desc">直连 / 系统代理 / 自定义。</div>
        </div>
        <div class="s-control">
          <NRadioGroup v-model:value="settings.proxyMode" size="small" aria-label="代理模式">
            <NRadio value="direct">直连</NRadio>
            <NRadio value="system">系统代理</NRadio>
            <NRadio value="custom">自定义</NRadio>
          </NRadioGroup>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">自定义代理地址</div>
          <div class="s-desc">例：http://127.0.0.1:7890（仅自定义模式生效）。</div>
        </div>
        <div class="s-control">
          <NInput v-model:value="settings.proxyUrl" size="small" :disabled="settings.proxyMode !== 'custom'" placeholder="http://host:port" class="s-input" aria-label="自定义代理地址" />
        </div>
      </div>
    </div>

    <!-- 凭证与登录 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="shield" :size="14" />凭证与登录</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">凭证存储后端</div>
          <div class="s-desc">file = 本地加密文件；keyring = 系统钥匙串。</div>
        </div>
        <div class="s-control">
          <NSelect v-model:value="settings.credentialBackend" size="small" :options="credentialOptions" class="s-select" aria-label="凭证存储后端" @update:show="(v: boolean) => setOverlay('s-cred', v)" />
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">登录状态</div>
          <div class="s-desc">{{ account.loggedIn ? `UID ${account.mid} · 大会员` : "匿名可用；登录解锁更高清晰度与个人列表。" }}</div>
        </div>
        <div class="s-control s-control-row">
          <NTag v-if="account.loggedIn" size="small" type="success" :bordered="false">{{ account.uname }}</NTag>
          <NButton v-if="account.loggedIn" size="small" quaternary @click="logout">退出登录</NButton>
          <NButton v-else size="small" type="primary" secondary @click="loginOpen = true">
            <template #icon><Icon name="qr" :size="14" /></template>
            登录
          </NButton>
        </div>
      </div>
    </div>

    <!-- 工具 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="drive" :size="14" />工具</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">ffmpeg 来源</div>
          <div class="s-desc">合并音视频必需；缺失不阻塞启动，按指引安装。</div>
        </div>
        <div class="s-control s-control-row">
          <NTag size="small" type="success" :bordered="false">就绪（演示）</NTag>
          <NSelect v-model:value="settings.ffmpegSource" size="small" :options="ffmpegOptions" class="s-select" aria-label="ffmpeg 来源" @update:show="(v: boolean) => setOverlay('s-ffmpeg', v)" />
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">ffmpeg 自定义路径</div>
          <div class="s-desc">仅「自定义路径」模式生效；留空回退 bundled → PATH。</div>
        </div>
        <div class="s-control">
          <NInput v-model:value="settings.ffmpegPath" size="small" :disabled="settings.ffmpegSource !== 'custom'" placeholder="C:\ffmpeg\bin\ffmpeg.exe" class="s-input" aria-label="ffmpeg 自定义路径" />
        </div>
      </div>
    </div>

    <!-- 外观 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="palette" :size="14" />外观</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">主题</div>
          <div class="s-desc">浅色 / 深色 / 跟随系统；与状态栏切换器同一状态。</div>
        </div>
        <div class="s-control"><ThemeToggle /></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">界面动画</div>
          <div class="s-desc">关闭后直接切换；过渡从当前值继续，无循环动画。</div>
        </div>
        <div class="s-control">
          <NRadioGroup :value="motionMode" size="small" aria-label="界面动画" @update:value="(v: MotionMode) => setMotion(v)">
            <NRadio v-for="o in motionOptions" :key="o.value" :value="o.value">{{ o.label }}</NRadio>
          </NRadioGroup>
        </div>
      </div>
    </div>

    <!-- 关于 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="info" :size="14" />关于</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">bilidd</div>
          <div class="s-desc">Rust B 站下载器 · Tauri 2 + Vue 3 + Naive UI · GUI 静态演示（夹具数据）。</div>
        </div>
        <div class="s-control"><NTag size="small" :bordered="false" class="tabular">v0.1.0-demo</NTag></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">设计令牌</div>
          <div class="s-desc">resources/theme.json + motion.json 单一源，构建期生成 CSS 变量与 TS。</div>
        </div>
        <div class="s-control"><NTag size="small" type="info" :bordered="false">B 站蓝 · 浅深双主题</NTag></div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.settings-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  max-width: 860px;
}

.card {
  padding: 6px 20px 10px;
  border-radius: 8px;
  background: var(--layer);
  box-shadow: inset 0 0 0 1px var(--stroke);
}

.s-group-title {
  display: flex;
  align-items: center;
  gap: 7px;
  margin: 10px 0 2px;
  font-size: 13px;
  font-weight: 600;
  color: var(--accent);
}

.s-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 10px 0;
  border-bottom: 1px solid var(--stroke);
}

.s-row:last-child {
  border-bottom: 0;
}

.s-info {
  flex: 1;
  min-width: 0;
}

.s-title {
  font-size: 13px;
  font-weight: 500;
  color: var(--ink);
}

.s-desc {
  margin-top: 2px;
  font-size: 11px;
  color: var(--ink-3);
}

.s-path {
  display: block;
  margin-top: 5px;
  font-family: var(--font-mono);
  font-size: 11.5px;
  color: var(--ink-2);
  overflow-wrap: anywhere;
}

.s-preview {
  color: var(--accent);
}

.s-control {
  flex: none;
}

.s-control-row {
  display: flex;
  align-items: center;
  gap: 6px;
}

.s-input {
  width: 260px;
}

.s-select {
  width: 170px;
}

.s-num {
  width: 110px;
}

.dir-pop {
  display: grid;
  gap: 4px;
  min-width: 260px;
}

.dir-option {
  justify-content: flex-start;
  font-family: var(--font-mono);
  font-size: 11.5px;
}

.dir-option.active {
  color: var(--accent);
}

@media (max-width: 720px) {
  .s-row {
    flex-direction: column;
    align-items: flex-start;
    gap: 8px;
  }
  .s-input {
    width: 100%;
  }
}

@media (forced-colors: active) {
  .card {
    border: 1px solid CanvasText;
  }
  .s-row {
    border-color: CanvasText;
  }
}
</style>
