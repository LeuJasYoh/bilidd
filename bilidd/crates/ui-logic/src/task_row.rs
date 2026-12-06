//! 任务表行 DTO：GUI 后端把 `store::StoredTask` 投影成 [`TaskSeed`]，再经
//! [`project`] 得到 [`TaskRow`] 交给前端。
//!
//! 映射边界（D1）：ui-logic 不依赖 store；`StoredTask → TaskSeed` 的字段映射在
//! GUI 后端（G3）。本模块只做纯投影：状态文案/语义色/格式化/画质名/副文案。
//!
//! 取舍：DTO **同时携带 raw 数值与格式化字符串**——前端直渲字符串（不用打包
//! 格式化逻辑），排序/筛选/聚合用 raw 值（避免解析展示文本）。

use contract::TaskStatus;
use serde::{Deserialize, Serialize};

use crate::format;
use crate::status_tone::{self, StatusTone};

/// 画质 qn → 展示名（与 `protocol::quality::VIDEO_QN_TABLE` 同义）。
///
/// ui-logic 不能依赖 protocol（D1 白名单），这里保留一份 **UI 展示副本**；
/// `122` 用更友好的「4K SDR」。未知 qn 显示 `qn{值}`，`0`（无视频流）显示 `—`。
pub fn quality_name(qn: u32) -> String {
    let label = match qn {
        200 => "自动",
        127 => "8K",
        126 => "杜比视界",
        125 => "HDR",
        122 => "4K SDR",
        120 => "4K",
        116 => "1080P60",
        112 => "1080P+",
        100 => "AI",
        80 => "1080P",
        64 => "720P",
        32 => "480P",
        16 => "360P",
        6 => "240P",
        0 => return format::DASH.to_owned(),
        other => return format!("qn{other}"),
    };
    label.to_owned()
}

/// 任务表一行（status/percent 等保留 raw 值，*_text 为可直接渲染的字符串）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRow {
    /// 稳定任务 id（driver/store 的任务键）。
    pub task_id: String,
    /// 标题。
    pub title: String,
    /// UP 主/作者（可空）。
    pub owner: String,
    /// BV 号（关键词搜索用；番剧/旧行可为 None）。
    pub bvid: Option<String>,
    /// 任务状态（内核枚举）。
    pub status: TaskStatus,
    /// 状态中文文案（如「下载中」）。
    pub status_text: String,
    /// 状态列副文案（失败原因/合并中/断点已保留等；无则 None）。
    pub status_sub_text: Option<String>,
    /// 状态语义色角色（映射 `--status-*` 令牌）。
    pub tone: StatusTone,
    /// 进度百分比 0–100（1 位小数；总量未知为 None，界面显示 `—`）。
    pub percent: Option<f64>,
    /// 进度百分比展示文本（`50.0%` / `—`）。
    pub percent_text: String,
    /// 已下载字节（raw，排序/聚合用）。
    pub downloaded_bytes: u64,
    /// 已下载字节人话（如 `1.2 MiB`）。
    pub downloaded_text: String,
    /// 总字节（raw；未知为 None）。
    pub total_bytes: Option<u64>,
    /// 总字节人话（未知为「未知」）。
    pub total_text: String,
    /// 速度字节/秒（raw；未知/非下载中为 None）。
    pub speed_bps: Option<f64>,
    /// 速度人话（如 `1.2 MiB/s`；未知为 `—`）。
    pub speed_text: String,
    /// 选定视频画质 qn。
    pub qn: u32,
    /// 画质展示名（如 `1080P` / `8K`）。
    pub quality: String,
    /// 容器（如 `mp4` / `mkv`；未知为 `—`）。
    pub container: String,
    /// 创建时间（unix 秒；原样给前端 Intl 格式化本地时间）。
    pub created_at: i64,
    /// 完成时间（unix 秒；未完成为 None）。
    pub finished_at: Option<i64>,
    /// 所属列表名（批量/收藏夹等；单任务为 None）。
    pub list_name: Option<String>,
    /// 失败原因（仅 Failed 通常有值）。
    pub error: Option<String>,
    /// 封面 URL（可空）。
    pub cover_url: Option<String>,
    /// 交付文件路径（下载完成时的落盘绝对路径；进度/未知/重启恢复为 None）。
    ///
    /// 只在本次进程内缓存（GUI Runtime 的 TaskMeta），store 不持久化；
    /// 前端「打开文件」按钮据此启用，None 时禁用并提示用「打开输出目录」。
    pub path: Option<String>,
}

impl TaskRow {
    /// 是否进行中（解析/下载/合并；任务页「正在下载 N 项」口径）。
    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            TaskStatus::Parsing | TaskStatus::Downloading | TaskStatus::Merging
        )
    }

    /// 是否终态（完成/失败）。
    pub fn is_terminal(&self) -> bool {
        matches!(self.status, TaskStatus::Completed | TaskStatus::Failed)
    }
}

/// 后端投影输入：从 `store::StoredTask` 抽出的、ui-logic 需要的原始字段。
///
/// 由 GUI 后端构造（G3），ui-logic 只消费；不随 store 类型变化。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSeed {
    /// 稳定任务 id。
    pub task_id: String,
    /// 标题。
    pub title: String,
    /// UP 主/作者（可空）。
    pub owner: String,
    /// BV 号。
    pub bvid: Option<String>,
    /// 任务状态。
    pub status: TaskStatus,
    /// 已落盘字节。
    pub downloaded_bytes: u64,
    /// 总字节（未知为 None）。
    pub total_bytes: Option<u64>,
    /// 瞬时速度（字节/秒；非下载中应传 None，界面显示 `—`）。
    pub speed_bps: Option<f64>,
    /// 选定画质 qn（`identity.qn`）。
    pub qn: u32,
    /// 容器（可由交付文件名/mux 结果推导；未知为 None）。
    pub container: Option<String>,
    /// 创建时间（unix 秒）。
    pub created_at: i64,
    /// 完成时间（unix 秒）。
    pub finished_at: Option<i64>,
    /// 所属列表名。
    pub list_name: Option<String>,
    /// 失败原因。
    pub error: Option<String>,
    /// 封面 URL。
    pub cover_url: Option<String>,
    /// 交付文件路径（下载完成后由 GUI 后端回填；未知为 None）。
    pub path: Option<String>,
}

/// 投影：[`TaskSeed`] → [`TaskRow`]（状态文案/语义色/格式化/画质名在此完成）。
pub fn project(seed: &TaskSeed) -> TaskRow {
    let percent = format::percent_opt(seed.downloaded_bytes, seed.total_bytes);
    let status_sub_text = match seed.status {
        TaskStatus::Failed => Some(
            seed.error
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .unwrap_or("下载失败")
                .to_owned(),
        ),
        TaskStatus::Merging => Some("正在合成音视频".to_owned()),
        TaskStatus::Paused => Some("断点已保留".to_owned()),
        TaskStatus::Queued => Some("等待并发槽位".to_owned()),
        // 总量未知时给副文案（不伪造百分比）。
        TaskStatus::Downloading if seed.total_bytes.is_none() => Some("总量未知".to_owned()),
        _ => None,
    };
    TaskRow {
        task_id: seed.task_id.clone(),
        title: seed.title.trim().to_owned(),
        owner: seed.owner.trim().to_owned(),
        bvid: seed.bvid.clone(),
        status: seed.status,
        status_text: status_tone::label(seed.status).to_owned(),
        status_sub_text,
        tone: status_tone::tone_for(seed.status),
        percent,
        percent_text: format::percent_text_opt(percent),
        downloaded_bytes: seed.downloaded_bytes,
        downloaded_text: format::bytes(seed.downloaded_bytes),
        total_bytes: seed.total_bytes,
        total_text: format::bytes_opt(seed.total_bytes),
        speed_bps: seed.speed_bps,
        speed_text: format::speed(seed.speed_bps),
        qn: seed.qn,
        quality: quality_name(seed.qn),
        container: seed
            .container
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format::DASH.to_owned()),
        created_at: seed.created_at,
        finished_at: seed.finished_at,
        list_name: seed.list_name.clone(),
        error: seed.error.clone(),
        cover_url: seed.cover_url.clone(),
        path: seed.path.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> TaskSeed {
        TaskSeed {
            task_id: "t1".into(),
            title: "  示例标题  ".into(),
            owner: "UP主".into(),
            bvid: Some("BV1xx411c7mD".into()),
            status: TaskStatus::Downloading,
            downloaded_bytes: 5 * 1024 * 1024,
            total_bytes: Some(10 * 1024 * 1024),
            speed_bps: Some(1024.0 * 1024.0),
            qn: 80,
            container: Some("mp4".into()),
            created_at: 1_700_000_000,
            finished_at: None,
            list_name: Some("收藏夹".into()),
            error: None,
            cover_url: Some("https://example.invalid/cover.jpg".into()),
            path: None,
        }
    }

    #[test]
    fn project_formats_raw_and_text_fields() {
        let row = project(&seed());
        assert_eq!(row.task_id, "t1");
        assert_eq!(row.title, "示例标题", "标题应 trim");
        assert_eq!(row.status_text, "下载中");
        assert_eq!(row.tone, StatusTone::Active);
        assert_eq!(row.percent, Some(50.0));
        assert_eq!(row.percent_text, "50.0%");
        assert_eq!(row.downloaded_bytes, 5 * 1024 * 1024);
        assert_eq!(row.downloaded_text, "5.0 MiB");
        assert_eq!(row.total_bytes, Some(10 * 1024 * 1024));
        assert_eq!(row.total_text, "10.0 MiB");
        assert_eq!(row.speed_text, "1.0 MiB/s");
        assert_eq!(row.qn, 80);
        assert_eq!(row.quality, "1080P");
        assert_eq!(row.container, "mp4");
        assert_eq!(row.created_at, 1_700_000_000);
        assert_eq!(row.finished_at, None);
        assert_eq!(row.list_name.as_deref(), Some("收藏夹"));
        assert_eq!(row.error, None);
        assert_eq!(
            row.cover_url.as_deref(),
            Some("https://example.invalid/cover.jpg")
        );
        assert!(row.path.is_none());
        assert!(row.status_sub_text.is_none());
    }

    #[test]
    fn delivery_path_is_passed_through_without_rewriting() {
        let mut input = seed();
        input.path = Some("D:\\out\\示例 视频.mp4".into());
        let row = project(&input);
        assert_eq!(row.path.as_deref(), Some("D:\\out\\示例 视频.mp4"));
        // 路径不参与其它展示字段（不 trim/不改容器）。
        assert_eq!(row.container, "mp4");
        // JSON 往返保留 path（前端「打开文件」用）。
        let back: TaskRow = serde_json::from_str(&serde_json::to_string(&row).unwrap()).unwrap();
        assert_eq!(back.path, row.path);
    }

    #[test]
    fn unknown_total_and_speed_do_not_fake_numbers() {
        let mut input = seed();
        input.total_bytes = None;
        input.speed_bps = None;
        input.container = None;
        let row = project(&input);
        assert_eq!(row.percent, None);
        assert_eq!(row.percent_text, "—");
        assert_eq!(row.total_text, "未知");
        assert_eq!(row.speed_text, "—");
        assert_eq!(row.container, "—");
        // 下载中且总量未知 → 副文案「总量未知」。
        assert_eq!(row.status_sub_text.as_deref(), Some("总量未知"));
    }

    #[test]
    fn failed_row_shows_reason_as_sub_text() {
        let mut input = seed();
        input.status = TaskStatus::Failed;
        input.error = Some("网络错误：CDN 连接超时".into());
        let row = project(&input);
        assert_eq!(row.tone, StatusTone::Failed);
        assert_eq!(row.status_text, "失败");
        assert_eq!(row.error.as_deref(), Some("网络错误：CDN 连接超时"));
        assert_eq!(
            row.status_sub_text.as_deref(),
            Some("网络错误：CDN 连接超时")
        );
        // 无原因时给兜底文案。
        input.error = None;
        assert_eq!(project(&input).status_sub_text.as_deref(), Some("下载失败"));
    }

    #[test]
    fn phase_copy_for_merging_paused_queued() {
        for (status, expected) in [
            (TaskStatus::Merging, "正在合成音视频"),
            (TaskStatus::Paused, "断点已保留"),
            (TaskStatus::Queued, "等待并发槽位"),
        ] {
            let mut input = seed();
            input.status = status;
            assert_eq!(project(&input).status_sub_text.as_deref(), Some(expected));
        }
        // 完成无副文案（完成时间由前端 Intl 渲染）。
        let mut done = seed();
        done.status = TaskStatus::Completed;
        done.finished_at = Some(1_700_000_100);
        let row = project(&done);
        assert!(row.status_sub_text.is_none());
        assert_eq!(row.finished_at, Some(1_700_000_100));
        assert_eq!(row.status_text, "已完成");
    }

    #[test]
    fn quality_names_cover_table_and_unknown() {
        assert_eq!(quality_name(127), "8K");
        assert_eq!(quality_name(126), "杜比视界");
        assert_eq!(quality_name(120), "4K");
        assert_eq!(quality_name(116), "1080P60");
        assert_eq!(quality_name(80), "1080P");
        assert_eq!(quality_name(64), "720P");
        assert_eq!(quality_name(200), "自动");
        assert_eq!(quality_name(0), "—");
        assert_eq!(quality_name(999), "qn999");
    }

    #[test]
    fn active_and_terminal_classification() {
        let mut row = project(&seed());
        assert!(row.is_active());
        assert!(!row.is_terminal());
        row.status = TaskStatus::Completed;
        assert!(!row.is_active());
        assert!(row.is_terminal());
        row.status = TaskStatus::Queued;
        assert!(!row.is_active() && !row.is_terminal());
    }

    #[test]
    fn task_row_json_roundtrip_preserves_raw_and_text() {
        let row = project(&seed());
        let json = serde_json::to_string(&row).unwrap();
        assert!(json.contains("percent_text"));
        assert!(json.contains("downloaded_bytes"));
        let back: TaskRow = serde_json::from_str(&json).unwrap();
        assert_eq!(back, row);
    }
}
