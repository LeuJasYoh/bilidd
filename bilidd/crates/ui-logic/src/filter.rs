//! 任务筛选：状态集合 + 关键词（纯函数）。
//!
//! 关键词匹配标题/UP 主/BV 号（对齐 demo `matchesFilter`），大小写不敏感、
//! 首尾空白忽略。状态集合为空表示不筛状态。

use contract::TaskStatus;
use serde::{Deserialize, Serialize};

use crate::task_row::TaskRow;

/// 筛选条件（空状态集 = 不筛状态；空关键词 = 不筛关键词）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    /// 命中的状态集合；空表示全部状态。
    pub statuses: Vec<TaskStatus>,
    /// 标题/UP/BV 关键词（大小写不敏感）；空表示不过滤。
    pub keyword: String,
}

impl Filter {
    /// 是否有任何生效条件。
    pub fn is_empty(&self) -> bool {
        self.statuses.is_empty() && self.keyword.trim().is_empty()
    }

    /// 行是否命中筛选。
    pub fn matches(&self, row: &TaskRow) -> bool {
        if !self.statuses.is_empty() && !self.statuses.contains(&row.status) {
            return false;
        }
        let needle = self.keyword.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        let mut haystack = String::with_capacity(row.title.len() + row.owner.len() + 16);
        haystack.push_str(&row.title);
        haystack.push(' ');
        haystack.push_str(&row.owner);
        if let Some(bvid) = &row.bvid {
            haystack.push(' ');
            haystack.push_str(bvid);
        }
        haystack.to_lowercase().contains(&needle)
    }
}

/// 行是否命中筛选（自由函数形式，便于 `filter::matches(row, &filter)` 调用）。
pub fn matches(row: &TaskRow, filter: &Filter) -> bool {
    filter.matches(row)
}

/// 过滤并保留引用（不克隆行；后续排序/order 交给 `crate::sort`）。
pub fn apply<'a>(rows: &'a [TaskRow], filter: &Filter) -> Vec<&'a TaskRow> {
    rows.iter().filter(|row| filter.matches(row)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_row::{project, TaskSeed};

    fn row(status: TaskStatus, title: &str, owner: &str, bvid: Option<&str>) -> TaskRow {
        project(&TaskSeed {
            task_id: "t".into(),
            title: title.into(),
            owner: owner.into(),
            bvid: bvid.map(str::to_owned),
            status,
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

    #[test]
    fn empty_filter_matches_everything() {
        let filter = Filter::default();
        assert!(filter.is_empty());
        assert!(filter.matches(&row(TaskStatus::Completed, "任意", "UP", None)));
        // 只有空白关键词也算空，且不参与匹配。
        let blank = Filter {
            statuses: vec![],
            keyword: "   ".into(),
        };
        assert!(blank.is_empty());
        assert!(blank.matches(&row(TaskStatus::Completed, "任意", "UP", None)));
    }

    #[test]
    fn status_set_filters_by_membership() {
        let filter = Filter {
            statuses: vec![TaskStatus::Downloading, TaskStatus::Paused],
            keyword: String::new(),
        };
        assert!(filter.matches(&row(TaskStatus::Downloading, "x", "u", None)));
        assert!(filter.matches(&row(TaskStatus::Paused, "x", "u", None)));
        assert!(!filter.matches(&row(TaskStatus::Completed, "x", "u", None)));
    }

    #[test]
    fn keyword_matches_title_owner_and_bvid_case_insensitively() {
        let row = row(
            TaskStatus::Queued,
            "Rust 入门",
            "码农高天",
            Some("BV1Rust00"),
        );
        for keyword in ["rust", "RUST", " 入门 ", "码农", "bv1rust"] {
            let filter = Filter {
                statuses: vec![],
                keyword: keyword.into(),
            };
            assert!(filter.matches(&row), "关键词应命中: {keyword}");
        }
        let miss = Filter {
            statuses: vec![],
            keyword: "不存在".into(),
        };
        assert!(!miss.matches(&row));
    }

    #[test]
    fn status_and_keyword_combine_with_and_semantics() {
        let downloading = row(TaskStatus::Downloading, "示例 A", "UP", None);
        let completed = row(TaskStatus::Completed, "示例 B", "UP", None);
        let filter = Filter {
            statuses: vec![TaskStatus::Downloading],
            keyword: "示例".into(),
        };
        assert!(filter.matches(&downloading));
        assert!(!filter.matches(&completed), "状态不命中即整体不命中");
    }

    #[test]
    fn apply_preserves_input_order() {
        let rows = vec![
            row(TaskStatus::Queued, "A", "UP", None),
            row(TaskStatus::Completed, "B", "UP", None),
            row(TaskStatus::Queued, "C", "UP", None),
        ];
        let filter = Filter {
            statuses: vec![TaskStatus::Queued],
            keyword: String::new(),
        };
        let kept: Vec<&str> = apply(&rows, &filter)
            .into_iter()
            .map(|row| row.title.as_str())
            .collect();
        assert_eq!(kept, vec!["A", "C"]);
        // 自由函数与方法一致。
        assert!(matches(&rows[0], &filter));
        assert!(!matches(&rows[1], &filter));
    }
}
