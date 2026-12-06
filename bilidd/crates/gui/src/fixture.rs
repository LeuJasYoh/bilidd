//! 夹具模式（--fixture）：不登录、不发真实请求，UI 走真实命令/事件路径（R10/G5）。
//!
//! 两部分：
//! - FixtureBackend：Backend 的离线实现（解析/下载/批量/任务库全返回固定数据；
//!   下载用定时进度回调模拟，不碰网络；产物写到 data-dir/downloads 下的空文件）；
//! - FixturePump：定时把 progress/batch/tasks 事件推给前端（走真实 EventBridge），
//!   让未操作时的界面也有稳定动效（G5 截图/回放用）。

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use contract::{
    Error, FileRole, FileSpec, MediaKind, ProgressSnapshot, ResolvedMedia, Result as CoreResult,
    StreamPreference, TaskIdentity, TaskStatus,
};
use driver::{
    BatchCallback, BatchEvent, BatchEventKind, BatchItemRef, BatchItemReport, BatchOptions,
    BatchOutcome, BatchReport, BatchStatus, ListItem, ListItemKind, LoginState, MediaList,
    ProgressCallback, ProgressEvent, QrLoginFlow, QrPollOutcome, RefreshOutcome, Stage, StoredTask,
};
use ui_logic::{aggregate_batch, BatchItem, BatchItemState};

use crate::backend::Backend;
use crate::events::EventBridge;
use crate::state::BatchSession;

/// 夹具数据根下的输出子目录名（与 DriverConfig 默认一致）。
const FIXTURE_OUTPUT_DIR: &str = "downloads";
/// 夹具下载模拟的总字节数。
const FIXTURE_TOTAL_BYTES: u64 = 12 * 1024 * 1024;

/// 离线夹具内核：所有方法返回固定数据，下载用定时回调模拟。
pub struct FixtureBackend {
    data_root: PathBuf,
}

impl FixtureBackend {
    /// 由数据根构造（产物写 data-dir/downloads）。
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self {
            data_root: data_root.into(),
        }
    }

    /// 稳定夹具任务 id（与 Backend::task_id_for 同源）。
    fn fixture_task_id(identity: &TaskIdentity) -> String {
        let key = identity
            .bvid
            .clone()
            .or_else(|| identity.aid.map(|aid| format!("av{aid}")))
            .or_else(|| identity.ep_id.map(|ep| format!("ep{ep}")))
            .unwrap_or_else(|| "unknown".to_owned());
        format!("fixture-task-{key}-{}", identity.cid)
    }

    /// 夹具任务库（进行中表 + 已完成表按状态划分）。
    fn fixture_tasks(&self) -> Vec<StoredTask> {
        vec![
            fixture_stored(
                0,
                "fixture-1",
                "【4K HDR】城市夜景延时摄影 · 重制版",
                "影像记录者",
                TaskStatus::Downloading,
                0.45,
                Some(1.0),
                120,
                1_700_000_300,
                None,
            ),
            fixture_stored(
                1,
                "fixture-2",
                "直播回放 · 深夜电台（总量未知）",
                "直播姬",
                TaskStatus::Downloading,
                0.2,
                None,
                80,
                1_700_000_200,
                None,
            ),
            fixture_stored(
                2,
                "fixture-3",
                "游戏实况 精选剪辑",
                "老番茄",
                TaskStatus::Paused,
                0.62,
                Some(1.0),
                80,
                1_700_000_100,
                None,
            ),
            fixture_stored(
                3,
                "fixture-4",
                "番剧：间谍过家家 第 12 话",
                "番剧搬运工",
                TaskStatus::Failed,
                0.34,
                Some(1.0),
                80,
                1_700_000_050,
                None,
            ),
            fixture_stored(
                4,
                "fixture-5",
                "城市夜景延时摄影合集",
                "影像记录者",
                TaskStatus::Completed,
                1.0,
                Some(1.0),
                80,
                1_699_999_000,
                Some(1_699_999_800),
            ),
            fixture_stored(
                5,
                "fixture-6",
                "编程教程：Rust 入门到实践",
                "码农高天",
                TaskStatus::Completed,
                1.0,
                Some(1.0),
                116,
                1_699_998_000,
                Some(1_699_998_600),
            ),
        ]
    }

    fn ensure_output_dir(&self) -> CoreResult<PathBuf> {
        let dir = self.data_root.join(FIXTURE_OUTPUT_DIR);
        std::fs::create_dir_all(&dir).map_err(|error| {
            Error::fatal(
                0,
                format!("夹具模式创建输出目录失败（{}）: {error}", dir.display()),
            )
        })?;
        Ok(dir)
    }

    fn write_fixture_file(&self, dir: &std::path::Path, stem: &str) -> CoreResult<PathBuf> {
        let path = dir.join(format!("{stem}.mp4"));
        std::fs::write(&path, b"bilidd fixture")
            .map_err(|error| Error::fatal(0, format!("夹具模式写文件失败: {error}")))?;
        Ok(path)
    }
}

/// 构造一条夹具 StoredTask（进度按比例；downloaded_ratio=0.45 表示 45%）。
#[allow(clippy::too_many_arguments)]
fn fixture_stored(
    index: u64,
    task_id: &str,
    title: &str,
    owner: &str,
    status: TaskStatus,
    downloaded_ratio: f64,
    total_mib: Option<f64>,
    qn: u32,
    created_time: i64,
    completed_time: Option<i64>,
) -> StoredTask {
    let identity = TaskIdentity {
        kind: MediaKind::Video,
        bvid: Some(format!("BV1fixture{index:02}")),
        aid: Some(90_000 + index),
        cid: 1000 + index,
        ep_id: None,
        season_id: None,
        qn,
        codecid: 7,
        audio_id: 30280,
    };
    let total_bytes = total_mib.map(|mib| (mib * 1024.0 * 1024.0) as u64);
    let downloaded_bytes = total_bytes
        .map(|total| (total as f64 * downloaded_ratio.clamp(0.0, 1.0)) as u64)
        .unwrap_or((downloaded_ratio * 32.0 * 1024.0 * 1024.0) as u64);
    let mut task = StoredTask::new(task_id, identity, title, created_time);
    task.owner = owner.to_owned();
    task.completed_time = completed_time;
    task.snapshot = ProgressSnapshot {
        task_id: task_id.to_owned(),
        seq: 7,
        status,
        downloaded_bytes,
        total_bytes,
        speed_bps: if status == TaskStatus::Downloading {
            Some(6.0 * 1024.0 * 1024.0)
        } else {
            None
        },
        chunk_offsets: Default::default(),
    };
    task
}

#[async_trait]
impl Backend for FixtureBackend {
    async fn login_status(&self) -> CoreResult<Option<LoginState>> {
        // 夹具模式不登录（前端走未登录态 UI）。
        Ok(None)
    }

    async fn login_qr(&self) -> CoreResult<QrLoginFlow> {
        Err(Error::fatal(
            0,
            "夹具模式不提供扫码登录（--fixture 不发真实请求）",
        ))
    }

    async fn login_poll(&self, _flow: &QrLoginFlow) -> CoreResult<QrPollOutcome> {
        Err(Error::fatal(0, "夹具模式不提供扫码登录"))
    }

    async fn login_cookie(&self, _raw: &str) -> CoreResult<LoginState> {
        Err(Error::fatal(0, "夹具模式不支持 Cookie 登录"))
    }

    async fn refresh(&self) -> CoreResult<RefreshOutcome> {
        Ok(RefreshOutcome::NotNeeded)
    }

    fn import_credentials(
        &self,
        _cookies: &[(String, String)],
        _refresh_token: Option<String>,
    ) -> CoreResult<()> {
        Err(Error::fatal(0, "夹具模式不支持导入凭证"))
    }

    fn logout(&self) -> CoreResult<()> {
        // 夹具模式本就不登录：退出等价成功（前端仍走真实命令/事件路径）。
        Ok(())
    }

    async fn resolve(&self, _input: &str) -> CoreResult<ResolvedMedia> {
        Ok(fixture_media())
    }

    async fn resolve_with(
        &self,
        _input: &str,
        pref: StreamPreference,
    ) -> CoreResult<ResolvedMedia> {
        // 夹具没有真实档位表：把偏好落到身份上，让 GUI 手选在 --fixture 下可见。
        let mut media = fixture_media();
        apply_fixture_preference(&mut media, &pref);
        Ok(media)
    }

    async fn resolve_list(&self, _input: &str) -> CoreResult<MediaList> {
        Ok(fixture_list())
    }

    async fn download(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<PathBuf>,
        on_event: Option<ProgressCallback>,
    ) -> CoreResult<PathBuf> {
        let task_id = Self::fixture_task_id(&media.identity);
        for step in 0..=4u64 {
            let downloaded = FIXTURE_TOTAL_BYTES * step / 4;
            if let Some(callback) = &on_event {
                callback(&ProgressEvent {
                    task_id: task_id.clone(),
                    seq: step + 1,
                    stage: if step == 4 {
                        Stage::Merge
                    } else {
                        Stage::Download
                    },
                    downloaded_bytes: downloaded,
                    total_bytes: Some(FIXTURE_TOTAL_BYTES),
                    speed_bps: if step == 4 {
                        None
                    } else {
                        Some(6.0 * 1024.0 * 1024.0)
                    },
                    percent: step as f64 / 4.0 * 100.0,
                    message: if step == 4 {
                        "夹具合并中".to_owned()
                    } else {
                        "夹具下载中".to_owned()
                    },
                });
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        if let Some(callback) = &on_event {
            callback(&ProgressEvent {
                task_id: task_id.clone(),
                seq: 6,
                stage: Stage::Completed,
                downloaded_bytes: FIXTURE_TOTAL_BYTES,
                total_bytes: Some(FIXTURE_TOTAL_BYTES),
                speed_bps: None,
                percent: 100.0,
                message: "完成".to_owned(),
            });
        }
        let dir = match out_dir {
            Some(dir) => {
                std::fs::create_dir_all(&dir).map_err(|error| {
                    Error::fatal(0, format!("夹具模式创建输出目录失败: {error}"))
                })?;
                dir
            }
            None => self.ensure_output_dir()?,
        };
        self.write_fixture_file(&dir, &media.title)
    }

    async fn download_with_stem(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<PathBuf>,
        final_stem: &str,
        on_event: Option<ProgressCallback>,
    ) -> CoreResult<PathBuf> {
        let _ = self.download(media, out_dir.clone(), on_event).await?;
        let dir = match out_dir {
            Some(dir) => dir,
            None => self.ensure_output_dir()?,
        };
        self.write_fixture_file(&dir, final_stem)
    }

    async fn download_many(
        &self,
        list: &MediaList,
        out_dir: Option<PathBuf>,
        _options: BatchOptions,
        on_event: Option<BatchCallback>,
    ) -> CoreResult<BatchReport> {
        let total = list.items.len();
        let mut items: Vec<BatchItem> = list
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| BatchItem {
                index,
                title: item.title.clone(),
                state: BatchItemState::Pending,
                downloaded_bytes: 0,
                total_bytes: None,
                speed_bps: None,
            })
            .collect();
        let mut reports: Vec<BatchItemReport> = Vec::new();
        let mut succeeded = 0usize;
        let failed = 0usize;
        let skipped = 0usize;
        let mut unsupported = 0usize;
        let dir = match &out_dir {
            Some(dir) => dir.clone(),
            None => self.ensure_output_dir()?,
        };
        std::fs::create_dir_all(&dir)
            .map_err(|error| Error::fatal(0, format!("夹具模式创建输出目录失败: {error}")))?;

        for (index, item) in list.items.iter().enumerate() {
            let item_ref = BatchItemRef {
                index,
                title: item.title.clone(),
                bvid: item.bvid.clone(),
                aid: item.aid,
                ep_id: item.ep_id,
                input: None,
            };
            if let Some(callback) = &on_event {
                callback(&fixture_batch_event(
                    BatchEventKind::ItemStarted {
                        item: item_ref.clone(),
                    },
                    total,
                    succeeded,
                    failed,
                    skipped,
                    unsupported,
                ));
            }
            items[index].state = BatchItemState::Running;

            if item.kind == ListItemKind::Unsupported {
                unsupported += 1;
                let outcome = BatchOutcome::Unsupported {
                    reason: item
                        .unsupported_reason
                        .clone()
                        .unwrap_or_else(|| "夹具不支持项".to_owned()),
                };
                items[index].state = BatchItemState::Unsupported;
                if let Some(callback) = &on_event {
                    callback(&fixture_batch_event(
                        BatchEventKind::ItemFinished {
                            item: item_ref.clone(),
                            task_id: None,
                            outcome: outcome.clone(),
                        },
                        total,
                        succeeded,
                        failed,
                        skipped,
                        unsupported,
                    ));
                }
                reports.push(BatchItemReport {
                    item: item_ref,
                    task_id: None,
                    outcome,
                });
                continue;
            }

            let task_id = format!("fixture-task-{index}");
            for step in 0..=2u64 {
                let progress = ProgressEvent {
                    task_id: task_id.clone(),
                    seq: step + 1,
                    stage: Stage::Download,
                    downloaded_bytes: FIXTURE_TOTAL_BYTES * step / 2,
                    total_bytes: Some(FIXTURE_TOTAL_BYTES),
                    speed_bps: Some(6.0 * 1024.0 * 1024.0),
                    percent: step as f64 / 2.0 * 100.0,
                    message: "夹具批量下载中".to_owned(),
                };
                items[index] = BatchItem {
                    index,
                    title: item.title.clone(),
                    state: BatchItemState::Running,
                    downloaded_bytes: progress.downloaded_bytes,
                    total_bytes: progress.total_bytes,
                    speed_bps: progress.speed_bps,
                };
                if let Some(callback) = &on_event {
                    callback(&fixture_batch_event(
                        BatchEventKind::ItemProgress {
                            item: item_ref.clone(),
                            event: progress,
                        },
                        total,
                        succeeded,
                        failed,
                        skipped,
                        unsupported,
                    ));
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            let path = self.write_fixture_file(&dir, &item.title)?;
            succeeded += 1;
            items[index] = BatchItem {
                index,
                title: item.title.clone(),
                state: BatchItemState::Succeeded,
                downloaded_bytes: FIXTURE_TOTAL_BYTES,
                total_bytes: Some(FIXTURE_TOTAL_BYTES),
                speed_bps: None,
            };
            let outcome = BatchOutcome::Completed { path };
            if let Some(callback) = &on_event {
                callback(&fixture_batch_event(
                    BatchEventKind::ItemFinished {
                        item: item_ref.clone(),
                        task_id: Some(task_id.clone()),
                        outcome: outcome.clone(),
                    },
                    total,
                    succeeded,
                    failed,
                    skipped,
                    unsupported,
                ));
            }
            reports.push(BatchItemReport {
                item: item_ref,
                task_id: Some(task_id),
                outcome,
            });
        }

        if let Some(callback) = &on_event {
            callback(&fixture_batch_event(
                BatchEventKind::Summary,
                total,
                succeeded,
                failed,
                skipped,
                unsupported,
            ));
        }
        let _ = aggregate_batch(&items);
        Ok(BatchReport {
            status: if failed > 0 {
                BatchStatus::PartiallyFailed
            } else {
                BatchStatus::Completed
            },
            items: reports,
            warnings: list.warnings.clone(),
            succeeded,
            failed,
            skipped,
            unsupported,
            paused: 0,
            cancelled: 0,
        })
    }

    fn pause(&self) -> bool {
        true
    }

    fn resume(&self) -> bool {
        true
    }

    fn cancel(&self) -> bool {
        true
    }

    fn list_tasks(&self, completed: bool, limit: Option<usize>) -> CoreResult<Vec<StoredTask>> {
        let mut tasks: Vec<StoredTask> = self
            .fixture_tasks()
            .into_iter()
            .filter(|task| (task.status() == TaskStatus::Completed) == completed)
            .collect();
        if let Some(limit) = limit {
            tasks.truncate(limit);
        }
        Ok(tasks)
    }

    fn delete_task(&self, _task_id: &str, _completed: bool) -> CoreResult<()> {
        Ok(())
    }

    fn take_store_errors(&self) -> Vec<Error> {
        Vec::new()
    }

    fn task_id_for(&self, identity: &TaskIdentity) -> String {
        Self::fixture_task_id(identity)
    }

    fn shutdown(&self) -> CoreResult<()> {
        Ok(())
    }
}

/// 批量事件构造（夹具用；计数直接给）。
fn fixture_batch_event(
    kind: BatchEventKind,
    total: usize,
    succeeded: usize,
    failed: usize,
    skipped: usize,
    unsupported: usize,
) -> BatchEvent {
    BatchEvent {
        kind,
        total,
        finished: succeeded + failed + skipped + unsupported,
        succeeded,
        failed,
        skipped,
        unsupported,
        paused: 0,
        cancelled: 0,
    }
}

/// 夹具/脚本桩共用的「按偏好选档」：把 pref 落到解析结果的身份上。
///
/// 夹具没有真实档位表，只做可见回显：qn 超过夹具可用档（示例媒体最高 1080P=80）时
/// 回落（模拟会员档不可用）；codec 只在夹具真有该编码档时生效（否则保持原选）；
/// audio_id 直接覆盖。仅离线模式使用，不模拟真实选流算法。
pub(crate) fn apply_fixture_preference(media: &mut ResolvedMedia, pref: &StreamPreference) {
    let max_video_qn = media
        .files
        .iter()
        .filter(|file| file.role == FileRole::Video)
        .map(|file| file.qn)
        .max();
    if let Some(qn) = pref.qn {
        let qn = max_video_qn.map_or(qn, |max| qn.min(max));
        media.identity.qn = qn;
        for file in &mut media.files {
            if file.role == FileRole::Video {
                file.qn = qn;
            }
        }
    }
    if let Some(codecid) = pref.codec_order.iter().copied().find(|codecid| {
        media
            .files
            .iter()
            .any(|file| file.role == FileRole::Video && file.codecid == *codecid)
    }) {
        media.identity.codecid = codecid;
    }
    if let Some(audio_id) = pref.audio_id {
        media.identity.audio_id = audio_id;
        for file in &mut media.files {
            if file.role == FileRole::Audio {
                file.qn = audio_id;
            }
        }
    }
}

/// 夹具解析结果（1080P AVC + 192K 音频，10 分钟）。
pub fn fixture_media() -> ResolvedMedia {
    ResolvedMedia {
        identity: TaskIdentity {
            kind: MediaKind::Video,
            bvid: Some("BV1xx411c7mD".into()),
            aid: Some(1),
            cid: 11,
            ep_id: None,
            season_id: None,
            qn: 80,
            codecid: 7,
            audio_id: 30280,
        },
        title: "夹具示例视频".into(),
        owner: "夹具UP".into(),
        cover_url: Some("https://example.invalid/cover.jpg".into()),
        duration: Some(600),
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
    }
}

/// 夹具列表（视频 + 番剧 + 不支持）。
pub fn fixture_list() -> MediaList {
    MediaList {
        title: Some("夹具收藏夹".into()),
        total: Some(3),
        items: vec![
            ListItem {
                kind: ListItemKind::Video,
                bvid: Some("BV1fixture01".into()),
                aid: Some(90_001),
                ep_id: None,
                season_id: None,
                title: "夹具视频一".into(),
                owner: "夹具UP一".into(),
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
                title: "夹具番剧一".into(),
                owner: "夹具出品".into(),
                duration: Some(1440),
                pubdate: None,
                unsupported_reason: None,
            },
            ListItem {
                kind: ListItemKind::Unsupported,
                bvid: None,
                aid: None,
                ep_id: None,
                season_id: None,
                title: "夹具缺身份条目".into(),
                owner: String::new(),
                duration: None,
                pubdate: None,
                unsupported_reason: Some("缺 bvid（夹具）".into()),
            },
        ],
        warnings: vec!["夹具警告：第 2 页失败（模拟）".into()],
    }
}

/// 夹具事件泵：定时推 progress/batch/tasks，走真实 EventBridge/事件路径。
pub struct FixturePump {
    bridge: EventBridge,
    step: u64,
    tasks: Vec<String>,
    batch_id: String,
    batch_titles: Vec<String>,
    list_name: Option<String>,
    downloaded: u64,
}

impl FixturePump {
    /// 构造并建立一个长期批量会话（批量事件都打在这个 id 上）。
    pub fn new(bridge: EventBridge) -> Self {
        let batch_id = "fixture-batch".to_owned();
        let list = fixture_list();
        let list_name = list.title.clone();
        let batch_titles: Vec<String> = list.items.iter().map(|item| item.title.clone()).collect();
        let batch_items: Vec<BatchItem> = list
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| BatchItem {
                index,
                title: item.title.clone(),
                state: BatchItemState::Pending,
                downloaded_bytes: 0,
                total_bytes: None,
                speed_bps: None,
            })
            .collect();
        bridge.runtime().create_batch(BatchSession::new(
            batch_id.clone(),
            list_name.clone(),
            batch_items,
        ));
        Self {
            bridge,
            step: 0,
            tasks: vec![
                "fixture-1".to_owned(),
                "fixture-2".to_owned(),
                "fixture-3".to_owned(),
            ],
            batch_id,
            batch_titles,
            list_name,
            downloaded: 0,
        }
    }

    /// 推进一步（单测可直接驱动；生产由 spawn_pump 定时调用）。
    pub fn tick(&mut self) {
        self.step += 1;
        let total = FIXTURE_TOTAL_BYTES;
        self.downloaded = (self.downloaded + 512 * 1024) % total;
        let task_id = self.tasks[(self.step as usize) % self.tasks.len()].clone();
        let stage = if self.step % 16 == 0 {
            Stage::Completed
        } else {
            Stage::Download
        };
        self.bridge.progress(
            &ProgressEvent {
                task_id: task_id.clone(),
                seq: self.step,
                stage,
                downloaded_bytes: self.downloaded,
                total_bytes: Some(total),
                speed_bps: Some(6.0 * 1024.0 * 1024.0),
                percent: self.downloaded as f64 / total as f64 * 100.0,
                message: if stage == Stage::Completed {
                    "完成（夹具）".to_owned()
                } else {
                    "下载中（夹具）".to_owned()
                },
            },
            None,
        );

        if self.step % 2 == 0 {
            self.bridge
                .tasks_changed("finished", Some(&task_id), None, None);
        }

        // 批量：每 2 步推一项进度；每 12 步推一项终态 + Summary 后重建会话。
        let index = ((self.step / 2) % self.batch_titles.len().max(1) as u64) as usize;
        let title = self.batch_titles.get(index).cloned().unwrap_or_default();
        let item = BatchItemRef {
            index,
            title: title.clone(),
            bvid: Some(format!("BV1fixture{index:02}")),
            aid: None,
            ep_id: None,
            input: Some(format!("BV1fixture{index:02}")),
        };
        let progress = ProgressEvent {
            task_id: format!("fixture-task-{index}"),
            seq: self.step,
            stage: Stage::Download,
            downloaded_bytes: self.downloaded,
            total_bytes: Some(total),
            speed_bps: Some(6.0 * 1024.0 * 1024.0),
            percent: self.downloaded as f64 / total as f64 * 100.0,
            message: "下载中（夹具）".to_owned(),
        };
        self.bridge.batch(
            &self.batch_id,
            &fixture_batch_event(
                BatchEventKind::ItemProgress {
                    item,
                    event: progress,
                },
                self.batch_titles.len(),
                0,
                0,
                0,
                0,
            ),
        );
        if self.step % 12 == 0 {
            let item = BatchItemRef {
                index,
                title: title.clone(),
                bvid: None,
                aid: None,
                ep_id: None,
                input: None,
            };
            self.bridge.batch(
                &self.batch_id,
                &fixture_batch_event(
                    BatchEventKind::ItemFinished {
                        item,
                        task_id: Some(format!("fixture-task-{index}")),
                        outcome: BatchOutcome::Completed {
                            path: PathBuf::from(format!("D:/fixture/{title}.mp4")),
                        },
                    },
                    self.batch_titles.len(),
                    1,
                    0,
                    0,
                    0,
                ),
            );
            self.bridge.batch(
                &self.batch_id,
                &fixture_batch_event(BatchEventKind::Summary, self.batch_titles.len(), 1, 0, 0, 0),
            );
            // 重建会话继续下一轮（避免累计计数失控）。
            let items: Vec<BatchItem> = self
                .batch_titles
                .iter()
                .enumerate()
                .map(|(index, title)| BatchItem {
                    index,
                    title: title.clone(),
                    state: BatchItemState::Pending,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    speed_bps: None,
                })
                .collect();
            self.bridge.runtime().create_batch(BatchSession::new(
                self.batch_id.clone(),
                self.list_name.clone(),
                items,
            ));
        }
    }
}

/// 启动夹具事件泵（每 interval_ms 推进一步；仅 --fixture 模式调用）。
pub fn spawn_pump(bridge: EventBridge, interval_ms: u64) {
    tauri::async_runtime::spawn(async move {
        let mut pump = FixturePump::new(bridge);
        loop {
            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
            pump.tick();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Backend;
    use crate::events::{RecordingSink, EVENT_BATCH, EVENT_PROGRESS, EVENT_TASKS};
    use crate::state::{ModeFlags, Runtime};
    use std::sync::Arc;

    fn pump_env() -> (FixturePump, Arc<RecordingSink>, Arc<Runtime>) {
        let sink = Arc::new(RecordingSink::default());
        let runtime = Arc::new(Runtime::new(ModeFlags {
            fixture: true,
            test: false,
        }));
        let bridge = EventBridge::new(sink.clone(), runtime.clone());
        (FixturePump::new(bridge), sink, runtime)
    }

    #[test]
    fn pump_tick_emits_progress_batch_and_tasks_events() {
        let (mut pump, sink, runtime) = pump_env();
        for _ in 0..12 {
            pump.tick();
        }
        let progress = sink.payloads(EVENT_PROGRESS);
        assert!(!progress.is_empty(), "应有 progress 事件");
        // payload 可反序列化为前端契约类型。
        let parsed: crate::dto::UiProgressEvent =
            serde_json::from_value(progress[0].clone()).expect("progress payload 契约");
        assert!(parsed.task_id.starts_with("fixture-"));
        assert_eq!(parsed.view.total_bytes, Some(FIXTURE_TOTAL_BYTES));

        let batches = sink.payloads(EVENT_BATCH);
        assert!(batches
            .iter()
            .any(|payload| payload["kind"] == "item-progress"));
        assert!(batches
            .iter()
            .any(|payload| payload["kind"] == "item-finished"));
        assert!(batches.iter().any(|payload| payload["kind"] == "summary"));
        let parsed: crate::dto::UiBatchEvent =
            serde_json::from_value(batches[0].clone()).expect("batch payload 契约");
        assert_eq!(parsed.batch_id, "fixture-batch");
        assert_eq!(parsed.progress.total, 3);

        let task_events = sink.payloads(EVENT_TASKS);
        let task_reasons: Vec<String> = task_events
            .iter()
            .filter_map(|payload| payload["reason"].as_str().map(str::to_owned))
            .collect();
        assert!(task_reasons.iter().all(|reason| matches!(
            reason.as_str(),
            "finished" | "task-finished" | "batch-finished"
        )));
        assert!(task_reasons.iter().any(|reason| reason == "finished"));
        // 夹具模式保留事件日志（test bridge inspect 依赖）。
        assert!(!runtime.event_log().is_empty());
        // 批量会话始终存在。
        assert!(runtime.has_batch("fixture-batch"));
    }

    #[tokio::test]
    async fn fixture_backend_serves_offline_data() {
        let dir = tempfile::tempdir().expect("临时目录");
        let backend = FixtureBackend::new(dir.path());
        assert!(backend.login_status().await.unwrap().is_none());
        assert!(backend.login_qr().await.is_err());
        let media = backend.resolve("BV1").await.unwrap();
        assert_eq!(media.title, "夹具示例视频");
        let list = backend
            .resolve_list("https://example.invalid/fav")
            .await
            .unwrap();
        assert_eq!(list.items.len(), 3);
        assert_eq!(
            backend.task_id_for(&media.identity),
            "fixture-task-BV1xx411c7mD-11"
        );
    }

    #[tokio::test]
    async fn fixture_backend_resolve_with_applies_hand_selection() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FixtureBackend::new(dir.path());
        // 1080P60（116）在夹具里回落到最高可用 1080P（80），模拟会员档不可用。
        let media = backend
            .resolve_with(
                "BV1",
                StreamPreference {
                    qn: Some(116),
                    codec_order: vec![12],
                    audio_id: Some(30250),
                    ..StreamPreference::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(media.identity.qn, 80);
        // 夹具只有 AVC 一档：请求 HEVC 时保持原选（不造不存在的编码）。
        assert_eq!(media.identity.codecid, 7);
        assert_eq!(media.identity.audio_id, 30250);
        // 默认偏好不改变夹具身份。
        let media = backend
            .resolve_with("BV1", StreamPreference::default())
            .await
            .unwrap();
        assert_eq!(media.identity.qn, 80);
        assert_eq!(media.identity.codecid, 7);
        assert_eq!(media.identity.audio_id, 30280);
    }

    #[tokio::test]
    async fn fixture_backend_download_writes_file_and_emits_progress() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FixtureBackend::new(dir.path());
        let media = backend.resolve("BV1").await.unwrap();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = events.clone();
        let callback: ProgressCallback = Arc::new(move |event: &ProgressEvent| {
            sink.lock().unwrap().push(event.clone());
        });
        let path = backend
            .download(&media, None, Some(callback))
            .await
            .unwrap();
        assert!(path.exists(), "夹具下载应创建占位文件");
        assert!(path.starts_with(dir.path().join("downloads")));
        let events = events.lock().unwrap();
        assert_eq!(events.last().unwrap().stage, Stage::Completed);
        assert!(events.iter().any(|event| event.stage == Stage::Merge));
    }

    #[tokio::test]
    async fn fixture_backend_batch_reports_counts_and_events() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FixtureBackend::new(dir.path());
        let list = backend.resolve_list("x").await.unwrap();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = events.clone();
        let callback: BatchCallback = Arc::new(move |event: &driver::BatchEvent| {
            sink.lock().unwrap().push(event.clone());
        });
        let report = backend
            .download_many(&list, None, BatchOptions::default(), Some(callback))
            .await
            .unwrap();
        assert_eq!(report.succeeded, 2);
        assert_eq!(report.unsupported, 1);
        assert_eq!(report.total(), 3);
        let events = events.lock().unwrap();
        assert!(matches!(
            events.last().unwrap().kind,
            BatchEventKind::Summary
        ));
    }

    #[tokio::test]
    async fn fixture_backend_tasks_split_by_table() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FixtureBackend::new(dir.path());
        let in_progress = backend.list_tasks(false, None).unwrap();
        let completed = backend.list_tasks(true, None).unwrap();
        assert_eq!(in_progress.len(), 4);
        assert_eq!(completed.len(), 2);
        assert!(in_progress
            .iter()
            .all(|task| task.status() != TaskStatus::Completed));
        assert_eq!(backend.list_tasks(false, Some(2)).unwrap().len(), 2);
    }
}
