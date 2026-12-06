//! 任务表行 DTO：GUI 后端把 `store::StoredTask` 投影成 [`TaskRow`] 后交给前端。
//!
//! 映射在 GUI 后端（D1：ui-logic 不依赖 store）；这里只定义 UI 需要的、已格式化好的行数据。

use contract::TaskStatus;
use serde::{Deserialize, Serialize};

use crate::status_tone::StatusTone;

/// 任务表一行（字段已格式化，前端只渲染）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRow {
    /// 稳定任务 id（driver/store 的任务键）。
    pub task_id: String,
    /// 标题。
    pub title: String,
    /// UP 主/作者。
    pub owner: String,
    /// 任务状态（内核枚举）。
    pub status: TaskStatus,
    /// 状态中文文案（如「下载中」）。
    pub status_text: String,
    /// 状态语义色角色（映射 `--status-*` 令牌）。
    pub tone: StatusTone,
    /// 进度百分比 0–100（1 位小数）。
    pub percent: f64,
    /// 已下载字节（人话，如 `1.2 MiB`）。
    pub downloaded_text: String,
    /// 总字节（人话；未知为 `—`）。
    pub total_text: String,
    /// 速度（人话，如 `1.2 MiB/s`；未知为 `—`）。
    pub speed_text: String,
    /// 画质（如 `1080P` / `8K`）。
    pub quality: String,
    /// 容器（如 `mp4` / `mkv`）。
    pub container: String,
    /// 创建时间（unix 秒；未知为 None）。
    pub created_at: Option<u64>,
    /// 完成时间（unix 秒；未知为 None）。
    pub finished_at: Option<u64>,
    /// 所属列表名（批量/收藏夹等；单任务为 None）。
    pub list_name: Option<String>,
    /// 失败原因（仅 Failed 有值）。
    pub error: Option<String>,
}

/// 后端投影输入：从 `store::StoredTask` 抽出的、ui-logic 需要的原始字段。
///
/// 由 GUI 后端构造（G3），ui-logic 只消费。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSeed {
    /// 稳定任务 id。
    pub task_id: String,
    /// 标题。
    pub title: String,
    /// UP 主/作者。
    pub owner: String,
    /// 任务状态。
    pub status: TaskStatus,
    /// 已落盘字节。
    pub downloaded_bytes: u64,
    /// 总字节（未知为 None）。
    pub total_bytes: Option<u64>,
    /// 瞬时速度（字节/秒）。
    pub speed_bps: Option<f64>,
    /// 画质。
    pub quality: String,
    /// 容器。
    pub container: String,
    /// 创建时间（unix 秒）。
    pub created_at: Option<u64>,
    /// 完成时间（unix 秒）。
    pub finished_at: Option<u64>,
    /// 所属列表名。
    pub list_name: Option<String>,
    /// 失败原因。
    pub error: Option<String>,
}

/// 投影：[`TaskSeed`] → [`TaskRow`]（格式化与状态文案在此完成，G2 实现）。
pub fn project(_seed: &TaskSeed) -> TaskRow {
    todo!("G2：TaskSeed → TaskRow（格式化字节/速度/状态文案/语义色）")
}
