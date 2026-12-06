//! bilidd GUI 视图逻辑（纯 Rust，离线可测）。
//!
//! 依赖白名单（D1）：只允许 `contract` + `serde` + `serde_json`；
//! 不依赖 driver/store/tauri/net。业务语义（格式化/列目录/筛选排序/进度聚合/行序/偏好）
//! 全部在这里以纯函数实现，前端只负责渲染与交互状态（R8）。
//!
//! G1 只落地模块骨架与公共类型（部分函数标记 `todo!("G2")`）；
//! 完整实现与参考向量测试归 G2。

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

pub use prefs::Prefs;
pub use selection::Selection;
pub use status_tone::{tone_for, StatusTone};
pub use task_row::{TaskRow, TaskSeed};
pub use views::View;
