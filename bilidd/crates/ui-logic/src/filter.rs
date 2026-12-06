//! 任务筛选：状态集合 + 关键词（纯函数）。

use contract::TaskStatus;
use serde::{Deserialize, Serialize};

use crate::task_row::TaskRow;

/// 筛选条件（空状态集 = 不筛状态；空关键词 = 不筛关键词）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    /// 命中的状态集合；空表示全部状态。
    pub statuses: Vec<TaskStatus>,
    /// 标题/UP 关键词（大小写不敏感）；空表示不过滤。
    pub keyword: String,
}

impl Filter {
    /// 是否有任何生效条件。
    pub fn is_empty(&self) -> bool {
        self.statuses.is_empty() && self.keyword.trim().is_empty()
    }
}

/// 行是否命中筛选（G2 实现：关键词匹配标题/UP，状态用集合）。
pub fn matches(_row: &TaskRow, _filter: &Filter) -> bool {
    todo!("G2：状态集合 + 标题/UP 关键词匹配")
}
