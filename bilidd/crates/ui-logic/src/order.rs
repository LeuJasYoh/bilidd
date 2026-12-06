//! 行序：算行序 + 上一序调和（D2：前端决定何时采用新序，新行插前驱后）。
//!
//! 后端提供「新序」（按当前筛选/排序算出）与调和后的「显示序」；前端只在
//! **未冻结**时采用新序，冻结期间用 `reconcile` 的结果：保留既有行相对顺序，
//! 只做增删，新行插到「新序里的前驱」之后（对齐 demo `stores/tasks.ts` 的
//! `watch(displayOrder)` 与 Argus holdOrderOnHover）。
//!
//! 冻结触发判定（指针在表/菜单、模态打开）属交互状态，在前端（D2/R2）。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::task_row::TaskRow;

/// 一序列任务 id（稳定顺序）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Order {
    /// 按展示顺序排列的任务 id。
    pub task_ids: Vec<String>,
}

impl Order {
    /// 由 id 列表构造。
    pub fn new(task_ids: Vec<String>) -> Self {
        Self { task_ids }
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.task_ids.is_empty()
    }

    /// 行数。
    pub fn len(&self) -> usize {
        self.task_ids.len()
    }

    /// 是否包含某 id。
    pub fn contains(&self, task_id: &str) -> bool {
        self.task_ids.iter().any(|id| id == task_id)
    }

    /// id 的位置（O(n)；行数量级为百，无需索引）。
    pub fn position(&self, task_id: &str) -> Option<usize> {
        self.task_ids.iter().position(|id| id == task_id)
    }
}

/// 由已排序行提取行序（行序 = 行的当前顺序）。
pub fn from_rows(rows: &[TaskRow]) -> Order {
    Order {
        task_ids: rows.iter().map(|row| row.task_id.clone()).collect(),
    }
}

/// 由 id 迭代器提取行序。
pub fn from_ids(ids: impl IntoIterator<Item = String>) -> Order {
    Order {
        task_ids: ids.into_iter().collect(),
    }
}

/// 与上一序调和：保留既有相对顺序，新行插到其前驱之后（D2/R2）。
///
/// `rows` 必须是**当前新序**（筛选+排序后的顺序）。算法对齐 demo：
/// 1. 先按上一序保留仍存在的 id（离开的行直接丢弃，不改相对顺序）；
/// 2. 按新序遍历缺失 id，向前找第一个仍在结果中的前驱，插到它后面；
///    找不到前驱则插到最前（新行不会无故掉到末尾）。
pub fn reconcile(previous: &Order, rows: &[TaskRow]) -> Order {
    reconcile_ids(
        &previous.task_ids,
        &rows.iter().map(|r| r.task_id.clone()).collect::<Vec<_>>(),
    )
}

/// `reconcile` 的 id 版核心（便于 G3 只传 id，不传整行）。
pub fn reconcile_ids(previous: &[String], fresh: &[String]) -> Order {
    let keep: HashSet<&str> = fresh.iter().map(String::as_str).collect();
    let mut next: Vec<String> = previous
        .iter()
        .filter(|id| keep.contains(id.as_str()))
        .cloned()
        .collect();
    let mut present: HashSet<String> = next.iter().cloned().collect();
    // 位置表用 owned key：插入会改 next，不能借它的元素。
    let mut positions: HashMap<String, usize> = next
        .iter()
        .enumerate()
        .map(|(index, id)| (id.clone(), index))
        .collect();
    for (index, id) in fresh.iter().enumerate() {
        if present.contains(id) {
            continue;
        }
        // 找新序中该 id 之前、且已在结果里的最近前驱。
        let mut insert_at = 0usize;
        for candidate in fresh[..index].iter().rev() {
            if let Some(position) = positions.get(candidate.as_str()) {
                insert_at = position + 1;
                break;
            }
        }
        next.insert(insert_at, id.clone());
        present.insert(id.clone());
        // 插入后重算位置（行数量级小，O(n²) 可接受）。
        positions = next
            .iter()
            .enumerate()
            .map(|(pos, current)| (current.clone(), pos))
            .collect();
    }
    Order { task_ids: next }
}

/// 按行序取行引用（G3 渲染显示序用；缺行自动跳过）。
pub fn rows_in_order<'a>(order: &Order, rows: &'a [TaskRow]) -> Vec<&'a TaskRow> {
    let by_id: HashMap<&str, &TaskRow> =
        rows.iter().map(|row| (row.task_id.as_str(), row)).collect();
    order
        .task_ids
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_row::{project, TaskSeed};
    use contract::TaskStatus;

    fn row(task_id: &str) -> TaskRow {
        project(&TaskSeed {
            task_id: task_id.into(),
            title: task_id.into(),
            owner: "UP".into(),
            bvid: None,
            status: TaskStatus::Queued,
            downloaded_bytes: 0,
            total_bytes: None,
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

    fn rows(ids: &[&str]) -> Vec<TaskRow> {
        ids.iter().map(|id| row(id)).collect()
    }

    fn ids(order: &Order) -> Vec<&str> {
        order.task_ids.iter().map(String::as_str).collect()
    }

    #[test]
    fn from_rows_preserves_current_order() {
        let order = from_rows(&rows(&["a", "b", "c"]));
        assert_eq!(ids(&order), vec!["a", "b", "c"]);
        assert_eq!(order.len(), 3);
        assert!(order.position("b") == Some(1));
        assert!(order.contains("c"));
        assert!(!order.contains("x"));
    }

    #[test]
    fn unfrozen_reconcile_can_follow_fresh_order() {
        // 上一序为空 → 完全采用新序。
        let result = reconcile(&Order::default(), &rows(&["b", "a"]));
        assert_eq!(ids(&result), vec!["b", "a"]);
    }

    #[test]
    fn frozen_reconcile_keeps_existing_relative_order() {
        let previous = Order::new(vec!["a".into(), "b".into(), "c".into()]);
        let result = reconcile(&previous, &rows(&["c", "a", "b"]));
        assert_eq!(ids(&result), vec!["a", "b", "c"], "冻结时既有行不重排");
    }

    #[test]
    fn new_row_inserts_after_its_fresh_predecessor() {
        let previous = Order::new(vec!["a".into(), "b".into(), "c".into()]);
        let result = reconcile(&previous, &rows(&["a", "x", "b", "c"]));
        assert_eq!(ids(&result), vec!["a", "x", "b", "c"]);
        // 多个新行：各自按新序找前驱。
        let result = reconcile(&previous, &rows(&["x", "a", "b", "y", "c"]));
        assert_eq!(ids(&result), vec!["x", "a", "b", "y", "c"]);
    }

    #[test]
    fn missing_predecessor_falls_back_to_front() {
        let previous = Order::new(vec!["a".into(), "b".into()]);
        // x 的前驱（新序中不存在任何已在结果里的行）→ 插最前。
        let result = reconcile(&previous, &rows(&["x", "a", "b"]));
        assert_eq!(ids(&result), vec!["x", "a", "b"]);
    }

    #[test]
    fn removed_rows_are_dropped() {
        let previous = Order::new(vec!["a".into(), "b".into(), "c".into()]);
        let result = reconcile(&previous, &rows(&["a", "c"]));
        assert_eq!(ids(&result), vec!["a", "c"]);
        // 前置被删的新行仍找得到更早的前驱。
        let result = reconcile(&previous, &rows(&["b", "x", "c"]));
        assert_eq!(ids(&result), vec!["b", "x", "c"]);
    }

    #[test]
    fn reconcile_ids_core_matches_rows_version() {
        let previous = Order::new(vec!["a".into(), "b".into()]);
        let fresh = vec!["b".into(), "x".into(), "a".into()];
        let core = reconcile_ids(&previous.task_ids, &fresh);
        let via_rows = reconcile(&previous, &rows(&["b", "x", "a"]));
        assert_eq!(core, via_rows);
    }

    #[test]
    fn rows_in_order_skips_missing_rows() {
        let all = rows(&["a", "b", "c"]);
        let order = Order::new(vec!["c".into(), "a".into(), "missing".into()]);
        let picked: Vec<&str> = rows_in_order(&order, &all)
            .into_iter()
            .map(|row| row.task_id.as_str())
            .collect();
        assert_eq!(picked, vec!["c", "a"]);
    }
}
