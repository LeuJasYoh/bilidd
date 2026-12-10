//! 应用状态：内核（Backend）、事件桥、运行时上下文（扫码流程/批量/任务元信息）。
//!
//! 分层：
//! - AppState 只由 tauri setup 构造一次并 manage；命令都拿 tauri::State 再交给可测的
//!   services 函数（services 只依赖 &AppState，离线测试可手工构造）；
//! - Runtime 是进程内可变上下文（Mutex/Atomic），事件回调与命令共享；
//! - 内核走 Backend trait 接缝：生产 = Driver，测试 = 脚本桩，--fixture = 夹具实现。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use driver::{BatchEvent, BatchEventKind, BatchReport, QrLoginFlow};
use ui_logic::{
    aggregate_batch, BatchItem, BatchItemState, BatchProgress, Filter, MotionMode, SortSpec,
    ThemeMode,
};

use crate::backend::Backend;
use crate::config::ConfigService;
use crate::error::{CmdResult, CommandError};
use crate::events::{EventBridge, EventSink};
use crate::mapping;

/// 启动模式（夹具/测试桥开关）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModeFlags {
    /// 夹具模式：不发真实请求，定时推夹具事件。
    pub fixture: bool,
    /// 测试模式：允许 test bridge（还需编译期 feature）。
    pub test: bool,
}

/// G3 自持的任务上下文（store 不持久化；用于补全 TaskRow 的展示字段）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskMeta {
    /// 所属列表名（批量/收藏夹）。
    pub list_name: Option<String>,
    /// 交付容器（如 mp4/mkv）。
    pub container: Option<String>,
    /// 失败原因。
    pub error: Option<String>,
    /// 封面 URL。
    pub cover_url: Option<String>,
    /// 交付文件路径（下载完成后回填；「打开文件」按钮来源）。
    pub path: Option<String>,
}

impl TaskMeta {
    /// 合并新信息（只覆盖 Some 字段，不清空已有上下文）。
    pub fn merge(&mut self, other: &TaskMeta) {
        if other.list_name.is_some() {
            self.list_name = other.list_name.clone();
        }
        if other.container.is_some() {
            self.container = other.container.clone();
        }
        if other.error.is_some() {
            self.error = other.error.clone();
        }
        if other.cover_url.is_some() {
            self.cover_url = other.cover_url.clone();
        }
        if other.path.is_some() {
            self.path = other.path.clone();
        }
    }
}

/// 批量会话：逐项状态 + 列表标题 + 当前进度（事件桥维护）。
#[derive(Debug, Clone)]
pub struct BatchSession {
    /// 批量 id。
    pub batch_id: String,
    /// 列表标题。
    pub list_name: Option<String>,
    /// 逐项状态（报告顺序 = 列表顺序）。
    pub items: Vec<BatchItem>,
    /// 下标 → 任务 id（解析成功后才有）。
    pub task_ids: HashMap<usize, String>,
    /// 是否已收尾（Summary/报告到达）。
    pub finished: bool,
    /// 批量级错误（配置错误/启动失败；单项失败在 item 上）。
    pub error: Option<String>,
}

/// 一次批量事件对会话的增量信息（事件桥据此拼 payload）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchUpdate {
    /// 事件类型：item-started / item-progress / item-finished / summary。
    pub kind: String,
    /// 条目下标。
    pub index: Option<usize>,
    /// 条目标题。
    pub title: Option<String>,
    /// 任务 id。
    pub task_id: Option<String>,
    /// 本项终态（kebab 字符串）。
    pub outcome: Option<String>,
    /// 失败原因。
    pub error: Option<String>,
}

impl BatchSession {
    /// 由列表条目构造会话（初始全部 Pending）。
    pub fn new(
        batch_id: impl Into<String>,
        list_name: Option<String>,
        items: Vec<BatchItem>,
    ) -> Self {
        Self {
            batch_id: batch_id.into(),
            list_name,
            items,
            task_ids: HashMap::new(),
            finished: false,
            error: None,
        }
    }

    /// 批量总进度（ui-logic 投影）。
    pub fn progress(&self) -> BatchProgress {
        aggregate_batch(&self.items)
    }

    /// 应用一个 driver 批量事件，返回事件定位信息。
    pub fn apply_event(&mut self, event: &BatchEvent) -> BatchUpdate {
        let mut update = BatchUpdate {
            kind: batch_kind_name(&event.kind).to_owned(),
            ..BatchUpdate::default()
        };
        match &event.kind {
            BatchEventKind::ItemStarted { item } => {
                update.index = Some(item.index);
                update.title = Some(item.title.clone());
                if let Some(slot) = self.items.get_mut(item.index) {
                    slot.state = BatchItemState::Running;
                    if !item.title.is_empty() {
                        slot.title = item.title.clone();
                    }
                }
            }
            BatchEventKind::ItemProgress { item, event } => {
                update.index = Some(item.index);
                update.title = Some(item.title.clone());
                update.task_id = Some(event.task_id.clone());
                self.task_ids.insert(item.index, event.task_id.clone());
                if let Some(slot) = self.items.get_mut(item.index) {
                    mapping::apply_batch_progress(slot, event);
                    if slot.title.is_empty() && !item.title.is_empty() {
                        slot.title = item.title.clone();
                    }
                }
            }
            BatchEventKind::ItemFinished {
                item,
                task_id,
                outcome,
            } => {
                update.index = Some(item.index);
                update.title = Some(item.title.clone());
                update.task_id = task_id.clone();
                update.outcome = Some(mapping::batch_outcome_name(outcome).to_owned());
                if let Some(task_id) = task_id {
                    self.task_ids.insert(item.index, task_id.clone());
                }
                if let Some(slot) = self.items.get_mut(item.index) {
                    update.error = mapping::apply_batch_outcome(slot, outcome);
                }
                self.finished = false;
            }
            BatchEventKind::Summary => {
                self.finished = true;
            }
        }
        update
    }

    /// 用最终报告校正会话（事件丢失/未启动项也补齐终态）。
    pub fn apply_report(&mut self, report: &BatchReport) {
        for entry in &report.items {
            let index = entry.item.index;
            if let Some(slot) = self.items.get_mut(index) {
                if !slot.state.is_terminal() {
                    mapping::apply_batch_outcome(slot, &entry.outcome);
                }
                if slot.title.is_empty() {
                    slot.title = entry.item.title.clone();
                }
            }
            if let Some(task_id) = &entry.task_id {
                self.task_ids.insert(index, task_id.clone());
            }
        }
        self.finished = true;
    }
}

/// BatchEventKind → 事件类型字符串。
fn batch_kind_name(kind: &BatchEventKind) -> &'static str {
    match kind {
        BatchEventKind::ItemStarted { .. } => "item-started",
        BatchEventKind::ItemProgress { .. } => "item-progress",
        BatchEventKind::ItemFinished { .. } => "item-finished",
        BatchEventKind::Summary => "summary",
    }
}

/// 事件日志条目（仅测试/夹具模式保留；test bridge inspect 读取）。
#[derive(Debug, Clone, PartialEq)]
pub struct LoggedEvent {
    /// 事件名。
    pub event: String,
    /// payload。
    pub payload: serde_json::Value,
    /// 记录时刻（unix 毫秒）。
    pub at_ms: u64,
}

/// 进程内可变上下文（事件回调与命令共享）。
pub struct Runtime {
    next_id: AtomicU64,
    qr_flows: Mutex<BTreeMap<String, Arc<QrLoginFlow>>>,
    batches: Mutex<HashMap<String, BatchSession>>,
    tasks: Mutex<HashMap<String, TaskMeta>>,
    /// 最近一次单视频预览结果缓存（复用刚解析的流，免重复请求一次 API）。
    last_preview: Mutex<Option<(String, contract::ResolvedMedia)>>,
    last_filter: Mutex<Filter>,
    last_sort: Mutex<SortSpec>,
    /// test bridge 的「当前页面」占位（前端页面状态不在后端；G5 桥只回显）。
    page: Mutex<String>,
    theme: Mutex<ThemeMode>,
    motion: Mutex<MotionMode>,
    event_log: Mutex<VecDeque<LoggedEvent>>,
    last_event_ms: AtomicU64,
    /// 夹具事件泵是否暂停（G5a：截图/像素对照时数据保持确定）。
    pump_paused: std::sync::atomic::AtomicBool,
    modes: ModeFlags,
}

impl Runtime {
    /// 新建运行时上下文。
    pub fn new(modes: ModeFlags) -> Self {
        Self {
            next_id: AtomicU64::new(1),
            qr_flows: Mutex::new(BTreeMap::new()),
            batches: Mutex::new(HashMap::new()),
            tasks: Mutex::new(HashMap::new()),
            last_preview: Mutex::new(None),
            last_filter: Mutex::new(Filter::default()),
            last_sort: Mutex::new(SortSpec::default()),
            page: Mutex::new("download".to_owned()),
            theme: Mutex::new(ThemeMode::System),
            motion: Mutex::new(MotionMode::System),
            event_log: Mutex::new(VecDeque::new()),
            last_event_ms: AtomicU64::new(now_millis()),
            pump_paused: std::sync::atomic::AtomicBool::new(false),
            modes,
        }
    }

    /// 夹具事件泵是否暂停。
    pub fn pump_paused(&self) -> bool {
        self.pump_paused.load(Ordering::Relaxed)
    }

    /// 设置夹具事件泵暂停（仅测试桥/启动参数调用）。
    pub fn set_pump_paused(&self, paused: bool) {
        self.pump_paused.store(paused, Ordering::Relaxed);
    }

    /// 启动模式。
    pub fn modes(&self) -> ModeFlags {
        self.modes
    }

    /// 是否保留事件日志（夹具/测试模式）。
    fn log_events(&self) -> bool {
        self.modes.fixture || self.modes.test
    }

    /// 生成扫码流程 id。
    pub fn next_flow_id(&self) -> String {
        format!("qr-{}", self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    /// 生成批量 id。
    pub fn next_batch_id(&self) -> String {
        format!("batch-{}", self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    /// 保存扫码流程（重复 flow_id 覆盖）。
    pub fn store_qr_flow(&self, flow_id: impl Into<String>, flow: QrLoginFlow) {
        self.qr_flows
            .lock()
            .expect("扫码流程锁")
            .insert(flow_id.into(), Arc::new(flow));
    }

    /// 取扫码流程（轮询用；不消耗）。
    pub fn qr_flow(&self, flow_id: &str) -> CmdResult<Arc<QrLoginFlow>> {
        self.qr_flows
            .lock()
            .expect("扫码流程锁")
            .get(flow_id)
            .cloned()
            .ok_or_else(|| CommandError::fatal(format!("扫码流程不存在或已结束：{flow_id}")))
    }

    /// 移除扫码流程（成功/过期后清理）。
    pub fn remove_qr_flow(&self, flow_id: &str) -> bool {
        self.qr_flows
            .lock()
            .expect("扫码流程锁")
            .remove(flow_id)
            .is_some()
    }

    /// 新建批量会话（重复 batch_id 覆盖）。
    pub fn create_batch(&self, session: BatchSession) {
        self.batches
            .lock()
            .expect("批量会话锁")
            .insert(session.batch_id.clone(), session);
    }

    /// 取批量会话的克隆（事件投影/查询用；不在锁内做 IO）。
    pub fn batch(&self, batch_id: &str) -> Option<BatchSession> {
        self.batches
            .lock()
            .expect("批量会话锁")
            .get(batch_id)
            .cloned()
    }

    /// 在锁内修改批量会话并返回投影结果。
    pub fn with_batch<R>(
        &self,
        batch_id: &str,
        f: impl FnOnce(Option<&mut BatchSession>) -> R,
    ) -> R {
        let mut guard = self.batches.lock().expect("批量会话锁");
        f(guard.get_mut(batch_id))
    }

    /// 当前上下文里的批量 id 列表（test bridge / 诊断用）。
    pub fn batch_ids(&self) -> Vec<String> {
        self.batches
            .lock()
            .expect("批量会话锁")
            .keys()
            .cloned()
            .collect()
    }

    /// 批量 id 是否存在。
    pub fn has_batch(&self, batch_id: &str) -> bool {
        self.batches
            .lock()
            .expect("批量会话锁")
            .contains_key(batch_id)
    }

    /// 写入任务上下文（合并语义）。
    pub fn merge_task_meta(&self, task_id: &str, meta: TaskMeta) {
        let mut guard = self.tasks.lock().expect("任务上下文锁");
        guard
            .entry(task_id.to_owned())
            .and_modify(|existing| existing.merge(&meta))
            .or_insert(meta);
    }

    /// 读取任务上下文。
    pub fn task_meta(&self, task_id: &str) -> Option<TaskMeta> {
        self.tasks
            .lock()
            .expect("任务上下文锁")
            .get(task_id)
            .cloned()
    }

    /// 缓存最近一次单视频预览结果（短时复用，避免预览→点下载发两次相同请求）。
    pub fn remember_preview(&self, input: &str, media: &contract::ResolvedMedia) {
        *self.last_preview.lock().expect("预览缓存锁") = Some((input.to_owned(), media.clone()));
    }

    /// 取出并消耗匹配的未过期预览缓存（deadline 距今需大于 300 秒；无 deadline 也允许复用）。
    pub fn take_fresh_preview(&self, input: &str) -> Option<contract::ResolvedMedia> {
        let mut guard = self.last_preview.lock().expect("预览缓存锁");
        let (cached_input, media) = guard.as_ref()?;
        if cached_input != input {
            return None;
        }
        let now = driver::now_unix();
        let still_fresh = media
            .files
            .iter()
            .filter_map(|f| f.deadline)
            .all(|d| d == 0 || d > now.saturating_add(300));
        if !still_fresh {
            *guard = None;
            return None;
        }
        guard.take().map(|(_, media)| media)
    }

    /// 记录最近一次筛选/排序（tasks_list 每次调用更新）。
    pub fn remember_query(&self, filter: &Filter, sort: &SortSpec) {
        *self.last_filter.lock().expect("筛选锁") = filter.clone();
        *self.last_sort.lock().expect("排序锁") = *sort;
    }

    /// 最近一次筛选。
    pub fn last_filter(&self) -> Filter {
        self.last_filter.lock().expect("筛选锁").clone()
    }

    /// 最近一次排序。
    pub fn last_sort(&self) -> SortSpec {
        *self.last_sort.lock().expect("排序锁")
    }

    /// 记录一个已发射事件（test bridge inspect / settle 用；仅夹具/测试模式保留）。
    pub fn record_event(&self, event: &str, payload: serde_json::Value) {
        let now = now_millis();
        self.last_event_ms.store(now, Ordering::Relaxed);
        if !self.log_events() {
            return;
        }
        let mut guard = self.event_log.lock().expect("事件日志锁");
        guard.push_back(LoggedEvent {
            event: event.to_owned(),
            payload,
            at_ms: now,
        });
        while guard.len() > 256 {
            guard.pop_front();
        }
    }

    /// 最近一次事件时刻（unix 毫秒；settle 用）。
    pub fn last_event_ms(&self) -> u64 {
        self.last_event_ms.load(Ordering::Relaxed)
    }

    /// 事件日志快照（test bridge）。
    pub fn event_log(&self) -> Vec<LoggedEvent> {
        self.event_log
            .lock()
            .expect("事件日志锁")
            .iter()
            .cloned()
            .collect()
    }

    /// test bridge：设置当前页面占位。
    pub fn set_page(&self, page: impl Into<String>) {
        *self.page.lock().expect("页面锁") = page.into();
    }

    /// test bridge：当前页面占位。
    pub fn page(&self) -> String {
        self.page.lock().expect("页面锁").clone()
    }

    /// test bridge：设置主题三态。
    pub fn set_theme(&self, theme: ThemeMode) {
        *self.theme.lock().expect("主题锁") = theme;
    }

    /// test bridge：当前主题三态。
    pub fn theme(&self) -> ThemeMode {
        *self.theme.lock().expect("主题锁")
    }

    /// test bridge：设置动画三态。
    pub fn set_motion(&self, motion: MotionMode) {
        *self.motion.lock().expect("动画锁") = motion;
    }

    /// test bridge：当前动画三态。
    pub fn motion(&self) -> MotionMode {
        *self.motion.lock().expect("动画锁")
    }
}

/// 共享应用状态（tauri manage；Clone 只克隆 Arc/PathBuf）。
#[derive(Clone)]
pub struct AppState {
    /// 数据根。
    pub data_root: PathBuf,
    /// 内核接缝（夹具/测试模式可为脚本桩；初始化失败为 None）。
    pub core: Option<Arc<dyn Backend>>,
    /// 内核初始化失败原因（commands 返回 fatal 时带上）。
    pub startup_error: Option<String>,
    /// 事件出口（生产 = AppHandle；测试 = 录制器）。
    pub events: Arc<dyn EventSink>,
    /// 配置服务（config.json 原子写 + 默认值合并）。
    pub config: Arc<ConfigService>,
    /// 运行时上下文。
    pub runtime: Arc<Runtime>,
    /// 启动模式。
    pub modes: ModeFlags,
}

impl AppState {
    /// 组装状态（tauri setup 与离线测试共用）。
    pub fn new(
        data_root: PathBuf,
        core: Option<Arc<dyn Backend>>,
        startup_error: Option<String>,
        events: Arc<dyn EventSink>,
        config: Arc<ConfigService>,
        runtime: Arc<Runtime>,
        modes: ModeFlags,
    ) -> Self {
        Self {
            data_root,
            core,
            startup_error,
            events,
            config,
            runtime,
            modes,
        }
    }

    /// 取内核接缝（初始化失败/未启用时返回可展示错误）。
    pub fn core(&self) -> CmdResult<Arc<dyn Backend>> {
        self.core.clone().ok_or_else(|| {
            CommandError::fatal(
                self.startup_error
                    .clone()
                    .unwrap_or_else(|| "内核未初始化".to_owned()),
            )
        })
    }

    /// 事件桥（每次 clone 只复制 Arc 字段）。
    pub fn bridge(&self) -> EventBridge {
        EventBridge::new(self.events.clone(), self.runtime.clone())
    }

    /// 是否夹具模式。
    pub fn is_fixture(&self) -> bool {
        self.modes.fixture
    }

    /// 确定性关闭（flush store 写队列；退出钩子调用）。
    pub fn shutdown(&self) {
        if let Some(core) = &self.core {
            if let Err(error) = core.shutdown() {
                eprintln!("[gui] 内核关闭失败: {error}");
            }
        }
    }
}

/// 当前 unix 毫秒（事件日志/静默判定）。
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use driver::{BatchEventKind, BatchItemRef, BatchOutcome};

    fn item_ref(index: usize, title: &str) -> BatchItemRef {
        BatchItemRef {
            index,
            title: title.to_owned(),
            bvid: Some(format!("BV{index}")),
            aid: None,
            ep_id: None,
            input: Some(format!("BV{index}")),
        }
    }

    fn batch_event(kind: BatchEventKind) -> BatchEvent {
        BatchEvent {
            kind,
            total: 2,
            finished: 0,
            succeeded: 0,
            failed: 0,
            skipped: 0,
            unsupported: 0,
            paused: 0,
            cancelled: 0,
        }
    }

    fn session() -> BatchSession {
        BatchSession::new(
            "batch-1",
            Some("收藏夹".into()),
            vec![
                mapping::batch_item_from_ref(&item_ref(0, "一")),
                mapping::batch_item_from_ref(&item_ref(1, "二")),
            ],
        )
    }

    #[test]
    fn batch_session_applies_started_progress_finished() {
        let mut session = session();
        let update = session.apply_event(&batch_event(BatchEventKind::ItemStarted {
            item: item_ref(0, "一"),
        }));
        assert_eq!(update.kind, "item-started");
        assert_eq!(session.items[0].state, BatchItemState::Running);

        let event = driver::ProgressEvent {
            task_id: "t0".into(),
            seq: 1,
            stage: driver::Stage::Download,
            downloaded_bytes: 5,
            total_bytes: Some(10),
            speed_bps: Some(1.0),
            percent: 50.0,
            message: "下载中".into(),
        };
        let update = session.apply_event(&batch_event(BatchEventKind::ItemProgress {
            item: item_ref(0, "一"),
            event,
        }));
        assert_eq!(update.task_id.as_deref(), Some("t0"));
        assert_eq!(session.task_ids.get(&0).map(String::as_str), Some("t0"));
        assert_eq!(session.items[0].downloaded_bytes, 5);

        let update = session.apply_event(&batch_event(BatchEventKind::ItemFinished {
            item: item_ref(0, "一"),
            task_id: Some("t0".into()),
            outcome: BatchOutcome::Failed {
                error: contract::Error::fatal(0, "网络错误"),
            },
        }));
        assert_eq!(update.outcome.as_deref(), Some("failed"));
        assert_eq!(update.error.as_deref(), Some("网络错误"));
        assert_eq!(session.items[0].state, BatchItemState::Failed);

        let progress = session.progress();
        assert_eq!(progress.total, 2);
        assert_eq!(progress.failed, 1);
        assert_eq!(progress.finished, 1);
    }

    #[test]
    fn batch_session_report_fills_unseen_items() {
        let mut session = session();
        let report = BatchReport {
            status: driver::BatchStatus::PartiallyFailed,
            items: vec![
                driver::BatchItemReport {
                    item: item_ref(0, "一"),
                    task_id: Some("t0".into()),
                    outcome: BatchOutcome::Completed {
                        path: PathBuf::from("a.mp4"),
                    },
                },
                driver::BatchItemReport {
                    item: item_ref(1, "二"),
                    task_id: None,
                    outcome: BatchOutcome::Unsupported {
                        reason: "缺 bvid".into(),
                    },
                },
            ],
            warnings: vec![],
            succeeded: 1,
            failed: 0,
            skipped: 0,
            unsupported: 1,
            paused: 0,
            cancelled: 0,
        };
        session.apply_report(&report);
        assert!(session.finished);
        assert_eq!(session.items[0].state, BatchItemState::Succeeded);
        assert_eq!(session.items[1].state, BatchItemState::Unsupported);
        assert_eq!(session.task_ids.get(&0).map(String::as_str), Some("t0"));
        assert_eq!(session.progress().finished, 2);
    }

    #[test]
    fn task_meta_merge_keeps_existing_and_fills_new() {
        let mut meta = TaskMeta {
            list_name: Some("收藏夹".into()),
            ..TaskMeta::default()
        };
        meta.merge(&TaskMeta {
            container: Some("mp4".into()),
            error: None,
            ..TaskMeta::default()
        });
        assert_eq!(meta.list_name.as_deref(), Some("收藏夹"));
        assert_eq!(meta.container.as_deref(), Some("mp4"));
        meta.merge(&TaskMeta {
            path: Some("D:\\out\\a.mp4".into()),
            ..TaskMeta::default()
        });
        assert_eq!(
            meta.container.as_deref(),
            Some("mp4"),
            "追加信息不清空已有上下文"
        );
        assert_eq!(meta.path.as_deref(), Some("D:\\out\\a.mp4"));
        meta.merge(&TaskMeta {
            list_name: Some("新列表".into()),
            ..TaskMeta::default()
        });
        assert_eq!(meta.list_name.as_deref(), Some("新列表"));
        // None 字段不覆盖已有值（merge 只覆盖 Some）。
        meta.merge(&TaskMeta::default());
        assert_eq!(meta.path.as_deref(), Some("D:\\out\\a.mp4"));
    }

    #[test]
    fn runtime_ids_are_monotonic_and_unique() {
        let runtime = Runtime::new(ModeFlags::default());
        let qr = runtime.next_flow_id();
        let batch = runtime.next_batch_id();
        assert!(qr.starts_with("qr-"));
        assert!(batch.starts_with("batch-"));
        assert_ne!(runtime.next_flow_id(), qr);
    }

    #[test]
    fn runtime_batch_lifecycle_and_task_meta() {
        let runtime = Runtime::new(ModeFlags::default());
        let session = session();
        runtime.create_batch(session);
        assert!(runtime.has_batch("batch-1"));
        assert_eq!(runtime.batch("batch-1").unwrap().progress().total, 2);
        runtime.with_batch("batch-1", |slot| {
            slot.expect("会话存在").finished = true;
        });
        assert!(runtime.batch("batch-1").unwrap().finished);

        runtime.merge_task_meta(
            "t1",
            TaskMeta {
                list_name: Some("列表".into()),
                ..TaskMeta::default()
            },
        );
        runtime.merge_task_meta(
            "t1",
            TaskMeta {
                container: Some("mkv".into()),
                ..TaskMeta::default()
            },
        );
        let meta = runtime.task_meta("t1").unwrap();
        assert_eq!(meta.list_name.as_deref(), Some("列表"));
        assert_eq!(meta.container.as_deref(), Some("mkv"));
        assert!(runtime.task_meta("nope").is_none());
    }

    #[test]
    fn runtime_remembers_query_and_modes() {
        let runtime = Runtime::new(ModeFlags {
            fixture: false,
            test: true,
        });
        assert!(runtime.modes().test);
        let filter = Filter {
            statuses: vec![],
            keyword: "rust".into(),
        };
        runtime.remember_query(&filter, &SortSpec::ascending(ui_logic::SortKey::Title));
        assert_eq!(runtime.last_filter().keyword, "rust");
        assert_eq!(runtime.last_sort().key, ui_logic::SortKey::Title);
    }

    #[test]
    fn event_log_only_in_fixture_or_test_mode() {
        let plain = Runtime::new(ModeFlags::default());
        plain.record_event("progress", serde_json::json!({"a": 1}));
        assert!(plain.event_log().is_empty(), "普通模式不保留事件日志");
        assert!(plain.last_event_ms() > 0);

        let test = Runtime::new(ModeFlags {
            fixture: false,
            test: true,
        });
        test.record_event("progress", serde_json::json!({"a": 1}));
        let logs = test.event_log();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].event, "progress");
    }

    #[test]
    fn qr_flow_store_and_remove_roundtrip() {
        // QrLoginFlow 无法离线构造（需要网络句柄），这里只验证缺失路径的报错。
        let runtime = Runtime::new(ModeFlags::default());
        let error = runtime.qr_flow("missing").unwrap_err();
        assert!(error.message.contains("不存在"));
        assert!(!runtime.remove_qr_flow("missing"));
    }
}
