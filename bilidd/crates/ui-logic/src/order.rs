//! 行序：算行序 + 上一序映射（D2：前端决定何时采用新序；新行插前驱后）。
//!
//! 后端提供「当前序」与「上一序」，前端在指针位于表/菜单或对话框打开时冻结，
//! 新行按前驱位置插入，避免行在用户操作时跳走。

use serde::{Deserialize, Serialize};

use crate::task_row::TaskRow;

/// 一序列任务 id（稳定顺序）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Order {
    /// 按展示顺序排列的任务 id。
    pub task_ids: Vec<String>,
}

/// 由已排序行提取行序（G2 实现）。
pub fn from_rows(_rows: &[TaskRow]) -> Order {
    todo!("G2：从已排序 TaskRow 列表提取 Order")
}

/// 与上一序调和：保留既有相对顺序，新行插到其前驱之后（G2 实现，D2/R2）。
pub fn reconcile(_previous: &Order, _rows: &[TaskRow]) -> Order {
    todo!("G2：上一序 + 新行前驱插入的调和算法")
}
