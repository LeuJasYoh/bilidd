//! 进度聚合：[`contract::ProgressSnapshot`] → 行内视图；批量 → 总进度视图。

use contract::{ProgressSnapshot, TaskStatus};
use serde::{Deserialize, Serialize};

use crate::task_row::TaskRow;

/// 单任务进度视图（行内进度条 + 文案）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressView {
    /// 任务 id。
    pub task_id: String,
    /// 当前状态。
    pub status: TaskStatus,
    /// 百分比 0–100（1 位小数）。
    pub percent: f64,
    /// 已下载人话。
    pub downloaded_text: String,
    /// 总大小人话（未知为 `—`）。
    pub total_text: String,
    /// 速度人话（未知为 `—`）。
    pub speed_text: String,
}

/// 进度快照 → 行内视图（G2 实现；`percent = downloaded / total`，总量未知时按 0）。
pub fn project(_task_id: &str, _snapshot: &ProgressSnapshot) -> ProgressView {
    todo!("G2：ProgressSnapshot → ProgressView")
}

/// 批量聚合进度（总进度条 + 「已完成 x/y」文案）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatchProgress {
    /// 总任务数。
    pub total: usize,
    /// 在跑数（Parsing/Downloading/Merging）。
    pub running: usize,
    /// 完成数。
    pub finished: usize,
    /// 失败数。
    pub failed: usize,
    /// 总体百分比 0–100（1 位小数）。
    pub percent: f64,
}

/// 批量聚合（G2 实现：计数 + 按总量加权/等权聚合，需与前端文案对齐）。
pub fn aggregate(_rows: &[TaskRow]) -> BatchProgress {
    todo!("G2：批量聚合计数与总进度")
}
