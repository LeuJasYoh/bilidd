//! # mux —— bilidd 的 ffmpeg 合并层（D10）
//!
//! 职责：把下载好的视频/音频临时文件无损合并（或独立音频 remux）成可交付的
//! 容器文件，并安全收尾（临时名 → 最终名）。
//!
//! ## 模块划分（核心纯函数化，IO 留在边缘）
//!
//! - locate：ffmpeg 三级定位（bundled → 系统 PATH → 自定义），决策核心是纯函数；
//! - argv：argv 构造（纯函数 + 参考向量测试）；
//! - container：codec 集合 → 兼容容器（mp4/webm/mkv）决策（纯函数）；
//! - progress：-progress 进度解析与百分比计算（纯函数）；
//! - errors：stderr 子串 → 人话错误 + 契约三分类（纯函数）；
//! - runner：进程驱动（双管道同时排干防死锁 + 300s 无输出看门狗），IO 边缘；
//! - merge：合并/remux 编排、崩溃恢复、全局 rename 锁，IO 边缘。
//!
//! ## 关键设计（设计草案 D10）
//!
//! - -c copy 无损合并；-strict unofficial 保杜比 dvcC/dvvC box；
//! - 输入/输出文件名加 file: 前缀（防 Windows 盘符冒号被当协议、防 - 开头被当选项）；
//! - -map 0:v:0 / 1:a:0 显式选流；-dn -ignore_unknown 丢弃数据流/容忍未知流；
//! - -movflags +faststart 仅限 mp4/m4a/mov 输出；
//! - -progress pipe:1 -nostats 机器可读进度；双管道同时读防死锁；300s 看门狗；
//! - 崩溃恢复：只剩 output_ 临时文件 = 已合并未改名 → 直接交付；
//! - 全局 rename 锁：多任务同目录收尾串行，冲突自动 (n) 递增。
//!
//! ## 来源与许可证纪律
//!
//! 设计参考 stanzhai-bilidown（GPL-3.0）：只借设计思想，不复制其源码，
//! 本 crate 为自研实现。yt-dlp（Unlicense 公有领域）的 file: 前缀处理与
//! get_compatible_ext 容器规则允许借鉴复用，相应模块内有注明。
//! 错误分类面向 contract 的 ErrorKind 三分类（RetryBlock/ReResolve/Fatal）。

pub mod argv;
pub mod container;
pub mod errors;
pub mod locate;
pub mod merge;
pub mod progress;
pub mod runner;

pub use argv::{filename_argument, merge_args, remux_args, MergeArgsOptions};
pub use container::{get_compatible_ext, merge_ext};
pub use errors::{exit_error, map_stderr, spawn_error, watchdog_error};
pub use locate::{locate, FFmpegSelection, FFmpegSource, ResolvedFFmpeg};
pub use merge::{
    deliver_rename, merge_video_audio, plan_merge, plan_remux, remux_audio, ConflictResolution,
    MergeJob, MergeOptions, MergePlan, RemuxJob,
};
pub use progress::{out_time_micros, ProgressParser};
pub use runner::{run_ffmpeg, RunOutcome, WatchdogConfig};
