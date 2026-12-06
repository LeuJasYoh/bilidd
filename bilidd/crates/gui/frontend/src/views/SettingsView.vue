<script setup lang="ts">
// 设置页：config_show 渲染 9 键 + 来源（file/default），config_set 落盘（下次启动生效），
// pick_dir 原生选目录，open_path 打开数据目录。主题/动画三态真切换（v1 localStorage 记忆）。
// 命名模板/并发/分层/跳过已完成为会话级下载默认（随入队 opts 发送；后端 config 无这些键）。
// 每行给来源标签 + 重置（value=null 回默认）；文本/数字输入失焦/回车才提交（防抖落盘）。
import { computed, ref, toRef, watch } from "vue";
import { NButton, NInput, NInputNumber, NPopover, NRadio, NRadioGroup, NSelect, NSwitch, NTag } from "naive-ui";
import Icon from "../components/Icon.vue";
import ThemeToggle from "../components/ThemeToggle.vue";
import { isTauri } from "../ipc/client";
import { account, logout, refreshCredentials } from "../stores/account";
import {
  configState, limitMiB, outDir, pickDirectory, presetDirs, session, setConfig,
} from "../stores/settings";
import { openPath } from "../stores/tasks";
import { motionMode, setMotion } from "../stores/theme";
import { loginOpen, setOverlay } from "../stores/ui";
import { AUDIO_OPTIONS, CODEC_OPTIONS, QN_OPTIONS } from "../utils/status";
import type { MotionMode } from "../styles/tokens";
import { useNamingPreview } from "../stores/naming";

// ---------- 文本/数字草稿（失焦/回车提交） ----------

const limitDraft = ref(limitMiB.value);
watch(limitMiB, (v) => { limitDraft.value = v; });
function commitLimit(): void {
  const mib = Math.max(0, limitDraft.value || 0);
  void setConfig("limit_rate", mib === 0 ? 0 : Math.round(mib * 1024 * 1024));
}

// 「自定义」是本地交互态（URL 提交前不落盘）；配置行变化后交还派生值。
const proxyChoice = ref<"none" | "system" | "custom" | null>(null);
const proxyMode = computed<"none" | "system" | "custom">({
  get: () => {
    if (proxyChoice.value) return proxyChoice.value;
    const v = configState.rows.proxy?.value;
    return v === "system" ? "system" : v === "none" || v == null ? "none" : "custom";
  },
  set: (m) => {
    proxyChoice.value = m;
    if (m === "none" || m === "system") void setConfig("proxy", m);
  },
});
const proxyUrlDraft = ref("");
watch(() => configState.rows.proxy?.value, (v) => {
  proxyChoice.value = null;
  if (typeof v === "string" && v !== "none" && v !== "system") proxyUrlDraft.value = v;
}, { immediate: true });
function commitProxyUrl(): void {
  const url = proxyUrlDraft.value.trim();
  if (url) void setConfig("proxy", url);
}

const ffmpegDraft = ref("");
watch(() => configState.rows.ffmpeg_path?.value, (v) => {
  ffmpegDraft.value = typeof v === "string" ? v : "";
}, { immediate: true });
function commitFfmpeg(): void {
  const path = ffmpegDraft.value.trim();
  void setConfig("ffmpeg_path", path || null);
}

const qnModel = computed<string>({
  get: () => {
    const v = configState.rows.qn?.value;
    return typeof v === "number" ? String(v) : "auto";
  },
  set: (v) => void setConfig("qn", v === "auto" ? null : Number(v)),
});
const qnOptions = [{ value: "auto", label: "自动（最高可用）" }, ...QN_OPTIONS.map((q) => ({ value: String(q.value), label: q.label }))];

const conflictOptions = [
  { label: "保留两者（自动加 (n)）", value: "rename" },
  { label: "覆盖", value: "overwrite" },
];
const credentialOptions = [
  { label: "本地加密文件", value: "file" },
  { label: "系统钥匙串", value: "keyring" },
];

const motionOptions: { value: MotionMode; label: string }[] = [
  { value: "system", label: "跟随系统" },
  { value: "on", label: "开" },
  { value: "off", label: "关" },
];

/** 命名预览：后端 naming_preview 真渲染（与真实下载同一套校验/净化）。 */
const namingTemplate = toRef(session, "nameTemplate");
const { stem: namingStem, error: namingError } = useNamingPreview(namingTemplate, () => ({
  title: "示例视频",
  owner: "UP主",
  qn: 80,
  pubdate: null,
  bvid: "BV1xx411c7mD",
  task_id: "",
}));
const namingFileName = computed(() => (namingStem.value ? `${namingStem.value}.mp4` : ""));

// ---------- 目录 ----------

async function changeDir(): Promise<void> {
  const path = await pickDirectory();
  if (path) await setConfig("output_dir", path);
}

function sourceTag(key: string): { text: string; type: "info" | "default" } {
  return configState.rows[key]?.source === "file"
    ? { text: "已配置", type: "info" }
    : { text: "默认", type: "default" };
}
</script>

<template>
  <section class="page settings-page" aria-label="设置页">
    <header class="page-head">
      <div>
        <h1 class="page-title">设置</h1>
        <p class="page-sub">
          {{ isTauri ? "配置落盘 · 下次启动生效（输出目录随每次入队即时生效）· 主题/动画本地记忆" : "浏览器演示 · 配置不落盘 · 主题与动画为真实切换" }}
        </p>
      </div>
    </header>

    <!-- 下载 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="download" :size="14" />下载</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">输出目录 <NTag size="small" :bordered="false" :type="sourceTag('output_dir').type">{{ sourceTag('output_dir').text }}</NTag></div>
          <div class="s-desc">只影响以后下载的视频，不搬走已下载的成品文件；随每次入队 opts 即时生效。</div>
          <code class="s-path">{{ outDir || "（读取中…）" }}</code>
        </div>
        <div class="s-control s-control-row">
          <NButton size="small" quaternary @click="openPath(outDir)">打开</NButton>
          <NPopover v-if="!isTauri" trigger="click" placement="bottom-end" @update:show="(v: boolean) => setOverlay('s-dir', v)">
            <template #trigger><NButton size="small" quaternary>更改</NButton></template>
            <div class="dir-pop">
              <NButton
                v-for="d in presetDirs"
                :key="d"
                quaternary
                size="small"
                block
                :class="['dir-option', { active: d === outDir }]"
                @click="setConfig('output_dir', d)"
              >
                {{ d }}
              </NButton>
            </div>
          </NPopover>
          <NButton v-else size="small" quaternary @click="changeDir">更改</NButton>
          <NButton size="small" quaternary :disabled="configState.rows.output_dir?.source !== 'file'" @click="setConfig('output_dir', null)">恢复默认</NButton>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">命名模板 <NTag size="small" :bordered="false">会话默认</NTag></div>
          <div class="s-desc">变量：{title} {owner} {qn} {date} {bvid} {task_id}；随每次入队发送，非法占位符后端会拒绝。</div>
          <code v-if="namingFileName" class="s-path s-preview">{{ namingFileName }}</code>
          <p v-if="namingError" class="field-error">{{ namingError }}</p>
        </div>
        <div class="s-control"><NInput v-model:value="session.nameTemplate" size="small" class="s-input" aria-label="命名模板" /></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">按列表建子目录 <NTag size="small" :bordered="false">会话默认</NTag></div>
          <div class="s-desc">批量下载时在输出目录下建列表同名子目录。</div>
        </div>
        <div class="s-control"><NSwitch v-model:value="session.listSubdir" size="small" aria-label="按列表建子目录" /></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">按 UP 主建子目录 <NTag size="small" :bordered="false">会话默认</NTag></div>
          <div class="s-desc">批量下载时按 UP 主名分层。</div>
        </div>
        <div class="s-control"><NSwitch v-model:value="session.ownerSubdir" size="small" aria-label="按 UP 主建子目录" /></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">批量并发 <NTag size="small" :bordered="false">会话默认</NTag></div>
          <div class="s-desc">1–3（driver 风控保守上限）；随批量入队 opts 发送。</div>
        </div>
        <div class="s-control"><NInputNumber v-model:value="session.concurrency" size="small" :min="1" :max="3" class="s-num" aria-label="批量并发">
              <template #add-icon><Icon name="plus" :size="12" /><span class="visually-hidden">增加</span></template>
              <template #minus-icon><Icon name="minus" :size="12" /><span class="visually-hidden">减少</span></template>
            </NInputNumber></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">全局限速 <NTag size="small" :bordered="false" :type="sourceTag('limit_rate').type">{{ sourceTag('limit_rate').text }}</NTag></div>
          <div class="s-desc">0 = 不限速；单位 MiB/s（后端按 B/s 落盘）。下次启动生效。</div>
        </div>
        <div class="s-control s-control-row">
          <NInputNumber v-model:value="limitDraft" size="small" :min="0" :max="100" class="s-num" aria-label="全局限速" @blur="commitLimit">
              <template #add-icon><Icon name="plus" :size="12" /><span class="visually-hidden">增加</span></template>
              <template #minus-icon><Icon name="minus" :size="12" /><span class="visually-hidden">减少</span></template>
            </NInputNumber>
          <NButton size="small" quaternary :disabled="configState.rows.limit_rate?.source !== 'file'" @click="setConfig('limit_rate', null)">重置</NButton>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">重名策略 <NTag size="small" :bordered="false" :type="sourceTag('on_conflict').type">{{ sourceTag('on_conflict').text }}</NTag></div>
          <div class="s-desc">交付文件重名时的处理（后端 rename/overwrite）。</div>
        </div>
        <div class="s-control s-control-row">
          <NSelect
            :value="(configState.rows.on_conflict?.value as string) ?? 'rename'"
            size="small" :options="conflictOptions" class="s-select" aria-label="重名策略"
            @update:value="(v: string) => setConfig('on_conflict', v)"
            @update:show="(v: boolean) => setOverlay('s-conflict', v)"
          />
          <NButton size="small" quaternary :disabled="configState.rows.on_conflict?.source !== 'file'" @click="setConfig('on_conflict', null)">重置</NButton>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">批量跳过已完成 <NTag size="small" :bordered="false">会话默认</NTag></div>
          <div class="s-desc">批量清单中已下载的条目默认不勾选（后端 skip_completed 同语义）。</div>
        </div>
        <div class="s-control"><NSwitch v-model:value="session.skipCompleted" size="small" aria-label="批量跳过已完成" /></div>
      </div>
    </div>

    <!-- 网络 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="globe" :size="14" />网络</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">代理模式 <NTag size="small" :bordered="false" :type="sourceTag('proxy').type">{{ sourceTag('proxy').text }}</NTag></div>
          <div class="s-desc">直连 / 系统代理 / 自定义 URL。下次启动生效。</div>
        </div>
        <div class="s-control">
          <NRadioGroup v-model:value="proxyMode" size="small" aria-label="代理模式">
            <NRadio value="none">直连</NRadio>
            <NRadio value="system">系统代理</NRadio>
            <NRadio value="custom">自定义</NRadio>
          </NRadioGroup>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">自定义代理地址</div>
          <div class="s-desc">例：http://127.0.0.1:7890 或 socks5://host:port（仅自定义模式生效）。</div>
        </div>
        <div class="s-control s-control-row">
          <NInput
            v-model:value="proxyUrlDraft"
            size="small"
            :disabled="proxyMode !== 'custom'"
            placeholder="http://host:port"
            class="s-input"
            aria-label="自定义代理地址"
            @change="commitProxyUrl"
          />
          <NButton size="small" quaternary :disabled="configState.rows.proxy?.source !== 'file'" @click="setConfig('proxy', null)">重置</NButton>
        </div>
      </div>
    </div>

    <!-- 画质偏好（全局默认） -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="film" :size="14" />画质偏好（全局默认）</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">默认画质 <NTag size="small" :bordered="false" :type="sourceTag('qn').type">{{ sourceTag('qn').text }}</NTag></div>
          <div class="s-desc">自动 = 最高可用；下载页手选偏好仅覆盖本次入队。下次启动生效。</div>
        </div>
        <div class="s-control s-control-row">
          <NSelect v-model:value="qnModel" size="small" :options="qnOptions" class="s-select" aria-label="默认画质" @update:show="(v: boolean) => setOverlay('s-qn', v)" />
          <NButton size="small" quaternary :disabled="configState.rows.qn?.source !== 'file'" @click="setConfig('qn', null)">重置</NButton>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">默认编码 <NTag size="small" :bordered="false" :type="sourceTag('codec').type">{{ sourceTag('codec').text }}</NTag></div>
          <div class="s-desc">auto = AV1 &gt; HEVC &gt; AVC。</div>
        </div>
        <div class="s-control s-control-row">
          <NSelect
            :value="(configState.rows.codec?.value as string) ?? 'auto'"
            size="small" :options="CODEC_OPTIONS" class="s-select" aria-label="默认编码"
            @update:value="(v: string) => setConfig('codec', v)"
            @update:show="(v: boolean) => setOverlay('s-codec', v)"
          />
          <NButton size="small" quaternary :disabled="configState.rows.codec?.source !== 'file'" @click="setConfig('codec', null)">重置</NButton>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">默认音质 <NTag size="small" :bordered="false" :type="sourceTag('audio').type">{{ sourceTag('audio').text }}</NTag></div>
          <div class="s-desc">auto = Hi-Res &gt; 杜比 &gt; 常规最高。</div>
        </div>
        <div class="s-control s-control-row">
          <NSelect
            :value="(configState.rows.audio?.value as string) ?? 'auto'"
            size="small" :options="AUDIO_OPTIONS" class="s-select" aria-label="默认音质"
            @update:value="(v: string) => setConfig('audio', v)"
            @update:show="(v: boolean) => setOverlay('s-audio', v)"
          />
          <NButton size="small" quaternary :disabled="configState.rows.audio?.source !== 'file'" @click="setConfig('audio', null)">重置</NButton>
        </div>
      </div>
    </div>

    <!-- 凭证与登录 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="shield" :size="14" />凭证与登录</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">凭证存储后端 <NTag size="small" :bordered="false" :type="sourceTag('vault').type">{{ sourceTag('vault').text }}</NTag></div>
          <div class="s-desc">file = 本地加密文件；keyring = 系统钥匙串。下次启动生效。</div>
        </div>
        <div class="s-control s-control-row">
          <NSelect
            :value="(configState.rows.vault?.value as string) ?? 'file'"
            size="small" :options="credentialOptions" class="s-select" aria-label="凭证存储后端"
            @update:value="(v: string) => setConfig('vault', v)"
            @update:show="(v: boolean) => setOverlay('s-cred', v)"
          />
          <NButton size="small" quaternary :disabled="configState.rows.vault?.source !== 'file'" @click="setConfig('vault', null)">重置</NButton>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">登录状态</div>
          <div class="s-desc">{{ account.loggedIn ? `UID ${account.mid ?? "—"}` : "匿名可用；登录解锁更高清晰度与个人列表。" }}</div>
        </div>
        <div class="s-control s-control-row">
          <NTag v-if="account.loggedIn" size="small" type="success" :bordered="false">{{ account.uname }}</NTag>
          <NButton v-if="account.loggedIn" size="small" quaternary @click="refreshCredentials">刷新凭证</NButton>
          <NButton v-if="account.loggedIn" size="small" quaternary @click="logout">退出登录</NButton>
          <NButton v-if="!account.loggedIn" size="small" type="primary" secondary @click="loginOpen = true">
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
          <div class="s-title">ffmpeg 路径 <NTag size="small" :bordered="false" :type="sourceTag('ffmpeg_path').type">{{ sourceTag('ffmpeg_path').text }}</NTag></div>
          <div class="s-desc">合并音视频必需；留空自动探测（bundled → 系统 PATH）。自定义路径须为存在的文件，下次启动生效。</div>
          <code class="s-path">{{ configState.rows.ffmpeg_path?.display ?? "自动探测（bundled → 系统 PATH）" }}</code>
        </div>
        <div class="s-control s-control-row">
          <NInput
            v-model:value="ffmpegDraft"
            size="small"
            placeholder="C:\ffmpeg\bin\ffmpeg.exe"
            class="s-input"
            aria-label="ffmpeg 自定义路径"
            @change="commitFfmpeg"
          />
          <NButton size="small" quaternary :disabled="configState.rows.ffmpeg_path?.source !== 'file'" @click="setConfig('ffmpeg_path', null)">恢复自动</NButton>
        </div>
      </div>
    </div>

    <!-- 外观 -->
    <div class="card s-group">
      <h2 class="s-group-title"><Icon name="palette" :size="14" />外观</h2>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">主题</div>
          <div class="s-desc">浅色 / 深色 / 跟随系统；与状态栏切换器同一状态（本地记忆，后端 prefs 持久化后置）。</div>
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
          <div class="s-desc">Rust B 站下载器 · Tauri 2 + Vue 3 + Naive UI · {{ isTauri ? "真 IPC（ui-logic 权威投影）" : "浏览器演示（夹具降级）" }}。</div>
        </div>
        <div class="s-control"><NTag size="small" :bordered="false" class="tabular">v0.1.0</NTag></div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">数据目录</div>
          <div class="s-desc">任务库 / 凭证 / config.json 所在根目录。</div>
          <code class="s-path">{{ configState.path?.data_dir ?? "（读取中…）" }}</code>
          <code class="s-path">{{ configState.path?.config_path ?? "" }}</code>
        </div>
        <div class="s-control">
          <NButton size="small" quaternary @click="openPath(configState.path?.data_dir ?? '')">打开数据目录</NButton>
        </div>
      </div>
      <div class="s-row">
        <div class="s-info">
          <div class="s-title">设计令牌</div>
          <div class="s-desc">resources/theme.json + motion.json 单一源，构建期生成 CSS 变量与 TS。</div>
        </div>
        <div class="s-control"><NTag size="small" type="info" :bordered="false">B 站蓝 · 浅深双主题</NTag></div>
      </div>
    </div>

    <p v-if="configState.error" class="field-error" role="alert">{{ configState.error }}</p>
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
  color: var(--accent-ink);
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
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  font-weight: 500;
  color: var(--ink);
}

.s-desc {
  margin-top: 2px;
  font-size: 11px;
  color: var(--ink-2);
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
  color: var(--accent-ink);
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
  width: 190px;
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
  color: var(--accent-ink);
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
