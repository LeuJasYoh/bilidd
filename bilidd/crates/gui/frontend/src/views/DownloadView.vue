<script setup lang="ts">
// 下载页：链接输入（Enter 解析 IME 安全）→ resolve_preview 预览卡（真实档位 files/
// quality_hint/cover_url/estimated_text）→ 手选偏好（qn/codec/audio 经 opts 发送，G3c 生效）
// → 确认入队 download_start。列表链接 → resolve_list 清单（逐条勾选；v1 批量全局画质，
// 逐行覆盖后端未支持 → 禁用 + 提示）→ download_many_start（回传勾选条目避免重复解析）。
// 重复检测/已下载置灰用后端身份（identityRows）；多行链接本地组装清单走批量入队。
import { computed, h, onMounted, ref, toRef } from "vue";
import {
  NAlert, NButton, NDataTable, NInput, NInputNumber, NPopover, NSelect, NSwitch, NTag, NTooltip,
  type DataTableColumns, type DataTableRowKey,
} from "naive-ui";
import ConfirmModal from "../components/ConfirmModal.vue";
import CoverPlaceholder from "../components/CoverPlaceholder.vue";
import Icon from "../components/Icon.vue";
import { isTauri, whenBackendReady } from "../ipc/client";
import type { ListItemView, TaskRow } from "../ipc/types";
import {
  batchCounts, dl, enqueueBatch, enqueueSingle, expandMultiPage, findDuplicate,
  itemDownloaded, previewDownloaded, recheckDownloaded, resolve, samples,
} from "../stores/download";
import { openPath } from "../stores/tasks";
import { outDir, pickDirectory, presetDirs, session, setConfig } from "../stores/settings";
import { setOverlay } from "../stores/ui";
import { AUDIO_OPTIONS, CODEC_OPTIONS, QN_OPTIONS } from "../utils/status";
import { useNamingPreview, type NamingPreviewContext } from "../stores/naming";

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
const dupTask = ref<TaskRow | null>(null);

async function tryEnqueue(): Promise<void> {
  const r = await enqueueSingle(false);
  if (r === "duplicate") {
    dupTask.value = findDuplicate() ?? null;
    dupShow.value = true;
  }
}

// ---------- 手选偏好（本次入队 opts） ----------

const qnOptions = [{ value: "auto", label: "自动" }, ...QN_OPTIONS.map((q) => ({ value: String(q.value), label: q.label }))];

/** 单视频预览时按该视频真实可用画质/编码动态禁用不存在的档位。 */
const singleQnOptions = computed(() => {
  const avail = dl.preview?.available_qns;
  if (!avail || avail.length === 0) return qnOptions;
  return [
    { value: "auto", label: "自动" },
    ...QN_OPTIONS.map((q) => ({
      value: String(q.value),
      label: avail.includes(q.value) ? q.label : `${q.label}（不可用）`,
      disabled: !avail.includes(q.value),
    })),
  ];
});

const singleCodecOptions = computed(() => {
  const avail = dl.preview?.available_codecs;
  if (!avail || avail.length === 0) return CODEC_OPTIONS;
  const codecidMap: Record<string, number> = { avc: 7, hevc: 12, av1: 13 };
  return CODEC_OPTIONS.map((opt) => {
    const cid = codecidMap[opt.value];
    if (cid == null) return opt;
    const ok = avail.includes(cid);
    return { ...opt, label: ok ? opt.label : `${opt.label}（不可用）`, disabled: !ok };
  });
});

const singleAudioOptions = computed(() => {
  const avail = dl.preview?.available_audios;
  if (!avail || avail.length === 0) return AUDIO_OPTIONS;
  return AUDIO_OPTIONS.map((opt) => {
    if (opt.value === "hires" && !avail.includes(30251)) {
      return { ...opt, label: `${opt.label}（不可用）`, disabled: true };
    }
    if (opt.value === "dolby" && !avail.includes(30250)) {
      return { ...opt, label: `${opt.label}（不可用）`, disabled: true };
    }
    return opt;
  });
});

const previewBlocked = computed(() => Boolean(dl.preview?.is_preview && !dl.allowPreview));

const prefQnModel = computed<string>({
  get: () => (dl.prefQn == null ? "auto" : String(dl.prefQn)),
  set: (v) => { dl.prefQn = v === "auto" ? null : Number(v); },
});

const kindLabel = computed(() => {
  const kind = dl.preview?.kind;
  return kind === "bangumi" ? "番剧" : kind === "cheese" ? "课程" : kind === "audio" ? "音频" : "视频";
});

// ---------- 命名模板真预览（后端 naming_preview：driver::naming 同一套校验/渲染） ----------

function bvOf(text: string): string | null {
  return /BV[0-9A-Za-z]+/.exec(text)?.[0] ?? null;
}

/** 预览上下文：单视频用解析结果；批量用第一个勾选/支持项（任务 id 真实入队才生成）。 */
const namingContext = computed<NamingPreviewContext | null>(() => {
  const p = dl.preview;
  if (p) {
    return {
      title: p.title,
      owner: p.owner,
      qn: dl.prefQn ?? p.qn,
      pubdate: p.pubdate ?? null,
      bvid: bvOf(p.input),
      task_id: "",
    };
  }
  const list = dl.list;
  if (!list) return null;
  const item =
    list.items.find((it) => dl.checked.includes(it.index) && it.supported) ??
    list.items.find((it) => it.supported);
  if (!item) return null;
  return {
    title: item.title,
    owner: item.owner,
    qn: dl.prefQn ?? 80,
    pubdate: item.pubdate,
    bvid: item.bvid,
    task_id: "",
  };
});

const nameTemplate = toRef(session, "nameTemplate");
const { stem: namingStem, error: namingError } = useNamingPreview(
  nameTemplate,
  () => namingContext.value,
);
/** 扩展名由 mux 容器决策；预览展示常见 mp4 后缀 + 主干（后端权威渲染）。 */
const namingFileName = computed(() => (namingStem.value ? `${namingStem.value}.mp4` : ""));

// ---------- 目录（真 IPC pick_dir / 演示预设 popover） ----------

async function changeDir(): Promise<void> {
  const path = await pickDirectory();
  if (path) await setConfig("output_dir", path);
}

function openDir(): void {
  void openPath(outDir.value);
}

// ---------- 批量清单表（逐条勾选；逐行画质禁用 = 后端 v1 仅全局偏好） ----------

const batchColumns = computed<DataTableColumns<ListItemView>>(() => [
  {
    type: "selection",
    disabled: (r) => !r.supported || (itemDownloaded(r) && session.skipCompleted),
  },
  {
    title: "#",
    key: "index",
    width: 44,
    render: (r) => h("span", { class: "tabular bi-index" }, String(r.index + 1)),
  },
  {
    title: "标题",
    key: "title",
    minWidth: 200,
    render: (r) =>
      h("div", { class: "bi-title" }, [
        h("div", { class: "bi-name", title: r.title }, r.title),
        h("div", { class: "bi-sub" }, [r.owner, r.duration_text, r.date_text].filter(Boolean).join(" · ")),
      ]),
  },
  {
    title: "状态",
    key: "state",
    width: 96,
    render: (r) => {
      if (r.supported) {
        return itemDownloaded(r)
          ? h(NTag, { size: "small", bordered: false }, () => "已下载")
          : h(NTag, { size: "small", type: "success", bordered: false }, () => "支持");
      }
      return h(NTooltip, { trigger: "hover" }, {
        trigger: () => h(NTag, { size: "small", type: "warning", bordered: false }, () => "不支持"),
        default: () => r.unsupported_reason ?? "暂不支持",
      });
    },
  },
  {
    title: "画质",
    key: "qn",
    width: 190,
    render: (r) =>
      r.supported
        ? h(NTooltip, { trigger: "hover" }, {
            trigger: () =>
              h(NSelect, {
                value: prefQnModel.value,
                options: qnOptions,
                size: "small",
                disabled: true,
                consistentMenuWidth: false,
              }),
            default: () => "批量统一画质，见下方选项",
          })
        : h("span", { class: "bi-na" }, "—"),
  },
  {
    title: "发布",
    key: "date",
    width: 100,
    render: (r) => h("span", { class: "tabular bi-date" }, r.date_text || "—"),
  },
]);

const batchConfirmShow = ref(false);

const batchConfirmBody = computed(() => {
  const title = dl.list?.title ? `（${dl.list.title}）` : "";
  return `${batchCounts.value.checked} 个视频${title}`;
});
const batchConfirmHint = computed(() => {
  const skipped = batchCounts.value.skipped > 0 ? ` · 跳过 ${batchCounts.value.skipped} 个已完成` : "";
  return `保存到 ${outDir.value} · 并发 ${session.concurrency}${skipped}`;
});
const dupBody = computed(() => {
  const state = dupTask.value ? `（${dupTask.value.status_text}）` : "";
  return `「${dl.preview?.title ?? ""}」已有下载任务${state}`;
});

// 演示直达：?demo=preview|batch|dup（截图/快速体验，仅浏览器降级）。
// 等 mock 后端安装完成再解析（视图 onMounted 早于 App 的后端安装）。
onMounted(async () => {
  if (isTauri) return;
  const demo = new URLSearchParams(window.location.search).get("demo");
  if (!demo) return;
  await whenBackendReady();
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
      </div>
    </header>

    <!-- 链接输入 -->
    <div class="card input-card">
      <div class="input-row">
        <NInput
          id="dl-input"
          v-model:value="dl.input"
          aria-label="视频链接"
          type="textarea"
          :autosize="{ minRows: 1, maxRows: 5 }"
          :disabled="dl.parsing"
          placeholder="粘贴视频链接或 BV 号，多行即批量"
          @keydown="onKeydown"
        />
        <NButton type="primary" class="parse-btn" :loading="dl.parsing" @click="resolve">
          <template #icon><Icon name="link" :size="15" /></template>
          解析
        </NButton>
      </div>
      <div v-if="!isTauri" class="sample-row">
        <span class="sample-label">示例：</span>
        <NButton v-for="s in samples" :key="s.label" quaternary size="tiny" class="sample-btn" @click="fillSample(s.text)">
          {{ s.label }}
        </NButton>
      </div>
      <p v-if="dl.error" class="field-error" role="alert">{{ dl.error }}</p>
    </div>

    <!-- 单视频预览卡（resolve_preview 权威投影） -->
    <div v-if="dl.mode === 'single' && dl.preview" class="card preview-card">
      <div class="preview-head">
        <CoverPlaceholder
          :seed="dl.preview.input"
          :src="dl.preview.cover_url"
          :duration-text="dl.preview.duration_text"
          :w="160"
          :h="100"
        />
        <div class="preview-meta">
          <h2 class="preview-title">{{ dl.preview.title }}</h2>
          <p class="preview-sub">
            <Icon name="user" :size="12" />{{ dl.preview.owner }}
            <span class="dot-sep">·</span>
            <Icon name="clock" :size="12" />{{ dl.preview.duration_text }}
          </p>
          <div class="preview-tags">
            <NTag size="small" type="info" :bordered="false">{{ kindLabel }}</NTag>
            <NTag size="small" :bordered="false">音轨：{{ dl.preview.audio_name }}</NTag>
            <NTag v-if="dl.preview.pages && dl.preview.pages.length > 1" size="small" type="info" :bordered="false">共 {{ dl.preview.pages.length }} P</NTag>
            <NTag v-if="dl.preview.is_preview" size="small" type="warning" :bordered="false">试看片段</NTag>
            <NTag v-if="previewDownloaded" size="small" type="success" :bordered="false">已下载</NTag>
            <NButton
              v-if="dl.preview.pages && dl.preview.pages.length > 1"
              size="tiny"
              secondary
              type="primary"
              :loading="dl.parsing"
              @click="expandMultiPage"
            >
              展开全部分 P 批量下载
            </NButton>
          </div>
        </div>
      </div>

      <NAlert v-if="dl.preview.is_drm" type="error" :bordered="false" class="drm-alert">
        DRM 内容，不支持下载
      </NAlert>
      <NAlert v-else-if="dl.preview.is_preview" type="warning" :bordered="false" class="drm-alert">
        {{ dl.preview.quality_hint || "当前登录态仅可获取试看片段（需大会员或充电权限）" }}
      </NAlert>
      <NAlert v-else-if="dl.preview.quality_hint" type="warning" :bordered="false" class="drm-alert">
        {{ dl.preview.quality_hint }}
      </NAlert>

      <div class="section-label">解析档位</div>
      <div class="files-list">
        <div v-for="file in dl.preview.files" :key="file.role + file.qn" :class="['file-row', { 'file-row--video': file.role === 'video' }]">
          <NTag size="small" :bordered="false" :type="file.role === 'video' ? 'info' : 'default'">
            {{ file.role === "video" ? "视频" : "音频" }}
          </NTag>
          <span class="file-quality">{{ file.quality }}</span>
          <span class="file-codec">{{ file.codec }}<template v-if="file.codecs"> · {{ file.codecs }}</template></span>
          <span class="file-size tabular">{{ file.estimated_text }}</span>
        </div>
      </div>

      <div class="section-label">下载选项</div>
      <div class="pref-row">
        <div class="opt">
          <span class="field-label">画质</span>
          <NSelect v-model:value="prefQnModel" size="small" :options="singleQnOptions" :disabled="dl.audioOnly" aria-label="画质偏好" @update:show="(v: boolean) => setOverlay('pref-qn', v)" />
        </div>
        <div class="opt">
          <span class="field-label">编码</span>
          <NSelect v-model:value="dl.prefCodec" size="small" :options="singleCodecOptions" :disabled="dl.audioOnly" aria-label="编码偏好" @update:show="(v: boolean) => setOverlay('pref-codec', v)" />
        </div>
        <div class="opt">
          <span class="field-label">音质</span>
          <NSelect v-model:value="dl.prefAudio" size="small" :options="singleAudioOptions" aria-label="音质偏好" @update:show="(v: boolean) => setOverlay('pref-audio', v)" />
        </div>
        <div class="opt opt-switch">
          <span class="field-label">仅音频</span>
          <NSwitch v-model:value="dl.audioOnly" size="small" aria-label="仅下载音频" />
        </div>
        <div v-if="dl.preview.is_preview" class="opt opt-switch">
          <span class="field-label">仍下试看</span>
          <NSwitch v-model:value="dl.allowPreview" size="small" aria-label="仍下载试看片段" />
        </div>
      </div>

      <!-- 目录卡 + 命名模板 -->
      <div class="dir-card">
        <div class="dir-main">
          <span class="dir-icon"><Icon name="folder" :size="18" /></span>
          <div class="dir-text">
            <div class="field-label">保存到</div>
            <div class="dir-path" :title="outDir">{{ outDir || "默认目录" }}</div>
          </div>
          <div class="dir-actions">
            <NPopover v-if="!isTauri" trigger="click" placement="bottom-end" @update:show="(v: boolean) => setOverlay('dir', v)">
              <template #trigger>
                <NButton size="small" quaternary>更改</NButton>
              </template>
              <div class="dir-pop">
                <p class="dir-pop-title">选择目录</p>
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
            <NButton size="small" quaternary @click="openDir">打开</NButton>
          </div>
        </div>
        <div class="filename-row">
          <span class="field-label">文件名</span>
          <code class="filename-preview">{{ namingFileName || "—" }}</code>
        </div>
        <p v-if="namingError" class="field-error">{{ namingError }}</p>
        <div class="template-row">
          <span class="field-label">命名模板</span>
          <NInput v-model:value="session.nameTemplate" size="small" class="template-input" aria-label="命名模板" />
          <span class="template-hint">{title} {owner} {qn} {date} {bvid} {task_id}</span>
        </div>
      </div>

      <div class="preview-footer">
        <span class="estimate tabular">预计 {{ dl.preview.estimated_text }} · {{ dl.audioOnly ? "仅音频" : dl.preview.codec }} · 音轨 {{ dl.preview.audio_name }}</span>
        <NButton type="primary" :disabled="dl.preview.is_drm || previewBlocked" :loading="dl.enqueueing" @click="tryEnqueue">
          <template #icon><Icon name="download" :size="15" /></template>
          {{ dl.audioOnly ? "下载音频" : "开始下载" }}
        </NButton>
      </div>
    </div>

    <!-- 批量清单预览（resolve_list 权威投影） -->
    <div v-if="dl.mode === 'batch' && dl.list" class="card batch-card">
      <div class="batch-head">
        <div>
          <h2 class="preview-title">{{ dl.list.title ?? "批量清单" }}</h2>
          <p class="preview-sub tabular">
            {{ batchCounts.supported }} 项可下<template v-if="batchCounts.unsupported > 0"> · {{ batchCounts.unsupported }} 项不支持</template>
            <template v-if="dl.list.total != null && dl.list.total > dl.list.items.length"> · 共 {{ dl.list.total }} 项</template>
          </p>
        </div>
        <NTag size="small" type="info" :bordered="false">{{ dl.localList ? "多行链接" : "批量清单" }}</NTag>
      </div>

      <NAlert v-if="dl.list.warnings.length > 0" type="warning" :bordered="false" class="fail-alert">
        <template #header>解析警告（{{ dl.list.warnings.length }} 条）</template>
        <ul class="fail-list">
          <li v-for="(w, i) in dl.list.warnings" :key="i">{{ w }}</li>
        </ul>
      </NAlert>

      <NDataTable
        :columns="batchColumns"
        :data="dl.list.items"
        :row-key="(r: ListItemView) => r.index"
        :checked-row-keys="dl.checked"
        :max-height="360"
        size="small"
        :bordered="true"
        :single-line="false"
        class="batch-table"
        @update:checked-row-keys="(keys: DataTableRowKey[]) => (dl.checked = keys as number[])"
      />

      <!-- 全局偏好：v1 批量统一画质/编码/音质（逐行覆盖待后端支持） -->
      <div class="global-options">
        <div class="opt">
          <span class="field-label">画质</span>
          <NSelect v-model:value="prefQnModel" size="small" :options="qnOptions" aria-label="画质偏好" @update:show="(v: boolean) => setOverlay('g-qn', v)" />
        </div>
        <div class="opt">
          <span class="field-label">编码</span>
          <NSelect v-model:value="dl.prefCodec" size="small" :options="CODEC_OPTIONS" aria-label="编码偏好（全局）" @update:show="(v: boolean) => setOverlay('g-codec', v)" />
        </div>
        <div class="opt">
          <span class="field-label">音质</span>
          <NSelect v-model:value="dl.prefAudio" size="small" :options="AUDIO_OPTIONS" aria-label="音质偏好（全局）" @update:show="(v: boolean) => setOverlay('g-audio', v)" />
        </div>
        <div class="opt opt-switch">
          <span class="field-label">仅音频</span>
          <NSwitch v-model:value="dl.audioOnly" size="small" aria-label="仅下载音频（全局）" />
        </div>
      </div>

      <!-- 批量选项：并发/命名/分层/跳过已完成（随 opts 发送） -->
      <div class="batch-options">
        <div class="opt opt-narrow">
          <span class="field-label">并发</span>
          <NInputNumber v-model:value="session.concurrency" size="small" :min="1" :max="3" aria-label="并发">
            <template #add-icon><Icon name="plus" :size="12" /><span class="visually-hidden">增加</span></template>
            <template #minus-icon><Icon name="minus" :size="12" /><span class="visually-hidden">减少</span></template>
          </NInputNumber>
        </div>
        <div class="opt opt-wide">
          <span class="field-label">命名模板</span>
          <NInput v-model:value="session.nameTemplate" size="small" aria-label="命名模板" />
        </div>
        <div class="opt opt-switch">
          <span class="field-label">列表子目录</span>
          <NSwitch v-model:value="session.listSubdir" size="small" aria-label="列表子目录" />
        </div>
        <div class="opt opt-switch">
          <span class="field-label">UP 主子目录</span>
          <NSwitch v-model:value="session.ownerSubdir" size="small" aria-label="UP 主子目录" />
        </div>
        <div class="opt opt-switch">
          <span class="field-label">跳过已完成</span>
          <NSwitch v-model:value="session.skipCompleted" size="small" aria-label="跳过已完成" @update:value="recheckDownloaded" />
        </div>
      </div>
      <div class="batch-preview-rows">
        <p class="filename-row">
          <span class="field-label">命名预览</span>
          <code class="filename-preview">{{ namingFileName || "—" }}</code>
        </p>
        <p v-if="namingError" class="field-error">{{ namingError }}</p>
        <p class="filename-row"><span class="field-label">保存目录</span><code class="filename-preview">{{ outDir }}{{ session.listSubdir && dl.list.title ? "（列表子目录）" : "" }}</code></p>
      </div>

      <div class="preview-footer">
        <span class="estimate tabular">已选 {{ batchCounts.checked }} 项</span>
        <NButton type="primary" :disabled="batchCounts.checked === 0" :loading="dl.enqueueing" @click="batchConfirmShow = true">
          <template #icon><Icon name="download" :size="15" /></template>
          批量入队
        </NButton>
      </div>
    </div>

    <!-- 批量确认（确认才入队，stanzhai issue 44） -->
    <ConfirmModal
      v-model:show="batchConfirmShow"
      overlay-key="batch-confirm"
      title="批量下载"
      :body="batchConfirmBody"
      :hint="batchConfirmHint"
      confirm-text="开始下载"
      cancel-text="取消"
      :danger="false"
      @confirm="enqueueBatch"
    />

    <!-- 重复下载 ask/skip/continue（后端身份检测） -->
    <ConfirmModal
      v-model:show="dupShow"
      overlay-key="duplicate"
      title="重复下载"
      :body="dupBody"
      confirm-text="仍要下载"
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
  color: var(--ink-2);
  margin-right: 4px;
}

.sample-btn {
  color: var(--accent-ink);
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
  color: var(--ink-2);
}

.dot-sep {
  color: var(--ink-2);
}

.preview-tags {
  display: flex;
  gap: 6px;
  margin-top: 8px;
}

.drm-alert {
  margin-top: 12px;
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

/* 真实返回流（视频高亮 accent 描边；音频次级）。 */
.files-list {
  display: grid;
  gap: 6px;
}

.file-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 9px 12px;
  border-radius: 6px;
  background: var(--control);
  box-shadow: inset 0 0 0 1px var(--stroke);
}

.file-row--video {
  background: color-mix(in srgb, var(--accent) 7%, var(--control));
  box-shadow: inset 0 0 0 1.5px var(--accent);
}

.file-quality {
  font-size: 13px;
  font-weight: 500;
  color: var(--ink);
}

.file-codec {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  font-family: var(--font-mono);
  font-size: 11px;
  color: var(--ink-2);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.file-size {
  flex: none;
  font-size: 11.5px;
  color: var(--ink-2);
}

.pref-row {
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 12px;
}

.opt {
  display: grid;
  gap: 5px;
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
  color: var(--accent-ink);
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
  color: var(--accent-ink);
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
  color: var(--ink-2);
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
  color: var(--ink-2);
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
  color: var(--ink-2);
}

.bi-na {
  color: var(--ink-2);
}

.bi-date {
  font-size: 11px;
  color: var(--ink-2);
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

.batch-options {
  display: grid;
  grid-template-columns: 90px 1fr auto auto auto;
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
  .global-options,
  .pref-row {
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
  .file-row--video {
    outline: 2px solid Highlight;
    outline-offset: -2px;
  }
}
</style>
