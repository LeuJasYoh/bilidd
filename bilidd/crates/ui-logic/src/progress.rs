//! 进度聚合：单任务快照 → 行内视图；任务列表 → 总进度；批量事件 → 批量总进度。
//!
//! 三套输入（G3 按数据来源映射，ui-logic 不依赖 driver）：
//! - [`ProgressView`]：contract `ProgressSnapshot`（store 最新快照）→ 行内进度；
//! - [`AggregateProgress`]：任务页「总进度」聚合（对齐 demo `aggregate`/`summaryText`）；
//! - [`BatchProgress`]：批量下载的 driver `BatchEvent` 等价输入 → 总进度 + 当前项。
//!
//! 口径（对齐 demo）：**未知总量的任务不参与字节百分比**（不伪造百分比），
//! 但计入任务数；批量「完成数」= 成功+失败+跳过+不支持（暂停/取消不算完成），
//! 与 driver `BatchEvent.finished` 语义一致。

use contract::{ProgressSnapshot, TaskStatus};
use serde::{Deserialize, Serialize};

use crate::format;
use crate::task_row::TaskRow;

// ---------- 单任务进度视图 ----------

/// 单任务进度视图（行内进度条 + 文案）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressView {
    /// 任务 id。
    pub task_id: String,
    /// 当前状态。
    pub status: TaskStatus,
    /// 百分比 0–100（1 位小数；总量未知为 None）。
    pub percent: Option<f64>,
    /// 百分比展示文本（`50.0%` / `—`）。
    pub percent_text: String,
    /// 已下载字节（raw）。
    pub downloaded_bytes: u64,
    /// 已下载人话。
    pub downloaded_text: String,
    /// 总字节（raw；未知为 None）。
    pub total_bytes: Option<u64>,
    /// 总大小人话（未知为「未知」）。
    pub total_text: String,
    /// 速度（raw；未知为 None）。
    pub speed_bps: Option<f64>,
    /// 速度人话（未知为 `—`）。
    pub speed_text: String,
}

/// 进度快照 → 行内视图（`percent = downloaded / total`，总量未知为 None）。
pub fn project(task_id: &str, snapshot: &ProgressSnapshot) -> ProgressView {
    let percent = format::percent_opt(snapshot.downloaded_bytes, snapshot.total_bytes);
    ProgressView {
        task_id: task_id.to_owned(),
        status: snapshot.status,
        percent,
        percent_text: format::percent_text_opt(percent),
        downloaded_bytes: snapshot.downloaded_bytes,
        downloaded_text: format::bytes(snapshot.downloaded_bytes),
        total_bytes: snapshot.total_bytes,
        total_text: format::bytes_opt(snapshot.total_bytes),
        speed_bps: snapshot.speed_bps,
        speed_text: format::speed(snapshot.speed_bps),
    }
}

// ---------- 任务页总进度聚合 ----------

/// 任务页「总进度」聚合（并行任务数口径 + 字节加权进度）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AggregateProgress {
    /// 总任务数（叶子任务）。
    pub total: usize,
    /// 完成数。
    pub finished: usize,
    /// 进行中数（解析/下载/合并）。
    pub running: usize,
    /// 失败数。
    pub failed: usize,
    /// 暂停数。
    pub paused: usize,
    /// 排队数。
    pub queued: usize,
    /// 已知总量任务的已下载字节和（min 到总量）。
    pub downloaded_bytes: u64,
    /// 已知总量任务的总字节和。
    pub total_bytes: u64,
    /// 总体百分比 0–100（1 位小数；无已知总量时为 0.0）。
    pub percent: f64,
    /// 百分比展示文本。
    pub percent_text: String,
    /// 已下载字节人话。
    pub downloaded_text: String,
    /// 已知总字节人话。
    pub total_text: String,
    /// 汇总文案（「正在下载 1 项 · 50.0%」等，1/2-3/>3 分档，对齐 demo）。
    pub summary_text: String,
}

/// 批量统计一行时用：只把「已知总量」的任务计入字节口径（不伪造百分比）。
fn add_bytes(downloaded: &mut u64, total: &mut u64, row: &TaskRow) {
    if let Some(row_total) = row.total_bytes.filter(|total| *total > 0) {
        *downloaded += row.downloaded_bytes.min(row_total);
        *total += row_total;
    }
}

/// 任务页聚合（计数 + 字节加权总进度 + 1/2-3/>3 汇总文案）。
pub fn aggregate_rows(rows: &[TaskRow]) -> AggregateProgress {
    let mut aggregate = AggregateProgress {
        total: rows.len(),
        ..AggregateProgress::default()
    };
    for row in rows {
        match row.status {
            TaskStatus::Completed => aggregate.finished += 1,
            TaskStatus::Failed => aggregate.failed += 1,
            TaskStatus::Paused => aggregate.paused += 1,
            TaskStatus::Queued => aggregate.queued += 1,
            TaskStatus::Parsing | TaskStatus::Downloading | TaskStatus::Merging => {
                aggregate.running += 1
            }
        }
        add_bytes(
            &mut aggregate.downloaded_bytes,
            &mut aggregate.total_bytes,
            row,
        );
    }
    aggregate.percent = if aggregate.total_bytes > 0 {
        (aggregate.downloaded_bytes as f64 / aggregate.total_bytes as f64 * 1000.0).round() / 10.0
    } else {
        0.0
    };
    aggregate.percent_text = format::percent_text(aggregate.percent);
    aggregate.downloaded_text = format::bytes(aggregate.downloaded_bytes);
    aggregate.total_text = format::bytes(aggregate.total_bytes);
    aggregate.summary_text = summary_text(rows, &aggregate);
    aggregate
}

/// 汇总文案规则（BiliDesk 取舍，对齐 demo `summaryText`）：
/// 0 项「暂无任务」；无进行中「共 N 项 · 已完成 M 项」；1 项带百分比；
/// 2–3 项报并行数；>3 项报总进度。
fn summary_text(rows: &[TaskRow], aggregate: &AggregateProgress) -> String {
    if aggregate.total == 0 {
        return "暂无任务".to_owned();
    }
    if aggregate.running == 0 {
        return format!(
            "共 {} 项 · 已完成 {} 项",
            aggregate.total, aggregate.finished
        );
    }
    if aggregate.running == 1 {
        let percent = rows
            .iter()
            .find(|row| row.is_active())
            .and_then(|row| row.percent);
        return match percent {
            Some(value) => format!("正在下载 1 项 · {value:.1}%"),
            None => "正在下载 1 项".to_owned(),
        };
    }
    if aggregate.running <= 3 {
        return format!(
            "正在下载 {} 项 · 共 {} 项",
            aggregate.running, aggregate.total
        );
    }
    format!(
        "正在下载 {} 项 · 总进度 {:.1}%",
        aggregate.running, aggregate.percent
    )
}

// ---------- 批量下载进度 ----------

/// 批量项状态（driver `BatchOutcome` 的 UI 等价：不含路径/错误细节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BatchItemState {
    /// 未开始（排队）。
    Pending,
    /// 正在解析/下载/合并。
    Running,
    /// 成功交付。
    Succeeded,
    /// 失败。
    Failed,
    /// 跳过（已完成/批内重复）。
    Skipped,
    /// 列表标记不支持。
    Unsupported,
    /// 本项被暂停（进度已保存）。
    Paused,
    /// 本项被取消（终态）。
    Cancelled,
}

impl BatchItemState {
    /// 是否算「完成」口径（成功/失败/跳过/不支持；暂停/取消不算）。
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            BatchItemState::Succeeded
                | BatchItemState::Failed
                | BatchItemState::Skipped
                | BatchItemState::Unsupported
        )
    }

    /// 是否终态（完成口径 + 暂停/取消）。
    pub fn is_terminal(self) -> bool {
        self.is_finished() || matches!(self, BatchItemState::Paused | BatchItemState::Cancelled)
    }

    /// 是否进行中。
    pub fn is_running(self) -> bool {
        self == BatchItemState::Running
    }

    /// 状态文案（zh-CN）。
    pub fn label(self) -> &'static str {
        match self {
            BatchItemState::Pending => "等待",
            BatchItemState::Running => "下载中",
            BatchItemState::Succeeded => "完成",
            BatchItemState::Failed => "失败",
            BatchItemState::Skipped => "跳过",
            BatchItemState::Unsupported => "不支持",
            BatchItemState::Paused => "暂停",
            BatchItemState::Cancelled => "取消",
        }
    }
}

/// 批量条目进度输入（G3 由 driver `BatchItemRef` + 进度/终态映射）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchItem {
    /// 在列表里的下标（报告顺序 = 列表顺序）。
    pub index: usize,
    /// 列表条目标题（解析前；展示用）。
    pub title: String,
    /// 当前状态。
    pub state: BatchItemState,
    /// 已下载字节。
    pub downloaded_bytes: u64,
    /// 总字节（未知为 None）。
    pub total_bytes: Option<u64>,
    /// 瞬时速度（字节/秒）。
    pub speed_bps: Option<f64>,
}

impl BatchItem {
    /// 百分比（总量未知为 None）。
    pub fn percent(&self) -> Option<f64> {
        format::percent_opt(self.downloaded_bytes, self.total_bytes)
    }
}

/// 当前项进度（批量进度条下方的在跑项）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CurrentItem {
    /// 列表下标。
    pub index: usize,
    /// 标题。
    pub title: String,
    /// 百分比（未知为 None）。
    pub percent: Option<f64>,
    /// 百分比文本。
    pub percent_text: String,
    /// 已下载人话。
    pub downloaded_text: String,
    /// 总大小人话（未知为「未知」）。
    pub total_text: String,
    /// 速度人话（未知为 `—`）。
    pub speed_text: String,
}

impl CurrentItem {
    /// 由批量条目构造当前项视图。
    pub fn from_item(item: &BatchItem) -> Self {
        let percent = item.percent();
        Self {
            index: item.index,
            title: item.title.clone(),
            percent,
            percent_text: format::percent_text_opt(percent),
            downloaded_text: format::bytes(item.downloaded_bytes),
            total_text: format::bytes_opt(item.total_bytes),
            speed_text: format::speed(item.speed_bps),
        }
    }
}

/// 批量总进度（总进度条 + 计数 + 当前项）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatchProgress {
    /// 条目总数。
    pub total: usize,
    /// 完成口径数（成功+失败+跳过+不支持）。
    pub finished: usize,
    /// 进行中数。
    pub running: usize,
    /// 成功数。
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
    /// 已下载字节和。
    pub downloaded_bytes: u64,
    /// 总字节和（全部条目总量已知时为 Some，否则 None）。
    pub total_bytes: Option<u64>,
    /// 总体百分比（按字节加权；无已知总量时退回完成数口径）。
    pub percent: f64,
    /// 百分比文本。
    pub percent_text: String,
    /// 已下载人话。
    pub downloaded_text: String,
    /// 总大小人话（未知为「未知」）。
    pub total_text: String,
    /// 当前项（无在跑项为 None）。
    pub current: Option<CurrentItem>,
    /// 汇总文案（`总进度 3/10（成功 2 · 失败 1）` 等）。
    pub summary_text: String,
}

/// 批量计数输入（driver `BatchEvent` 的等价 DTO；G3 直接映射）。
///
/// `finished` 不在此列：按 driver 语义由成功/失败/跳过/不支持求和（暂停/取消不算）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatchCounts {
    /// 条目总数。
    pub total: usize,
    /// 成功数。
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

impl BatchProgress {
    /// 由逐事件计数直接构造（无条目明细/字节时用；百分比退回完成数口径）。
    pub fn from_counts(counts: BatchCounts) -> Self {
        let mut progress = Self {
            total: counts.total,
            running: 0,
            succeeded: counts.succeeded,
            failed: counts.failed,
            skipped: counts.skipped,
            unsupported: counts.unsupported,
            paused: counts.paused,
            cancelled: counts.cancelled,
            ..Self::default()
        };
        progress.recompute();
        progress
    }

    /// 重算百分比与文案（字段可被 G3 patch 后调用）。
    pub fn recompute(&mut self) {
        self.finished = self.succeeded + self.failed + self.skipped + self.unsupported;
        self.percent = match self.total_bytes.filter(|total| *total > 0) {
            Some(total) => {
                (self.downloaded_bytes.min(total) as f64 / total as f64 * 1000.0).round() / 10.0
            }
            None if self.total > 0 => {
                (self.finished.min(self.total) as f64 / self.total as f64 * 1000.0).round() / 10.0
            }
            None => 0.0,
        };
        self.percent_text = format::percent_text(self.percent);
        self.downloaded_text = format::bytes(self.downloaded_bytes);
        self.total_text = format::bytes_opt(self.total_bytes);
        self.summary_text = batch_summary_text(self);
    }
}

/// 批量汇总文案（对齐 CLI `batch_progress_message`，补不支持/暂停/取消）。
fn batch_summary_text(progress: &BatchProgress) -> String {
    let mut text = format!(
        "总进度 {}/{}（成功 {} · 失败 {} · 跳过 {}",
        progress.finished, progress.total, progress.succeeded, progress.failed, progress.skipped
    );
    if progress.unsupported > 0 {
        text.push_str(&format!(" · 不支持 {}", progress.unsupported));
    }
    text.push('）');
    if progress.paused > 0 {
        text.push_str(&format!(" · 暂停 {}", progress.paused));
    }
    if progress.cancelled > 0 {
        text.push_str(&format!(" · 取消 {}", progress.cancelled));
    }
    text
}

/// 批量聚合：计数 + 字节加权总进度 + 当前项。
pub fn aggregate_batch(items: &[BatchItem]) -> BatchProgress {
    let mut progress = BatchProgress {
        total: items.len(),
        ..BatchProgress::default()
    };
    let mut all_totals_known = true;
    for item in items {
        match item.state {
            BatchItemState::Succeeded => progress.succeeded += 1,
            BatchItemState::Failed => progress.failed += 1,
            BatchItemState::Skipped => progress.skipped += 1,
            BatchItemState::Unsupported => progress.unsupported += 1,
            BatchItemState::Paused => progress.paused += 1,
            BatchItemState::Cancelled => progress.cancelled += 1,
            BatchItemState::Pending => {}
            BatchItemState::Running => progress.running += 1,
        }
        progress.downloaded_bytes += item.downloaded_bytes;
        if item.total_bytes.is_none() {
            all_totals_known = false;
        }
        if progress.current.is_none() && item.state.is_running() {
            progress.current = Some(CurrentItem::from_item(item));
        }
    }
    progress.total_bytes = if all_totals_known && !items.is_empty() {
        let sum = items
            .iter()
            .filter_map(|item| item.total_bytes)
            .sum::<u64>();
        Some(sum)
    } else {
        None
    };
    progress.recompute();
    progress
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_row::{project as project_row, TaskSeed};

    fn snapshot(status: TaskStatus, downloaded: u64, total: Option<u64>) -> ProgressSnapshot {
        ProgressSnapshot {
            task_id: "t1".into(),
            seq: 1,
            status,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: Some(1024.0),
            chunk_offsets: Default::default(),
        }
    }

    fn row(task_id: &str, status: TaskStatus, downloaded: u64, total: Option<u64>) -> TaskRow {
        project_row(&TaskSeed {
            task_id: task_id.into(),
            title: task_id.into(),
            owner: "UP".into(),
            bvid: None,
            status,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: None,
            qn: 80,
            container: Some("mp4".into()),
            created_at: 1,
            finished_at: None,
            list_name: None,
            error: None,
            cover_url: None,
            path: None,
        })
    }

    fn item(index: usize, state: BatchItemState, downloaded: u64, total: Option<u64>) -> BatchItem {
        BatchItem {
            index,
            title: format!("条目{index}"),
            state,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: Some(1024.0),
        }
    }

    #[test]
    fn project_snapshot_formats_percent_and_texts() {
        let view = project("t1", &snapshot(TaskStatus::Downloading, 512, Some(1024)));
        assert_eq!(view.task_id, "t1");
        assert_eq!(view.status, TaskStatus::Downloading);
        assert_eq!(view.percent, Some(50.0));
        assert_eq!(view.percent_text, "50.0%");
        assert_eq!(view.downloaded_bytes, 512);
        assert_eq!(view.downloaded_text, "512 B");
        assert_eq!(view.total_text, "1.0 KiB");
        assert_eq!(view.speed_text, "1.0 KiB/s");
    }

    #[test]
    fn project_snapshot_with_unknown_total_has_no_percent() {
        let mut snapshot = snapshot(TaskStatus::Downloading, 512, None);
        snapshot.speed_bps = None;
        let view = project("t1", &snapshot);
        assert_eq!(view.percent, None);
        assert_eq!(view.percent_text, "—");
        assert_eq!(view.total_text, "未知");
        assert_eq!(view.speed_text, "—");
    }

    #[test]
    fn aggregate_rows_counts_and_byte_weighted_percent() {
        let rows = vec![
            row("a", TaskStatus::Downloading, 500, Some(1000)),
            row("b", TaskStatus::Completed, 1000, Some(1000)),
            row("c", TaskStatus::Failed, 100, Some(500)),
            row("d", TaskStatus::Paused, 0, Some(100)),
            row("e", TaskStatus::Queued, 0, None),
        ];
        let aggregate = aggregate_rows(&rows);
        assert_eq!(aggregate.total, 5);
        assert_eq!(aggregate.finished, 1);
        assert_eq!(aggregate.running, 1);
        assert_eq!(aggregate.failed, 1);
        assert_eq!(aggregate.paused, 1);
        assert_eq!(aggregate.queued, 1);
        // 未知总量任务 e 不参与字节口径。
        assert_eq!(aggregate.downloaded_bytes, 500 + 1000 + 100);
        assert_eq!(aggregate.total_bytes, 1000 + 1000 + 500 + 100);
        assert_eq!(aggregate.percent_text, "61.5%");
        assert!(
            aggregate.summary_text.contains("正在下载 1 项"),
            "{}",
            aggregate.summary_text
        );
    }

    #[test]
    fn summary_text_buckets() {
        let empty: Vec<TaskRow> = Vec::new();
        assert_eq!(aggregate_rows(&empty).summary_text, "暂无任务");

        let idle = vec![row("a", TaskStatus::Completed, 0, None)];
        assert_eq!(aggregate_rows(&idle).summary_text, "共 1 项 · 已完成 1 项");

        let unknown_running = vec![row("a", TaskStatus::Downloading, 5, None)];
        assert_eq!(
            aggregate_rows(&unknown_running).summary_text,
            "正在下载 1 项"
        );

        let single = vec![row("a", TaskStatus::Downloading, 50, Some(100))];
        assert_eq!(
            aggregate_rows(&single).summary_text,
            "正在下载 1 项 · 50.0%"
        );

        let two = vec![
            row("a", TaskStatus::Downloading, 0, Some(100)),
            row("b", TaskStatus::Merging, 0, Some(100)),
        ];
        assert_eq!(aggregate_rows(&two).summary_text, "正在下载 2 项 · 共 2 项");

        let many = (0..4)
            .map(|index| row(&format!("t{index}"), TaskStatus::Downloading, 25, Some(100)))
            .collect::<Vec<_>>();
        let aggregate = aggregate_rows(&many);
        assert_eq!(aggregate.summary_text, "正在下载 4 项 · 总进度 25.0%");
    }

    #[test]
    fn batch_states_classification_and_labels() {
        assert!(BatchItemState::Succeeded.is_finished());
        assert!(BatchItemState::Failed.is_finished());
        assert!(BatchItemState::Skipped.is_finished());
        assert!(BatchItemState::Unsupported.is_finished());
        assert!(!BatchItemState::Paused.is_finished());
        assert!(!BatchItemState::Cancelled.is_finished());
        assert!(BatchItemState::Paused.is_terminal());
        assert!(BatchItemState::Cancelled.is_terminal());
        assert!(!BatchItemState::Running.is_terminal());
        assert!(BatchItemState::Running.is_running());
        assert_eq!(BatchItemState::Pending.label(), "等待");
        assert_eq!(BatchItemState::Succeeded.label(), "完成");
        assert_eq!(BatchItemState::Unsupported.label(), "不支持");
    }

    #[test]
    fn aggregate_batch_counts_current_and_finished_semantics() {
        let items = vec![
            item(0, BatchItemState::Succeeded, 100, Some(100)),
            item(1, BatchItemState::Running, 50, Some(100)),
            item(2, BatchItemState::Failed, 10, Some(100)),
            item(3, BatchItemState::Skipped, 0, Some(100)),
            item(4, BatchItemState::Unsupported, 0, Some(100)),
            item(5, BatchItemState::Paused, 0, Some(100)),
            item(6, BatchItemState::Cancelled, 0, Some(100)),
            item(7, BatchItemState::Pending, 0, Some(100)),
        ];
        let progress = aggregate_batch(&items);
        assert_eq!(progress.total, 8);
        assert_eq!(progress.succeeded, 1);
        assert_eq!(progress.failed, 1);
        assert_eq!(progress.skipped, 1);
        assert_eq!(progress.unsupported, 1);
        assert_eq!(progress.paused, 1);
        assert_eq!(progress.cancelled, 1);
        assert_eq!(progress.running, 1);
        // 完成口径不含暂停/取消：成功+失败+跳过+不支持。
        assert_eq!(progress.finished, 4);
        // 全部总量已知 → 字节加权：160 / 800。
        assert_eq!(progress.downloaded_bytes, 160);
        assert_eq!(progress.total_bytes, Some(800));
        assert_eq!(progress.percent, 20.0);
        assert_eq!(progress.percent_text, "20.0%");
        let current = progress.current.expect("应有在跑项");
        assert_eq!(current.index, 1);
        assert_eq!(current.percent_text, "50.0%");
        assert!(
            progress.summary_text.contains("4/8"),
            "{}",
            progress.summary_text
        );
        assert!(progress.summary_text.contains("成功 1"));
        assert!(progress.summary_text.contains("暂停 1"));
        assert!(progress.summary_text.contains("取消 1"));
    }

    #[test]
    fn aggregate_batch_unknown_total_uses_finished_ratio() {
        let items = vec![
            item(0, BatchItemState::Succeeded, 0, None),
            item(1, BatchItemState::Running, 0, None),
            item(2, BatchItemState::Pending, 0, None),
            item(3, BatchItemState::Pending, 0, None),
        ];
        let progress = aggregate_batch(&items);
        assert_eq!(progress.total_bytes, None);
        assert_eq!(progress.percent, 25.0, "1/4 完成");
        assert_eq!(progress.total_text, "未知");
    }

    #[test]
    fn from_counts_recomputes_finished_and_percent() {
        let progress = BatchProgress::from_counts(BatchCounts {
            total: 10,
            succeeded: 2,
            failed: 1,
            ..BatchCounts::default()
        });
        assert_eq!(progress.finished, 3);
        assert_eq!(progress.percent, 30.0);
        assert_eq!(progress.percent_text, "30.0%");
        assert!(progress.current.is_none());
        assert!(progress.summary_text.contains("3/10"));
        // finished 由各终态和重算（暂停/取消不算完成）。
        let progress = BatchProgress::from_counts(BatchCounts {
            total: 10,
            succeeded: 2,
            failed: 1,
            skipped: 1,
            unsupported: 1,
            paused: 2,
            cancelled: 1,
        });
        assert_eq!(progress.finished, 5);
        assert_eq!(progress.paused, 2);
        assert_eq!(progress.cancelled, 1);
    }

    #[test]
    fn empty_batch_progress_is_zeroed() {
        let progress = aggregate_batch(&[]);
        assert_eq!(progress.total, 0);
        assert_eq!(progress.finished, 0);
        assert_eq!(progress.percent, 0.0);
        assert_eq!(progress.total_bytes, None);
        assert!(progress.current.is_none());
        assert_eq!(
            progress.summary_text,
            "总进度 0/0（成功 0 · 失败 0 · 跳过 0）"
        );
    }
}
