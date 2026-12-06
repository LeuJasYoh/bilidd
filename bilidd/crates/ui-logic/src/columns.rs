//! 任务表列目录：键/标题/默认宽/最小宽/对齐/可排序。
//!
//! 响应式紧凑级别由前端 CSS 容器查询决定（R1）；ui-logic 只给默认/最小宽。

use serde::{Deserialize, Serialize};

/// 列键（前端 `data-col` 用，稳定标识）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColumnKey {
    /// 标题（含 UP 主副行）。
    Title,
    /// 状态。
    Status,
    /// 进度。
    Progress,
    /// 大小（已下/总）。
    Size,
    /// 速度。
    Speed,
    /// 画质。
    Quality,
    /// 容器。
    Container,
    /// 创建时间。
    CreatedAt,
}

/// 单元格对齐。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Align {
    /// 左对齐。
    Start,
    /// 居中。
    Center,
    /// 右对齐。
    End,
}

/// 一列的定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Column {
    /// 稳定列键。
    pub key: ColumnKey,
    /// 表头文案（zh-CN；多语言结构由 D8 预留）。
    pub title: String,
    /// 默认宽度（px）。
    pub default_width: u16,
    /// 最小宽度（px；窄窗折叠阈值参考）。
    pub min_width: u16,
    /// 对齐。
    pub align: Align,
    /// 是否可排序（点击表头）。
    pub sortable: bool,
}

/// 默认列目录（顺序即默认展示顺序）。
pub fn default_columns() -> Vec<Column> {
    vec![
        Column {
            key: ColumnKey::Title,
            title: "标题".into(),
            default_width: 280,
            min_width: 160,
            align: Align::Start,
            sortable: true,
        },
        Column {
            key: ColumnKey::Status,
            title: "状态".into(),
            default_width: 88,
            min_width: 64,
            align: Align::Start,
            sortable: true,
        },
        Column {
            key: ColumnKey::Progress,
            title: "进度".into(),
            default_width: 160,
            min_width: 120,
            align: Align::Start,
            sortable: true,
        },
        Column {
            key: ColumnKey::Size,
            title: "大小".into(),
            default_width: 128,
            min_width: 96,
            align: Align::End,
            sortable: true,
        },
        Column {
            key: ColumnKey::Speed,
            title: "速度".into(),
            default_width: 104,
            min_width: 80,
            align: Align::End,
            sortable: true,
        },
        Column {
            key: ColumnKey::Quality,
            title: "画质".into(),
            default_width: 72,
            min_width: 56,
            align: Align::Start,
            sortable: true,
        },
        Column {
            key: ColumnKey::Container,
            title: "容器".into(),
            default_width: 72,
            min_width: 56,
            align: Align::Start,
            sortable: true,
        },
        Column {
            key: ColumnKey::CreatedAt,
            title: "创建时间".into(),
            default_width: 148,
            min_width: 120,
            align: Align::Start,
            sortable: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_columns_are_well_formed() {
        let columns = default_columns();
        assert_eq!(columns.len(), 8);
        let mut keys: Vec<ColumnKey> = columns.iter().map(|c| c.key).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), columns.len(), "列键不得重复");
        for column in &columns {
            assert!(
                column.min_width <= column.default_width,
                "{} 最小宽大于默认宽",
                column.title
            );
            assert!(!column.title.is_empty());
        }
    }
}
