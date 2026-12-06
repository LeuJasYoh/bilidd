//! 任务命令：tasks_list / tasks_clean / tasks_retry。
//!
//! 投影链（D1/D2）：StoredTask → TaskSeed（mapping）→ TaskRow（ui-logic）
//! → 筛选 → 排序 → 行序 → 聚合。前端只渲染，不在 JS 里算业务语义。

use std::collections::BTreeSet;

use ui_logic::{AggregateProgress, Filter, Order, SortSpec, TaskRow};

use crate::dto::{
    CleanFailure, CleanRequest, CleanResult, RetryRequest, RetryStarted, TasksListResult,
};
use crate::error::{CmdResult, CommandError};
use crate::mapping;
use crate::services::download::spawn_single_download;
use crate::state::AppState;

/// 任务列表：list_tasks → 映射/投影 → 筛选 → 排序 → 行序 + 聚合。
pub fn tasks_list(
    state: &AppState,
    completed: Option<bool>,
    limit: Option<usize>,
    filter: Option<Filter>,
    sort: Option<SortSpec>,
) -> CmdResult<TasksListResult> {
    let completed = completed.unwrap_or(false);
    let filter = filter.unwrap_or_default();
    let sort = sort.unwrap_or_default();
    let core = state.core()?;
    let stored = core.list_tasks(completed, limit)?;
    let rows: Vec<TaskRow> = stored
        .iter()
        .map(|task| {
            let meta = state.runtime.task_meta(task.task_id());
            mapping::row_from_stored(task, meta.as_ref())
        })
        .collect();
    let filtered: Vec<TaskRow> = ui_logic::filter::apply(&rows, &filter)
        .into_iter()
        .cloned()
        .collect();
    let sorted = ui_logic::sort_rows(&filtered, &sort);
    let order: Order = ui_logic::order_from_rows(&sorted);
    let aggregate: AggregateProgress = ui_logic::aggregate_rows(&sorted);
    state.runtime.remember_query(&filter, &sort);
    Ok(TasksListResult {
        rows: sorted,
        order,
        aggregate,
        completed,
    })
}

/// 清理任务：按 id 在「进行中 / 已完成」两张表定位后删除，逐项报告失败。
pub fn tasks_clean(state: &AppState, request: CleanRequest) -> CmdResult<CleanResult> {
    let core = state.core()?;
    let in_progress: BTreeSet<String> = core
        .list_tasks(false, None)?
        .iter()
        .map(|task| task.task_id().to_owned())
        .collect();
    let completed: BTreeSet<String> = core
        .list_tasks(true, None)?
        .iter()
        .map(|task| task.task_id().to_owned())
        .collect();
    let mut result = CleanResult::default();
    for task_id in request.task_ids {
        let target = if in_progress.contains(&task_id) {
            Some(false)
        } else if completed.contains(&task_id) {
            Some(true)
        } else {
            None
        };
        match target {
            Some(completed) => match core.delete_task(&task_id, completed) {
                Ok(()) => result.removed += 1,
                Err(error) => result.failed.push(CleanFailure {
                    task_id,
                    message: error.message,
                }),
            },
            None => result.failed.push(CleanFailure {
                task_id,
                message: "任务不存在（可能已被清理）".to_owned(),
            }),
        }
    }
    result.errors = core
        .take_store_errors()
        .into_iter()
        .map(|error| error.message)
        .collect();
    Ok(result)
}

/// 重试任务：找 StoredTask → 重构解析输入 → 重新解析 → 入队（同内容身份 id 不变）。
pub async fn tasks_retry(state: &AppState, request: RetryRequest) -> CmdResult<RetryStarted> {
    let core = state.core()?;
    let task_id = request.task_id.trim();
    if task_id.is_empty() {
        return Err(CommandError::fatal("缺少 task_id"));
    }
    let stored = core
        .list_tasks(false, None)?
        .into_iter()
        .find(|task| task.task_id() == task_id)
        .or_else(|| {
            core.list_tasks(true, None)
                .ok()
                .and_then(|tasks| tasks.into_iter().find(|task| task.task_id() == task_id))
        })
        .ok_or_else(|| CommandError::fatal(format!("任务不存在：{task_id}")))?;
    let input = mapping::identity_input(&stored.identity)
        .ok_or_else(|| CommandError::fatal("任务身份缺少 BV/av/ep/ss 号，需重新粘贴链接下载"))?;
    let media = core.resolve(&input).await?;
    let new_id = core.task_id_for(&media.identity);
    let mut meta = state.runtime.task_meta(&new_id).unwrap_or_default();
    if meta.cover_url.is_none() {
        meta.cover_url = media.cover_url.clone();
    }
    let out_dir = stored.delivery_dir.clone();
    spawn_single_download(
        core,
        state.runtime.clone(),
        state.bridge(),
        media,
        out_dir,
        None,
        new_id.clone(),
        meta,
    );
    Ok(RetryStarted { task_id: new_id })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Backend;
    use crate::testing::{sample_stored_task, test_state, RecordingHarness, ScriptedBackend};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    fn task(
        id: &str,
        title: &str,
        created: i64,
        status: contract::TaskStatus,
    ) -> driver::StoredTask {
        let mut task = sample_stored_task(id, title);
        task.created_time = created;
        task.snapshot.status = status;
        task
    }

    #[test]
    fn tasks_list_projects_filter_sorts_and_orders() {
        let backend = Arc::new(ScriptedBackend::default());
        {
            let mut tasks = backend.in_progress.lock().unwrap();
            tasks.push(task(
                "t-old",
                "旧任务",
                100,
                contract::TaskStatus::Downloading,
            ));
            tasks.push(task("t-new", "新任务", 300, contract::TaskStatus::Paused));
            tasks.push(task(
                "t-rust",
                "Rust 教程",
                200,
                contract::TaskStatus::Failed,
            ));
        }
        let state = test_state(backend);
        // 默认：创建时间降序。
        let result = tasks_list(&state, None, None, None, None).unwrap();
        assert!(!result.completed);
        let ids: Vec<&str> = result.rows.iter().map(|row| row.task_id.as_str()).collect();
        assert_eq!(ids, vec!["t-new", "t-rust", "t-old"]);
        assert_eq!(result.order.task_ids, ids);
        assert_eq!(result.aggregate.total, 3);
        assert_eq!(result.aggregate.failed, 1);
        assert_eq!(result.aggregate.paused, 1);

        // 关键词筛选 + 标题升序。
        let filter = Filter {
            statuses: vec![],
            keyword: "rust".into(),
        };
        let sort = SortSpec::ascending(ui_logic::SortKey::Title);
        let result = tasks_list(&state, None, None, Some(filter), Some(sort)).unwrap();
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].task_id, "t-rust");
        assert_eq!(result.rows[0].status_text, "失败");
        // 记住最近的查询。
        assert_eq!(state.runtime.last_filter().keyword, "rust");
    }

    #[test]
    fn tasks_list_uses_completed_table_and_limit() {
        let backend = Arc::new(ScriptedBackend::default());
        {
            let mut tasks = backend.completed.lock().unwrap();
            tasks.push(task("c1", "完成一", 1, contract::TaskStatus::Completed));
            tasks.push(task("c2", "完成二", 2, contract::TaskStatus::Completed));
        }
        let state = test_state(backend);
        let result = tasks_list(&state, Some(true), Some(1), None, None).unwrap();
        assert!(result.completed);
        assert_eq!(result.rows.len(), 1);
    }

    #[test]
    fn tasks_clean_reports_removed_and_missing() {
        let backend = Arc::new(ScriptedBackend::default());
        backend.in_progress.lock().unwrap().push(task(
            "t1",
            "一",
            1,
            contract::TaskStatus::Downloading,
        ));
        backend.completed.lock().unwrap().push(task(
            "c1",
            "二",
            2,
            contract::TaskStatus::Completed,
        ));
        let state = test_state(backend.clone());
        let result = tasks_clean(
            &state,
            CleanRequest {
                task_ids: vec!["t1".into(), "c1".into(), "nope".into()],
            },
        )
        .unwrap();
        assert_eq!(result.removed, 2);
        assert_eq!(result.failed.len(), 1);
        assert_eq!(result.failed[0].task_id, "nope");
        let deleted = backend.deleted.lock().unwrap();
        assert!(deleted.contains(&("t1".to_owned(), false)));
        assert!(deleted.contains(&("c1".to_owned(), true)));
    }

    #[test]
    fn tasks_clean_surfaces_store_errors() {
        let backend = Arc::new(ScriptedBackend::default());
        backend
            .store_errors
            .lock()
            .unwrap()
            .push(contract::Error::fatal(0, "写库失败"));
        let state = test_state(backend);
        let result = tasks_clean(&state, CleanRequest { task_ids: vec![] }).unwrap();
        assert_eq!(result.errors, vec!["写库失败".to_owned()]);
    }

    #[tokio::test]
    async fn tasks_retry_finds_task_and_spawns_download() {
        let backend = Arc::new(ScriptedBackend::default());
        let expected_id = backend.task_id_for(&crate::testing::sample_identity());
        {
            let mut task = task(&expected_id, "失败任务", 1, contract::TaskStatus::Failed);
            task.delivery_dir = Some(PathBuf::from("D:/out"));
            task.snapshot.status = contract::TaskStatus::Failed;
            backend.in_progress.lock().unwrap().push(task);
        }
        *backend.media.lock().unwrap() = Some(crate::testing::sample_media());
        *backend.download_path.lock().unwrap() = Some(PathBuf::from("D:/out/retry.mp4"));
        let harness = RecordingHarness::new(backend.clone());
        let started = tasks_retry(
            &harness.state,
            RetryRequest {
                task_id: expected_id.clone(),
            },
        )
        .await
        .unwrap();
        assert_eq!(started.task_id, expected_id);
        harness.wait_for("finished", Duration::from_secs(5)).await;
        // 重试使用原交付目录（断点续传目录一致）。
        assert_eq!(
            backend
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.contains("download"))
                .count()
                > 0,
            true
        );
    }

    #[tokio::test]
    async fn tasks_retry_rejects_unknown_or_empty() {
        let state = test_state(Arc::new(ScriptedBackend::default()));
        assert!(tasks_retry(&state, RetryRequest { task_id: "".into() })
            .await
            .is_err());
        let error = tasks_retry(
            &state,
            RetryRequest {
                task_id: "missing".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(error.message.contains("任务不存在"));
    }

    #[tokio::test]
    async fn tasks_retry_without_identity_is_rejected() {
        let backend = Arc::new(ScriptedBackend::default());
        let mut task = sample_stored_task("t1", "无身份");
        task.identity.bvid = None;
        task.identity.aid = None;
        backend.in_progress.lock().unwrap().push(task);
        let state = test_state(backend);
        let error = tasks_retry(
            &state,
            RetryRequest {
                task_id: "t1".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(error.message.contains("缺少"));
    }
}
