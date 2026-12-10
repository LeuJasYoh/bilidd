//! IPC 契约的请求/响应 DTO（设计 §3；Tauri command 参数与事件 payload）。
//!
//! 约定：
//! - 命令参数与 DTO 字段一律 **snake_case**（命令宏用 rename_all = "snake_case"），
//!   与 ui-logic 的 serde 输出（TaskRow/Order/BatchProgress 等）保持一致；
//! - 数值同时给 raw 值与展示字符串（前端直渲字符串，排序/筛选用 raw 值）；
//! - 事件 payload 全部可序列化，前端 listen 后按字段渲染，不重新计算业务语义。

use serde::{Deserialize, Serialize};

use ui_logic::{AggregateProgress, BatchProgress, Order, ProgressView, TaskRow};

// ===========================================================================
// 登录
// ===========================================================================

/// 登录态（nav 结果；driver 门面不含头像/大会员字段，G4 预留扩展位）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginStatusView {
    /// 是否已登录。
    pub logged_in: bool,
    /// 用户名（未登录为空串）。
    pub uname: String,
    /// 用户 mid（未登录/未知为 None）。
    pub mid: Option<u64>,
}

/// 扫码流程启动结果（二维码由后端渲染成 PNG data URL）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrStartView {
    /// 流程 id（login_qr_poll 的入参；不再使用后可丢弃）。
    pub flow_id: String,
    /// PNG data URL（image/png;base64；前端 img src 直接可用）。
    pub qr_png_data_url: String,
    /// 二维码有效期（秒，B站 180）。
    pub expires_in_seconds: u64,
    /// 建议轮询间隔（毫秒，B站实测 2000）。
    pub poll_interval_ms: u64,
}

/// 扫码轮询状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QrPollState {
    /// 未扫码。
    WaitingScan,
    /// 已扫码待确认。
    WaitingConfirmation,
    /// 二维码过期（需重新 login_qr_start）。
    Expired,
    /// 登录成功（凭证已落盘）。
    Success,
}

/// 扫码轮询结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrPollView {
    /// 本次轮询状态。
    pub state: QrPollState,
    /// 登录态（成功时已 fetch nav；其余为未登录占位）。
    pub status: LoginStatusView,
}

/// 强制刷新结果（RefreshOutcome 的视图模型）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshView {
    /// not-needed / refreshed / need-relogin。
    pub state: String,
    /// 需要重登时的人话原因。
    pub message: Option<String>,
}

/// 凭证包导入请求（与 CLI bilidd import 的 JSON 同构）。
#[derive(Debug, Clone, Deserialize)]
pub struct ImportCredentialsRequest {
    /// cookie 名 → 值（.bilibili.com 域）。
    pub cookies: std::collections::BTreeMap<String, String>,
    /// 可选 refresh_token。
    pub refresh_token: Option<String>,
}

/// 凭证包导入结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCredentialsView {
    /// 导入的 cookie 数。
    pub imported: usize,
    /// 是否带 refresh_token。
    pub has_refresh_token: bool,
}

// ===========================================================================
// 解析
// ===========================================================================

/// 一条可下载流（真实返回档位；不造不存在项）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileOption {
    /// 流角色：video / audio。
    pub role: String,
    /// 画质 qn（视频）或音质 id（音频）。
    pub qn: u32,
    /// 画质展示名（音频为音质名）。
    pub quality: String,
    /// 编码 id（7=AVC / 12=HEVC / 13=AV1；音频 0）。
    pub codecid: u32,
    /// 编码展示名。
    pub codec: String,
    /// codecs 串（如 avc1.640032）。
    pub codecs: String,
    /// 带宽（bps）。
    pub bandwidth_bps: Option<u64>,
    /// 服务端给出的文件大小（通常 None，下载时探测）。
    pub size_bytes: Option<u64>,
    /// 大小人话（未知为「未知」）。
    pub size_text: String,
    /// 按时长 + 带宽估算的字节数（真实大小以探测为准）。
    pub estimated_bytes: Option<u64>,
    /// 估算大小人话。
    pub estimated_text: String,
}

/// 分P 预览（driver 门的 ResolvedMedia 不含分P 列表，首版留空；G4 可扩展）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageOption {
    /// 分P 序号（1 起）。
    pub page: u32,
    /// cid。
    pub cid: u64,
    /// 分P 标题。
    pub title: Option<String>,
}

/// 解析预览（下载页卡片；真实档位来自这次 resolve 的 FileSpec）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvePreview {
    /// 原始输入（链接/裸 ID）。
    pub input: String,
    /// 内容类型：video / bangumi / cheese / audio。
    pub kind: String,
    /// 标题。
    pub title: String,
    /// UP 主/出品方。
    pub owner: String,
    /// 封面 URL（可空）。
    pub cover_url: Option<String>,
    /// 时长（秒）。
    pub duration: Option<u64>,
    /// 时长人话（mm:ss / h:mm:ss）。
    pub duration_text: String,
    /// 发布时间（unix 秒，供单视频命名模板 `{date}` 真预览）。
    #[serde(default)]
    pub pubdate: Option<u64>,
    /// 本次选中的画质 qn。
    pub qn: u32,
    /// 画质展示名。
    pub quality: String,
    /// 本次选中的编码 id。
    pub codecid: u32,
    /// 编码展示名。
    pub codec: String,
    /// 本次选中的音质 id。
    pub audio_id: u32,
    /// 音质展示名。
    pub audio_name: String,
    /// 是否 DRM 保护（true 时不可下载）。
    pub is_drm: bool,
    /// 是否仅获取到试看片段（非会员番剧/充电专属试看）。
    #[serde(default)]
    pub is_preview: bool,
    /// 会员/播放器能力提示（无则 None）。
    pub quality_hint: Option<String>,
    /// 选中流的明细（视频+音频）。
    pub files: Vec<FileOption>,
    /// 实际可用的视频画质 qn 列表（降序去重，供前端动态禁用不存在档位）。
    #[serde(default)]
    pub available_qns: Vec<u32>,
    /// 实际可用的视频编码 codecid 列表。
    #[serde(default)]
    pub available_codecs: Vec<u32>,
    /// 实际可用的音质 id 列表（降序去重）。
    #[serde(default)]
    pub available_audios: Vec<u32>,
    /// 视频流估算字节（按时长×带宽；真实大小以探测为准）。
    pub estimated_bytes: Option<u64>,
    /// 估算大小人话。
    pub estimated_text: String,
    /// 多P 投稿的分P 列表（单P 或番剧为空）。
    pub pages: Vec<PageOption>,
}

/// 列表条目视图（收藏夹/合集/系列/空间/稍后再看/合集列表的统一形状）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListItemView {
    /// 在列表中的下标（批量进度按此定位）。
    pub index: usize,
    /// 条目类型：video / bangumi / unsupported。
    pub kind: String,
    /// BV 号。
    pub bvid: Option<String>,
    /// av 号。
    pub aid: Option<u64>,
    /// 番剧单集 ep 号。
    pub ep_id: Option<u64>,
    /// 番剧季 ss 号。
    pub season_id: Option<u64>,
    /// 多P 投稿分P 序号（1 起；普通列表条目为 None）。
    #[serde(default)]
    pub page: Option<u32>,
    /// 标题。
    pub title: String,
    /// UP 主/作者。
    pub owner: String,
    /// 时长（秒）。
    pub duration: Option<u64>,
    /// 时长人话。
    pub duration_text: String,
    /// 发布时间（unix 秒；前端 Intl 格式化）。
    pub pubdate: Option<u64>,
    /// 发布日（UTC，YYYY-MM-DD）。
    pub date_text: String,
    /// 不支持原因（仅 unsupported）。
    pub unsupported_reason: Option<String>,
    /// 交给单内容解析的输入（bv*/av*/ep*/ss*；unsupported 为 None）。
    pub input: Option<String>,
    /// 是否可解析下载。
    pub supported: bool,
}

/// 列表解析视图（列表预览表 + 批量启动回传）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolveListView {
    /// 原始输入 URL。
    pub input: String,
    /// 列表标题（可空）。
    pub title: Option<String>,
    /// 服务端报告总数（可空）。
    pub total: Option<u64>,
    /// 条目（含 unsupported）。
    pub items: Vec<ListItemView>,
    /// 可解析条数。
    pub supported: usize,
    /// 不支持条数。
    pub unsupported: usize,
    /// 非致命警告（后续页失败/去重等）。
    pub warnings: Vec<String>,
}

// ===========================================================================
// 下载
// ===========================================================================

/// 下载选项（单任务与批量共用；None = 用全局配置/默认）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadOptions {
    /// 目标画质 qn（手选；本次解析覆盖选流偏好，不改启动配置）。
    pub qn: Option<u32>,
    /// 视频编码偏好：auto / avc / hevc / av1（手选；auto = 未手选）。
    pub codec: Option<String>,
    /// 音频偏好：auto / hires / dolby / highest（手选；auto = 未手选）。
    pub audio: Option<String>,
    /// 输出目录（None = 配置默认）。
    pub out_dir: Option<String>,
    /// 命名模板（批量用 driver 模板；单任务用渲染后的主干）。
    pub name_template: Option<String>,
    /// 批量并发（1..=3；None 默认 2）。
    pub concurrency: Option<usize>,
    /// 跳过已完成（批量；None 默认 true）。
    pub skip_completed: Option<bool>,
    /// 列表标题分层（批量；None 默认 true）。
    pub list_subdir: Option<bool>,
    /// UP 主分层（批量；None 默认 false）。
    pub owner_subdir: Option<bool>,
    /// 仅下载音频轨（true 时 remux 输出纯音频文件）。
    pub audio_only: Option<bool>,
    /// 显式允许下载试看片段（默认 false 拦截试看）。
    pub allow_preview: Option<bool>,
}

/// 单任务下载请求。
#[derive(Debug, Clone, Deserialize)]
pub struct DownloadStartRequest {
    /// 链接/裸 ID。
    pub input: String,
    /// 下载选项。
    #[serde(default)]
    pub opts: DownloadOptions,
}

/// 单任务入队结果（命令 await 完解析后立即返回，下载在后台跑）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadStarted {
    /// 稳定任务 id（= store 主键；进度事件里同一 id）。
    pub task_id: String,
    /// 本次解析出的真实画质 qn。
    pub qn: u32,
    /// 画质展示名。
    pub quality: String,
    /// 标题。
    pub title: String,
    /// 警告（如手选档位/编码不可用、已回落可用档）。
    pub warning: Option<String>,
}

/// 批量启动回传的列表（resolve_list 的结果可原样回传，避免重复解析）。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ListPayload {
    /// 列表标题。
    #[serde(default)]
    pub title: Option<String>,
    /// 服务端总数。
    #[serde(default)]
    pub total: Option<u64>,
    /// 条目（至少带 kind/bvid/aid/ep_id/season_id/title/owner）。
    #[serde(default)]
    pub items: Vec<ListItemView>,
    /// 警告。
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// 批量下载请求（list_url 与 list 二选一）。
#[derive(Debug, Clone, Deserialize)]
pub struct DownloadManyStartRequest {
    /// 列表链接（走 drive.resolve_list；与 list 二选一）。
    #[serde(default)]
    pub list_url: Option<String>,
    /// 已解析列表（把 resolve_list 的返回原样带回；与 list_url 二选一）。
    #[serde(default)]
    pub list: Option<ListPayload>,
    /// 下载选项。
    #[serde(default)]
    pub opts: DownloadOptions,
}

/// 批量入队结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchStarted {
    /// 批量 id（进度事件 batch_id 同值）。
    pub batch_id: String,
    /// 列表标题（可空）。
    pub list_name: Option<String>,
    /// 条目总数。
    pub total: usize,
}

// ===========================================================================
// 命名预览
// ===========================================================================

/// 命名模板预览请求（前端下载页实时预览；纯渲染，不触发 IO/下载）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamingPreviewRequest {
    /// 命名模板（driver 占位符白名单：{title}/{owner}/{qn}/{date}/{bvid}/{task_id}）。
    pub template: String,
    /// 渲染上下文（前端按当前解析结果/清单首项构造）。
    #[serde(default)]
    pub ctx: NamingContextView,
}

/// 命名上下文视图（与 driver::NameContext 同义；pubdate 为 unix 秒）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NamingContextView {
    /// 媒体标题。
    pub title: String,
    /// UP 主/出品方。
    pub owner: String,
    /// 选定视频画质 qn。
    pub qn: u32,
    /// 发布时间（unix 秒；None/0 时 {date} 渲染为空）。
    pub pubdate: Option<u64>,
    /// BV 号（番剧可空）。
    pub bvid: Option<String>,
    /// 任务 id（真实入队后才生成；预览可为空，空结果兜底「bilidd」）。
    pub task_id: String,
}

/// 命名预览结果（driver::naming::render_final_stem 渲染并净化后的文件名主干）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamingPreviewView {
    /// 文件名主干（不含扩展名；扩展名/容器由 mux 决策）。
    pub stem: String,
}

// ===========================================================================
// 控制
// ===========================================================================

/// 控制作用域（driver 的 DownloadControl 是单进程全局的，见命令文档）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "scope", content = "value")]
pub enum ControlScope {
    /// 全部任务。
    All,
    /// 指定任务（driver 门面仍作用于全局控制）。
    Task(String),
    /// 指定批量（driver 门面仍作用于全局控制）。
    Batch(String),
}

/// 控制请求。
#[derive(Debug, Clone, Deserialize)]
pub struct ControlRequest {
    /// 作用域。
    pub scope: ControlScope,
}

/// 控制结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlResult {
    /// 动作：pause / resume / cancel。
    pub action: String,
    /// 内核实际生效范围（当前恒为 all：单进程共享 DownloadControl）。
    pub applied: String,
    /// 请求的作用域（原样回显）。
    pub scope: ControlScope,
    /// 语义说明（scope 与 applied 不一致时解释原因）。
    pub note: Option<String>,
}

// ===========================================================================
// 任务
// ===========================================================================

/// 任务列表查询结果（行 + 行序 + 聚合，全部由 ui-logic 投影）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TasksListResult {
    /// 筛选/排序后的行（渲染顺序）。
    pub rows: Vec<TaskRow>,
    /// 行序（前端冻结时用 order_reconcile 调和）。
    pub order: Order,
    /// 任务页总进度聚合。
    pub aggregate: AggregateProgress,
    /// 查询的是否为已完成表。
    pub completed: bool,
}

/// 清理任务请求（选中集合）。
#[derive(Debug, Clone, Deserialize)]
pub struct CleanRequest {
    /// 要删除的任务 id（叶子任务）。
    pub task_ids: Vec<String>,
}

/// 清理失败项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanFailure {
    /// 任务 id。
    pub task_id: String,
    /// 失败原因。
    pub message: String,
}

/// 清理结果。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CleanResult {
    /// 成功删除数。
    pub removed: usize,
    /// 失败项。
    pub failed: Vec<CleanFailure>,
    /// store 异步写错误（take_store_errors）。
    pub errors: Vec<String>,
}

/// 重试请求。
#[derive(Debug, Clone, Deserialize)]
pub struct RetryRequest {
    /// 任务 id（进行中或已完成表均可，自动定位）。
    pub task_id: String,
}

/// 重试入队结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryStarted {
    /// 任务 id（同一内容身份 id 稳定不变）。
    pub task_id: String,
}

// ===========================================================================
// 配置
// ===========================================================================

/// 配置项（config_show 的一行）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigRow {
    /// 配置键。
    pub key: String,
    /// 归一化后的 JSON 值（未设置时为内置默认值）。
    pub value: serde_json::Value,
    /// 人话展示值。
    pub display: String,
    /// 值来源：file / default。
    pub source: String,
}

/// 配置写入请求（value 为 null 表示重置为默认）。
#[derive(Debug, Clone, Deserialize)]
pub struct ConfigSetRequest {
    /// 配置键。
    pub key: String,
    /// 值（JSON；null = 删除该键，回到默认）。
    pub value: serde_json::Value,
}

/// 配置路径信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigPathView {
    /// 数据根。
    pub data_dir: String,
    /// config.json 路径。
    pub config_path: String,
}

// ===========================================================================
// 杂项
// ===========================================================================

/// 打开路径请求。
#[derive(Debug, Clone, Deserialize)]
pub struct OpenPathRequest {
    /// 文件或目录路径。
    pub path: String,
    /// true = 在文件管理器中定位（reveal），false/缺省 = 打开。
    #[serde(default)]
    pub reveal: bool,
}

/// 选择目录请求（可选参数；缺省用默认标题/无初始目录）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PickDirRequest {
    /// 对话框标题。
    #[serde(default)]
    pub title: Option<String>,
    /// 初始目录（可空）。
    #[serde(default)]
    pub initial_dir: Option<String>,
}

/// 选择目录结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickDirView {
    /// 选中的目录（取消为 None）。
    pub path: Option<String>,
}

// ===========================================================================
// 事件 payload
// ===========================================================================

/// progress 事件 payload（ui-logic 投影后的行内进度，前端只渲染）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiProgressEvent {
    /// 任务 id。
    pub task_id: String,
    /// 所属批量 id（单任务为 None）。
    pub batch_id: Option<String>,
    /// driver 界面事件序号（同一任务单调递增）。
    pub seq: u64,
    /// 阶段：download / merge / re-resolve / completed / paused / cancelled / failed。
    pub stage: String,
    /// 人话状态文案（driver 给的阶段说明）。
    pub message: String,
    /// 行内进度视图（百分比/字节/速度的展示字符串）。
    pub view: ProgressView,
    /// driver 百分比（合并阶段为 ffmpeg 进度；其他阶段与 view.percent 同源）。
    pub percent: f64,
}

/// batch 事件 payload（批量总进度 + 当前项 + 本次事件定位）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiBatchEvent {
    /// 批量 id。
    pub batch_id: String,
    /// 事件类型：item-started / item-progress / item-finished / summary。
    pub kind: String,
    /// 条目下标（summary 为 None）。
    pub index: Option<usize>,
    /// 条目标题。
    pub title: Option<String>,
    /// 任务 id（解析成功后才有）。
    pub task_id: Option<String>,
    /// 本项终态：completed / failed / skipped / unsupported / paused / cancelled（非 item-finished 为 None）。
    pub outcome: Option<String>,
    /// 失败原因（失败项）。
    pub error: Option<String>,
    /// 列表标题。
    pub list_name: Option<String>,
    /// 批量总进度视图（ui-logic aggregate_batch 投影）。
    pub progress: BatchProgress,
}

/// tasks 事件 payload（库变更通知；前端收到后重新 tasks_list）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TasksChangedEvent {
    /// 原因：queued / finished / failed / removed / batch-finished / batch-failed。
    pub reason: String,
    /// 相关任务 id（可空）。
    pub task_id: Option<String>,
    /// 相关批量 id（可空）。
    pub batch_id: Option<String>,
    /// 附加说明（失败原因等）。
    pub message: Option<String>,
}

/// login 事件 payload（登录态变更；前端刷新账号胶囊）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginEvent {
    /// 变更来源：qr / cookie / refresh / import / logout。
    pub source: String,
    /// 最新登录态。
    pub status: LoginStatusView,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_scope_serde_is_kebab_tagged() {
        let all = serde_json::to_value(ControlScope::All).unwrap();
        assert_eq!(all["scope"], "all");
        let task = serde_json::to_value(ControlScope::Task("t1".into())).unwrap();
        assert_eq!(task["scope"], "task");
        assert_eq!(task["value"], "t1");
        let back: ControlScope = serde_json::from_value(task).unwrap();
        assert_eq!(back, ControlScope::Task("t1".into()));
    }

    #[test]
    fn download_options_default_is_all_none() {
        let options = DownloadOptions::default();
        assert_eq!(options, DownloadOptions::default());
        assert!(options.qn.is_none());
        let parsed: DownloadStartRequest = serde_json::from_value(serde_json::json!({
            "input": "BV1xx411c7mD",
            "opts": {"qn": 80, "concurrency": 3}
        }))
        .unwrap();
        assert_eq!(parsed.opts.qn, Some(80));
        assert_eq!(parsed.opts.concurrency, Some(3));
        // 缺 opts 时走默认（serde default）。
        let minimal: DownloadStartRequest =
            serde_json::from_value(serde_json::json!({"input": "BV1xx411c7mD"})).unwrap();
        assert_eq!(minimal.opts, DownloadOptions::default());
    }

    #[test]
    fn qr_poll_state_serde_kebab() {
        assert_eq!(
            serde_json::to_string(&QrPollState::WaitingConfirmation).unwrap(),
            "\"waiting-confirmation\""
        );
        assert_eq!(
            serde_json::to_string(&QrPollState::Success).unwrap(),
            "\"success\""
        );
    }

    #[test]
    fn list_payload_roundtrips_resolve_list_view() {
        let view = ResolveListView {
            input: "https://space.bilibili.com/1/favlist".into(),
            title: Some("收藏夹".into()),
            total: Some(2),
            items: vec![ListItemView {
                index: 0,
                kind: "video".into(),
                bvid: Some("BV1xx411c7mD".into()),
                aid: None,
                ep_id: None,
                season_id: None,
                page: None,
                title: "视频".into(),
                owner: "UP".into(),
                duration: Some(600),
                duration_text: "10:00".into(),
                pubdate: Some(1_700_000_000),
                date_text: "2023-11-14".into(),
                unsupported_reason: None,
                input: Some("BV1xx411c7mD".into()),
                supported: true,
            }],
            supported: 1,
            unsupported: 0,
            warnings: vec![],
        };
        let payload: ListPayload =
            serde_json::from_value(serde_json::to_value(&view).unwrap()).unwrap();
        assert_eq!(payload.items.len(), 1);
        assert_eq!(payload.title.as_deref(), Some("收藏夹"));
        assert_eq!(payload.items[0].bvid.as_deref(), Some("BV1xx411c7mD"));
    }

    #[test]
    fn event_payloads_roundtrip() {
        let progress = UiProgressEvent {
            task_id: "t1".into(),
            batch_id: Some("b1".into()),
            seq: 3,
            stage: "download".into(),
            message: "下载中".into(),
            view: ui_logic::project_progress(
                "t1",
                &contract::ProgressSnapshot {
                    task_id: "t1".into(),
                    seq: 3,
                    status: contract::TaskStatus::Downloading,
                    downloaded_bytes: 5,
                    total_bytes: Some(10),
                    speed_bps: Some(1.0),
                    chunk_offsets: Default::default(),
                },
            ),
            percent: 50.0,
        };
        let json = serde_json::to_value(&progress).unwrap();
        assert_eq!(json["view"]["percent_text"], "50.0%");
        let back: UiProgressEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, progress);
    }
}
