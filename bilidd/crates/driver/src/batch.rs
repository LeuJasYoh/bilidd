//! 批量下载编排（M3-2）：MediaList -> 逐条 resolve -> 限并发下载 -> 汇总报告。
//!
//! ## 职责与语义
//!
//! - **消费已解析列表**：CLI 先用 `Driver::resolve_list` 得 `MediaList`（预览/确认），
//!   再交给 `download_many`；本模块不重新翻页。条目只有 bvid/aid/ep，cid 仍需
//!   逐条 view（设计内的两次请求），不试图省。
//! - **并发**：默认 2，clamp 到 1..=3（风控保守；夹到的结果记入报告 warnings）。
//!   调度用同一任务内多 future 轮询（不 spawn，Driver 的 &self 接缝因此无需
//!   'static），共享 driver.control() 与 engine 的全局限速桶——并发下载时
//!   限速仍是全局限速，批量暂停天然作用于所有在跑项。
//! - **查重跳过**：resolve 后 task_id = hash_id(identity)；store 里已完成
//!   （completed_time 有值）且 `skip_completed` 时记 Skipped("已完成，跳过")，
//!   **不重下**——区别于单任务 download 的 recreate 语义；批内再按 bvid/aid/ep
//!   防御性去重（重复条目记 Skipped）。
//! - **失败隔离**：单项 resolve/download 失败记 Failed{error}，继续其余项；错误
//!   分类（contract 三分类）原样保留。首页列表失败在 resolve_list 阶段已上抛。
//! - **暂停/取消**：仅用共享 control。每调度一项前检查；在跑项返回 Paused/
//!   Cancelled 时记对应终态（不算失败），停止调度新项，未启动项按同一终态收尾。
//!   恢复语义 = 调用方 `control.resume()` 后重跑 download_many（store 快照做
//!   seed 续传 + 已完成跳过），与单任务 Ctrl+C 纪律一致，不自动重跑。
//! - **命名/分层**：`BatchOptions.name_template`（占位符见 naming 模块）渲染后净化
//!   成交付主干，经 `download_with_stem` 只覆盖主干——扩展名/容器决策/重名
//!   策略仍走既有 mux 路径；目录可选加「列表标题」「UP 主」两层。
//! - **选流偏好覆盖**：`BatchOptions.pref` 为 Some 时逐项解析走
//!   `Driver::resolve_with`（GUI 批量手选画质/编码/音质统一生效）；None 时沿用
//!   `Driver::resolve`（即 DriverConfig.pref）的既有行为。
//! - **进度聚合**：BatchEvent 携带总条目数与各计数，足够界面推导「总进度 +
//!   当前项进度」；库层只回调不打印。
//!
//! 调度实现说明：批内条目的 future 在同一 tokio 任务里被轮询（`poll_fn` 逐个
//! poll，任一完成即回收并补位），因此单项 await 互不阻塞；暂停/取消的判定点
//! 在「启动前」「解析后」「engine 内部」三处，覆盖长解析与长下载两种窗口。

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use contract::{Error, ResolvedMedia, Result, StreamPreference};
use engine::{is_cancelled, is_paused};
use resolver::{BiliApi, ListItem, ListItemKind, MediaList};

use crate::naming;
use crate::progress::{ProgressCallback, ProgressEvent};
use crate::Driver;

/// 批量并发默认值（风控保守）。
pub const DEFAULT_BATCH_CONCURRENCY: usize = 2;
/// 批量并发上限：B站 API 限速 1req/s+突发 2，超过 3 路并发只会把风控概率推高。
pub const MAX_BATCH_CONCURRENCY: usize = 3;

/// 批量下载选项。
#[derive(Debug, Clone)]
pub struct BatchOptions {
    /// 并发条目数（默认 2，调用时 clamp 到 1..=3）。
    pub concurrency: usize,
    /// 已完成任务是否跳过（默认 true；false 时按单任务 download 语义重下）。
    pub skip_completed: bool,
    /// 交付主干命名模板（默认 `{title}`；占位符见 naming 模块）。
    pub name_template: String,
    /// 是否在 out_dir 下加「列表标题」层（默认 true；标题 None/空白不加）。
    pub list_subdir: bool,
    /// 是否再加「UP 主」层（默认 false；owner 为空不加）。
    pub owner_subdir: bool,
    /// 逐项解析的选流偏好覆盖（None = 用 DriverConfig.pref；Some = 本批每条都按此
    /// 偏好解析，覆盖画质/编码/音质）。默认 None，保持既有行为。
    pub pref: Option<StreamPreference>,
}

impl Default for BatchOptions {
    fn default() -> Self {
        Self {
            concurrency: DEFAULT_BATCH_CONCURRENCY,
            skip_completed: true,
            name_template: "{title}".to_owned(),
            list_subdir: true,
            owner_subdir: false,
            pref: None,
        }
    }
}

impl BatchOptions {
    /// 默认选项（并发 2 / 跳过已完成 / 命名 {title} / 列表标题分层）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 覆盖并发（超上限在 download_many 内 clamp 并记 warning）。
    pub fn with_concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = concurrency;
        self
    }

    /// 覆盖「跳过已完成」开关。
    pub fn with_skip_completed(mut self, skip: bool) -> Self {
        self.skip_completed = skip;
        self
    }

    /// 覆盖命名模板（非法模板在 download_many 启动前 Fatal）。
    pub fn with_name_template(mut self, template: impl Into<String>) -> Self {
        self.name_template = template.into();
        self
    }

    /// 覆盖「列表标题」分层开关。
    pub fn with_list_subdir(mut self, enabled: bool) -> Self {
        self.list_subdir = enabled;
        self
    }

    /// 覆盖「UP 主」分层开关。
    pub fn with_owner_subdir(mut self, enabled: bool) -> Self {
        self.owner_subdir = enabled;
        self
    }

    /// 覆盖本批逐项解析的选流偏好（None = 保持用 DriverConfig.pref）。
    ///
    /// 用于 GUI 批量下载时统一指定画质/编码/音质；逐项解析经
    /// `Driver::resolve_with`，不改动 Driver 的构造偏好。
    pub fn with_preference(mut self, pref: StreamPreference) -> Self {
        self.pref = Some(pref);
        self
    }

    /// 启动前校验配置（目前只有命名模板可能非法）。
    pub fn validate(&self) -> Result<()> {
        naming::validate_name_template(&self.name_template)
    }
}

/// 批量整体状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStatus {
    /// 全部条目按终态收尾且没有失败（跳过/不支持不算失败）。
    Completed,
    /// 至少一项失败（其余继续跑完）。
    PartiallyFailed,
    /// 因暂停中止（未启动项未解析、未下载；resume 后重跑续传）。
    Paused,
    /// 因取消中止（终态，resume 不再生效）。
    Cancelled,
}

impl BatchStatus {
    /// 状态人话名（日志/UI 用）。
    pub fn name(self) -> &'static str {
        match self {
            BatchStatus::Completed => "已完成",
            BatchStatus::PartiallyFailed => "部分失败",
            BatchStatus::Paused => "已暂停",
            BatchStatus::Cancelled => "已取消",
        }
    }
}

/// 单项终态。
#[derive(Debug, Clone)]
pub enum BatchOutcome {
    /// 下载合并完成（交付路径）。
    Completed {
        /// 交付文件绝对/相对路径（同单任务 download 的返回值）。
        path: PathBuf,
    },
    /// 失败（错误分类与人话原因原样保留，不吞错）。
    Failed {
        /// 失败原因。
        error: Error,
    },
    /// 跳过（已完成或批内重复）。
    Skipped {
        /// 跳过原因（人话）。
        reason: String,
    },
    /// 不支持（列表标记不支持/缺身份字段；`unsupported_reason` 透传）。
    Unsupported {
        /// 不支持原因（人话）。
        reason: String,
    },
    /// 本项被暂停（进度已保存；resume 后重跑可续传）。
    Paused,
    /// 本项被取消（终态）。
    Cancelled,
}

impl BatchOutcome {
    /// 终态标签（日志/UI 用）。
    pub fn tag(&self) -> &'static str {
        match self {
            BatchOutcome::Completed { .. } => "完成",
            BatchOutcome::Failed { .. } => "失败",
            BatchOutcome::Skipped { .. } => "跳过",
            BatchOutcome::Unsupported { .. } => "不支持",
            BatchOutcome::Paused => "暂停",
            BatchOutcome::Cancelled => "取消",
        }
    }

    /// 是否成功交付。
    pub fn is_completed(&self) -> bool {
        matches!(self, BatchOutcome::Completed { .. })
    }

    /// 失败时取错误引用。
    pub fn error(&self) -> Option<&Error> {
        match self {
            BatchOutcome::Failed { error } => Some(error),
            _ => None,
        }
    }
}

/// 批量条目的轻量标识（报告/事件定位用；不含完整 ResolvedMedia）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchItemRef {
    /// 在 MediaList.items 里的下标（报告顺序即列表顺序）。
    pub index: usize,
    /// 列表条目标题（解析前；展示用）。
    pub title: String,
    /// BV 号。
    pub bvid: Option<String>,
    /// av 号。
    pub aid: Option<u64>,
    /// 番剧单集 ep 号。
    pub ep_id: Option<u64>,
    /// 交给单内容解析的输入（bv*/av*/ep*/ss*；Unsupported 为 None）。
    pub input: Option<String>,
}

/// 单项结果报告。
#[derive(Debug, Clone)]
pub struct BatchItemReport {
    /// 条目标识。
    pub item: BatchItemRef,
    /// 任务 id（解析成功后有值；解析前即暂停/不支持的项为 None）。
    pub task_id: Option<String>,
    /// 终态。
    pub outcome: BatchOutcome,
}

/// 批量汇总报告。
#[derive(Debug, Clone)]
pub struct BatchReport {
    /// 整体状态（取消 > 暂停 > 部分失败 > 完成）。
    pub status: BatchStatus,
    /// 逐项结果（顺序 = MediaList.items 顺序，含不支持/重复/未启动项）。
    pub items: Vec<BatchItemReport>,
    /// 列表解析阶段的警告（MediaList.warnings 原样透传 + 批量自身的配置警告）。
    pub warnings: Vec<String>,
    /// 成功交付数。
    pub succeeded: usize,
    /// 失败数。
    pub failed: usize,
    /// 跳过数（已完成/批内重复）。
    pub skipped: usize,
    /// 不支持数。
    pub unsupported: usize,
    /// 暂停数（含未启动即暂停的项）。
    pub paused: usize,
    /// 取消数（含未启动即取消的项）。
    pub cancelled: usize,
}

impl BatchReport {
    /// 条目总数。
    pub fn total(&self) -> usize {
        self.items.len()
    }

    /// 真正终态数（完成/失败/跳过/不支持；不含暂停/取消）。
    pub fn finished(&self) -> usize {
        self.succeeded + self.failed + self.skipped + self.unsupported
    }

    /// 成功交付文件路径迭代器。
    pub fn completed_paths(&self) -> impl Iterator<Item = &Path> {
        self.items.iter().filter_map(|item| match &item.outcome {
            BatchOutcome::Completed { path } => Some(path.as_path()),
            _ => None,
        })
    }

    /// 失败项迭代器。
    pub fn failed_items(&self) -> impl Iterator<Item = &BatchItemReport> {
        self.items
            .iter()
            .filter(|item| matches!(item.outcome, BatchOutcome::Failed { .. }))
    }
}

/// 批量进度事件阶段。
#[derive(Debug, Clone)]
pub enum BatchEventKind {
    /// 某项开始（已从解析阶段进入调度）。
    ItemStarted {
        /// 条目标识。
        item: BatchItemRef,
    },
    /// 某项进度（原样转发单任务 ProgressEvent）。
    ItemProgress {
        /// 条目标识。
        item: BatchItemRef,
        /// 单任务进度事件（含 seq/stage/字节/百分比/文案）。
        event: ProgressEvent,
    },
    /// 某项终态收尾（此时计数已更新）。
    ItemFinished {
        /// 条目标识。
        item: BatchItemRef,
        /// 任务 id（解析成功后有值）。
        task_id: Option<String>,
        /// 终态。
        outcome: BatchOutcome,
    },
    /// 批量收尾（计数为最终值；界面据此收掉总进度条）。
    Summary,
}

/// 批量进度事件：总进度（total/各计数）+ 当前项进度（ItemProgress.event）。
#[derive(Debug, Clone)]
pub struct BatchEvent {
    /// 事件阶段。
    pub kind: BatchEventKind,
    /// 条目总数。
    pub total: usize,
    /// 真正终态数（完成/失败/跳过/不支持，不含暂停/取消）。
    pub finished: usize,
    /// 成功交付数。
    pub succeeded: usize,
    /// 失败数。
    pub failed: usize,
    /// 跳过数。
    pub skipped: usize,
    /// 不支持数。
    pub unsupported: usize,
    /// 暂停数。
    pub paused: usize,
    /// 取消数。
    pub cancelled: usize,
}

/// 批量进度回调（库层只回调，渲染由界面层决定）。
pub type BatchCallback = Arc<dyn Fn(&BatchEvent) + Send + Sync>;

/// 批量入口（由 Driver::download_many 调用）。
pub(crate) async fn download_many<A: BiliApi>(
    driver: &Driver<A>,
    list: &MediaList,
    out_dir: Option<&Path>,
    options: BatchOptions,
    on_event: Option<BatchCallback>,
) -> Result<BatchReport> {
    // 配置错误在启动时暴露：未知占位符不拖到下载途中才炸。
    options.validate()?;

    let mut warnings = list.warnings.clone();
    let concurrency = options.concurrency.clamp(1, MAX_BATCH_CONCURRENCY);
    if concurrency != options.concurrency {
        warnings.push(format!(
            "批量并发 {} 已夹到 {}（风控保守上限 {MAX_BATCH_CONCURRENCY}）",
            options.concurrency, concurrency
        ));
    }
    let options = BatchOptions {
        concurrency,
        ..options
    };

    let total = list.items.len();
    let hub = Arc::new(EventHub {
        total,
        callback: on_event,
        counters: Mutex::new(Counters::default()),
    });

    // 第一遍：建条目标识；不支持/缺身份/批内重复当场收尾（不再解析）。
    let mut refs: Vec<BatchItemRef> = Vec::with_capacity(total);
    let mut slots: Vec<Option<BatchItemReport>> = (0..total).map(|_| None).collect();
    let mut pending: VecDeque<usize> = VecDeque::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (index, item) in list.items.iter().enumerate() {
        let input = list_item_input(item);
        let item_ref = BatchItemRef {
            index,
            title: item.title.clone(),
            bvid: item.bvid.clone(),
            aid: item.aid,
            ep_id: item.ep_id,
            input: input.clone(),
        };
        let terminal = match item.kind {
            ListItemKind::Unsupported => Some(BatchOutcome::Unsupported {
                reason: item
                    .unsupported_reason
                    .clone()
                    .filter(|reason| !reason.trim().is_empty())
                    .unwrap_or_else(|| "列表标记为不支持".to_owned()),
            }),
            _ if input.is_none() => Some(BatchOutcome::Unsupported {
                reason: "条目缺少 BV/av/ep/ss 身份字段，无法解析".to_owned(),
            }),
            _ => {
                // 批内防御性去重：MediaList 已跨页去重，但手传列表仍可能重复。
                let duplicate = match item_dedup_key(item) {
                    Some(key) => !seen.insert(key),
                    None => false,
                };
                duplicate.then(|| BatchOutcome::Skipped {
                    reason: "批内重复条目，跳过".to_owned(),
                })
            }
        };
        if let Some(outcome) = terminal {
            hub.item_finished(&item_ref, &None, &outcome);
            slots[index] = Some(BatchItemReport {
                item: item_ref.clone(),
                task_id: None,
                outcome,
            });
        } else {
            pending.push_back(index);
        }
        refs.push(item_ref);
    }

    let base_dir = out_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| driver.config().output_dir.clone());
    if !pending.is_empty() {
        std::fs::create_dir_all(&base_dir).map_err(|error| {
            Error::fatal(
                0,
                format!("创建批量输出目录失败 {}: {error}", base_dir.display()),
            )
        })?;
    }

    // 第二遍：限并发调度（暂停/取消立即停止补位，等在跑项收尾）。
    let mut in_flight: Vec<(usize, ItemFuture<'_>)> = Vec::new();
    let mut stop: Option<StopKind> = None;
    loop {
        while in_flight.len() < options.concurrency && stop.is_none() {
            if driver.control().is_cancelled() {
                stop = Some(StopKind::Cancelled);
                break;
            }
            if driver.control().is_paused() {
                stop = Some(StopKind::Paused);
                break;
            }
            let Some(index) = pending.pop_front() else {
                break;
            };
            let item_ref = refs[index].clone();
            hub.item_started(&item_ref);
            let future = run_item(
                driver,
                &options,
                &base_dir,
                list.title.as_deref(),
                hub.clone(),
                list.items[index].clone(),
                item_ref,
            );
            in_flight.push((index, Box::pin(future)));
        }

        if in_flight.is_empty() {
            break;
        }

        // 轮询在跑项：任一完成即回收并返回，外层补位。
        let mut completed: Vec<(usize, ItemRun)> = Vec::new();
        std::future::poll_fn(|cx| {
            let mut any_pending = false;
            let mut index = 0;
            while index < in_flight.len() {
                match in_flight[index].1.as_mut().poll(cx) {
                    Poll::Ready(run) => {
                        let (slot, _) = in_flight.remove(index);
                        completed.push((slot, run));
                    }
                    Poll::Pending => {
                        any_pending = true;
                        index += 1;
                    }
                }
            }
            if completed.is_empty() && any_pending {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;

        for (index, run) in completed {
            match run.outcome {
                BatchOutcome::Paused => stop = Some(StopKind::Paused),
                BatchOutcome::Cancelled => stop = Some(StopKind::Cancelled),
                _ => {}
            }
            hub.item_finished(&refs[index], &run.task_id, &run.outcome);
            slots[index] = Some(BatchItemReport {
                item: refs[index].clone(),
                task_id: run.task_id,
                outcome: run.outcome,
            });
        }
    }

    // 未启动项按中止原因收尾（不解析、不下载）。
    if !pending.is_empty() {
        let kind = stop.unwrap_or(StopKind::Paused);
        let outcome = match kind {
            StopKind::Paused => BatchOutcome::Paused,
            StopKind::Cancelled => BatchOutcome::Cancelled,
        };
        while let Some(index) = pending.pop_front() {
            hub.item_finished(&refs[index], &None, &outcome);
            slots[index] = Some(BatchItemReport {
                item: refs[index].clone(),
                task_id: None,
                outcome: outcome.clone(),
            });
        }
    }

    let mut items: Vec<BatchItemReport> = Vec::with_capacity(total);
    for (index, slot) in slots.into_iter().enumerate() {
        let Some(report) = slot else {
            return Err(Error::fatal(
                -1,
                format!("批量报告第 {index} 项缺少结果（内部调度错误）"),
            ));
        };
        items.push(report);
    }

    hub.summary();
    let counters = hub.snapshot();
    let status = if counters.cancelled > 0 {
        BatchStatus::Cancelled
    } else if counters.paused > 0 {
        BatchStatus::Paused
    } else if counters.failed > 0 {
        BatchStatus::PartiallyFailed
    } else {
        BatchStatus::Completed
    };
    Ok(BatchReport {
        status,
        items,
        warnings,
        succeeded: counters.succeeded,
        failed: counters.failed,
        skipped: counters.skipped,
        unsupported: counters.unsupported,
        paused: counters.paused,
        cancelled: counters.cancelled,
    })
}

/// 指定条目的解析输入（Video -> bvid/av；Bangumi -> ep/ss；缺身份 None）。
///
/// ss（整季）输入由 resolver 按首集解析（M1 语义：整季展开属批量列表能力，
/// 单内容解析只取首集），因此 Bangumi 只有 season_id 时也给出 `ss{id}`。
fn list_item_input(item: &ListItem) -> Option<String> {
    match item.kind {
        ListItemKind::Video => {
            let base = item
                .bvid
                .as_deref()
                .map(str::trim)
                .filter(|bvid| !bvid.is_empty())
                .map(str::to_owned)
                .or_else(|| item.aid.map(|aid| format!("av{aid}")))?;
            match item.page {
                Some(page) if page > 0 => {
                    Some(format!("https://www.bilibili.com/video/{base}?p={page}"))
                }
                _ => Some(base),
            }
        }
        ListItemKind::Bangumi => item
            .ep_id
            .map(|ep_id| format!("ep{ep_id}"))
            .or_else(|| item.season_id.map(|season_id| format!("ss{season_id}"))),
        ListItemKind::Unsupported => None,
    }
}

/// 批内去重键（bvid 不区分大小写优先，多P 带 `:p{page}` 区分分P；其次 aid/ep/season）。
fn item_dedup_key(item: &ListItem) -> Option<String> {
    match item.kind {
        ListItemKind::Video => {
            let base = item
                .bvid
                .as_deref()
                .map(|bvid| format!("bvid:{}", bvid.trim().to_ascii_lowercase()))
                .or_else(|| item.aid.map(|aid| format!("aid:{aid}")))?;
            match item.page {
                Some(page) if page > 0 => Some(format!("{base}:p{page}")),
                _ => Some(base),
            }
        }
        ListItemKind::Bangumi => item
            .ep_id
            .map(|ep_id| format!("ep:{ep_id}"))
            .or_else(|| item.season_id.map(|season_id| format!("ss:{season_id}"))),
        ListItemKind::Unsupported => None,
    }
}

/// 单条目的执行结果。
struct ItemRun {
    task_id: Option<String>,
    outcome: BatchOutcome,
}

/// 单条目执行：启动前检查 -> resolve -> 跳过判定 -> 目录/命名 -> download_with_stem。
async fn run_item<A: BiliApi>(
    driver: &Driver<A>,
    options: &BatchOptions,
    base_dir: &Path,
    list_title: Option<&str>,
    hub: Arc<EventHub>,
    item: ListItem,
    item_ref: BatchItemRef,
) -> ItemRun {
    // 1) 启动前控制检查：暂停/取消时不再发起解析（省 API 请求）。
    if let Err(error) = driver.control().check() {
        if let Some(outcome) = stop_outcome(&error) {
            return ItemRun {
                task_id: None,
                outcome,
            };
        }
    }

    let input = item_ref.input.clone().unwrap_or_default();
    let media = match resolve_item(driver, &input, options.pref.as_ref()).await {
        Ok(media) => media,
        Err(error) => {
            return ItemRun {
                task_id: None,
                outcome: failure_outcome(error),
            };
        }
    };
    let task_id = crate::task_id_for(&media.identity);

    // 2) 已完成跳过：只读判定，不重下（区别于单任务 download 的 recreate 语义）。
    if options.skip_completed {
        match driver.store().get_task(&task_id) {
            Ok(Some(task)) if task.completed_time.is_some() => {
                return ItemRun {
                    task_id: Some(task_id),
                    outcome: BatchOutcome::Skipped {
                        reason: "已完成，跳过".to_owned(),
                    },
                };
            }
            Ok(_) => {}
            Err(error) => {
                return ItemRun {
                    task_id: Some(task_id),
                    outcome: BatchOutcome::Failed { error },
                };
            }
        }
    }

    // 3) 解析后再检查：暂停期间完成的解析不再开始下载。
    if let Err(error) = driver.control().check() {
        if let Some(outcome) = stop_outcome(&error) {
            return ItemRun {
                task_id: Some(task_id),
                outcome,
            };
        }
    }

    // 4) 目录分层：解析结果 owner 优先，列表 owner 兜底；空 owner 不加层。
    let owner = if media.owner.trim().is_empty() {
        item.owner.as_str()
    } else {
        media.owner.as_str()
    };
    let dir = naming::output_dir(
        base_dir,
        list_title,
        owner,
        options.list_subdir,
        options.owner_subdir,
    );
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return ItemRun {
            task_id: Some(task_id),
            outcome: BatchOutcome::Failed {
                error: Error::fatal(0, format!("创建输出目录失败 {}: {error}", dir.display())),
            },
        };
    }

    // 5) 命名模板：只覆盖交付主干；扩展名/容器/重名策略仍走 mux 既有路径。
    let ctx = naming::NameContext {
        title: if media.title.trim().is_empty() {
            item.title.clone()
        } else {
            media.title.clone()
        },
        owner: owner.to_owned(),
        qn: media.identity.qn,
        pubdate: item.pubdate,
        bvid: media.identity.bvid.clone().or_else(|| item.bvid.clone()),
        task_id: task_id.clone(),
    };
    let stem = naming::render_final_stem(&options.name_template, &ctx);

    // 6) 项进度透传（带条目标识与汇总计数）。
    let on_item = hub.progress_callback(&item_ref);
    match driver
        .download_with_stem(&media, Some(&dir), &stem, on_item)
        .await
    {
        Ok(path) => ItemRun {
            task_id: Some(task_id),
            outcome: BatchOutcome::Completed { path },
        },
        Err(error) => ItemRun {
            task_id: Some(task_id),
            outcome: failure_outcome(error),
        },
    }
}

/// 单条目解析：批量给了选流偏好覆盖就按覆盖解析，否则保持既有 resolve 行为。
async fn resolve_item<A: BiliApi>(
    driver: &Driver<A>,
    input: &str,
    pref: Option<&StreamPreference>,
) -> Result<ResolvedMedia> {
    match pref {
        Some(pref) => driver.resolve_with(input, pref.clone()).await,
        None => driver.resolve(input).await,
    }
}

/// 暂停/取消错误 -> 对应终态；其它错误原样算失败。
fn stop_outcome(error: &Error) -> Option<BatchOutcome> {
    if is_paused(error) {
        Some(BatchOutcome::Paused)
    } else if is_cancelled(error) {
        Some(BatchOutcome::Cancelled)
    } else {
        None
    }
}

fn failure_outcome(error: Error) -> BatchOutcome {
    match stop_outcome(&error) {
        Some(outcome) => outcome,
        None => BatchOutcome::Failed { error },
    }
}

/// 中止原因（只用于未启动项收尾）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopKind {
    Paused,
    Cancelled,
}

/// 批量事件上下文：总条目数 + 回调 + 计数（计数先更新再发事件）。
struct EventHub {
    total: usize,
    callback: Option<BatchCallback>,
    counters: Mutex<Counters>,
}

impl EventHub {
    fn snapshot(&self) -> Counters {
        *self
            .counters
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn emit(&self, kind: BatchEventKind) {
        let Some(callback) = &self.callback else {
            return;
        };
        let counters = self.snapshot();
        callback(&BatchEvent {
            kind,
            total: self.total,
            finished: counters.finished(),
            succeeded: counters.succeeded,
            failed: counters.failed,
            skipped: counters.skipped,
            unsupported: counters.unsupported,
            paused: counters.paused,
            cancelled: counters.cancelled,
        });
    }

    fn item_started(&self, item: &BatchItemRef) {
        self.emit(BatchEventKind::ItemStarted { item: item.clone() });
    }

    fn item_progress(&self, item: &BatchItemRef, event: &ProgressEvent) {
        self.emit(BatchEventKind::ItemProgress {
            item: item.clone(),
            event: event.clone(),
        });
    }

    fn item_finished(&self, item: &BatchItemRef, task_id: &Option<String>, outcome: &BatchOutcome) {
        {
            let mut counters = self
                .counters
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            counters.add(outcome);
        }
        self.emit(BatchEventKind::ItemFinished {
            item: item.clone(),
            task_id: task_id.clone(),
            outcome: outcome.clone(),
        });
    }

    fn summary(&self) {
        self.emit(BatchEventKind::Summary);
    }

    /// 生成单条目进度回调（无批量回调时不产生任何包装）。
    fn progress_callback(self: &Arc<Self>, item: &BatchItemRef) -> Option<ProgressCallback> {
        self.callback.as_ref()?;
        let hub = Arc::clone(self);
        let item = item.clone();
        Some(Arc::new(move |event: &ProgressEvent| {
            hub.item_progress(&item, event);
        }))
    }
}

/// 批量计数（与 BatchEvent/BatchReport 的字段一一对应）。
#[derive(Debug, Clone, Copy, Default)]
struct Counters {
    succeeded: usize,
    failed: usize,
    skipped: usize,
    unsupported: usize,
    paused: usize,
    cancelled: usize,
}

impl Counters {
    fn add(&mut self, outcome: &BatchOutcome) {
        match outcome {
            BatchOutcome::Completed { .. } => self.succeeded += 1,
            BatchOutcome::Failed { .. } => self.failed += 1,
            BatchOutcome::Skipped { .. } => self.skipped += 1,
            BatchOutcome::Unsupported { .. } => self.unsupported += 1,
            BatchOutcome::Paused => self.paused += 1,
            BatchOutcome::Cancelled => self.cancelled += 1,
        }
    }

    fn finished(&self) -> usize {
        self.succeeded + self.failed + self.skipped + self.unsupported
    }
}

/// 装箱的单条目 future（同一任务内轮询，不 spawn）。
type ItemFuture<'a> = Pin<Box<dyn Future<Output = ItemRun> + 'a>>;

#[cfg(test)]
mod tests {
    use super::*;

    fn video_item(bvid: Option<&str>, aid: Option<u64>) -> ListItem {
        ListItem {
            kind: ListItemKind::Video,
            bvid: bvid.map(str::to_owned),
            aid,
            ep_id: None,
            season_id: None,
            page: None,
            title: "标题".into(),
            owner: String::new(),
            duration: Some(60),
            pubdate: None,
            unsupported_reason: None,
        }
    }

    fn bangumi_item(ep_id: Option<u64>, season_id: Option<u64>) -> ListItem {
        ListItem {
            kind: ListItemKind::Bangumi,
            bvid: None,
            aid: None,
            ep_id,
            season_id,
            page: None,
            title: "番剧".into(),
            owner: String::new(),
            duration: Some(1440),
            pubdate: None,
            unsupported_reason: None,
        }
    }

    #[test]
    fn video_input_prefers_bvid_then_av() {
        assert_eq!(
            list_item_input(&video_item(Some("BV1xx411c7mD"), Some(1))).as_deref(),
            Some("BV1xx411c7mD")
        );
        assert_eq!(
            list_item_input(&video_item(None, Some(170001))).as_deref(),
            Some("av170001")
        );
        assert_eq!(list_item_input(&video_item(Some("  "), None)), None);
    }

    #[test]
    fn bangumi_input_prefers_ep_then_ss() {
        assert_eq!(
            list_item_input(&bangumi_item(Some(111), Some(222))).as_deref(),
            Some("ep111")
        );
        assert_eq!(
            list_item_input(&bangumi_item(None, Some(222))).as_deref(),
            Some("ss222")
        );
        assert_eq!(list_item_input(&bangumi_item(None, None)), None);
    }

    #[test]
    fn dedup_key_normalizes_bvid_and_falls_back() {
        assert_eq!(
            item_dedup_key(&video_item(Some("BV1XX411C7MD"), Some(1))).as_deref(),
            Some("bvid:bv1xx411c7md")
        );
        assert_eq!(
            item_dedup_key(&video_item(None, Some(7))).as_deref(),
            Some("aid:7")
        );
        assert_eq!(
            item_dedup_key(&bangumi_item(Some(3), Some(4))).as_deref(),
            Some("ep:3")
        );
        assert_eq!(
            item_dedup_key(&bangumi_item(None, Some(4))).as_deref(),
            Some("ss:4")
        );
        let unsupported = ListItem {
            kind: ListItemKind::Unsupported,
            ..video_item(None, None)
        };
        assert_eq!(item_dedup_key(&unsupported), None);
    }

    #[test]
    fn default_options_are_conservative() {
        let options = BatchOptions::default();
        assert_eq!(options.concurrency, DEFAULT_BATCH_CONCURRENCY);
        assert!(options.skip_completed);
        assert_eq!(options.name_template, "{title}");
        assert!(options.list_subdir);
        assert!(!options.owner_subdir);
        assert!(options.pref.is_none(), "默认不覆盖选流偏好");
        options.validate().unwrap();
    }

    #[test]
    fn preference_override_builder_sets_pref() {
        let pref = StreamPreference {
            qn: Some(80),
            codec_order: vec![7, 12, 13],
            audio_id: Some(30280),
            prefer_hires: false,
            prefer_dolby: false,
            ..Default::default()
        };
        let options = BatchOptions::default().with_preference(pref);
        let out = options.pref.as_ref().expect("with_preference 应置 Some");
        assert_eq!(out.qn, Some(80));
        assert_eq!(out.codec_order, vec![7, 12, 13]);
        assert_eq!(out.audio_id, Some(30280));
        assert!(!out.prefer_hires);
        assert!(!out.prefer_dolby);
        options.validate().unwrap();
    }

    #[test]
    fn invalid_template_fails_validate() {
        let options = BatchOptions::default().with_name_template("{unknown}");
        let error = options.validate().unwrap_err();
        assert!(error.message.contains("未知占位符"));
    }

    #[test]
    fn status_and_outcome_labels() {
        assert_eq!(BatchStatus::Completed.name(), "已完成");
        assert_eq!(BatchStatus::PartiallyFailed.name(), "部分失败");
        assert_eq!(BatchStatus::Paused.name(), "已暂停");
        assert_eq!(BatchStatus::Cancelled.name(), "已取消");
        let failed = BatchOutcome::Failed {
            error: Error::fatal(1, "x"),
        };
        assert_eq!(failed.tag(), "失败");
        assert!(failed.error().is_some());
        assert!(!failed.is_completed());
        assert!(BatchOutcome::Paused.error().is_none());
    }

    #[test]
    fn counters_split_terminal_and_aborted() {
        let mut counters = Counters::default();
        counters.add(&BatchOutcome::Completed {
            path: PathBuf::from("a"),
        });
        counters.add(&BatchOutcome::Failed {
            error: Error::fatal(0, "x"),
        });
        counters.add(&BatchOutcome::Skipped { reason: "r".into() });
        counters.add(&BatchOutcome::Unsupported { reason: "r".into() });
        counters.add(&BatchOutcome::Paused);
        counters.add(&BatchOutcome::Cancelled);
        assert_eq!(counters.finished(), 4);
        assert_eq!(counters.paused, 1);
        assert_eq!(counters.cancelled, 1);
    }
}
