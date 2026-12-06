//! 事件桥：driver 事件 + ui-logic 投影 → Tauri 全局事件（设计 §3）。
//!
//! 事件清单（前端 listen 这些名字）：
//! - progress：UiProgressEvent（任务行内进度；批量项也带 batch_id）
//! - batch：UiBatchEvent（批量总进度 + 当前项 + 本次事件定位）
//! - tasks：TasksChangedEvent（库变更通知；前端收到后重新 tasks_list）
//! - login：LoginEvent（登录态变更；前端刷新账号胶囊）
//!
//! 生产 EventSink = AppHandle.emit；离线测试 EventSink = RecordingSink（内存录制），
//! 因此事件 payload 的构造/投影可以完全离线验证（R10）。

use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

use driver::{BatchEvent, BatchEventKind, BatchOutcome, ProgressEvent};
use serde::Serialize;
use ui_logic::BatchProgress;

use crate::dto::{LoginEvent, LoginStatusView, TasksChangedEvent, UiBatchEvent, UiProgressEvent};
use crate::mapping;
use crate::state::{Runtime, TaskMeta};

/// 全局事件名：任务行内进度。
pub const EVENT_PROGRESS: &str = "progress";
/// 全局事件名：批量总进度。
pub const EVENT_BATCH: &str = "batch";
/// 全局事件名：任务库变更（刷新通知）。
pub const EVENT_TASKS: &str = "tasks";
/// 全局事件名：登录态变更。
pub const EVENT_LOGIN: &str = "login";

/// 事件出口抽象（生产 = Tauri AppHandle；测试 = 内存录制）。
pub trait EventSink: Send + Sync {
    /// 发射一个全局事件（payload 已序列化为 JSON 值）。
    fn emit(&self, event: &str, payload: &serde_json::Value);
}

/// 生产事件出口：tauri AppHandle.emit（全局事件）。
pub struct TauriSink {
    app: tauri::AppHandle,
}

impl TauriSink {
    /// 由 setup 里的 AppHandle 构造。
    pub fn new(app: tauri::AppHandle) -> Self {
        Self { app }
    }
}

impl EventSink for TauriSink {
    fn emit(&self, event: &str, payload: &serde_json::Value) {
        use tauri::Emitter;
        if let Err(error) = self.app.emit(event, payload) {
            // 事件丢失不影响业务（前端下次 tasks_list 自会补全）。
            eprintln!("[gui] 发射事件 {event} 失败: {error}");
        }
    }
}

/// 离线测试事件出口：把事件录进内存（事件桥/夹具泵单测用）。
#[cfg(test)]
#[derive(Default)]
pub struct RecordingSink {
    events: Mutex<Vec<(String, serde_json::Value)>>,
}

#[cfg(test)]
impl RecordingSink {
    /// 已录制事件（事件名 + payload）。
    pub fn events(&self) -> Vec<(String, serde_json::Value)> {
        self.events.lock().expect("录制锁").clone()
    }

    /// 某事件名的全部 payload。
    pub fn payloads(&self, event: &str) -> Vec<serde_json::Value> {
        self.events
            .lock()
            .expect("录制锁")
            .iter()
            .filter(|(name, _)| name == event)
            .map(|(_, payload)| payload.clone())
            .collect()
    }

    /// 最近一个事件。
    pub fn last(&self, event: &str) -> Option<serde_json::Value> {
        self.payloads(event).pop()
    }

    /// 清空。
    pub fn clear(&self) {
        self.events.lock().expect("录制锁").clear();
    }
}

#[cfg(test)]
impl EventSink for RecordingSink {
    fn emit(&self, event: &str, payload: &serde_json::Value) {
        self.events
            .lock()
            .expect("录制锁")
            .push((event.to_owned(), payload.clone()));
    }
}

/// 事件桥：持有事件出口 + 运行时上下文，供下载回调/命令/夹具泵共用。
#[derive(Clone)]
pub struct EventBridge {
    sink: Arc<dyn EventSink>,
    runtime: Arc<Runtime>,
}

impl EventBridge {
    /// 构造（sink/runtime 都是共享 Arc）。
    pub fn new(sink: Arc<dyn EventSink>, runtime: Arc<Runtime>) -> Self {
        Self { sink, runtime }
    }

    /// 共享运行时上下文（夹具泵/诊断用）。
    pub fn runtime(&self) -> &Arc<Runtime> {
        &self.runtime
    }

    /// 发射并记录（夹具/测试模式下 runtime 保留最近事件，供 test bridge inspect）。
    fn publish<T: Serialize>(&self, event: &str, payload: &T) {
        let value = serde_json::to_value(payload).unwrap_or(serde_json::Value::Null);
        self.runtime.record_event(event, value.clone());
        self.sink.emit(event, &value);
    }

    /// progress 事件：行内进度视图（ui-logic 投影 + 合并阶段 ffmpeg 百分比）。
    pub fn progress(&self, event: &ProgressEvent, batch_id: Option<&str>) {
        let payload = UiProgressEvent {
            task_id: event.task_id.clone(),
            batch_id: batch_id.map(str::to_owned),
            seq: event.seq,
            stage: mapping::stage_name(event.stage).to_owned(),
            message: event.message.clone(),
            view: mapping::progress_view_from_event(event),
            percent: event.percent,
        };
        self.publish(EVENT_PROGRESS, &payload);
    }

    /// batch 事件：先更新批量会话（逐项状态），再发投影后的批量总进度。
    ///
    /// ItemProgress 事件同时发一条带 batch_id 的 progress（任务页行内进度也需要）；
    /// ItemFinished 把容器/失败原因写进任务上下文（TaskRow 的展示字段来源）。
    pub fn batch(&self, batch_id: &str, event: &BatchEvent) {
        let projected = self.runtime.with_batch(batch_id, |slot| {
            let session = slot?;
            let update = session.apply_event(event);
            Some((update, session.progress(), session.list_name.clone()))
        });
        let Some((update, progress, list_name)) = projected else {
            return;
        };
        let payload = UiBatchEvent {
            batch_id: batch_id.to_owned(),
            kind: update.kind.clone(),
            index: update.index,
            title: update.title.clone(),
            task_id: update.task_id.clone(),
            outcome: update.outcome.clone(),
            error: update.error.clone(),
            list_name: list_name.clone(),
            progress: progress.clone(),
        };
        self.publish(EVENT_BATCH, &payload);

        match &event.kind {
            BatchEventKind::ItemProgress { event, .. } => {
                self.progress(event, Some(batch_id));
            }
            BatchEventKind::ItemFinished {
                task_id, outcome, ..
            } => {
                if let Some(task_id) = task_id {
                    let mut meta = TaskMeta {
                        list_name: list_name.clone(),
                        ..TaskMeta::default()
                    };
                    match outcome {
                        BatchOutcome::Completed { path } => {
                            meta.container = mapping::container_from_path(path);
                            meta.path = Some(path.display().to_string());
                        }
                        BatchOutcome::Failed { error } => {
                            meta.error = Some(error.message.clone());
                        }
                        _ => {}
                    }
                    self.runtime.merge_task_meta(task_id, meta);
                    self.tasks_changed("task-finished", Some(task_id), Some(batch_id), None);
                }
            }
            BatchEventKind::Summary => {
                self.tasks_changed("batch-finished", None, Some(batch_id), None);
            }
            BatchEventKind::ItemStarted { .. } => {}
        }
    }

    /// 批量最终报告校正（事件丢失时兜底；不重复发 batch 事件）。
    ///
    /// 同时把报告里的逐项终态回填任务上下文（容器/交付路径/失败原因）——
    /// 即使 ItemFinished 事件丢失，「打开文件」也能在批量完成后生效。
    pub fn batch_report(&self, batch_id: &str, report: &driver::BatchReport) {
        self.runtime.with_batch(batch_id, |slot| {
            if let Some(session) = slot {
                session.apply_report(report);
            }
        });
        for entry in &report.items {
            let Some(task_id) = entry.task_id.as_deref() else {
                continue;
            };
            let mut meta = TaskMeta::default();
            match &entry.outcome {
                BatchOutcome::Completed { path } => {
                    meta.container = mapping::container_from_path(path);
                    meta.path = Some(path.display().to_string());
                }
                BatchOutcome::Failed { error } => {
                    meta.error = Some(error.message.clone());
                }
                _ => {}
            }
            if meta != TaskMeta::default() {
                self.runtime.merge_task_meta(task_id, meta);
            }
        }
    }

    /// 任务库变更通知（前端收到后重新 tasks_list）。
    pub fn tasks_changed(
        &self,
        reason: &str,
        task_id: Option<&str>,
        batch_id: Option<&str>,
        message: Option<&str>,
    ) {
        let payload = TasksChangedEvent {
            reason: reason.to_owned(),
            task_id: task_id.map(str::to_owned),
            batch_id: batch_id.map(str::to_owned),
            message: message.map(str::to_owned),
        };
        self.publish(EVENT_TASKS, &payload);
    }

    /// 登录态变更。
    pub fn login(&self, source: &str, status: &LoginStatusView) {
        let payload = LoginEvent {
            source: source.to_owned(),
            status: status.clone(),
        };
        self.publish(EVENT_LOGIN, &payload);
    }
}

/// 空进度聚合（测试/夹具初始值）。
pub fn empty_batch_progress(total: usize) -> BatchProgress {
    let mut progress = BatchProgress {
        total,
        ..BatchProgress::default()
    };
    progress.recompute();
    progress
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{BatchSession, ModeFlags};
    use driver::{BatchEventKind, BatchItemRef, ProgressEvent, Stage};

    fn bridge() -> (EventBridge, Arc<RecordingSink>, Arc<Runtime>) {
        let sink = Arc::new(RecordingSink::default());
        let runtime = Arc::new(Runtime::new(ModeFlags {
            fixture: false,
            test: true,
        }));
        (
            EventBridge::new(sink.clone(), runtime.clone()),
            sink,
            runtime,
        )
    }

    fn progress_event(task_id: &str, downloaded: u64, total: Option<u64>) -> ProgressEvent {
        ProgressEvent {
            task_id: task_id.into(),
            seq: 1,
            stage: Stage::Download,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: Some(1024.0),
            percent: 50.0,
            message: "下载中".into(),
        }
    }

    fn item_ref(index: usize) -> BatchItemRef {
        BatchItemRef {
            index,
            title: format!("条目{index}"),
            bvid: Some(format!("BV{index}")),
            aid: None,
            ep_id: None,
            input: Some(format!("BV{index}")),
        }
    }

    fn batch_event(kind: BatchEventKind) -> BatchEvent {
        BatchEvent {
            kind,
            total: 1,
            finished: 0,
            succeeded: 0,
            failed: 0,
            skipped: 0,
            unsupported: 0,
            paused: 0,
            cancelled: 0,
        }
    }

    #[test]
    fn progress_event_is_projected_and_recorded() {
        let (bridge, sink, runtime) = bridge();
        bridge.progress(&progress_event("t1", 5, Some(10)), Some("b1"));
        let payload = sink.last(EVENT_PROGRESS).expect("progress 事件");
        assert_eq!(payload["task_id"], "t1");
        assert_eq!(payload["batch_id"], "b1");
        assert_eq!(payload["stage"], "download");
        assert_eq!(payload["view"]["percent_text"], "50.0%");
        assert_eq!(payload["view"]["speed_text"], "1.0 KiB/s");
        assert_eq!(payload["percent"], 50.0);
        // 夹具/测试模式保留事件日志。
        assert_eq!(runtime.event_log().len(), 1);
    }

    #[test]
    fn batch_events_update_session_and_emit_progress() {
        let (bridge, sink, runtime) = bridge();
        let session = BatchSession::new(
            "b1",
            Some("收藏夹".into()),
            vec![mapping::batch_item_from_ref(&item_ref(0))],
        );
        runtime.create_batch(session);

        bridge.batch(
            "b1",
            &batch_event(BatchEventKind::ItemStarted { item: item_ref(0) }),
        );
        let started = sink.last(EVENT_BATCH).expect("batch 事件");
        assert_eq!(started["kind"], "item-started");
        assert_eq!(started["index"], 0);

        bridge.batch(
            "b1",
            &batch_event(BatchEventKind::ItemProgress {
                item: item_ref(0),
                event: progress_event("t0", 5, Some(10)),
            }),
        );
        let batch_payload = sink.last(EVENT_BATCH).unwrap();
        assert_eq!(batch_payload["kind"], "item-progress");
        assert_eq!(batch_payload["task_id"], "t0");
        assert_eq!(batch_payload["progress"]["running"], 1);
        // 同时发了一条带 batch_id 的 progress。
        let progress_payload = sink.last(EVENT_PROGRESS).unwrap();
        assert_eq!(progress_payload["batch_id"], "b1");
        assert_eq!(progress_payload["task_id"], "t0");

        bridge.batch(
            "b1",
            &batch_event(BatchEventKind::ItemFinished {
                item: item_ref(0),
                task_id: Some("t0".into()),
                outcome: BatchOutcome::Completed {
                    path: std::path::PathBuf::from("D:/out/a.MP4"),
                },
            }),
        );
        let finished = sink.last(EVENT_BATCH).unwrap();
        assert_eq!(finished["kind"], "item-finished");
        assert_eq!(finished["outcome"], "completed");
        assert_eq!(finished["progress"]["succeeded"], 1);
        // 容器/交付路径写进任务上下文（TaskRow.container / TaskRow.path 来源）。
        let meta = runtime.task_meta("t0").expect("任务上下文");
        assert_eq!(meta.container.as_deref(), Some("mp4"));
        assert_eq!(meta.path.as_deref(), Some("D:/out/a.MP4"));
        assert_eq!(meta.list_name.as_deref(), Some("收藏夹"));
        // 库变更通知。
        let tasks = sink.last(EVENT_TASKS).expect("tasks 事件");
        assert_eq!(tasks["reason"], "task-finished");
        assert_eq!(tasks["task_id"], "t0");

        bridge.batch("b1", &batch_event(BatchEventKind::Summary));
        let summary = sink.last(EVENT_BATCH).unwrap();
        assert_eq!(summary["kind"], "summary");
        assert_eq!(summary["progress"]["finished"], 1);
        assert!(runtime.batch("b1").unwrap().finished);
        assert_eq!(sink.last(EVENT_TASKS).unwrap()["reason"], "batch-finished");
    }

    #[test]
    fn failed_item_records_error_and_batch_finished_reason() {
        let (bridge, sink, runtime) = bridge();
        runtime.create_batch(BatchSession::new(
            "b1",
            None,
            vec![mapping::batch_item_from_ref(&item_ref(0))],
        ));
        bridge.batch(
            "b1",
            &batch_event(BatchEventKind::ItemFinished {
                item: item_ref(0),
                task_id: Some("t0".into()),
                outcome: BatchOutcome::Failed {
                    error: contract::Error::fatal(0, "网络错误"),
                },
            }),
        );
        assert_eq!(
            runtime.task_meta("t0").unwrap().error.as_deref(),
            Some("网络错误")
        );
        assert_eq!(sink.last(EVENT_TASKS).unwrap()["reason"], "task-finished");
    }

    #[test]
    fn batch_report_backfills_path_and_error_when_events_lost() {
        let (bridge, _sink, runtime) = bridge();
        runtime.create_batch(BatchSession::new("b1", None, vec![]));
        // 模拟 ItemFinished 事件丢失：只有最终报告到达。
        let report = driver::BatchReport {
            status: driver::BatchStatus::PartiallyFailed,
            items: vec![
                driver::BatchItemReport {
                    item: item_ref(0),
                    task_id: Some("t-ok".into()),
                    outcome: BatchOutcome::Completed {
                        path: std::path::PathBuf::from("D:/out/ok.mp4"),
                    },
                },
                driver::BatchItemReport {
                    item: item_ref(1),
                    task_id: Some("t-bad".into()),
                    outcome: BatchOutcome::Failed {
                        error: contract::Error::fatal(0, "网络错误"),
                    },
                },
            ],
            warnings: vec![],
            succeeded: 1,
            failed: 1,
            skipped: 0,
            unsupported: 0,
            paused: 0,
            cancelled: 0,
        };
        bridge.batch_report("b1", &report);
        let ok = runtime.task_meta("t-ok").expect("完成任务上下文");
        assert_eq!(ok.path.as_deref(), Some("D:/out/ok.mp4"));
        assert_eq!(ok.container.as_deref(), Some("mp4"));
        let bad = runtime.task_meta("t-bad").expect("失败任务上下文");
        assert_eq!(bad.error.as_deref(), Some("网络错误"));
        assert!(bad.path.is_none());
    }

    #[test]
    fn unknown_batch_is_ignored_without_panicking() {
        let (bridge, sink, _runtime) = bridge();
        bridge.batch("missing", &batch_event(BatchEventKind::Summary));
        assert!(sink.events().is_empty());
    }

    #[test]
    fn login_and_tasks_changed_events_serialize() {
        let (bridge, sink, _runtime) = bridge();
        bridge.login(
            "qr",
            &LoginStatusView {
                logged_in: true,
                uname: "用户".into(),
                mid: Some(1),
            },
        );
        let payload = sink.last(EVENT_LOGIN).unwrap();
        assert_eq!(payload["source"], "qr");
        assert_eq!(payload["status"]["uname"], "用户");

        bridge.tasks_changed("queued", Some("t1"), None, None);
        let payload = sink.last(EVENT_TASKS).unwrap();
        assert_eq!(payload["reason"], "queued");
        assert_eq!(payload["task_id"], "t1");
        assert!(payload["batch_id"].is_null());
    }

    #[test]
    fn empty_batch_progress_recomputes_text() {
        let progress = empty_batch_progress(3);
        assert_eq!(progress.total, 3);
        assert_eq!(progress.percent_text, "0.0%");
        assert!(progress.summary_text.contains("总进度 0/3"));
    }
}
