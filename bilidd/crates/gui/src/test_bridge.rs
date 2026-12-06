//! 后端测试桥（仅 test-bridge feature；G5 自动化验收用）。
//!
//! 约定（设计 §3 R10）：
//! - bridge 只**驱动状态 + 读取**，业务动作仍走真实 command/状态机；
//! - page/theme/motion 由后端回显（真实页面状态在前端，G5 用这些做断言锚点）；
//! - data/inspect 返回当前任务行/批量/配置/事件日志快照；
//! - pref 读写 data-dir/prefs.json（与前端偏好落盘同一份文件）；
//! - settle() 等事件静默（无新事件 quiet window）后返回，供截图/像素对照。
//!
//! 编译：cargo test -p gui --features test-bridge（默认构建不含本模块）。

use std::path::PathBuf;

use serde_json::{json, Value};
use tauri::State;
use ui_logic::{MotionMode, Prefs, ThemeMode};

use crate::dto::ConfigRow;
use crate::error::{CmdResult, CommandError};
use crate::mapping;
use crate::state::{now_millis, AppState};

/// prefs.json 文件名（数据根下，与前端偏好落盘一致）。
pub const PREFS_FILE_NAME: &str = "prefs.json";
/// settle 默认超时（毫秒）。
const SETTLE_DEFAULT_TIMEOUT_MS: u64 = 3_000;
/// settle 静默窗口（毫秒）：这段时间没有新事件即视为稳定。
const SETTLE_QUIET_MS: u64 = 250;

fn prefs_path(state: &AppState) -> PathBuf {
    state.data_root.join(PREFS_FILE_NAME)
}

fn read_prefs(state: &AppState) -> Prefs {
    std::fs::read_to_string(prefs_path(state))
        .ok()
        .and_then(|text| ui_logic::prefs_from_json(&text).ok())
        .unwrap_or_default()
}

fn write_prefs(state: &AppState, prefs: &Prefs) -> CmdResult<()> {
    let json = ui_logic::prefs_to_json(prefs)
        .map_err(|error| CommandError::json("偏好序列化失败", error))?;
    std::fs::write(prefs_path(state), json).map_err(|error| CommandError::io("写入偏好失败", error))
}

/// 测试会话信息（前端据此决定是否暴露 window.__BILIDD_TEST__）。
///
/// 只有 test-bridge 构建里存在本命令；release 构建 invoke 会直接失败，前端捕获后不暴露 bridge。
/// 即便 test 构建，没带 --test 时 enabled=false（前端不暴露）。
#[tauri::command(rename_all = "snake_case")]
pub fn test_info(state: State<'_, AppState>) -> CmdResult<Value> {
    let modes = state.runtime.modes();
    Ok(json!({
        "enabled": modes.test,
        "fixture": modes.fixture,
        "test_bridge": true,
        "data_root": state.data_root.display().to_string(),
        "pump_paused": state.runtime.pump_paused(),
    }))
}

/// 补发夹具批量事件（前端监听器就绪后调用；夹具泵暂停时界面也能显示批量条）。
#[tauri::command(rename_all = "snake_case")]
pub fn test_announce(state: State<'_, AppState>) -> CmdResult<Value> {
    let mut batch_ids = Vec::new();
    if state.is_fixture() {
        batch_ids = state.runtime.batch_ids();
        for batch_id in &batch_ids {
            crate::fixture::announce_batch(&state.bridge(), batch_id);
        }
    }
    Ok(json!({ "fixture": state.is_fixture(), "batches": batch_ids }))
}

/// 暂停/恢复夹具事件泵（截图/像素对照前暂停保证数据确定；步骤可恢复验证事件路径）。
#[tauri::command(rename_all = "snake_case")]
pub fn test_pump(state: State<'_, AppState>, paused: Option<bool>) -> CmdResult<Value> {
    if let Some(paused) = paused {
        state.runtime.set_pump_paused(paused);
    }
    Ok(json!({ "pump_paused": state.runtime.pump_paused() }))
}

/// 设置/读取当前页面锚点（未知值原样回显，前端负责视图合法性）。
#[tauri::command(rename_all = "snake_case")]
pub fn test_page(state: State<'_, AppState>, page: Option<String>) -> CmdResult<String> {
    Ok(test_page_inner(&state, page))
}

fn test_page_inner(state: &AppState, page: Option<String>) -> String {
    if let Some(page) = page.filter(|page| !page.trim().is_empty()) {
        state.runtime.set_page(page.trim());
    }
    state.runtime.page()
}

/// 设置/读取主题三态。
#[tauri::command(rename_all = "snake_case")]
pub fn test_theme(state: State<'_, AppState>, theme: Option<ThemeMode>) -> CmdResult<ThemeMode> {
    Ok(test_theme_inner(&state, theme))
}

fn test_theme_inner(state: &AppState, theme: Option<ThemeMode>) -> ThemeMode {
    if let Some(theme) = theme {
        state.runtime.set_theme(theme);
    }
    state.runtime.theme()
}

/// 设置/读取动画三态。
#[tauri::command(rename_all = "snake_case")]
pub fn test_motion(
    state: State<'_, AppState>,
    motion: Option<MotionMode>,
) -> CmdResult<MotionMode> {
    Ok(test_motion_inner(&state, motion))
}

fn test_motion_inner(state: &AppState, motion: Option<MotionMode>) -> MotionMode {
    if let Some(motion) = motion {
        state.runtime.set_motion(motion);
    }
    state.runtime.motion()
}

/// 当前数据快照（任务行/批量/配置/运行模式/页面锚点）。
#[tauri::command(rename_all = "snake_case")]
pub fn test_data(state: State<'_, AppState>) -> CmdResult<Value> {
    test_data_inner(&state)
}

fn test_data_inner(state: &AppState) -> CmdResult<Value> {
    let core = state.core();
    let (in_progress, completed, error) = match &core {
        Ok(core) => {
            let in_progress = core
                .list_tasks(false, None)
                .map(|tasks| task_rows(state, &tasks))
                .unwrap_or_else(|error| vec![json!({"error": error.message})]);
            let completed = core
                .list_tasks(true, None)
                .map(|tasks| task_rows(state, &tasks))
                .unwrap_or_else(|error| vec![json!({"error": error.message})]);
            (in_progress, completed, None)
        }
        Err(error) => (Vec::new(), Vec::new(), Some(error.message.clone())),
    };
    let batch_ids = state.runtime.batch_ids();
    let batches: Vec<Value> = batch_ids
        .iter()
        .filter_map(|batch_id| state.runtime.batch(batch_id))
        .map(|session| {
            let progress = session.progress();
            json!({
                "batch_id": session.batch_id,
                "list_name": session.list_name,
                "finished": session.finished,
                "error": session.error,
                "progress": progress,
                "items": session.items,
                "task_ids": session.task_ids,
            })
        })
        .collect();
    let config: Vec<ConfigRow> = state.config.rows();
    Ok(json!({
        "fixture": state.is_fixture(),
        "page": state.runtime.page(),
        "theme": state.runtime.theme(),
        "motion": state.runtime.motion(),
        "data_root": state.data_root.display().to_string(),
        "startup_error": state.startup_error,
        "tasks_error": error,
        "in_progress": in_progress,
        "completed": completed,
        "batches": batches,
        "config": config,
        "last_filter": state.runtime.last_filter(),
        "last_sort": state.runtime.last_sort(),
    }))
}

fn task_rows(state: &AppState, tasks: &[driver::StoredTask]) -> Vec<Value> {
    tasks
        .iter()
        .map(|task| {
            let meta = state.runtime.task_meta(task.task_id());
            let row = mapping::row_from_stored(task, meta.as_ref());
            serde_json::to_value(row).unwrap_or(Value::Null)
        })
        .collect()
}

/// 读写界面偏好（data-dir/prefs.json；与前端落盘同一份）。
#[tauri::command(rename_all = "snake_case")]
pub fn test_pref(state: State<'_, AppState>, prefs: Option<Prefs>) -> CmdResult<Prefs> {
    test_pref_inner(&state, prefs)
}

fn test_pref_inner(state: &AppState, prefs: Option<Prefs>) -> CmdResult<Prefs> {
    if let Some(prefs) = prefs {
        write_prefs(state, &prefs)?;
        Ok(prefs)
    } else {
        Ok(read_prefs(state))
    }
}

/// 断言锚点：当前页面/主题/动画 + 最近事件日志快照。
#[tauri::command(rename_all = "snake_case")]
pub fn test_inspect(state: State<'_, AppState>, label: String) -> CmdResult<Value> {
    Ok(test_inspect_inner(&state, &label))
}

fn test_inspect_inner(state: &AppState, label: &str) -> Value {
    let events: Vec<Value> = state
        .runtime
        .event_log()
        .into_iter()
        .map(|logged| {
            json!({
                "event": logged.event,
                "payload": logged.payload,
                "at_ms": logged.at_ms,
            })
        })
        .collect();
    json!({
        "label": label,
        "page": state.runtime.page(),
        "theme": state.runtime.theme(),
        "motion": state.runtime.motion(),
        "fixture": state.is_fixture(),
        "last_event_ms": state.runtime.last_event_ms(),
        "events": events,
    })
}

/// 等待事件静默（quiet window 内无新事件）后返回；截图/对照前调用。
#[tauri::command(rename_all = "snake_case")]
pub async fn test_settle(state: State<'_, AppState>, timeout_ms: Option<u64>) -> CmdResult<Value> {
    let timeout = timeout_ms
        .unwrap_or(SETTLE_DEFAULT_TIMEOUT_MS)
        .clamp(SETTLE_QUIET_MS, 30_000);
    let start = now_millis();
    loop {
        let now = now_millis();
        if now.saturating_sub(state.runtime.last_event_ms()) >= SETTLE_QUIET_MS {
            return Ok(json!({
                "settled": true,
                "waited_ms": now.saturating_sub(start),
                "last_event_ms": state.runtime.last_event_ms(),
            }));
        }
        if now.saturating_sub(start) > timeout {
            return Ok(json!({
                "settled": false,
                "waited_ms": now.saturating_sub(start),
                "last_event_ms": state.runtime.last_event_ms(),
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{test_state, ScriptedBackend};
    use std::sync::Arc;

    #[test]
    fn page_theme_motion_roundtrip() {
        let state = test_state(Arc::new(ScriptedBackend::default()));
        assert_eq!(test_page_inner(&state, None), "download");
        assert_eq!(test_page_inner(&state, Some("tasks".into())), "tasks");
        assert_eq!(test_theme_inner(&state, None), ThemeMode::System);
        assert_eq!(
            test_theme_inner(&state, Some(ThemeMode::Dark)),
            ThemeMode::Dark
        );
        assert_eq!(test_motion_inner(&state, None), MotionMode::System);
        assert_eq!(
            test_motion_inner(&state, Some(MotionMode::Off)),
            MotionMode::Off
        );
        // 空值不覆盖。
        assert_eq!(test_page_inner(&state, Some("  ".into())), "tasks");
    }

    #[test]
    fn prefs_persist_to_data_root() {
        let state = test_state(Arc::new(ScriptedBackend::default()));
        assert_eq!(test_pref_inner(&state, None).unwrap(), Prefs::default());
        let mut prefs = Prefs::default();
        prefs.set_theme_mode(ThemeMode::Dark);
        prefs.set_sidebar_width(260);
        test_pref_inner(&state, Some(prefs.clone())).unwrap();
        assert_eq!(test_pref_inner(&state, None).unwrap(), prefs);
        let text = std::fs::read_to_string(prefs_path(&state)).unwrap();
        assert!(text.contains("theme"), "diff-only JSON 应含 theme：{text}");
    }

    #[test]
    fn data_snapshot_contains_tables_and_config() {
        let backend = Arc::new(ScriptedBackend::default());
        backend
            .in_progress
            .lock()
            .unwrap()
            .push(crate::testing::sample_stored_task("t1", "任务一"));
        let state = test_state(backend);
        let value = test_data_inner(&state).unwrap();
        assert_eq!(value["fixture"], false);
        assert_eq!(value["in_progress"].as_array().unwrap().len(), 1);
        assert_eq!(value["config"].as_array().unwrap().len(), 9);
        assert!(value["startup_error"].is_null());
    }

    #[test]
    fn inspect_returns_event_log_and_anchors() {
        let state = test_state(Arc::new(ScriptedBackend::default()));
        state
            .bridge()
            .tasks_changed("queued", Some("t1"), None, None);
        let value = test_inspect_inner(&state, "tasks-page");
        assert_eq!(value["label"], "tasks-page");
        assert_eq!(value["events"].as_array().unwrap().len(), 1);
        assert_eq!(value["events"][0]["event"], "tasks");
    }
}
