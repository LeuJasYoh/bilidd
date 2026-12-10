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
use ui_logic::{aggregate_batch, project_row, BatchItem, BatchItemState, TaskRow, TaskSeed};

use crate::backend::Backend;
use crate::events::EventBridge;
use crate::state::{BatchSession, TaskMeta};

/// 夹具数据根下的输出子目录名（与 DriverConfig 默认一致）。
const FIXTURE_OUTPUT_DIR: &str = "downloads";
/// 夹具下载模拟的总字节数。
const FIXTURE_TOTAL_BYTES: u64 = 12 * 1024 * 1024;
/// 内置夹具任务（build 时内嵌；--fixtures-dir 可覆盖）。
const BUILTIN_TASKS_JSON: &str = include_str!("../../../fixtures/tasks.json");
/// 内置夹具批量（同上）。
const BUILTIN_BATCH_JSON: &str = include_str!("../../../fixtures/batch.json");

/// TaskSeed 允许的字段（严格解码：未知字段直接拒绝，防夹具出现应用真实不会有的状态）。
const TASK_SEED_KEYS: &[&str] = &[
    "task_id",
    "title",
    "owner",
    "bvid",
    "status",
    "downloaded_bytes",
    "total_bytes",
    "speed_bps",
    "qn",
    "container",
    "created_at",
    "finished_at",
    "list_name",
    "error",
    "cover_url",
    "path",
];
/// BatchItem 允许的字段。
const BATCH_ITEM_KEYS: &[&str] = &[
    "index",
    "title",
    "state",
    "downloaded_bytes",
    "total_bytes",
    "speed_bps",
];

/// tasks.json 外形（严格：只允许 about/tasks）。
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TasksFile {
    about: String,
    tasks: Vec<serde_json::Value>,
}

/// batch.json 外形（严格：只允许 about/batch_id/list_name/items）。
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchFile {
    about: String,
    batch_id: String,
    #[serde(default)]
    list_name: Option<String>,
    items: Vec<serde_json::Value>,
}

/// 夹具批量数据（事件泵据此建初始批量会话）。
#[derive(Debug, Clone)]
pub struct FixtureBatch {
    /// 说明（人读）。
    pub about: String,
    /// 批量 id（固定，断言锚点）。
    pub batch_id: String,
    /// 列表标题。
    pub list_name: Option<String>,
    /// 初始逐项状态（ui-logic BatchItem 类型，字段严格解码）。
    pub items: Vec<BatchItem>,
}

/// 一套夹具数据：任务（ui-logic TaskSeed）+ 批量（ui-logic BatchItem）。
#[derive(Debug, Clone)]
pub struct FixtureSpec {
    /// 任务夹具说明。
    pub about: String,
    /// 任务（严格解码成 ui-logic TaskSeed；投影成 TaskRow 再校验一次）。
    pub tasks: Vec<TaskSeed>,
    /// 批量夹具。
    pub batch: FixtureBatch,
}

impl FixtureSpec {
    /// 夹具声明的任务上下文（container/list_name/error/cover_url/path 在 G3 由 Runtime 缓存）。
    pub fn task_metas(&self) -> Vec<(String, TaskMeta)> {
        self.tasks
            .iter()
            .map(|seed| {
                (
                    seed.task_id.clone(),
                    TaskMeta {
                        list_name: seed.list_name.clone(),
                        container: seed.container.clone(),
                        error: seed.error.clone(),
                        cover_url: seed.cover_url.clone(),
                        path: seed.path.clone(),
                    },
                )
            })
            .collect()
    }
}

/// 严格解码 JSON 对象字段：未知字段说明夹具写错（防应用真实不会有的状态）。
fn ensure_known_keys(
    value: &serde_json::Value,
    allowed: &[&str],
    what: &str,
) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{what} 必须是 JSON 对象"))?;
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{what} 含未知字段 {key}（ui-logic 类型不接受）"));
        }
    }
    Ok(())
}

/// 解码任务：字段严格 → ui-logic TaskSeed → project 成 TaskRow 再序列化校验。
fn decode_task(value: &serde_json::Value, label: &str) -> Result<TaskSeed, String> {
    ensure_known_keys(value, TASK_SEED_KEYS, &format!("{label} 任务"))?;
    let seed: TaskSeed = serde_json::from_value(value.clone())
        .map_err(|error| format!("{label} 任务字段类型错误（ui-logic TaskSeed）：{error}"))?;
    // 投影成 ui-logic 视图模型再走一遍 serde，确保 TaskRow 契约也接受。
    let row = project_row(&seed);
    let row_json = serde_json::to_value(&row)
        .map_err(|error| format!("{label} 任务投影序列化失败：{error}"))?;
    serde_json::from_value::<TaskRow>(row_json)
        .map_err(|error| format!("{label} 任务投影不是合法 ui-logic TaskRow：{error}"))?;
    Ok(seed)
}

/// 解码批量项：字段严格 → ui-logic BatchItem。
fn decode_batch_item(value: &serde_json::Value, label: &str) -> Result<BatchItem, String> {
    ensure_known_keys(value, BATCH_ITEM_KEYS, &format!("{label} 批量项"))?;
    serde_json::from_value(value.clone())
        .map_err(|error| format!("{label} 批量项字段类型错误（ui-logic BatchItem）：{error}"))
}

/// 从 JSON 文本解析一套夹具（tasks.json + batch.json）。
pub fn parse_fixtures(
    tasks_json: &str,
    batch_json: &str,
    label: &str,
) -> Result<FixtureSpec, String> {
    let tasks_file: TasksFile = serde_json::from_str(tasks_json)
        .map_err(|error| format!("{label}/tasks.json 解析失败：{error}"))?;
    let batch_file: BatchFile = serde_json::from_str(batch_json)
        .map_err(|error| format!("{label}/batch.json 解析失败：{error}"))?;

    let tasks = tasks_file
        .tasks
        .iter()
        .enumerate()
        .map(|(index, value)| decode_task(value, &format!("{label} 第 {index} 个")))
        .collect::<Result<Vec<_>, _>>()?;
    if tasks.is_empty() {
        return Err(format!("{label}/tasks.json 至少要有 1 个任务"));
    }
    let mut seen = std::collections::HashSet::new();
    for seed in &tasks {
        if !seen.insert(seed.task_id.clone()) {
            return Err(format!("{label}/tasks.json 任务 id 重复：{}", seed.task_id));
        }
    }

    let items = batch_file
        .items
        .iter()
        .enumerate()
        .map(|(index, value)| decode_batch_item(value, &format!("{label} 第 {index} 项")))
        .collect::<Result<Vec<_>, _>>()?;
    if items.is_empty() {
        return Err(format!("{label}/batch.json 至少要有 1 个条目"));
    }

    Ok(FixtureSpec {
        about: tasks_file.about,
        tasks,
        batch: FixtureBatch {
            about: batch_file.about,
            batch_id: batch_file.batch_id,
            list_name: batch_file.list_name,
            items,
        },
    })
}

/// 内置夹具（编译期内嵌 fixtures/tasks.json + fixtures/batch.json）。
pub fn builtin_fixtures() -> FixtureSpec {
    parse_fixtures(BUILTIN_TASKS_JSON, BUILTIN_BATCH_JSON, "内置")
        .unwrap_or_else(|error| panic!("内置夹具非法（会导致启动失败）：{error}"))
}

/// 读取夹具目录（--fixtures-dir）；目录缺失/文件缺失/字段错都拒绝启动（测试夹具错误必须响亮）。
pub fn load_fixtures_dir(dir: &std::path::Path) -> Result<FixtureSpec, String> {
    let tasks_path = dir.join("tasks.json");
    let batch_path = dir.join("batch.json");
    let tasks_json = std::fs::read_to_string(&tasks_path)
        .map_err(|error| format!("读取 {} 失败：{error}", tasks_path.display()))?;
    let batch_json = std::fs::read_to_string(&batch_path)
        .map_err(|error| format!("读取 {} 失败：{error}", batch_path.display()))?;
    parse_fixtures(&tasks_json, &batch_json, &dir.display().to_string())
}

/// 按启动参数选择夹具：--fixtures-dir 覆盖，否则内置。
pub fn load_fixtures(dir: Option<&std::path::Path>) -> Result<FixtureSpec, String> {
    match dir {
        Some(dir) => load_fixtures_dir(dir),
        None => Ok(builtin_fixtures()),
    }
}

/// 离线夹具内核：所有方法返回固定数据，下载用定时回调模拟。
pub struct FixtureBackend {
    data_root: PathBuf,
    /// 任务夹具（TaskSeed → StoredTask；顺序 = 表顺序）。
    tasks: Vec<StoredTask>,
}

impl FixtureBackend {
    /// 由数据根构造（内置夹具；产物写 data-dir/downloads）。
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self::from_fixtures(data_root, builtin_fixtures())
    }

    /// 用指定夹具构造（G5a：--fixtures-dir 覆盖内置数据）。
    pub fn from_fixtures(data_root: impl Into<PathBuf>, spec: FixtureSpec) -> Self {
        let tasks = spec
            .tasks
            .iter()
            .enumerate()
            .map(|(index, seed)| stored_from_seed(seed, index))
            .collect();
        Self {
            data_root: data_root.into(),
            tasks,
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

/// ui-logic TaskSeed（严格夹具契约）→ driver StoredTask（夹具内核只认这个方向）。
///
/// 夹具 JSON 就是 ui-logic 视图模型输入（TaskSeed）的形态：字段少/类型错/未知字段在
/// 解析阶段拒绝；这里只补 driver 侧身份字段（cid 用序号造，保证 id 唯一且稳定）。
fn stored_from_seed(seed: &TaskSeed, index: usize) -> StoredTask {
    let identity = TaskIdentity {
        kind: MediaKind::Video,
        bvid: seed
            .bvid
            .clone()
            .or_else(|| Some(format!("BV1fixture{index:02}"))),
        aid: Some(90_000 + index as u64),
        cid: 1000 + index as u64,
        ep_id: None,
        season_id: None,
        qn: seed.qn,
        codecid: 7,
        audio_id: 30280,
    };
    let mut task = StoredTask::new(
        seed.task_id.clone(),
        identity,
        seed.title.clone(),
        seed.created_at,
    );
    task.owner = seed.owner.clone();
    task.completed_time = seed.finished_at;
    task.snapshot = ProgressSnapshot {
        task_id: seed.task_id.clone(),
        seq: 7,
        status: seed.status,
        downloaded_bytes: seed.downloaded_bytes,
        total_bytes: seed.total_bytes,
        // 只有下载中展示速度（ui-logic 语义；夹具也不伪造其它状态的速度）。
        speed_bps: if seed.status == TaskStatus::Downloading {
            seed.speed_bps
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
            .tasks
            .clone()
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
                page: None,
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
                page: None,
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
                page: None,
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
    /// 构造并建立一个长期批量会话（内置 batch.json；批量事件都打在这个 id 上）。
    pub fn new(bridge: EventBridge) -> Self {
        Self::with_batch(bridge, builtin_fixtures().batch)
    }

    /// 用指定批量夹具构造（--fixtures-dir 覆盖）：初始逐项状态来自 ui-logic BatchItem。
    pub fn with_batch(bridge: EventBridge, batch: FixtureBatch) -> Self {
        let FixtureBatch {
            batch_id,
            list_name,
            items,
            ..
        } = batch;
        let batch_titles: Vec<String> = items.iter().map(|item| item.title.clone()).collect();
        bridge.runtime().create_batch(BatchSession::new(
            batch_id.clone(),
            list_name.clone(),
            items,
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

    /// 建立会话后先推一条批量事件：让界面立即可见批量条（夹具泵暂停时截图也确定）。
    pub fn announce(&self) {
        announce_batch(&self.bridge, &self.batch_id);
    }

    /// 推进一步（单测可直接驱动；生产由 spawn_pump 定时调用）。
    pub fn tick(&mut self) {
        self.step += 1;
        let total = FIXTURE_TOTAL_BYTES;
        self.downloaded = (self.downloaded + 512 * 1024) % total;
        let task_id = self.tasks[(self.step as usize) % self.tasks.len()].clone();
        let stage = if self.step.is_multiple_of(16) {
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

        if self.step.is_multiple_of(2) {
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
        if self.step.is_multiple_of(12) {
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
///
/// G5a：--pump-paused 启动即暂停（首帧批量会话已建好但不再推进），保证截图/像素对照
/// 的数据确定性；测试桥的 test_pump 可在步骤里恢复/再暂停。
pub fn spawn_pump(
    bridge: EventBridge,
    interval_ms: u64,
    paused: bool,
    batch: Option<FixtureBatch>,
) {
    bridge.runtime().set_pump_paused(paused);
    let runtime = bridge.runtime().clone();
    tauri::async_runtime::spawn(async move {
        let mut pump = match batch {
            Some(batch) => FixturePump::with_batch(bridge, batch),
            None => FixturePump::new(bridge),
        };
        // 先发一条批量事件：批量条立即可见（暂停泵时也有稳定首帧）。
        pump.announce();
        loop {
            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
            if runtime.pump_paused() {
                continue;
            }
            pump.tick();
        }
    });
}

/// 给指定批量会话重发一条 ItemProgress（载荷固定，截图可重复）。
///
/// 用途：夹具泵暂停时界面也要能看到批量条；事件必须在 WebView 监听器就绪后发，
/// 所以 lib.rs 的 on_page_load 会再调一次（首帧前发的会丢）。
pub fn announce_batch(bridge: &EventBridge, batch_id: &str) {
    let Some(session) = bridge.runtime().batch(batch_id) else {
        return;
    };
    let Some(item0) = session.items.first() else {
        return;
    };
    let index = item0.index;
    let item = BatchItemRef {
        index,
        title: item0.title.clone(),
        bvid: Some(format!("BV1fixture{index:02}")),
        aid: None,
        ep_id: None,
        input: Some(format!("BV1fixture{index:02}")),
    };
    bridge.batch(
        batch_id,
        &fixture_batch_event(
            BatchEventKind::ItemProgress {
                item,
                event: ProgressEvent {
                    task_id: format!("fixture-task-{index}"),
                    seq: 1,
                    stage: Stage::Download,
                    downloaded_bytes: item0.downloaded_bytes,
                    total_bytes: item0.total_bytes.or(Some(FIXTURE_TOTAL_BYTES)),
                    speed_bps: item0.speed_bps,
                    percent: item0.percent().unwrap_or(0.0),
                    message: "下载中（夹具）".to_owned(),
                },
            },
            session.items.len(),
            0,
            0,
            0,
            0,
        ),
    );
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
        assert_eq!(parsed.progress.total, 4, "batch.json 有 4 项");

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
        assert_eq!(in_progress.len(), 6, "fixtures/tasks.json 进行中 6 条");
        assert_eq!(completed.len(), 2);
        assert!(in_progress
            .iter()
            .all(|task| task.status() != TaskStatus::Completed));
        assert_eq!(backend.list_tasks(false, Some(2)).unwrap().len(), 2);
    }

    #[test]
    fn builtin_fixtures_decode_strictly_and_cover_all_states() {
        let spec = builtin_fixtures();
        assert_eq!(spec.tasks.len(), 8);
        assert_eq!(spec.batch.items.len(), 4);
        assert_eq!(spec.batch.batch_id, "fixture-batch");
        // 覆盖：排队/下载中/暂停/合并/完成/失败 + 未知总量。
        for want in [
            TaskStatus::Queued,
            TaskStatus::Downloading,
            TaskStatus::Paused,
            TaskStatus::Merging,
            TaskStatus::Completed,
            TaskStatus::Failed,
        ] {
            assert!(
                spec.tasks.iter().any(|task| task.status == want),
                "夹具缺状态 {want:?}"
            );
        }
        assert!(spec
            .tasks
            .iter()
            .any(|task| task.status == TaskStatus::Downloading && task.total_bytes.is_none()));
        // 上下文（容器/列表/失败原因/交付路径）能从 TaskSeed 恢复。
        let metas = spec.task_metas();
        assert!(metas.iter().any(|(_, meta)| meta.list_name.is_some()));
        assert!(metas.iter().any(|(_, meta)| meta.error.is_some()));
        assert!(metas.iter().any(|(_, meta)| meta.path.is_some()));
    }

    #[test]
    fn fixture_json_rejects_unknown_fields_and_bad_types() {
        let base_tasks = r#"{
            "about": "t",
            "tasks": [{
                "task_id": "t1", "title": "x", "owner": "u", "bvid": null,
                "status": "Downloading", "downloaded_bytes": 1, "total_bytes": 2,
                "speed_bps": 3.0, "qn": 80, "container": null, "created_at": 1,
                "finished_at": null, "list_name": null, "error": null,
                "cover_url": null, "path": null
            }]
        }"#;
        let batch = r#"{ "about": "b", "batch_id": "b1", "items": [
            { "index": 0, "title": "i", "state": "pending",
              "downloaded_bytes": 0, "total_bytes": null, "speed_bps": null }
        ] }"#;
        assert!(parse_fixtures(base_tasks, batch, "ok").is_ok());

        // 未知字段（应用真实不会有的状态）必须拒绝。
        let unknown = base_tasks.replace(
            r#""container": null"#,
            r#""container": null, "surprise": 1"#,
        );
        let error = parse_fixtures(&unknown, batch, "bad").unwrap_err();
        assert!(error.contains("surprise"), "错误应指出字段：{error}");

        // 字段类型错误（status 不在枚举内）必须拒绝。
        let bad_status = base_tasks.replace(r#""Downloading""#, r#""Exploding""#);
        assert!(parse_fixtures(&bad_status, batch, "bad").is_err());

        // 批量项字段类型错误必须拒绝。
        let bad_batch = batch.replace(r#""pending""#, r#""flying""#);
        assert!(parse_fixtures(base_tasks, &bad_batch, "bad").is_err());

        // 重复任务 id 拒绝：把同一个任务对象复制一份。
        let duplicate_task = r##"{"task_id":"t1","title":"y","owner":"u","bvid":null,"status":"Queued","downloaded_bytes":0,"total_bytes":null,"speed_bps":null,"qn":80,"container":null,"created_at":1,"finished_at":null,"list_name":null,"error":null,"cover_url":null,"path":null},"##;
        let dup = base_tasks.replace(r#""tasks": [{"#, &format!(r#""tasks": [{duplicate_task}"#));
        assert!(parse_fixtures(&dup, batch, "dup").is_err());
    }
}
