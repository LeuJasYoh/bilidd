//! 多选态：任务表勾选集合（纯数据 + 基本操作）。
//!
//! 语义对齐 demo：勾选存「叶子任务 id」集合；全选/取消全选只作用于**当前可见项**
//! （筛选后的可见行），隐藏项的勾选保留；任务移除后由调用方 `retain` 清理。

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

    /// 已选 id 迭代器（按 id 升序，稳定）。
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.selected.iter().map(String::as_str)
    }

    /// 选中单项，返回选中后的状态。
    pub fn select(&mut self, task_id: &str) -> bool {
        self.selected.insert(task_id.to_owned());
        true
    }

    /// 取消单项，返回取消后的状态（恒 false）。
    pub fn deselect(&mut self, task_id: &str) -> bool {
        self.selected.remove(task_id);
        false
    }

    /// 设置单项选中态，返回设置后的状态。
    pub fn set(&mut self, task_id: &str, selected: bool) -> bool {
        if selected {
            self.select(task_id)
        } else {
            self.deselect(task_id)
        }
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

    /// 替换为给定 id 集合（已移除不存在的旧项）。
    pub fn replace_with(&mut self, task_ids: impl IntoIterator<Item = String>) {
        self.selected = task_ids.into_iter().collect();
    }

    /// 全选给定可见项（追加，保留隐藏项勾选）。
    pub fn select_all(&mut self, task_ids: impl IntoIterator<Item = String>) {
        self.selected.extend(task_ids);
    }

    /// 取消全选给定可见项（保留隐藏项勾选）。
    pub fn deselect_all(&mut self, task_ids: impl IntoIterator<Item = String>) {
        for task_id in task_ids {
            self.selected.remove(&task_id);
        }
    }

    /// 按「全选框」状态设置可见项（add/remove 可见项，隐藏项不动）。
    pub fn set_visible(&mut self, task_ids: impl IntoIterator<Item = String>, selected: bool) {
        for task_id in task_ids {
            if selected {
                self.selected.insert(task_id);
            } else {
                self.selected.remove(&task_id);
            }
        }
    }

    /// 只保留仍存在的任务 id（任务被删除/清空后调用，防陈旧勾选）。
    pub fn retain(&mut self, keep: impl IntoIterator<Item = String>) {
        let keep: BTreeSet<String> = keep.into_iter().collect();
        self.selected.retain(|task_id| keep.contains(task_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(selection: &Selection) -> Vec<&str> {
        selection.ids().collect()
    }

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

    #[test]
    fn select_deselect_and_set() {
        let mut selection = Selection::default();
        assert!(selection.select("a"));
        assert!(!selection.deselect("a"));
        assert!(selection.set("b", true));
        assert!(selection.contains("b"));
        assert!(!selection.set("b", false));
        assert!(selection.is_empty());
        assert_eq!(ids(&selection), Vec::<&str>::new());
    }

    #[test]
    fn select_all_visible_retains_hidden_selection() {
        let mut selection = Selection::default();
        selection.select("hidden");
        selection.select_all(["a".into(), "b".into()]);
        assert_eq!(ids(&selection), vec!["a", "b", "hidden"]);
        // 取消全选可见项：隐藏项保留。
        selection.deselect_all(["a".into(), "b".into()]);
        assert_eq!(ids(&selection), vec!["hidden"]);
    }

    #[test]
    fn set_visible_only_touches_visible_ids() {
        let mut selection = Selection::default();
        selection.select("hidden");
        selection.set_visible(["a".into(), "b".into()], true);
        assert_eq!(ids(&selection), vec!["a", "b", "hidden"]);
        selection.set_visible(["a".into()], false);
        assert_eq!(ids(&selection), vec!["b", "hidden"]);
    }

    #[test]
    fn retain_drops_stale_ids() {
        let mut selection = Selection::default();
        selection.replace_with(["a".into(), "b".into(), "c".into()]);
        selection.retain(["b".into(), "c".into(), "d".into()]);
        assert_eq!(ids(&selection), vec!["b", "c"]);
    }

    #[test]
    fn json_roundtrip_is_stable_and_sorted() {
        let mut selection = Selection::default();
        selection.select("b");
        selection.select("a");
        let json = serde_json::to_string(&selection).unwrap();
        assert_eq!(json, r#"{"selected":["a","b"]}"#);
        let back: Selection = serde_json::from_str(&json).unwrap();
        assert_eq!(back, selection);
    }
}
