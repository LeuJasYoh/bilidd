<script setup lang="ts">
// 下载页：链接输入（Enter 解析 IME 安全）→ 解析预览卡（真实档位单选/音轨/目录/命名实时预览）
// → 确认入队；列表链接 → 批量清单（逐行画质覆盖 + 全局类型/编码/音质 + 解析失败显式清单）
// → 批量选项 → 确认模态 → 入队跳任务页。重复下载 ask/skip/continue；已下载档位置灰。
import { computed, h, onMounted, ref } from "vue";
import {
  NAlert,
  NButton,
  NDataTable,
  NInput,
  NInputNumber,
  NPopover,
  NRadio,
  NRadioGroup,
  NSelect,
  NSwitch,
  NTag,
  NTooltip,
  type DataTableColumns,
  type DataTableRowKey,
} from "naive-ui";
import ConfirmModal from "../components/ConfirmModal.vue";
import CoverPlaceholder from "../components/CoverPlaceholder.vue";
import Icon from "../components/Icon.vue";
import {
  batchCounts,
  batchDir,
  batchFilenamePreview,
  currentTier,
  dl,
  enqueueBatch,
  enqueueSingle,
  filenamePreview,
  partOptions,
  recheckDownloaded,
  resolve,
  samples,
  selectedTier,
  tierDisabled,
  tierOptions,
  tierTag,
} from "../stores/download";
import { presetDirs, settings } from "../stores/settings";
import { findDuplicate, isTierDownloaded, type Task } from "../stores/tasks";
import { pushToast } from "../stores/toast";
import { setOverlay } from "../stores/ui";
import { formatBytes, formatDuration } from "../utils/format";
import type { BatchItem } from "../fixtures/resolve";

// ---------- 输入（IME 安全 Enter） ----------

function onKeydown(e: KeyboardEvent): void {
  if (e.key !== "Enter" || e.shiftKey) return;
  e.preventDefault();
  // IME 组合中的回车是选词，不是提交（Web#5：isComposing || keyCode===229）。
  if (e.isComposing || e.keyCode === 229) return;
  void resolve();
}

function fillSample(text: string): void {
  dl.input = text;
  void resolve();
}

// ---------- 重复下载 ask/skip/continue ----------

const dupShow = ref(false);
const dupTask = ref<Task | null>(null);

function tryEnqueue(): void {
  const r = enqueueSingle(false);
  if (r === "duplicate" && dl.single) {
    dupTask.value = findDuplicate(dl.single.bvid) ?? null;
    dupShow.value = true;
  }
}

// ---------- 批量清单表（NDataTable：逐条勾选 + 逐行画质覆盖） ----------

const batchColumns = computed<DataTableColumns<BatchItem>>(() => [
  {
    type: "selection",
    disabled: (r) => !r.supported || (r.downloaded && settings.skipCompleted),
  },
  {
    title: "#",
    key: "index",
    width: 44,
    render: (r) => h("span", { class: "tabular bi-index" }, String(r.index)),
  },
  {
    title: "标题",
    key: "title",
    minWidth: 200,
    render: (r) =>
      h("div", { class: "bi-title" }, [
        h("div", { class: "bi-name", title: r.title }, r.title),
        h("div", { class: "bi-sub" }, `${r.up} · ${formatDuration(r.duration)}`),
      ]),
  },
  {
    title: "状态",
    key: "state",
    width: 96,
    render: (r) => {
      if (r.supported) {
        return r.downloaded
          ? h(NTag, { size: "small", bordered: false }, () => "已下载")
          : h(NTag, { size: "small", type: "success", bordered: false }, () => "支持");
      }
      return h(NTooltip, { trigger: "hover" }, {
        trigger: () => h(NTag, { size: "small", type: "warning", bordered: false }, () => "不支持"),
        default: () => r.reason ?? "暂不支持",
      });
    },
  },
  {
    title: "画质（逐行覆盖）",
    key: "qn",
    width: 200,
    render: (r) =>
      r.supported
        ? h(NSelect, {
            value: dl.batchQn[r.id] ?? r.defaultQn,
            options: tierOptions(r),
            size: "small",
            consistentMenuWidth: false,
            "onUpdate:value": (v: number) => {
              dl.batchQn[r.id] = v;
            },
            "onUpdate:show": (v: boolean) => setOverlay(`bq-${r.id}`, v),
          })
        : h("span", { class: "bi-na" }, "—"),
  },
  {
    title: "大小",
    key: "bytes",
    width: 96,
    align: "right",
    render: (r) => h("span", { class: "tabular" }, r.supported ? formatBytes(currentTier(r).bytes) : "—"),
  },
]);

const batchConfirmShow = ref(false);

const typeOptions = [
  { label: "音视频合并", value: "merge" },
  { label: "仅视频", value: "video" },
  { label: "仅音频", value: "audio" },
];
const codecOptions = [
  { label: "自动（优先 HEVC）", value: "auto" },
  { label: "AVC (H.264)", value: "avc" },
  { label: "HEVC (H.265)", value: "hevc" },
  { label: "AV1", value: "av1" },
];
const audioOptions = [
  { label: "自动最高", value: "auto" },
  { label: "Hi-Res 无损", value: "hires" },
  { label: "320K", value: "320k" },
  { label: "128K", value: "128k" },
];

function openDir(): void {
  pushToast("info", "打开目录", "浏览器演示：需在桌面端调用系统打开");
}

// 演示直达：?demo=preview|batch|dup（截图/快速体验）。
onMounted(() => {
  const demo = new URLSearchParams(window.location.search).get("demo");
  if (demo === "preview") fillSample(samples[0].text);
  else if (demo === "dup") fillSample(samples[1].text);
  else if (demo === "batch") fillSample(samples[2].text);
});
</script>

<template>
  <section class="page download-page" aria-label="下载页">
    <header class="page-head">
      <div>
        <h1 class="page-title">下载</h1>
        <p class="page-sub">粘贴链接 → 解析预览 → 确认入队（匿名可用，登录解锁更高清晰度）</p>
      </div>
    </header>

    <!-- 链接输入 -->
    <div class="card input-card">
      <label class="field-label" for="dl-input">视频 / 合集链接</label>
      <div class="input-row">
        <NInput
          id="dl-input"
          v-model:value="dl.input"
          type="textarea"
          :autosize="{ minRows: 2, maxRows: 5 }"
          :disabled="dl.parsing"
          placeholder="粘贴 bilibili 视频、合集或收藏夹链接…&#10;支持多行批量；Enter 解析，Shift+Enter 换行"
          @keydown="onKeydown"
        />
        <NButton type="primary" class="parse-btn" :loading="dl.parsing" @click="resolve">
          <template #icon><Icon name="link" :size="15" /></template>
          解析
        </NButton>
      </div>
      <div class="sample-row">
        <span class="sample-label">试试示例：</span>
        <NButton v-for="s in samples" :key="s.label" quaternary size="tiny" class="sample-btn" @click="fillSample(s.text)">
          {{ s.label }}
        </NButton>
      </div>
      <p v-if="dl.error" class="field-error" role="alert">{{ dl.error }}</p>
    </div>

    <!-- 空态提示（未解析时给可执行信息，不随机拉热门） -->
    <div v-if="dl.mode === 'none' && !dl.parsing" class="card hint-card">
      <p class="hint-title"><Icon name="info" :size="14" />支持的链接类型</p>
      <ul class="hint-list">
        <li>单视频：<code>https://www.bilibili.com/video/BV…</code>（含多 P）</li>
        <li>合集 / 收藏夹 / 稍后再看列表 → 批量清单预览</li>
        <li>多行链接 → 自动识别为批量</li>
        <li>b23.tv 短链（解析前归一化）</li>
      </ul>
      <p class="hint-note">只列出接口真实返回的档位；8K / HDR / 杜比视界会提示兼容性。</p>
    </div>

    <!-- 单视频预览卡 -->
    <div v-if="dl.mode === 'single' && dl.single" class="card preview-card">
      <div class="preview-head">
        <CoverPlaceholder :seed="dl.single.coverSeed" :duration="dl.single.duration" :w="160" :h="100" />
        <div class="preview-meta">
          <h2 class="preview-title">{{ dl.single.title }}</h2>
          <p class="preview-sub">
            <Icon name="user" :size="12" />{{ dl.single.up }}
            <span class="dot-sep">·</span>
            <Icon name="clock" :size="12" />{{ formatDuration(dl.single.duration) }}
            <span class="dot-sep">·</span>共 {{ dl.single.parts }} 个分P
          </p>
          <div class="preview-tags">
            <NTag size="small" type="info" :bordered="false">视频</NTag>
            <NTag size="small" :bordered="false">音频（自动最高）</NTag>
            <NTag v-if="dl.single.parts > 1" size="small" :bordered="false">多P</NTag>
          </div>
          <div v-if="dl.single.parts > 1" class="part-row">
            <span class="field-label">分P</span>
            <NSelect
              v-model:value="dl.selectedPart"
              size="small"
              :options="partOptions"
              class="part-select"
              aria-label="选择分P"
              @update:show="(v: boolean) => setOverlay('part', v)"
            />
          </div>
        </div>
      </div>

      <div class="section-label">画质<span class="section-note">仅列出真实可用档位 · 默认取可用最高档</span></div>
      <NRadioGroup v-model:value="dl.selectedQn" class="quality-list" aria-label="选择画质">
        <NRadio
          v-for="t in dl.single.tiers"
          :key="t.qn"
          :value="t.qn"
          :disabled="tierDisabled(dl.single.bvid, t)"
          class="quality-radio"
        >
          <div class="quality-card">
            <span class="quality-name">
              {{ t.name }}
              <NTag v-if="t.warn" size="small" type="warning" :bordered="false">{{ t.warn }}</NTag>
              <NTag v-if="tierTag(dl.single.bvid, t)" size="small" :bordered="false" :type="isTierDownloaded(dl.single.bvid, t.qn) ? 'success' : 'default'">
                {{ tierTag(dl.single.bvid, t) }}
              </NTag>
            </span>
            <span class="quality-meta tabular">{{ t.codec }} · 约 {{ formatBytes(t.bytes) }}</span>
          </div>
        </NRadio>
      </NRadioGroup>
      <p class="audio-note"><Icon name="info" :size="12" />音轨：自动选择最高音质（Hi-Res 无损优先），无需单独选择。</p>

      <!-- 目录卡 + 命名模板实时预览 -->
      <div class="dir-card">
        <div class="dir-main">
          <span class="dir-icon"><Icon name="folder" :size="18" /></span>
          <div class="dir-text">
            <div class="field-label">保存到</div>
            <div class="dir-path" :title="settings.outDir">{{ settings.outDir }}</div>
          </div>
          <div class="dir-actions">
            <NPopover trigger="click" placement="bottom-end" @update:show="(v: boolean) => setOverlay('dir', v)">
              <template #trigger>
                <NButton size="small" quaternary>更改</NButton>
              </template>
              <div class="dir-pop">
                <p class="dir-pop-title">选择保存目录（演示预设）</p>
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
                <p class="dir-pop-note">真实项目使用系统目录对话框（pick_dir）。</p>
              </div>
            </NPopover>
            <NButton size="small" quaternary @click="openDir">打开</NButton>
          </div>
        </div>
        <div class="filename-row">
          <span class="field-label">预计文件名</span>
          <code class="filename-preview">{{ filenamePreview }}</code>
        </div>
        <div class="template-row">
          <span class="field-label">命名模板</span>
          <NInput v-model:value="settings.nameTemplate" size="small" class="template-input" aria-label="命名模板" />
          <span class="template-hint">可用变量：{title} {up} {qn} {bv} {p} {date}</span>
        </div>
      </div>

      <div class="preview-footer">
        <span v-if="selectedTier" class="estimate tabular">预计 {{ formatBytes(selectedTier.bytes) }} · {{ selectedTier.codec }} · 音轨自动最高</span>
        <NButton type="primary" :disabled="!selectedTier" @click="tryEnqueue">
          <template #icon><Icon name="download" :size="15" /></template>
          入队下载
        </NButton>
      </div>
    </div>

    <!-- 批量清单预览 -->
    <div v-if="dl.mode === 'batch' && dl.batch" class="card batch-card">
      <div class="batch-head">
        <div>
          <h2 class="preview-title">{{ dl.batch.listTitle }}</h2>
          <p class="preview-sub tabular">
            支持 {{ batchCounts.supported }} · 不支持 {{ batchCounts.unsupported }} · 解析失败 {{ batchCounts.failed }}
          </p>
        </div>
        <NTag size="small" type="info" :bordered="false">批量清单</NTag>
      </div>

      <NDataTable
        :columns="batchColumns"
        :data="dl.batch.items"
        :row-key="(r: BatchItem) => r.id"
        :checked-row-keys="dl.batchChecked"
        :max-height="360"
        size="small"
        :bordered="true"
        :single-line="false"
        class="batch-table"
        @update:checked-row-keys="(keys: DataTableRowKey[]) => (dl.batchChecked = keys as string[])"
      />

      <!-- 解析失败显式清单（不只 toast） -->
      <NAlert v-if="dl.batch.failures.length > 0" type="error" :bordered="false" class="fail-alert">
        <template #header>以下 {{ dl.batch.failures.length }} 项解析失败（不会入队）</template>
        <ul class="fail-list">
          <li v-for="f in dl.batch.failures" :key="f.index">
            <span class="tabular">第 {{ f.index }} 项</span>「{{ f.title }}」：{{ f.reason }}
          </li>
        </ul>
      </NAlert>

      <!-- 全局选项：只放类型/编码/音质（bilidowndown 优点） -->
      <div class="global-options">
        <div class="opt">
          <span class="field-label">下载类型</span>
          <NSelect v-model:value="settings.batchType" size="small" :options="typeOptions" @update:show="(v: boolean) => setOverlay('g-type', v)" />
        </div>
        <div class="opt">
          <span class="field-label">编码</span>
          <NSelect v-model:value="settings.batchCodec" size="small" :options="codecOptions" @update:show="(v: boolean) => setOverlay('g-codec', v)" />
        </div>
        <div class="opt">
          <span class="field-label">音质</span>
          <NSelect v-model:value="settings.batchAudio" size="small" :options="audioOptions" @update:show="(v: boolean) => setOverlay('g-audio', v)" />
        </div>
      </div>

      <!-- 批量选项：并发/命名/分层/跳过已完成 -->
      <div class="batch-options">
        <div class="opt opt-narrow">
          <span class="field-label">并发</span>
          <NInputNumber v-model:value="settings.concurrency" size="small" :min="1" :max="5" />
        </div>
        <div class="opt opt-wide">
          <span class="field-label">命名模板</span>
          <NInput v-model:value="settings.nameTemplate" size="small" />
        </div>
        <div class="opt opt-switch">
          <span class="field-label">按列表建子目录</span>
          <NSwitch v-model:value="settings.listSubdir" size="small" />
        </div>
        <div class="opt opt-switch">
          <span class="field-label">跳过已完成</span>
          <NSwitch v-model:value="settings.skipCompleted" size="small" @update:value="recheckDownloaded" />
        </div>
      </div>
      <div class="batch-preview-rows">
        <p class="filename-row"><span class="field-label">命名预览</span><code class="filename-preview">{{ batchFilenamePreview }}</code></p>
        <p class="filename-row"><span class="field-label">保存目录</span><code class="filename-preview">{{ batchDir() }}</code></p>
      </div>

      <div class="preview-footer">
        <span class="estimate tabular">已选 {{ batchCounts.checked }} 项 · 预计 {{ formatBytes(batchCounts.totalBytes) }}</span>
        <NButton type="primary" :disabled="batchCounts.checked === 0" @click="batchConfirmShow = true">
          <template #icon><Icon name="download" :size="15" /></template>
          批量入队
        </NButton>
      </div>
    </div>

    <!-- 批量确认（确认才入队，stanzhai issue 44） -->
    <ConfirmModal
      v-model:show="batchConfirmShow"
      overlay-key="batch-confirm"
      title="确认批量入队"
      :body="`将入队 ${batchCounts.checked} 个视频，预计 ${formatBytes(batchCounts.totalBytes)}。`"
      :hint="`保存到 ${batchDir()} · 并发 ${settings.concurrency}${batchCounts.skipped > 0 ? ` · 跳过 ${batchCounts.skipped} 个已完成` : ''}`"
      confirm-text="确认入队"
      cancel-text="再想想"
      :danger="false"
      @confirm="enqueueBatch"
    />

    <!-- 重复下载 ask/skip/continue -->
    <ConfirmModal
      v-model:show="dupShow"
      overlay-key="duplicate"
      title="重复下载"
      :body="`「${dl.single?.title ?? ''}」已在任务列表中${dupTask ? `（${dupTask.status === 'completed' ? '已完成' : '进行中'}）` : ''}。要继续加入一个新任务吗？`"
      hint="也可在设置中把重复策略改为「跳过」或「继续」。"
      confirm-text="继续下载"
      cancel-text="跳过"
      :danger="false"
      @confirm="enqueueSingle(true)"
    />
  </section>
</template>

<style scoped>
.download-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  max-width: 920px;
}

.card {
  padding: 16px 20px;
  border-radius: 8px;
  background: var(--layer);
  box-shadow: inset 0 0 0 1px var(--stroke);
}

.input-row {
  display: flex;
  gap: 10px;
  align-items: flex-start;
}

.input-row :deep(.n-input) {
  flex: 1;
}

.parse-btn {
  flex: none;
  height: 34px;
}

.sample-row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 2px;
  margin-top: 8px;
}

.sample-label {
  font-size: 11.5px;
  color: var(--ink-3);
  margin-right: 4px;
}

.sample-btn {
  color: var(--accent);
}

.hint-card {
  background: var(--layer-strong);
}

.hint-title {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 0 0 8px;
  font-size: 12.5px;
  font-weight: 600;
  color: var(--ink-2);
}

.hint-list {
  margin: 0;
  padding-left: 20px;
  font-size: 12px;
  color: var(--ink-2);
  display: grid;
  gap: 4px;
}

.hint-list code {
  font-family: var(--font-mono);
  font-size: 11px;
  color: var(--ink-3);
}

.hint-note {
  margin: 10px 0 0;
  font-size: 11px;
  color: var(--ink-3);
}

.preview-head {
  display: flex;
  gap: 16px;
}

.preview-meta {
  flex: 1;
  min-width: 0;
}

.preview-title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
  color: var(--ink);
  line-height: 1.35;
}

.preview-sub {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 5px;
  margin: 6px 0 0;
  font-size: 11.5px;
  color: var(--ink-3);
}

.dot-sep {
  color: var(--ink-3);
}

.preview-tags {
  display: flex;
  gap: 6px;
  margin-top: 8px;
}

.part-row {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 10px;
}

.part-select {
  width: 300px;
}

.section-label {
  display: flex;
  align-items: baseline;
  gap: 8px;
  margin: 16px 0 8px;
  font-size: 12.5px;
  font-weight: 600;
  color: var(--ink);
}

.section-note {
  font-size: 11px;
  font-weight: 400;
  color: var(--ink-3);
}

.quality-list {
  display: grid;
  gap: 6px;
}

/* 档位单选卡（BiliDesk 54px 行式）：选中 accent 描边 + 浅底；禁用置灰。 */
.quality-radio {
  display: flex;
  align-items: center;
  width: 100%;
  padding: 9px 12px;
  border-radius: 6px;
  background: var(--control);
  box-shadow: inset 0 0 0 1px var(--stroke);
  transition:
    box-shadow var(--motion-t-med) var(--motion-ease-out),
    background-color var(--motion-t-med) var(--motion-ease-out);
}

.quality-radio:hover:not(.n-radio--disabled) {
  background: var(--control-hover);
}

.quality-radio.n-radio--checked {
  background: color-mix(in srgb, var(--accent) 7%, var(--control));
  box-shadow: inset 0 0 0 1.5px var(--accent);
}

.quality-radio.n-radio--disabled {
  opacity: 0.55;
}

.quality-radio :deep(.n-radio__label) {
  flex: 1;
  min-width: 0;
}

.quality-card {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.quality-name {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  font-weight: 500;
  color: var(--ink);
}

.quality-meta {
  flex: none;
  font-size: 11.5px;
  color: var(--ink-2);
}

.audio-note {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 10px 0 0;
  font-size: 11.5px;
  color: var(--ink-3);
}

.dir-card {
  margin-top: 14px;
  padding: 12px 14px;
  border-radius: 8px;
  background: var(--layer-strong);
  box-shadow: inset 0 0 0 1px var(--stroke);
  display: grid;
  gap: 10px;
}

.dir-main {
  display: flex;
  align-items: center;
  gap: 10px;
}

.dir-icon {
  display: grid;
  place-items: center;
  width: 34px;
  height: 34px;
  flex: none;
  border-radius: 8px;
  color: var(--accent);
  background: color-mix(in srgb, var(--accent) 10%, transparent);
}

.dir-text {
  flex: 1;
  min-width: 0;
}

.dir-path {
  font-family: var(--font-mono);
  font-size: 12px;
  color: var(--ink);
  overflow-wrap: anywhere;
}

.dir-actions {
  display: flex;
  gap: 4px;
  flex: none;
}

.dir-pop {
  display: grid;
  gap: 4px;
  min-width: 260px;
}

.dir-pop-title {
  margin: 0 0 4px;
  font-size: 12px;
  font-weight: 600;
  color: var(--ink-2);
}

.dir-option {
  justify-content: flex-start;
  font-family: var(--font-mono);
  font-size: 11.5px;
}

.dir-option.active {
  color: var(--accent);
}

.dir-pop-note {
  margin: 6px 0 0;
  font-size: 10.5px;
  color: var(--ink-3);
}

.filename-row {
  display: flex;
  align-items: baseline;
  gap: 10px;
  margin: 0;
}

.filename-preview {
  flex: 1;
  min-width: 0;
  font-family: var(--font-mono);
  font-size: 11.5px;
  color: var(--accent);
  overflow-wrap: anywhere;
}

.template-row {
  display: flex;
  align-items: center;
  gap: 10px;
}

.template-input {
  width: 280px;
}

.template-hint {
  font-size: 10.5px;
  color: var(--ink-3);
}

.preview-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-top: 14px;
}

.estimate {
  font-size: 12px;
  color: var(--ink-2);
}

.batch-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 12px;
}

.batch-table {
  margin-bottom: 12px;
}

.bi-index {
  color: var(--ink-3);
  font-size: 11.5px;
}

.bi-title {
  min-width: 0;
}

.bi-name {
  overflow: hidden;
  font-size: 12.5px;
  font-weight: 500;
  color: var(--ink);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.bi-sub {
  margin-top: 1px;
  font-size: 10.5px;
  color: var(--ink-3);
}

.bi-na {
  color: var(--ink-3);
}

.fail-alert {
  margin-bottom: 12px;
}

.fail-list {
  margin: 4px 0 0;
  padding-left: 18px;
  font-size: 12px;
  display: grid;
  gap: 2px;
}

.global-options {
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 12px;
  padding: 12px 0;
  border-top: 1px solid var(--stroke);
}

.opt {
  display: grid;
  gap: 5px;
}

.batch-options {
  display: grid;
  grid-template-columns: 90px 1fr auto auto;
  gap: 12px;
  align-items: end;
  padding: 12px 0;
  border-top: 1px solid var(--stroke);
}

.opt-switch {
  justify-items: start;
}

.batch-preview-rows {
  display: grid;
  gap: 6px;
  padding: 10px 12px;
  border-radius: 6px;
  background: var(--layer-strong);
  box-shadow: inset 0 0 0 1px var(--stroke);
}

@media (max-width: 860px) {
  .global-options {
    grid-template-columns: 1fr;
  }
  .batch-options {
    grid-template-columns: 1fr 1fr;
  }
  .preview-head {
    flex-direction: column;
  }
}

@media (forced-colors: active) {
  .card,
  .dir-card,
  .batch-preview-rows {
    border: 1px solid CanvasText;
  }
  .quality-radio.n-radio--checked {
    outline: 2px solid Highlight;
    outline-offset: -2px;
  }
}
</style>
