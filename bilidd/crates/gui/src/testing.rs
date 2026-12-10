//! 离线测试夹具：脚本化 Backend 桩 + 样例数据 + 录制事件出口的组合。
//!
//! 仅 cfg(test) 编译：命令/事件桥/夹具泵的单测都通过它驱动，**不发真实请求**。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use contract::{
    Error, FileRole, FileSpec, MediaKind, ProgressSnapshot, ResolvedMedia, Result,
    StreamPreference, TaskIdentity, TaskStatus,
};
use driver::{
    BatchCallback, BatchEvent, BatchEventKind, BatchItemRef, BatchItemReport, BatchOptions,
    BatchOutcome, BatchReport, BatchStatus, ListItem, ListItemKind, LoginState, MediaList,
    ProgressCallback, ProgressEvent, QrLoginFlow, QrPollOutcome, RefreshOutcome, Stage, StoredTask,
};

use crate::backend::Backend;
use crate::config::ConfigService;
use crate::events::{EventSink, RecordingSink};
use crate::state::{AppState, ModeFlags, Runtime};

/// 脚本化内核桩：按测试设置返回固定数据/事件，并记录调用。
#[derive(Default)]
pub struct ScriptedBackend {
    /// resolve 返回的媒体（None → 报错）。
    pub media: Mutex<Option<ResolvedMedia>>,
    /// resolve 错误（优先于 media）。
    pub resolve_error: Mutex<Option<Error>>,
    /// resolve_list 返回的列表。
    pub list: Mutex<Option<MediaList>>,
    /// resolve_list 错误。
    pub list_error: Mutex<Option<Error>>,
    /// download 期间回放的单任务进度事件。
    pub download_events: Mutex<Vec<ProgressEvent>>,
    /// download 返回路径。
    pub download_path: Mutex<Option<PathBuf>>,
    /// download 错误。
    pub download_error: Mutex<Option<Error>>,
    /// download_many 期间回放的批量事件。
    pub batch_events: Mutex<Vec<BatchEvent>>,
    /// download_many 返回报告。
    pub batch_report: Mutex<Option<BatchReport>>,
    /// download_many 错误。
    pub batch_error: Mutex<Option<Error>>,
    /// refresh 返回（None → NotNeeded）。
    pub refresh_outcome: Mutex<Option<RefreshOutcome>>,
    /// 导入凭证记录。
    #[allow(clippy::type_complexity)]
    pub imported: Mutex<Vec<(Vec<(String, String)>, Option<String>)>>,
    /// 控制调用记录（pause/resume/cancel）。
    pub control: Mutex<Vec<&'static str>>,
    /// 进行中任务表。
    pub in_progress: Mutex<Vec<StoredTask>>,
    /// 已完成任务表。
    pub completed: Mutex<Vec<StoredTask>>,
    /// 删除记录（task_id, completed）。
    pub deleted: Mutex<Vec<(String, bool)>>,
    /// store 异步错误槽。
    pub store_errors: Mutex<Vec<Error>>,
    /// 调用记录（诊断/断言）。
    pub calls: Mutex<Vec<String>>,
    /// resolve_with 调用记录（input + 本次传入的偏好）。
    pub resolve_with_calls: Mutex<Vec<(String, StreamPreference)>>,
    /// download_many 收到的批量选项（批量手选偏好透传断言）。
    pub batch_options_seen: Mutex<Vec<BatchOptions>>,
}

impl ScriptedBackend {
    fn record(&self, call: impl Into<String>) {
        self.calls.lock().expect("调用记录锁").push(call.into());
    }

    /// 读取脚本化媒体（不记录调用；resolve / resolve_with 共用）。
    fn scripted_media(&self) -> Result<ResolvedMedia> {
        if let Some(error) = self.resolve_error.lock().expect("resolve 错误锁").clone() {
            return Err(error);
        }
        self.media
            .lock()
            .expect("媒体锁")
            .clone()
            .ok_or_else(|| Error::fatal(0, "脚本桩未配置媒体"))
    }
}

#[async_trait]
impl Backend for ScriptedBackend {
    async fn login_status(&self) -> Result<Option<LoginState>> {
        self.record("login_status");
        Ok(None)
    }

    async fn login_qr(&self) -> Result<QrLoginFlow> {
        Err(Error::fatal(0, "脚本桩/夹具模式不提供扫码登录"))
    }

    async fn login_poll(&self, _flow: &QrLoginFlow) -> Result<QrPollOutcome> {
        Err(Error::fatal(0, "脚本桩/夹具模式不提供扫码登录"))
    }

    async fn login_cookie(&self, _raw: &str) -> Result<LoginState> {
        Err(Error::fatal(0, "脚本桩/夹具模式不支持 Cookie 登录"))
    }

    async fn refresh(&self) -> Result<RefreshOutcome> {
        self.record("refresh");
        Ok(self
            .refresh_outcome
            .lock()
            .expect("refresh 锁")
            .take()
            .unwrap_or(RefreshOutcome::NotNeeded))
    }

    fn import_credentials(
        &self,
        cookies: &[(String, String)],
        refresh_token: Option<String>,
    ) -> Result<()> {
        self.record("import_credentials");
        self.imported
            .lock()
            .expect("导入锁")
            .push((cookies.to_vec(), refresh_token));
        Ok(())
    }

    fn logout(&self) -> Result<()> {
        self.record("logout");
        Ok(())
    }

    async fn resolve(&self, input: &str) -> Result<ResolvedMedia> {
        self.record(format!("resolve:{input}"));
        self.scripted_media()
    }

    async fn resolve_with(&self, input: &str, pref: StreamPreference) -> Result<ResolvedMedia> {
        self.record(format!("resolve_with:{input}"));
        self.resolve_with_calls
            .lock()
            .expect("resolve_with 记录锁")
            .push((input.to_owned(), pref.clone()));
        // 脚本桩按偏好选档：与夹具同源的可见回显（记录原始偏好供断言）。
        let mut media = self.scripted_media()?;
        crate::fixture::apply_fixture_preference(&mut media, &pref);
        Ok(media)
    }

    async fn resolve_list(&self, input: &str) -> Result<MediaList> {
        self.record(format!("resolve_list:{input}"));
        if let Some(error) = self.list_error.lock().expect("列表错误锁").clone() {
            return Err(error);
        }
        self.list
            .lock()
            .expect("列表锁")
            .clone()
            .ok_or_else(|| Error::fatal(0, "脚本桩未配置列表"))
    }

    async fn download(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<PathBuf>,
        on_event: Option<ProgressCallback>,
    ) -> Result<PathBuf> {
        self.record(format!("download:{}:{out_dir:?}", media.title));
        if let Some(callback) = &on_event {
            for event in self.download_events.lock().expect("下载事件锁").iter() {
                callback(event);
            }
        }
        if let Some(error) = self.download_error.lock().expect("下载错误锁").clone() {
            return Err(error);
        }
        self.download_path
            .lock()
            .expect("下载路径锁")
            .clone()
            .ok_or_else(|| Error::fatal(0, "脚本桩未配置下载结果"))
    }

    async fn download_with_stem(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<PathBuf>,
        final_stem: &str,
        on_event: Option<ProgressCallback>,
    ) -> Result<PathBuf> {
        self.record(format!("download_with_stem:{final_stem}"));
        self.download(media, out_dir, on_event).await
    }

    async fn download_many(
        &self,
        list: &MediaList,
        out_dir: Option<PathBuf>,
        options: BatchOptions,
        on_event: Option<BatchCallback>,
    ) -> Result<BatchReport> {
        self.record(format!("download_many:{}:{out_dir:?}", list.items.len()));
        self.batch_options_seen
            .lock()
            .expect("批量选项记录锁")
            .push(options);
        if let Some(callback) = &on_event {
            for event in self.batch_events.lock().expect("批量事件锁").iter() {
                callback(event);
            }
        }
        if let Some(error) = self.batch_error.lock().expect("批量错误锁").clone() {
            return Err(error);
        }
        self.batch_report
            .lock()
            .expect("批量报告锁")
            .clone()
            .ok_or_else(|| Error::fatal(0, "脚本桩未配置批量报告"))
    }

    fn pause(&self) -> bool {
        self.control.lock().expect("控制锁").push("pause");
        true
    }

    fn resume(&self) -> bool {
        self.control.lock().expect("控制锁").push("resume");
        true
    }

    fn cancel(&self) -> bool {
        self.control.lock().expect("控制锁").push("cancel");
        true
    }

    fn list_tasks(&self, completed: bool, limit: Option<usize>) -> Result<Vec<StoredTask>> {
        self.record(format!("list_tasks:{completed}"));
        let source = if completed {
            self.completed.lock().expect("已完成表锁")
        } else {
            self.in_progress.lock().expect("进行中表锁")
        };
        let tasks: Vec<StoredTask> = source
            .iter()
            .take(limit.unwrap_or(usize::MAX))
            .cloned()
            .collect();
        Ok(tasks)
    }

    fn delete_task(&self, task_id: &str, completed: bool) -> Result<()> {
        self.record(format!("delete_task:{task_id}:{completed}"));
        self.deleted
            .lock()
            .expect("删除锁")
            .push((task_id.to_owned(), completed));
        Ok(())
    }

    fn take_store_errors(&self) -> Vec<Error> {
        std::mem::take(&mut *self.store_errors.lock().expect("错误槽锁"))
    }

    fn task_id_for(&self, identity: &TaskIdentity) -> String {
        let key = identity
            .bvid
            .clone()
            .or_else(|| identity.aid.map(|aid| format!("av{aid}")))
            .or_else(|| identity.ep_id.map(|ep| format!("ep{ep}")))
            .unwrap_or_else(|| "unknown".to_owned());
        format!("task-{key}-{}", identity.cid)
    }

    fn shutdown(&self) -> Result<()> {
        self.record("shutdown");
        Ok(())
    }
}

/// 测试用 AppState + 录制事件出口（backend 保持可断言）。
pub struct RecordingHarness {
    /// 应用状态（命令服务的入参）。
    pub state: AppState,
    /// 录制事件出口。
    pub sink: Arc<RecordingSink>,
}

impl RecordingHarness {
    /// 构造：临时数据根 + ConfigService + 测试模式 Runtime。
    pub fn new(backend: Arc<ScriptedBackend>) -> Self {
        let dir = tempfile::tempdir().expect("临时数据根");
        let data_root = dir.path().to_path_buf();
        std::mem::forget(dir);
        let config = Arc::new(ConfigService::open(&data_root).expect("配置服务"));
        let sink = Arc::new(RecordingSink::default());
        let runtime = Arc::new(Runtime::new(ModeFlags {
            fixture: false,
            test: true,
        }));
        let events: Arc<dyn EventSink> = sink.clone();
        let state = AppState::new(
            data_root,
            Some(backend.clone() as Arc<dyn Backend>),
            None,
            events,
            config,
            runtime,
            ModeFlags {
                fixture: false,
                test: true,
            },
        );
        Self { state, sink }
    }

    /// 最近一次 tasks 事件的 reason。
    pub fn last_tasks_reason(&self) -> Option<String> {
        self.sink
            .last("tasks")
            .and_then(|payload| payload["reason"].as_str().map(str::to_owned))
    }

    /// 轮询等待某 tasks reason 出现（后台 spawn 的任务用）。
    pub async fn wait_for_tasks_reason(&self, reason: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self
                .sink
                .payloads("tasks")
                .iter()
                .any(|payload| payload["reason"].as_str() == Some(reason))
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// wait_for_tasks_reason 的断言版本（失败给出事件列表便于定位）。
    pub async fn wait_for(&self, reason: &str, timeout: Duration) {
        assert!(
            self.wait_for_tasks_reason(reason, timeout).await,
            "等待 tasks 事件 {:?} 超时；已有事件: {:?}",
            reason,
            self.sink.events()
        );
    }
}

/// 不落地 AppState 的简化构造（无需返回 harness 的测试用）。
pub fn test_state(backend: Arc<ScriptedBackend>) -> AppState {
    RecordingHarness::new(backend).state
}

/// 样例内容身份（视频 1 个分P）。
pub fn sample_identity() -> TaskIdentity {
    TaskIdentity {
        kind: MediaKind::Video,
        bvid: Some("BV1xx411c7mD".into()),
        aid: Some(1),
        cid: 11,
        ep_id: None,
        season_id: None,
        qn: 80,
        codecid: 7,
        audio_id: 30280,
    }
}

/// 样例解析结果（真实档位：1080P AVC + 192K 音频）。
pub fn sample_media() -> ResolvedMedia {
    ResolvedMedia {
        identity: sample_identity(),
        title: "示例视频".into(),
        owner: "UP主".into(),
        cover_url: Some("https://example.invalid/cover.jpg".into()),
        duration: Some(600),
        pubdate: None,
        files: vec![
            FileSpec {
                role: FileRole::Video,
                url: "https://example.invalid/v.m4s".into(),
                backup_urls: vec![],
                size: None,
                deadline: None,
                qn: 80,
                codecid: 7,
                codecs: "avc1.640032".into(),
                bandwidth: Some(4_000_000),
            },
            FileSpec {
                role: FileRole::Audio,
                url: "https://example.invalid/a.m4s".into(),
                backup_urls: vec![],
                size: None,
                deadline: None,
                qn: 30280,
                codecid: 0,
                codecs: "mp4a.40.2".into(),
                bandwidth: Some(128_000),
            },
        ],
        is_drm: false,
        is_preview: false,
        preview_allowed: false,
        available_qns: vec![80],
        available_codecs: vec![7],
        available_audios: vec![30280],
        pages: vec![],
    }
}

/// 样例批量列表（视频 + 番剧 + 不支持）。
pub fn sample_media_list() -> MediaList {
    MediaList {
        title: Some("夹具收藏夹".into()),
        total: Some(3),
        items: vec![
            ListItem {
                kind: ListItemKind::Video,
                bvid: Some("BV1xx411c7mD".into()),
                aid: Some(1),
                ep_id: None,
                season_id: None,
                page: None,
                title: "视频一".into(),
                owner: "UP一".into(),
                duration: Some(600),
                pubdate: Some(1_700_000_000),
                unsupported_reason: None,
            },
            ListItem {
                kind: ListItemKind::Bangumi,
                bvid: None,
                aid: None,
                ep_id: Some(100),
                season_id: Some(9),
                page: None,
                title: "番剧一".into(),
                owner: "出品".into(),
                duration: None,
                pubdate: None,
                unsupported_reason: None,
            },
            ListItem {
                kind: ListItemKind::Unsupported,
                bvid: None,
                aid: None,
                ep_id: None,
                season_id: None,
                page: None,
                title: "缺失身份".into(),
                owner: String::new(),
                duration: None,
                pubdate: None,
                unsupported_reason: Some("缺 bvid".into()),
            },
        ],
        warnings: vec!["第 2 页失败".into()],
    }
}

/// 样例单任务进度事件（下载 → 合并 → 完成）。
pub fn sample_progress_events() -> Vec<ProgressEvent> {
    [
        (Stage::Download, 5, Some(10), 50.0, "下载中"),
        (Stage::Download, 10, Some(10), 100.0, "下载完成，准备合并"),
        (Stage::Merge, 10, Some(10), 50.0, "合并中"),
        (Stage::Completed, 10, Some(10), 100.0, "完成"),
    ]
    .into_iter()
    .enumerate()
    .map(
        |(index, (stage, downloaded, total, percent, message))| ProgressEvent {
            task_id: "task-BV1xx411c7mD-11".into(),
            seq: index as u64 + 1,
            stage,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: if stage == Stage::Download {
                Some(1024.0)
            } else {
                None
            },
            percent,
            message: message.into(),
        },
    )
    .collect()
}

fn batch_item_ref(index: usize, title: &str, bvid: Option<&str>) -> BatchItemRef {
    BatchItemRef {
        index,
        title: title.to_owned(),
        bvid: bvid.map(str::to_owned),
        aid: None,
        ep_id: None,
        input: bvid.map(str::to_owned),
    }
}

fn batch_event(
    kind: BatchEventKind,
    finished: usize,
    succeeded: usize,
    failed: usize,
    skipped: usize,
    unsupported: usize,
) -> BatchEvent {
    BatchEvent {
        kind,
        total: 3,
        finished,
        succeeded,
        failed,
        skipped,
        unsupported,
        paused: 0,
        cancelled: 0,
    }
}

/// 样例批量事件（3 项：完成 / 跳过 / 不支持 + Summary）。
pub fn sample_batch_events() -> Vec<BatchEvent> {
    let item0 = batch_item_ref(0, "视频一", Some("BV1xx411c7mD"));
    let item1 = batch_item_ref(1, "番剧一", None);
    let item2 = batch_item_ref(2, "缺失身份", None);
    let progress = ProgressEvent {
        task_id: "fixture-task-0".into(),
        seq: 1,
        stage: Stage::Download,
        downloaded_bytes: 5,
        total_bytes: Some(10),
        speed_bps: Some(1024.0),
        percent: 50.0,
        message: "下载中".into(),
    };
    vec![
        batch_event(
            BatchEventKind::ItemStarted {
                item: item0.clone(),
            },
            0,
            0,
            0,
            0,
            0,
        ),
        batch_event(
            BatchEventKind::ItemProgress {
                item: item0.clone(),
                event: progress,
            },
            0,
            0,
            0,
            0,
            0,
        ),
        batch_event(
            BatchEventKind::ItemFinished {
                item: item0.clone(),
                task_id: Some("fixture-task-0".into()),
                outcome: BatchOutcome::Completed {
                    path: PathBuf::from("D:/out/视频一.mp4"),
                },
            },
            1,
            1,
            0,
            0,
            0,
        ),
        batch_event(
            BatchEventKind::ItemFinished {
                item: item1,
                task_id: None,
                outcome: BatchOutcome::Skipped {
                    reason: "已完成".into(),
                },
            },
            2,
            1,
            0,
            1,
            0,
        ),
        batch_event(
            BatchEventKind::ItemFinished {
                item: item2,
                task_id: None,
                outcome: BatchOutcome::Unsupported {
                    reason: "缺 bvid".into(),
                },
            },
            3,
            1,
            0,
            1,
            1,
        ),
        batch_event(BatchEventKind::Summary, 3, 1, 0, 1, 1),
    ]
}

/// 样例批量报告（与 sample_batch_events 的终态一致）。
pub fn sample_batch_report() -> BatchReport {
    BatchReport {
        status: BatchStatus::Completed,
        items: vec![
            BatchItemReport {
                item: batch_item_ref(0, "视频一", Some("BV1xx411c7mD")),
                task_id: Some("fixture-task-0".into()),
                outcome: BatchOutcome::Completed {
                    path: PathBuf::from("D:/out/视频一.mp4"),
                },
            },
            BatchItemReport {
                item: batch_item_ref(1, "番剧一", None),
                task_id: None,
                outcome: BatchOutcome::Skipped {
                    reason: "已完成".into(),
                },
            },
            BatchItemReport {
                item: batch_item_ref(2, "缺失身份", None),
                task_id: None,
                outcome: BatchOutcome::Unsupported {
                    reason: "缺 bvid".into(),
                },
            },
        ],
        warnings: vec![],
        succeeded: 1,
        failed: 0,
        skipped: 1,
        unsupported: 1,
        paused: 0,
        cancelled: 0,
    }
}

/// 样例 StoredTask（进行中状态，下载 5/10 MiB）。
pub fn sample_stored_task(task_id: &str, title: &str) -> StoredTask {
    let mut task = StoredTask::new(task_id, sample_identity(), title, 1_700_000_000);
    task.owner = "UP主".into();
    task.snapshot = ProgressSnapshot {
        task_id: task_id.to_owned(),
        seq: 1,
        status: TaskStatus::Downloading,
        downloaded_bytes: 5 * 1024 * 1024,
        total_bytes: Some(10 * 1024 * 1024),
        speed_bps: Some(1024.0 * 1024.0),
        chunk_offsets: BTreeMap::new(),
    };
    task
}
