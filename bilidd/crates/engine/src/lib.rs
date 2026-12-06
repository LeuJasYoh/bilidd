//! engine —— 分块下载引擎（D8 五条崩溃安全不变量 + 两级退避 + 令牌桶限速）。
//!
//! ## 职责与边界
//!
//! 输入是 resolver 产出的易变 `FileSpec`（URL 有 120min 时效，M0 A8）与调用方
//! 选定的落盘路径，输出是**文件内容 + 可持久化的 per-block offset 表**。引擎：
//!
//! - **不解析 URL、不换 CDN、不自己重取 playurl**：遇到 ReResolve 类错误
//!   （401/403/URL 过期/服务器无视 Range）**原样向上返回**，由调用方回 resolver
//!   重取流；引擎绝不重试死链接（yt-dlp 分片层重试 10 次的坑，分析报告 §3.1）。
//! - **不做 ffmpeg 合并**：下载完成的 video/audio 原件交给 mux crate。
//! - **不直接写库**：进度经 `contract::ProgressSink` 上报，store crate 通过
//!   `StoreSink` 适配器接收（offset 表就藏在 `ProgressSnapshot::chunk_offsets`）。
//!
//! ## 五条崩溃安全不变量（设计草案 D8）
//!
//! ① 每累计 1MiB **flush 成功后**才 commit offset —— 记录值永不超前真实落盘；
//! ② 读取 offset 一律 clamp 到块容量（脏数据/旧规划不会越界）；
//! ③ 目标文件消失 → 清零该文件全部 offset（并按真实文件长度再 clamp）；
//! ④ Range 响应非 206 → 整轮丢弃，绝不写盘；
//! ⑤ generation token：暂停/取消/失败 bump，过期块任务自我丢弃（连已收到的
//!    响应体也不写）。
//!
//! ## 分块方案
//!
//! 4MiB 定长**逻辑槽**（offset 表键网格，跨进程续传稳定），
//! `chunk_count = ceil(size / 4MiB)`；块内续传请求
//! `Range: bytes=(start+written)-end`，媒体请求 `Accept-Encoding: identity`
//! （防压缩致长度失真，借 yt-dlp http.py:43，Unlicense）。
//!
//! ## M2 健壮性（本 crate 部分）
//!
//! - **动态块大小**（sizing）：初始 4MiB，按上一块实测速率自适应（0.5x~2x、
//!   边界 [512KiB, 4MiB]），只改传输请求粒度、不改槽网格；可配置关闭。
//! - **持续低速检测**（lowspeed）：3s 窗口速度连续低于阈值（默认 50KiB/s）
//!   → 返回 `ReResolve`，交上层重新取流换 CDN，绝不原地换连接死磕；
//!   窗口/阈值可配，0 = 禁用。
//! - **跨进程恢复硬化**（fsretry + recovery）：文件访问错误（EACCES/EINVAL）
//!   少量重试、其余 IO 错误 Fatal；启动时用真实文件长度校正 offsets（长度不足
//!   → 截断到最后一致位置），且访问错误绝不误判成"文件消失"去清进度。
//!
//! ## 暂停 / 恢复 / 重试编排（调用方视角）
//!
//! ```text
//! loop {
//!     match engine.download(&req, Some(sink)).await {
//!         Ok(report) => break report,                       // 完成，交 mux 合并
//!         Err(e) if engine::is_paused(&e) => {               // -1001
//!             // store 已收到最新快照；等 resume() 后，
//!             // 用 with_seed_snapshot(最新快照) 重建 req 重跑
//!         }
//!         Err(e) if engine::is_cancelled(&e) => break,      // -1002 终态
//!         Err(e) if e.is_re_resolve() => {                  // 401/403/URL 过期
//!             // 回 resolver 重新取流（新 URL），保留 seed_offsets 再跑
//!         }
//!         Err(e) => return Err(e),                          // Fatal / 重试耗尽
//!     }
//! }
//! ```
//!
//! 引擎**不挂起等待**暂停恢复：暂停时立即返回错误（offset 已 commit），由
//! 调用方持久化后择机重跑——CLI/队列层不会把"暂停"误判成"卡住"。
//!
//! ## 许可证纪律
//!
//! stanzhai/bilidown 是 GPL-3.0：**只借设计不抄代码**（五不变量/offset 表/
//! generation/1MiB flush/令牌桶均自研实现）。yt-dlp 是 Unlicense：HTTP Range
//! 校验、416 ±100B 容差、"有进展轮次免费"等设计可借鉴，已在注释标注行号。

pub mod backoff;
pub mod bucket;
pub mod chunk;
pub mod classify;
pub mod control;
pub mod download;
pub mod fsretry;
pub mod lowspeed;
pub mod offset;
pub mod progress;
pub mod recovery;
pub mod sizing;
pub mod speed;
pub mod transport;

pub use chunk::{ChunkPlan, CHUNK_SIZE, FLUSH_INTERVAL};
pub use classify::{parse_content_range, ContentRange, RangeVerdict, TOLERANCE_BYTES};
pub use control::{
    is_cancelled, is_paused, is_stale, ControlState, DownloadControl, GenerationToken,
    CODE_CANCELLED, CODE_PAUSED, CODE_STALE,
};
pub use download::{DownloadReport, DownloadRequest, Engine, EngineConfig, FileTarget};
pub use fsretry::{
    is_retryable_file_error, retry_file_access, DEFAULT_FILE_ACCESS_RETRIES, MAX_RETRY_DELAY,
};
pub use lowspeed::{
    LowSpeedConfig, LowSpeedDetector, DEFAULT_THRESHOLD_BPS as DEFAULT_LOW_SPEED_THRESHOLD_BPS,
    DEFAULT_WINDOW_MS as DEFAULT_LOW_SPEED_WINDOW_MS,
};
pub use offset::OffsetTable;
pub use progress::{store_sink, NoopSink, PlanSet, Reporter, StoreSink};
pub use recovery::{
    classify_metadata, implied_end, length_is_short, reconcile_with_file, FileProbe, ProbeOutcome,
    ReconcileReport,
};
pub use sizing::{
    best_block_size, ChunkSizeConfig, ChunkSizer, INITIAL_CHUNK_SIZE, MAX_CHUNK_SIZE,
    MIN_CHUNK_SIZE,
};
pub use transport::{HttpTransport, RangeRequest, RangeResponse, RangeTransport};
