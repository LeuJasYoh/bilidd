//! 内核领域类型：任务身份、文件规格、进度快照。
//!
//! 核心原则（D1）：任务身份稳定、不含 URL；URL 是下载时新鲜解析的易变部分。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 内容类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaKind {
    /// 投稿视频。
    Video,
    /// 番剧/影视。
    Bangumi,
    /// 课程。
    Cheese,
    /// 音频（au/am）。
    Audio,
}

/// 流角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileRole {
    /// 视频流。
    Video,
    /// 音频流（含常规/Hi-Res/杜比）。
    Audio,
}

/// 稳定任务身份（不含 URL，可持久化、可重取流）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskIdentity {
    /// 内容类型。
    pub kind: MediaKind,
    /// BV 号。
    pub bvid: Option<String>,
    /// av 号。
    pub aid: Option<u64>,
    /// 分 P cid。
    pub cid: u64,
    /// 番剧单集 id。
    pub ep_id: Option<u64>,
    /// 番剧整季 id。
    pub season_id: Option<u64>,
    /// 选定视频画质 qn。
    pub qn: u32,
    /// 选定视频编码 codecid。
    pub codecid: u32,
    /// 选定音质 id。
    pub audio_id: u32,
}

/// 选流偏好（可配置排序表的输入）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamPreference {
    /// 目标画质，None 表示自动取最高可用。
    pub qn: Option<u32>,
    /// 编码偏好序（codecid 列表，靠前优先）。
    pub codec_order: Vec<u32>,
    /// 目标音质，None 表示自动取最高可用。
    pub audio_id: Option<u32>,
    /// 优先 Hi-Res 无损。
    pub prefer_hires: bool,
    /// 优先杜比全景声。
    pub prefer_dolby: bool,
    /// 仅下载音频轨（跳过视频流，remux 交付纯音频文件）。
    #[serde(default)]
    pub audio_only: bool,
    /// 允许下载试看片段（默认 false：检测到试看时拦截，避免误当完整版）。
    #[serde(default)]
    pub allow_preview: bool,
}

impl Default for StreamPreference {
    fn default() -> Self {
        Self {
            qn: None,
            codec_order: vec![13, 12, 7],
            audio_id: None,
            prefer_hires: true,
            prefer_dolby: true,
            audio_only: false,
            allow_preview: false,
        }
    }
}

/// 下载时解析出的易变文件规格（D1：URL 在此层才出现）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileSpec {
    /// 流角色。
    pub role: FileRole,
    /// 主 CDN URL。
    pub url: String,
    /// 备用 CDN URL。
    pub backup_urls: Vec<String>,
    /// 文件字节数（探测可得）。
    pub size: Option<u64>,
    /// CDN 过期时刻（unix 秒，来自 URL deadline 参数）。
    pub deadline: Option<u64>,
    /// 画质 qn（视频）或音质 id（音频）。
    pub qn: u32,
    /// 编码 codecid（音频恒 0）。
    pub codecid: u32,
    /// codecs 串。
    pub codecs: String,
    /// 带宽。
    pub bandwidth: Option<u64>,
}

/// 多P 投稿的单页摘要（供预览展示分P 列表与展开批量下载）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPage {
    /// 分P 序号（1 起）。
    pub page: u32,
    /// 分P cid。
    pub cid: u64,
    /// 分P 标题。
    pub part: String,
    /// 分P 时长（秒）。
    #[serde(default)]
    pub duration: Option<u64>,
}

/// 解析结果：稳定身份 + 元数据 + 易变文件规格。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedMedia {
    /// 稳定任务身份。
    pub identity: TaskIdentity,
    /// 标题。
    pub title: String,
    /// UP 主/作者。
    pub owner: String,
    /// 封面 URL。
    pub cover_url: Option<String>,
    /// 时长（秒）。
    pub duration: Option<u64>,
    /// 发布时间（unix 秒；投稿取 view.pubdate，番剧取 episode.pub_time）。
    #[serde(default)]
    pub pubdate: Option<u64>,
    /// 待下载文件规格（视频+音频，或仅音频/仅视频）。
    pub files: Vec<FileSpec>,
    /// 是否 DRM 保护（true 则拒绝下载）。
    pub is_drm: bool,
    /// 是否仅获取到试看片段（非会员番剧/充电专属试看）。
    #[serde(default)]
    pub is_preview: bool,
    /// 本次解析是否显式放行试看下载。
    #[serde(default)]
    pub preview_allowed: bool,
    /// 本次 DASH 实际可用的视频画质 qn 列表（降序去重）。
    #[serde(default)]
    pub available_qns: Vec<u32>,
    /// 本次 DASH 实际可用的视频编码 codecid 列表（去重）。
    #[serde(default)]
    pub available_codecs: Vec<u32>,
    /// 本次 DASH 实际可用的音质 id 列表（降序去重）。
    #[serde(default)]
    pub available_audios: Vec<u32>,
    /// 多P 投稿的分P 列表（单P 或番剧为空）。
    #[serde(default)]
    pub pages: Vec<MediaPage>,
}

/// 任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    /// 排队。
    Queued,
    /// 解析中。
    Parsing,
    /// 下载中。
    Downloading,
    /// 暂停。
    Paused,
    /// 合并中。
    Merging,
    /// 完成。
    Completed,
    /// 失败。
    Failed,
}

/// 进度快照（engine 上报，store latest-wins 合并）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    /// 任务 id。
    pub task_id: String,
    /// 快照序号：engine 对同一任务单调递增；store 按它丢弃乱序旧快照。
    /// 0 表示未使用序号（兼容旧快照，按到达顺序覆盖）。
    #[serde(default)]
    pub seq: u64,
    /// 当前状态。
    pub status: TaskStatus,
    /// 已确认落盘字节。
    pub downloaded_bytes: u64,
    /// 总字节（未知为 None）。
    pub total_bytes: Option<u64>,
    /// 瞬时速度（字节/秒，平滑后）。
    pub speed_bps: Option<f64>,
    /// 块索引（字符串键）到已确认字节，用于断点续传。
    pub chunk_offsets: BTreeMap<String, u64>,
}
