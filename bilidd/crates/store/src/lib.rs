//! # store —— bilidd 持久化层
//!
//! 职责（设计草案 §3 store）：
//! - SQLite（WAL）任务库：download_task / completed_task / history 三表；
//! - **单写线程**：所有写走专用线程（std mpsc），进度快照 latest-wins 合并，
//!   结构性操作先 flush 待定快照（UPDATE 不先于 INSERT）；读用短生命周期
//!   连接（WAL 并发读）；
//! - config.json **原子写**（临时文件 + rename）+ 进程级共享句柄防覆盖；
//! - **hash_id 查重**（D11）：内容身份字段规范化 JSON → MD5（纯函数 + 参考向量）；
//! - **崩溃恢复**：启动时活跃态 → Queued（可恢复），损坏行上报；
//! - TaskIdentity / ProgressSnapshot 持久化：data 列 JSON，chunk_offsets
//!   藏在快照里（D1：绝不存流 URL）。
//!
//! ## 来源与许可证纪律
//!
//! 工程骨架参考 stanzhai/bilidown（GPL-3.0）的 database/tasks/config 设计，
//! **只借设计不抄代码**，本 crate 为自研实现；契约类型来自 contract crate。
//!
//! ## 模块地图
//!
//! - hash_id / record / recovery：纯函数与类型（离线可测）；
//! - db：SQLite 连接与行级 IO（薄边缘）；
//! - writer：单写线程与任务库句柄（IO 编排）；
//! - config：配置原子写与共享句柄。

pub mod config;
pub mod db;
pub mod hash_id;
pub mod record;
pub mod recovery;
pub mod writer;

pub use config::{write_atomic, ConfigStore};
pub use hash_id::{canonical_identity_json, hash_id, HASH_ID_VERSION};
pub use record::{HistoryEntry, StoredTask, TaskRecord};
pub use recovery::{recover_status, RecoveryReport};
pub use writer::TaskStore;
