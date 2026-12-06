//! 多选态：任务表勾选集合（纯数据 + 基本操作）。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// 选中任务 id 集合（BTreeSet 保证序列化顺序稳定）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Selection {
    /// 已选任务 id。
    pub selected: BTreeSet<String>,
}

impl Selection {
    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    /// 选中数量。
    pub fn len(&self) -> usize {
        self.selected.len()
    }

    /// 是否已选。
    pub fn contains(&self, task_id: &str) -> bool {
        self.selected.contains(task_id)
    }

    /// 切换单项选中态，返回切换后的状态。
    pub fn toggle(&mut self, task_id: &str) -> bool {
        if self.selected.remove(task_id) {
            false
        } else {
            self.selected.insert(task_id.to_owned());
            true
        }
    }

    /// 清空。
    pub fn clear(&mut self) {
        self.selected.clear();
    }

    /// 全选给定 id（已移除不存在的旧项）。
    pub fn replace_with(&mut self, task_ids: impl IntoIterator<Item = String>) {
        self.selected = task_ids.into_iter().collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_inserts_and_removes() {
        let mut selection = Selection::default();
        assert!(selection.is_empty());
        assert!(selection.toggle("a"));
        assert!(selection.contains("a"));
        assert_eq!(selection.len(), 1);
        assert!(!selection.toggle("a"));
        assert!(selection.is_empty());
    }

    #[test]
    fn replace_with_drops_stale_ids() {
        let mut selection = Selection::default();
        selection.replace_with(["a".into(), "b".into()]);
        selection.replace_with(["b".into(), "c".into()]);
        assert_eq!(selection.len(), 2);
        assert!(!selection.contains("a"));
        assert!(selection.contains("b") && selection.contains("c"));
    }
}
