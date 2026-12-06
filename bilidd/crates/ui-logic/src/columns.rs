//! 任务表列目录：键/标题/默认宽/最小宽/对齐/可排序。
//!
//! 响应式紧凑级别由前端 CSS 容器查询决定（R1）；ui-logic 只给默认/最小宽。
//! 前端自有的非排序列（勾选/封面/操作）不进本目录——它们没有可配置宽度，
//! 也不参与排序。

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

impl ColumnKey {
    /// 全部列键（目录顺序 = 默认展示顺序）。
    pub const ALL: [ColumnKey; 8] = [
        ColumnKey::Title,
        ColumnKey::Status,
        ColumnKey::Progress,
        ColumnKey::Size,
        ColumnKey::Speed,
        ColumnKey::Quality,
        ColumnKey::Container,
        ColumnKey::CreatedAt,
    ];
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
    /// 是否可排序（点击表头）。目录内所有列都可排序（映射见 `SortKey::from_column`）。
    pub sortable: bool,
}

/// 默认列目录（顺序即默认展示顺序；宽度对齐 GUI demo 任务表）。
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
            default_width: 140,
            min_width: 110,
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
            default_width: 150,
            min_width: 110,
            align: Align::End,
            sortable: true,
        },
        Column {
            key: ColumnKey::Speed,
            title: "速度".into(),
            default_width: 95,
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

/// 默认列宽合计（px；前端据此设表格初始 min-width，R1）。
pub fn total_default_width() -> u16 {
    default_columns()
        .iter()
        .map(|column| column.default_width)
        .sum()
}

/// 最小列宽合计（px；低于此宽度时前端启用横向滚动/紧凑收起，R1）。
pub fn total_min_width() -> u16 {
    default_columns()
        .iter()
        .map(|column| column.min_width)
        .sum()
}

/// 按列键查目录项（未知/新列返回 None，调用方保持默认展示）。
pub fn column(key: ColumnKey) -> Option<Column> {
    default_columns().into_iter().find(|c| c.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_columns_are_well_formed() {
        let columns = default_columns();
        assert_eq!(columns.len(), ColumnKey::ALL.len());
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
            assert!(column.sortable, "目录内列都应可排序");
        }
        // 目录顺序与 ALL 一致（前端按目录渲染）。
        let listed: Vec<ColumnKey> = columns.iter().map(|c| c.key).collect();
        assert_eq!(listed, ColumnKey::ALL.to_vec());
    }

    #[test]
    fn widths_sum_and_lookup() {
        let columns = default_columns();
        let sum_default: u16 = columns.iter().map(|c| c.default_width).sum();
        let sum_min: u16 = columns.iter().map(|c| c.min_width).sum();
        assert_eq!(total_default_width(), sum_default);
        assert_eq!(total_min_width(), sum_min);
        assert!(total_min_width() < total_default_width());
        assert_eq!(
            column(ColumnKey::Progress).map(|c| c.title),
            Some("进度".to_owned())
        );
    }
}
