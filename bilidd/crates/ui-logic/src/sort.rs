//! 任务排序：比较器全在 Rust（按显示精度/缺失值最后/同值名字升序兜底，Argus process_rows.rs:69-99）。

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::task_row::TaskRow;

/// 可排序列（与 [`crate::columns::ColumnKey`] 的子集对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SortKey {
    /// 按创建时间。
    CreatedAt,
    /// 按标题（升序兜底用）。
    Title,
    /// 按状态。
    Status,
    /// 按进度百分比。
    Progress,
    /// 按总大小。
    Size,
    /// 按速度。
    Speed,
}

/// 排序规格：单列 + 方向（升/降）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    /// 主排序键。
    pub key: SortKey,
    /// true = 降序。
    pub descending: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::CreatedAt,
            descending: true,
        }
    }
}

/// 比较两行（G2 实现：主键比较 → 同值按标题升序兜底 → task_id 稳定兜底）。
pub fn compare(_a: &TaskRow, _b: &TaskRow, _spec: &SortSpec) -> Ordering {
    todo!("G2：主键 + 标题 + task_id 稳定兜底比较器")
}
