// IPC 契约类型（G3 后端 dto.rs / ui-logic 的 TS 镜像，字段一律 snake_case）。
// 纪律（R8/D2）：这些视图模型是后端权威投影——前端直渲 *_text 字符串，
// 排序/筛选/聚合/行序全部由后端计算；本文件只描述形状，不含任何业务逻辑。

// ---------- 基础枚举 ----------

/** 内核任务状态（contract::TaskStatus，serde 原样 PascalCase）。 */
export type TaskStatus =
  | "Queued"
  | "Parsing"
  | "Downloading"
  | "Paused"
  | "Merging"
  | "Completed"
  | "Failed";

/** 状态语义色角色（ui-logic::StatusTone，kebab-case；映射 --status-* 令牌）。 */
export type StatusTone = "queued" | "active" | "paused" | "merging" | "completed" | "failed";

/** 可排序列键（ui-logic::SortKey，kebab-case）。 */
export type SortKey =
  | "created-at"
  | "title"
  | "status"
  | "progress"
  | "size"
  | "speed"
  | "quality"
  | "container";

/** 命令错误（error.rs：kind = retry-block / re-resolve / fatal）。 */
export interface CommandError {
  kind: string;
  code: number;
  message: string;
}

// ---------- 任务 ----------

/** 任务表一行（ui-logic::TaskRow）：raw 值供交互判断，*_text 直接渲染。 */
export interface TaskRow {
  task_id: string;
  title: string;
  owner: string;
  bvid: string | null;
  status: TaskStatus;
  status_text: string;
  status_sub_text: string | null;
  tone: StatusTone;
  percent: number | null;
  percent_text: string;
  downloaded_bytes: number;
  downloaded_text: string;
  total_bytes: number | null;
  total_text: string;
  speed_bps: number | null;
  speed_text: string;
  qn: number;
  quality: string;
  container: string;
  /** unix 秒；本地日期时间交前端 Intl（设计 §2 明确分工）。 */
  created_at: number;
  finished_at: number | null;
  list_name: string | null;
  error: string | null;
  cover_url: string | null;
  /** 交付文件路径（进程内缓存；重启/未完成为 null）→ 「打开文件」按钮。 */
  path: string | null;
}

/** 行序（ui-logic::Order）。冻结调和在前端（交互态，D2）。 */
export interface Order {
  task_ids: string[];
}

/** 任务页总进度聚合（ui-logic::AggregateProgress，后端权威）。 */
export interface AggregateProgress {
  total: number;
  finished: number;
  running: number;
  failed: number;
  paused: number;
  queued: number;
  downloaded_bytes: number;
  total_bytes: number;
  percent: number;
  percent_text: string;
  downloaded_text: string;
  total_text: string;
  summary_text: string;
}

/** 行内进度视图（progress 事件 payload.view）。 */
export interface ProgressView {
  task_id: string;
  status: TaskStatus;
  percent: number | null;
  percent_text: string;
  downloaded_bytes: number;
  downloaded_text: string;
  total_bytes: number | null;
  total_text: string;
  speed_bps: number | null;
  speed_text: string;
}

/** 批量当前项（ui-logic::CurrentItem）。 */
export interface CurrentItem {
  index: number;
  title: string;
  percent: number | null;
  percent_text: string;
  downloaded_text: string;
  total_text: string;
  speed_text: string;
}

/** 批量总进度（ui-logic::BatchProgress）。 */
export interface BatchProgress {
  total: number;
  finished: number;
  running: number;
  succeeded: number;
  failed: number;
  skipped: number;
  unsupported: number;
  paused: number;
  cancelled: number;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number;
  percent_text: string;
  downloaded_text: string;
  total_text: string;
  current: CurrentItem | null;
  summary_text: string;
}

/** 筛选条件（ui-logic::Filter；空 statuses = 全部状态）。 */
export interface Filter {
  statuses: TaskStatus[];
  keyword: string;
}

/** 排序规格（ui-logic::SortSpec）。 */
export interface SortSpec {
  key: SortKey;
  descending: boolean;
}

/** tasks_list 返回。 */
export interface TasksListResult {
  rows: TaskRow[];
  order: Order;
  aggregate: AggregateProgress;
  completed: boolean;
}

/** tasks_clean 返回。 */
export interface CleanResult {
  removed: number;
  failed: { task_id: string; message: string }[];
  errors: string[];
}

// ---------- 事件 payload ----------

export interface UiProgressEvent {
  task_id: string;
  batch_id: string | null;
  seq: number;
  stage: "download" | "merge" | "re-resolve" | "completed" | "paused" | "cancelled" | "failed" | string;
  message: string;
  view: ProgressView;
  percent: number;
}

export interface UiBatchEvent {
  batch_id: string;
  kind: "item-started" | "item-progress" | "item-finished" | "summary" | string;
  index: number | null;
  title: string | null;
  task_id: string | null;
  outcome: string | null;
  error: string | null;
  list_name: string | null;
  progress: BatchProgress;
}

export interface TasksChangedEvent {
  reason: string;
  task_id: string | null;
  batch_id: string | null;
  message: string | null;
}

export interface LoginStatusView {
  logged_in: boolean;
  uname: string;
  mid: number | null;
}

export interface LoginEvent {
  source: string;
  status: LoginStatusView;
}

// ---------- 登录 ----------

export interface QrStartView {
  flow_id: string;
  qr_png_data_url: string;
  expires_in_seconds: number;
  poll_interval_ms: number;
}

export type QrPollState = "waiting-scan" | "waiting-confirmation" | "expired" | "success";

export interface QrPollView {
  state: QrPollState;
  status: LoginStatusView;
}

export interface RefreshView {
  state: "not-needed" | "refreshed" | "need-relogin" | string;
  message: string | null;
}

export interface ImportCredentialsView {
  imported: number;
  has_refresh_token: boolean;
}

// ---------- 解析 ----------

/** 一条可下载流（真实返回档位；不造不存在项）。 */
export interface FileOption {
  role: "video" | "audio" | string;
  qn: number;
  quality: string;
  codecid: number;
  codec: string;
  codecs: string;
  bandwidth_bps: number | null;
  size_bytes: number | null;
  size_text: string;
  estimated_bytes: number | null;
  estimated_text: string;
}

export interface PageOption {
  page: number;
  cid: number;
  title: string | null;
}

export interface ResolvePreview {
  input: string;
  kind: "video" | "bangumi" | "cheese" | "audio" | string;
  title: string;
  owner: string;
  cover_url: string | null;
  duration: number | null;
  duration_text: string;
  pubdate?: number | null;
  qn: number;
  quality: string;
  codecid: number;
  codec: string;
  audio_id: number;
  audio_name: string;
  is_drm: boolean;
  is_preview?: boolean;
  quality_hint: string | null;
  files: FileOption[];
  available_qns?: number[];
  available_codecs?: number[];
  available_audios?: number[];
  estimated_bytes: number | null;
  estimated_text: string;
  pages: PageOption[];
}

export interface ListItemView {
  index: number;
  kind: "video" | "bangumi" | "unsupported" | string;
  bvid: string | null;
  aid: number | null;
  ep_id: number | null;
  season_id: number | null;
  page?: number | null;
  title: string;
  owner: string;
  duration: number | null;
  duration_text: string;
  pubdate: number | null;
  date_text: string;
  unsupported_reason: string | null;
  input: string | null;
  supported: boolean;
}

export interface ResolveListView {
  input: string;
  title: string | null;
  total: number | null;
  items: ListItemView[];
  supported: number;
  unsupported: number;
  warnings: string[];
}

// ---------- 下载 ----------

/** 下载选项（单任务与批量共用；null/缺省 = 用全局配置/默认）。 */
export interface DownloadOptions {
  qn?: number | null;
  codec?: string | null;
  audio?: string | null;
  out_dir?: string | null;
  name_template?: string | null;
  concurrency?: number | null;
  skip_completed?: boolean | null;
  list_subdir?: boolean | null;
  owner_subdir?: boolean | null;
  audio_only?: boolean | null;
  allow_preview?: boolean | null;
}

export interface DownloadStarted {
  task_id: string;
  qn: number;
  quality: string;
  title: string;
  warning: string | null;
}

/** 批量回传列表（resolve_list 结果可原样带回；勾选后只传选中项）。 */
export interface ListPayload {
  title?: string | null;
  total?: number | null;
  items: ListItemView[];
  warnings?: string[];
}

export interface BatchStarted {
  batch_id: string;
  list_name: string | null;
  total: number;
}

// ---------- 命名预览 ----------

/** 命名上下文（与 driver::NameContext 同义；pubdate 为 unix 秒）。 */
export interface NamingContextView {
  title: string;
  owner: string;
  qn: number;
  pubdate: number | null;
  bvid: string | null;
  /** 真实入队才生成；预览传空串（空结果兜底「bilidd」）。 */
  task_id: string;
}

/** 命名模板预览请求（后端 driver::naming 同一套校验/渲染）。 */
export interface NamingPreviewRequest {
  template: string;
  ctx: NamingContextView;
}

/** 命名预览结果（已净化文件名主干，不含扩展名）。 */
export interface NamingPreviewView {
  stem: string;
}

// ---------- 控制（进程级全局语义） ----------

export type ControlScope =
  | { scope: "all" }
  | { scope: "task"; value: string }
  | { scope: "batch"; value: string };

export interface ControlResult {
  action: string;
  /** 内核实际生效范围（当前恒为 all：单进程共享 DownloadControl）。 */
  applied: string;
  scope: ControlScope;
  note: string | null;
}

// ---------- 配置 ----------

export interface ConfigRow {
  key: string;
  value: unknown;
  display: string;
  source: "file" | "default" | string;
}

export interface ConfigPathView {
  data_dir: string;
  config_path: string;
}

export interface PickDirView {
  path: string | null;
}
