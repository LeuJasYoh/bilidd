//! # ui-logic —— bilidd GUI 视图逻辑（纯 Rust，离线可测）
//!
//! 依赖白名单（D1）：只允许 `contract` + `serde` + `serde_json`；
//! 不依赖 driver/store/tauri/net。业务语义（格式化/列目录/筛选排序/进度聚合/
//! 行序/偏好/多选/语义色）全部在这里以纯函数实现，前端只负责渲染与交互状态（R8）。
//!
//! ## 数据流（G3 后端接入）
//!
//! `StoredTask`（store）──► `TaskSeed` ──► [`task_row::project`] ──► `TaskRow`
//!                                              │
//!            `ProgressSnapshot`（contract）────►┤ [`progress::project`]
//!            `driver::BatchEvent` ─(G3 映射)──► `BatchItem` / `from_counts` ─► `BatchProgress`
//!                                              │
//!   `TaskRow` ──► [`filter::matches`] ──► [`sort::sort_rows`] ──► [`order::from_rows`]
//!                                              └─► [`order::reconcile`]（冻结时）
//!
//! ## 模块
//!
//! - [`crate::format`]：bytes/speed/duration/percent/UTC 日期（本地时间交前端 Intl）；
//! - [`crate::task_row`]：行 DTO 与投影（raw 数值 + 展示字符串双份）；
//! - [`crate::columns`]：任务表列目录（默认/最小宽、对齐、可排序）；
//! - [`crate::filter`] / [`crate::sort`]：状态+关键词筛选；全序比较器（缺失最后、标题兜底）；
//! - [`crate::progress`]：单任务行内进度 / 任务页总进度 / 批量总进度；
//! - [`crate::order`]：算行序 + 上一序调和（冻结时新行插前驱后，D2/R2）；
//! - [`crate::prefs`]：界面偏好 diff-only + 迁移计数 + 主题/动画三态；
//! - [`crate::selection`]：多选态（全选 = 当前可见项）；
//! - [`crate::status_tone`]：任务状态 → 语义色角色（映射 `--status-*` 令牌）；
//! - [`crate::views`]：页面/导航视图模型。

pub mod columns;
pub mod filter;
pub mod format;
pub mod order;
pub mod prefs;
pub mod progress;
pub mod selection;
pub mod sort;
pub mod status_tone;
pub mod task_row;
pub mod views;

pub use columns::{
    column, default_columns, total_default_width, total_min_width, Align, Column, ColumnKey,
};
pub use filter::{matches as filter_matches, Filter};
pub use format::{
    bytes, bytes_opt, date_token_utc, date_utc, duration, percent, percent_opt, percent_text,
    percent_text_opt, speed, DASH, UNKNOWN,
};
pub use order::{
    from_ids as order_from_ids, from_rows as order_from_rows, reconcile as order_reconcile,
    reconcile_ids as order_reconcile_ids, rows_in_order, Order,
};
pub use prefs::{
    diff as prefs_diff, from_json as prefs_from_json, migrate as prefs_migrate,
    migration_count as prefs_migration_count, to_json as prefs_to_json, MotionMode, Prefs,
    ThemeMode,
};
pub use progress::{
    aggregate_batch, aggregate_rows, project as project_progress, AggregateProgress, BatchCounts,
    BatchItem, BatchItemState, BatchProgress, CurrentItem, ProgressView,
};
pub use selection::Selection;
pub use sort::{compare, natural_cmp, sort_ids, sort_rows, SortKey, SortSpec};
pub use status_tone::{label as status_label, tone_for, StatusTone};
pub use task_row::{project as project_row, quality_name, TaskRow, TaskSeed};
pub use views::View;
