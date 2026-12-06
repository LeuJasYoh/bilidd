//! Tauri 命令注册（设计 §3 的 IPC 契约）。
//!
//! 约定：
//! - 参数与 DTO 字段一律 snake_case（命令宏 rename_all = "snake_case"），
//!   前端 invoke 时按同名 key 传（如 invoke("login_qr_poll", { flow_id })）；
//! - 命令只做解包 → services（可离线单测）→ 返回；错误统一 {kind, code, message}；
//! - 下载命令 await 完解析后立即返回 id，进度/批量/库变更走全局事件。

use tauri::{AppHandle, State};
use ui_logic::{Filter, SortSpec};

use crate::dto::{
    BatchStarted, CleanRequest, CleanResult, ConfigPathView, ConfigRow, ConfigSetRequest,
    ControlRequest, ControlResult, DownloadManyStartRequest, DownloadStartRequest, DownloadStarted,
    ImportCredentialsRequest, ImportCredentialsView, LoginStatusView, NamingPreviewRequest,
    NamingPreviewView, OpenPathRequest, PickDirRequest, PickDirView, QrPollView, QrStartView,
    RefreshView, ResolveListView, ResolvePreview, RetryRequest, RetryStarted, TasksListResult,
};
use crate::error::CmdResult;
use crate::services;
use crate::state::AppState;

// ===========================================================================
// 基础
// ===========================================================================

/// G1 冒烟命令：确认前端 ↔ 后端 IPC 通路。
#[tauri::command]
pub fn ping() -> String {
    format!("pong ({})", env!("CARGO_PKG_VERSION"))
}

// ===========================================================================
// 登录
// ===========================================================================

/// 当前登录态（启动恢复，不发登录写请求）。
#[tauri::command(rename_all = "snake_case")]
pub async fn login_status(state: State<'_, AppState>) -> CmdResult<LoginStatusView> {
    services::login::login_status(&state).await
}

/// 申请扫码二维码（返回 PNG data URL）。
#[tauri::command(rename_all = "snake_case")]
pub async fn login_qr_start(state: State<'_, AppState>) -> CmdResult<QrStartView> {
    services::login::login_qr_start(&state).await
}

/// 轮询一次扫码状态。
#[tauri::command(rename_all = "snake_case")]
pub async fn login_qr_poll(state: State<'_, AppState>, flow_id: String) -> CmdResult<QrPollView> {
    services::login::login_qr_poll(&state, &flow_id).await
}

/// Cookie 粘贴登录。
#[tauri::command(rename_all = "snake_case")]
pub async fn login_cookie(state: State<'_, AppState>, raw: String) -> CmdResult<LoginStatusView> {
    services::login::login_cookie(&state, &raw).await
}

/// 强制刷新 cookie（四步）。
#[tauri::command(rename_all = "snake_case")]
pub async fn refresh(state: State<'_, AppState>) -> CmdResult<RefreshView> {
    services::login::refresh(&state).await
}

/// 导入凭证包（cookies + 可选 refresh_token）。
#[tauri::command(rename_all = "snake_case")]
pub async fn import_credentials(
    state: State<'_, AppState>,
    request: ImportCredentialsRequest,
) -> CmdResult<ImportCredentialsView> {
    services::login::import_credentials(&state, request).await
}

/// 退出登录（清本机凭证 + 共享 jar cookie；发 login 事件）。
#[tauri::command(rename_all = "snake_case")]
pub fn logout(state: State<'_, AppState>) -> CmdResult<LoginStatusView> {
    services::login::logout(&state)
}

// ===========================================================================
// 解析
// ===========================================================================

/// 解析预览（标题/UP/时长/真实档位/估算大小/会员提示）。
#[tauri::command(rename_all = "snake_case")]
pub async fn resolve_preview(
    state: State<'_, AppState>,
    input: String,
) -> CmdResult<ResolvePreview> {
    services::resolve::resolve_preview(&state, &input).await
}

/// 列表链接解析（收藏夹/合集/系列/空间/稍后再看/合集列表）。
#[tauri::command(rename_all = "snake_case")]
pub async fn resolve_list(state: State<'_, AppState>, input: String) -> CmdResult<ResolveListView> {
    services::resolve::resolve_list(&state, &input).await
}

// ===========================================================================
// 下载
// ===========================================================================

/// 单任务入队（await 解析后返回 task_id；下载在后台跑）。
#[tauri::command(rename_all = "snake_case")]
pub async fn download_start(
    state: State<'_, AppState>,
    request: DownloadStartRequest,
) -> CmdResult<DownloadStarted> {
    services::download::download_start(&state, request).await
}

/// 批量入队（list_url 或 resolve_list 回传的 list；返回 batch_id）。
#[tauri::command(rename_all = "snake_case")]
pub async fn download_many_start(
    state: State<'_, AppState>,
    request: DownloadManyStartRequest,
) -> CmdResult<BatchStarted> {
    services::download::download_many_start(&state, request).await
}

/// 命名模板真预览（driver::naming 同一套校验/渲染；非法模板返回错误）。
#[tauri::command(rename_all = "snake_case")]
pub fn naming_preview(request: NamingPreviewRequest) -> CmdResult<NamingPreviewView> {
    services::naming::naming_preview(&request)
}

// ===========================================================================
// 控制（单进程共享控制；scope 语义见 services/control.rs）
// ===========================================================================

/// 暂停（scope 只做定位/校验，作用于全局）。
#[tauri::command(rename_all = "snake_case")]
pub fn pause(state: State<'_, AppState>, request: ControlRequest) -> CmdResult<ControlResult> {
    services::control::control(&state, services::control::ControlAction::Pause, request)
}

/// 恢复（scope 只做定位/校验，作用于全局）。
#[tauri::command(rename_all = "snake_case")]
pub fn resume(state: State<'_, AppState>, request: ControlRequest) -> CmdResult<ControlResult> {
    services::control::control(&state, services::control::ControlAction::Resume, request)
}

/// 取消（scope 只做定位/校验，作用于全局）。
#[tauri::command(rename_all = "snake_case")]
pub fn cancel(state: State<'_, AppState>, request: ControlRequest) -> CmdResult<ControlResult> {
    services::control::control(&state, services::control::ControlAction::Cancel, request)
}

// ===========================================================================
// 任务
// ===========================================================================

/// 任务列表（行 + 行序 + 聚合；筛选/排序在 ui-logic）。
#[tauri::command(rename_all = "snake_case")]
pub fn tasks_list(
    state: State<'_, AppState>,
    completed: Option<bool>,
    limit: Option<usize>,
    filter: Option<Filter>,
    sort: Option<SortSpec>,
) -> CmdResult<TasksListResult> {
    services::tasks::tasks_list(&state, completed, limit, filter, sort)
}

/// 清理选中任务。
#[tauri::command(rename_all = "snake_case")]
pub fn tasks_clean(state: State<'_, AppState>, request: CleanRequest) -> CmdResult<CleanResult> {
    services::tasks::tasks_clean(&state, request)
}

/// 重试任务（重新解析 → 入队）。
#[tauri::command(rename_all = "snake_case")]
pub async fn tasks_retry(
    state: State<'_, AppState>,
    request: RetryRequest,
) -> CmdResult<RetryStarted> {
    services::tasks::tasks_retry(&state, request).await
}

// ===========================================================================
// 配置
// ===========================================================================

/// 生效配置（9 行，来源 file/default）。
#[tauri::command(rename_all = "snake_case")]
pub fn config_show(state: State<'_, AppState>) -> CmdResult<Vec<ConfigRow>> {
    services::config::config_show(&state)
}

/// 写入一个配置项（value=null 重置默认；下次启动生效）。
#[tauri::command(rename_all = "snake_case")]
pub fn config_set(state: State<'_, AppState>, request: ConfigSetRequest) -> CmdResult<ConfigRow> {
    services::config::config_set(&state, request)
}

/// 数据根与 config.json 路径。
#[tauri::command(rename_all = "snake_case")]
pub fn config_path(state: State<'_, AppState>) -> ConfigPathView {
    services::config::config_path(&state)
}

// ===========================================================================
// 杂项
// ===========================================================================

/// 打开文件/目录（reveal=true 时在文件管理器中定位）。
#[tauri::command(rename_all = "snake_case")]
pub fn open_path(app: AppHandle, request: OpenPathRequest) -> CmdResult<()> {
    services::misc::open_path(&app, request)
}

/// 选择目录（原生对话框；取消返回 path=none）。
#[tauri::command(rename_all = "snake_case")]
pub async fn pick_dir(app: AppHandle, request: Option<PickDirRequest>) -> CmdResult<PickDirView> {
    services::misc::pick_dir(app, request).await
}
