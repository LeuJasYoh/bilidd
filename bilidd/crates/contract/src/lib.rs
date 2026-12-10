//! # contract —— bilidd 内核契约层
//!
//! 定义各 crate 共同遵守的类型与 trait，是并行开发的地基：
//! - error：错误三分类（RetryBlock / ReResolve / Fatal）；
//! - types：任务身份、文件规格、进度快照（D1 身份与 URL 分离）；
//! - ProgressSink：进度回调（内核不 println，界面层实现）；
//! - RequestSigner：请求签名钩子（net 调用，protocol 实现）。
//!
//! 本 crate 由 lead 独占维护；变更需通知所有 crate 开发者。

pub mod error;
pub mod types;

pub use error::{Error, ErrorKind, Result};
pub use types::{
    FileRole, FileSpec, MediaKind, MediaPage, ProgressSnapshot, ResolvedMedia, StreamPreference,
    TaskIdentity, TaskStatus,
};

/// 进度回调_sink：内核通过它上报进度，界面层（CLI/GUI）实现渲染。
pub trait ProgressSink: Send + Sync {
    /// 收到一份进度快照。
    fn on_progress(&self, snapshot: &ProgressSnapshot);
}

/// 请求签名钩子：net 层对需签名的接口调用，protocol 层实现 WBI。
pub trait RequestSigner: Send + Sync {
    /// 对参数签名，返回需追加的签名参数（如 wts/w_rid）；不签名返回空 Vec。
    fn sign(&self, params: &[(String, String)]) -> Vec<(String, String)>;
}
