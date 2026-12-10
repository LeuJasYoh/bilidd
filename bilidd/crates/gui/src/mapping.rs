//! 内核类型 → IPC/视图 DTO 的映射（G2 投影的输入装配，D1/D2）。
//!
//! 职责边界：
//! - StoredTask → ui-logic TaskSeed（本文件，D1：映射在 GUI 后端）；
//! - driver ProgressEvent / BatchEvent → ui-logic ProgressView / BatchProgress；
//! - driver 解析结果（ResolvedMedia / MediaList）→ 前端预览视图；
//! - 登录态 → LoginStatusView。
//!
//! 这里全部是纯函数（不碰 IO/网络），离线单测覆盖。

use std::path::Path;

use contract::{
    FileRole, FileSpec, MediaKind, ProgressSnapshot, ResolvedMedia, TaskIdentity, TaskStatus,
};
use driver::{
    BatchItemRef, BatchOutcome, ListItem, ListItemKind, LoginState, MediaList, ProgressEvent,
    Stage, StoredTask,
};
use ui_logic::{
    format, percent_text, project_progress, project_row, quality_name, BatchItem, BatchItemState,
    ProgressView, TaskRow, TaskSeed,
};

use crate::dto::{
    FileOption, ListItemView, ListPayload, LoginStatusView, PageOption, ResolveListView,
    ResolvePreview,
};
use crate::state::TaskMeta;

/// MediaKind → 前端 kind 字符串。
pub fn media_kind_name(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "video",
        MediaKind::Bangumi => "bangumi",
        MediaKind::Cheese => "cheese",
        MediaKind::Audio => "audio",
    }
}

/// codecid → 编码展示名（与 GUI demo codec 列一致）。
pub fn codec_name(codecid: u32) -> &'static str {
    match codecid {
        7 => "AVC",
        12 => "HEVC",
        13 => "AV1",
        0 => format::DASH,
        _ => "未知编码",
    }
}

/// 音质 id → 展示名（B站 DASH audio id 常用表；未知回退 id 文本）。
pub fn audio_name(audio_id: u32) -> String {
    match audio_id {
        30216 => "64K".to_owned(),
        30232 => "132K".to_owned(),
        30280 => "192K".to_owned(),
        30250 => "杜比全景声".to_owned(),
        30251 => "Hi-Res 无损".to_owned(),
        0 => format::DASH.to_owned(),
        other => format!("audio-{other}"),
    }
}

/// 交付路径 → 容器名（小写扩展名；无扩展名 None）。
pub fn container_from_path(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(|ext| ext.to_lowercase())
}

/// 登录态 → 视图（None = 未登录）。
pub fn login_status_view(state: Option<&LoginState>) -> LoginStatusView {
    match state {
        Some(state) => LoginStatusView {
            logged_in: state.is_login(),
            uname: state.nav.uname.clone(),
            mid: state.nav.mid,
        },
        None => LoginStatusView::default(),
    }
}

/// StoredTask + G3 自持上下文 → ui-logic TaskSeed（唯一映射点，D1）。
///
/// 语义（与 G2 约定一致）：
/// - speed 只在 Downloading 时给（其余状态界面显示占位）；
/// - container / list_name / error / cover_url / path 来自 G3 的上下文缓存（store 不持久化）。
pub fn seed_from_stored(stored: &StoredTask, meta: Option<&TaskMeta>) -> TaskSeed {
    let identity = &stored.identity;
    let snapshot = &stored.snapshot;
    let status = stored.status();
    TaskSeed {
        task_id: stored.task_id().to_owned(),
        title: stored.title.clone(),
        owner: stored.owner.clone(),
        bvid: identity.bvid.clone(),
        status,
        downloaded_bytes: snapshot.downloaded_bytes,
        total_bytes: snapshot.total_bytes,
        speed_bps: if status == TaskStatus::Downloading {
            snapshot.speed_bps
        } else {
            None
        },
        qn: identity.qn,
        container: meta
            .and_then(|meta| meta.container.clone())
            .or_else(|| stored.output_path.as_deref().and_then(container_from_path)),
        created_at: stored.created_time,
        finished_at: stored.completed_time,
        list_name: meta.and_then(|meta| meta.list_name.clone()),
        error: meta.and_then(|meta| meta.error.clone()),
        cover_url: meta
            .and_then(|meta| meta.cover_url.clone())
            .or_else(|| stored.cover.clone()),
        // 交付路径优先读进程内缓存，重启后回退 SQLite 持久化的 output_path。
        path: meta
            .and_then(|meta| meta.path.clone())
            .or_else(|| stored.output_path.as_ref().map(|p| p.display().to_string())),
    }
}

/// StoredTask → TaskRow（seed 映射 + ui-logic 投影）。
pub fn row_from_stored(stored: &StoredTask, meta: Option<&TaskMeta>) -> TaskRow {
    project_row(&seed_from_stored(stored, meta))
}

/// 时长 × 带宽 → 估算字节（bandwidth 单位 bps；不足 1 字节取 1）。
pub fn estimated_bytes(bandwidth_bps: Option<u64>, duration_secs: Option<u64>) -> Option<u64> {
    let bandwidth = bandwidth_bps?;
    let duration = duration_secs?;
    let bytes = bandwidth.saturating_mul(duration) / 8;
    if bytes == 0 {
        Some(1)
    } else {
        Some(bytes)
    }
}

/// 会员/播放器能力提示（8K/杜比/HDR 等高档位；无则 None）。
pub fn quality_hint(qn: u32) -> Option<String> {
    match qn {
        112 | 116 | 120 => Some("需大会员；无权益时自动回退".to_owned()),
        122 | 125 | 126 | 127 => Some("需大会员；部分播放器不支持".to_owned()),
        _ => None,
    }
}

/// FileSpec → 可下载流视图。
pub fn file_option(file: &FileSpec, duration: Option<u64>) -> FileOption {
    let quality = match file.role {
        FileRole::Video => quality_name(file.qn),
        FileRole::Audio => audio_name(file.qn),
    };
    let estimated = estimated_bytes(file.bandwidth, duration);
    FileOption {
        role: match file.role {
            FileRole::Video => "video".to_owned(),
            FileRole::Audio => "audio".to_owned(),
        },
        qn: file.qn,
        quality: quality.clone(),
        codecid: file.codecid,
        codec: match file.role {
            FileRole::Video => codec_name(file.codecid).to_owned(),
            FileRole::Audio => format::DASH.to_owned(),
        },
        codecs: file.codecs.clone(),
        bandwidth_bps: file.bandwidth,
        size_bytes: file.size,
        size_text: format::bytes_opt(file.size),
        estimated_bytes: estimated,
        estimated_text: format::bytes_opt(estimated),
    }
}

/// ResolvedMedia → 下载页预览（真实档位；不伪造条目）。
pub fn preview_from_resolved(input: &str, media: &ResolvedMedia) -> ResolvePreview {
    let duration = media.duration;
    let files: Vec<FileOption> = media
        .files
        .iter()
        .map(|file| file_option(file, duration))
        .collect();
    let video = media.files.iter().find(|file| file.role == FileRole::Video);
    let estimated = video.and_then(|file| {
        file.size
            .or_else(|| estimated_bytes(file.bandwidth, duration))
    });
    let mut hints = Vec::new();
    if media.is_drm {
        hints.push("内容受 DRM 保护，首版不支持下载".to_owned());
    }
    if media.is_preview {
        hints.push("当前登录态仅可获取试看片段（需大会员或充电权限）".to_owned());
    }
    if let Some(hint) = quality_hint(media.identity.qn) {
        hints.push(hint);
    }
    let pages: Vec<PageOption> = media
        .pages
        .iter()
        .map(|p| PageOption {
            page: p.page,
            cid: p.cid,
            title: (!p.part.trim().is_empty()).then_some(p.part.clone()),
        })
        .collect();
    ResolvePreview {
        input: input.to_owned(),
        kind: media_kind_name(media.identity.kind).to_owned(),
        title: media.title.clone(),
        owner: media.owner.clone(),
        cover_url: media.cover_url.clone(),
        duration,
        duration_text: match duration {
            Some(secs) => format::duration(secs),
            None => format::UNKNOWN.to_owned(),
        },
        pubdate: media.pubdate,
        qn: media.identity.qn,
        quality: quality_name(media.identity.qn),
        codecid: media.identity.codecid,
        codec: codec_name(media.identity.codecid).to_owned(),
        audio_id: media.identity.audio_id,
        audio_name: audio_name(media.identity.audio_id),
        is_drm: media.is_drm,
        is_preview: media.is_preview,
        quality_hint: if hints.is_empty() {
            None
        } else {
            Some(hints.join("；"))
        },
        files,
        available_qns: media.available_qns.clone(),
        available_codecs: media.available_codecs.clone(),
        available_audios: media.available_audios.clone(),
        estimated_bytes: estimated,
        estimated_text: format::bytes_opt(estimated),
        pages,
    }
}

/// ListItemKind → 前端 kind 字符串。
pub fn list_item_kind_name(kind: ListItemKind) -> &'static str {
    match kind {
        ListItemKind::Video => "video",
        ListItemKind::Bangumi => "bangumi",
        ListItemKind::Unsupported => "unsupported",
    }
}

/// 列表条目 → 单内容解析输入（bv*/av*/ep*/ss*；缺身份字段返回 None）。
pub fn list_item_input(item: &ListItem) -> Option<String> {
    match item.kind {
        ListItemKind::Video => {
            let base = item
                .bvid
                .clone()
                .or_else(|| item.aid.map(|aid| format!("av{aid}")))?;
            match item.page {
                Some(page) if page > 0 => {
                    Some(format!("https://www.bilibili.com/video/{base}?p={page}"))
                }
                _ => Some(base),
            }
        }
        ListItemKind::Bangumi => item
            .ep_id
            .map(|ep| format!("ep{ep}"))
            .or_else(|| item.season_id.map(|ss| format!("ss{ss}"))),
        ListItemKind::Unsupported => None,
    }
}

/// 列表条目 → 视图。
pub fn list_item_view(index: usize, item: &ListItem) -> ListItemView {
    ListItemView {
        index,
        kind: list_item_kind_name(item.kind).to_owned(),
        bvid: item.bvid.clone(),
        aid: item.aid,
        ep_id: item.ep_id,
        season_id: item.season_id,
        page: item.page,
        title: item.title.clone(),
        owner: item.owner.clone(),
        duration: item.duration,
        duration_text: match item.duration {
            Some(secs) => format::duration(secs),
            None => format::DASH.to_owned(),
        },
        pubdate: item.pubdate,
        date_text: format::date_token_utc(item.pubdate),
        unsupported_reason: item.unsupported_reason.clone(),
        input: list_item_input(item),
        supported: item.is_supported(),
    }
}

/// MediaList → 列表视图。
pub fn list_view_from_media(input: &str, list: &MediaList) -> ResolveListView {
    let items: Vec<ListItemView> = list
        .items
        .iter()
        .enumerate()
        .map(|(index, item)| list_item_view(index, item))
        .collect();
    let supported = items.iter().filter(|item| item.supported).count();
    ResolveListView {
        input: input.to_owned(),
        title: list.title.clone(),
        total: list.total,
        unsupported: items.len().saturating_sub(supported),
        supported,
        items,
        warnings: list.warnings.clone(),
    }
}

/// 视图条目 → 内核 ListItem（批量启动回传 resolve_list 结果时用）。
pub fn list_item_from_view(view: &ListItemView) -> ListItem {
    let kind = match view.kind.as_str() {
        "video" => ListItemKind::Video,
        "bangumi" => ListItemKind::Bangumi,
        _ => ListItemKind::Unsupported,
    };
    ListItem {
        kind,
        bvid: view.bvid.clone(),
        aid: view.aid,
        ep_id: view.ep_id,
        season_id: view.season_id,
        page: view.page,
        title: view.title.clone(),
        owner: view.owner.clone(),
        duration: view.duration,
        pubdate: view.pubdate,
        unsupported_reason: view.unsupported_reason.clone(),
    }
}

/// 前端回传列表 → MediaList（不重新翻页；G4 清单勾选后启动批量用）。
pub fn media_list_from_payload(payload: &ListPayload) -> MediaList {
    MediaList {
        title: payload.title.clone(),
        total: payload.total,
        items: payload.items.iter().map(list_item_from_view).collect(),
        warnings: payload.warnings.clone(),
    }
}

/// driver 阶段 → 行内状态（ProgressView.status 用）。
///
/// TaskStatus 没有 Cancelled 变体：取消映射到 Paused（终态由事件 stage 字段表达）。
pub fn task_status_from_stage(stage: Stage) -> TaskStatus {
    match stage {
        Stage::Download => TaskStatus::Downloading,
        Stage::Merge => TaskStatus::Merging,
        Stage::ReResolve => TaskStatus::Parsing,
        Stage::Completed => TaskStatus::Completed,
        Stage::Paused | Stage::Cancelled => TaskStatus::Paused,
        Stage::Failed => TaskStatus::Failed,
    }
}

/// driver 阶段 → 事件 stage 字符串。
pub fn stage_name(stage: Stage) -> &'static str {
    match stage {
        Stage::Download => "download",
        Stage::Merge => "merge",
        Stage::ReResolve => "re-resolve",
        Stage::Completed => "completed",
        Stage::Paused => "paused",
        Stage::Cancelled => "cancelled",
        Stage::Failed => "failed",
    }
}

/// driver ProgressEvent → ui-logic ProgressView（合并阶段用 ffmpeg 百分比）。
pub fn progress_view_from_event(event: &ProgressEvent) -> ProgressView {
    let snapshot = ProgressSnapshot {
        task_id: event.task_id.clone(),
        seq: event.seq,
        status: task_status_from_stage(event.stage),
        downloaded_bytes: event.downloaded_bytes,
        total_bytes: event.total_bytes,
        speed_bps: event.speed_bps,
        chunk_offsets: Default::default(),
    };
    let mut view = project_progress(&event.task_id, &snapshot);
    if event.stage == Stage::Merge {
        view.percent = Some(event.percent);
        view.percent_text = percent_text(event.percent);
    }
    view
}

/// 列表条目 → ui-logic BatchItem（批量会话初始 Pending 状态）。
pub fn batch_item_from_list_item(index: usize, item: &ListItem) -> BatchItem {
    BatchItem {
        index,
        title: item.title.clone(),
        state: BatchItemState::Pending,
        downloaded_bytes: 0,
        total_bytes: None,
        speed_bps: None,
    }
}

/// 批量条目轻量标识 → ui-logic BatchItem（初始 Pending）。
pub fn batch_item_from_ref(item: &BatchItemRef) -> BatchItem {
    BatchItem {
        index: item.index,
        title: item.title.clone(),
        state: BatchItemState::Pending,
        downloaded_bytes: 0,
        total_bytes: None,
        speed_bps: None,
    }
}

/// 单项进度事件 → 更新批量条目（状态 Running + 字节/速度）。
pub fn apply_batch_progress(item: &mut BatchItem, event: &ProgressEvent) {
    item.state = BatchItemState::Running;
    item.downloaded_bytes = event.downloaded_bytes;
    item.total_bytes = event.total_bytes;
    item.speed_bps = event.speed_bps;
}

/// 单项终态 → 批量条目状态；失败返回原因文本。
pub fn apply_batch_outcome(item: &mut BatchItem, outcome: &BatchOutcome) -> Option<String> {
    let (state, error) = match outcome {
        BatchOutcome::Completed { .. } => (BatchItemState::Succeeded, None),
        BatchOutcome::Failed { error } => (BatchItemState::Failed, Some(error.message.clone())),
        BatchOutcome::Skipped { reason } => (BatchItemState::Skipped, Some(reason.clone())),
        BatchOutcome::Unsupported { reason } => (BatchItemState::Unsupported, Some(reason.clone())),
        BatchOutcome::Paused => (BatchItemState::Paused, None),
        BatchOutcome::Cancelled => (BatchItemState::Cancelled, None),
    };
    item.state = state;
    item.speed_bps = None;
    error
}

/// 批量终态 → 事件里的 outcome 字符串。
pub fn batch_outcome_name(outcome: &BatchOutcome) -> &'static str {
    match outcome {
        BatchOutcome::Completed { .. } => "completed",
        BatchOutcome::Failed { .. } => "failed",
        BatchOutcome::Skipped { .. } => "skipped",
        BatchOutcome::Unsupported { .. } => "unsupported",
        BatchOutcome::Paused => "paused",
        BatchOutcome::Cancelled => "cancelled",
    }
}

/// 任务身份 → 可重新解析的输入（tasks_retry 用；缺身份字段 None）。
pub fn identity_input(identity: &TaskIdentity) -> Option<String> {
    match identity.kind {
        MediaKind::Bangumi => identity
            .ep_id
            .map(|ep| format!("ep{ep}"))
            .or_else(|| identity.season_id.map(|ss| format!("ss{ss}"))),
        _ => identity
            .bvid
            .clone()
            .or_else(|| identity.aid.map(|aid| format!("av{aid}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::{ProgressSnapshot, TaskIdentity};
    use driver::{
        BatchItemRef, BatchOutcome, ListItem, ListItemKind, MediaList, Stage, StoredTask,
    };
    use std::collections::BTreeMap;

    fn identity() -> TaskIdentity {
        TaskIdentity {
            kind: MediaKind::Video,
            bvid: Some("BV1xx411c7mD".into()),
            aid: Some(1),
            cid: 11,
            ep_id: None,
            season_id: None,
            qn: 80,
            codecid: 7,
            audio_id: 30280,
        }
    }

    fn stored(
        status: TaskStatus,
        downloaded: u64,
        total: Option<u64>,
        speed: Option<f64>,
    ) -> StoredTask {
        let mut task = StoredTask::new("t1", identity(), "示例标题", 1_700_000_000);
        task.owner = "UP主".into();
        task.snapshot = ProgressSnapshot {
            task_id: "t1".into(),
            seq: 1,
            status,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: speed,
            chunk_offsets: BTreeMap::new(),
        };
        task
    }

    #[test]
    fn seed_maps_stored_task_fields() {
        let meta = TaskMeta {
            list_name: Some("收藏夹".into()),
            container: Some("mp4".into()),
            error: None,
            cover_url: Some("https://example.invalid/c.jpg".into()),
            path: Some("D:\\out\\示例 视频.mp4".into()),
        };
        let seed = seed_from_stored(
            &stored(TaskStatus::Downloading, 5, Some(10), Some(1024.0 * 1024.0)),
            Some(&meta),
        );
        assert_eq!(seed.task_id, "t1");
        assert_eq!(seed.title, "示例标题");
        assert_eq!(seed.owner, "UP主");
        assert_eq!(seed.bvid.as_deref(), Some("BV1xx411c7mD"));
        assert_eq!(seed.status, TaskStatus::Downloading);
        assert_eq!(seed.downloaded_bytes, 5);
        assert_eq!(seed.total_bytes, Some(10));
        assert_eq!(seed.speed_bps, Some(1024.0 * 1024.0));
        assert_eq!(seed.qn, 80);
        assert_eq!(seed.container.as_deref(), Some("mp4"));
        assert_eq!(seed.created_at, 1_700_000_000);
        assert_eq!(seed.finished_at, None);
        assert_eq!(seed.list_name.as_deref(), Some("收藏夹"));
        assert_eq!(
            seed.cover_url.as_deref(),
            Some("https://example.invalid/c.jpg")
        );
        assert_eq!(seed.path.as_deref(), Some("D:\\out\\示例 视频.mp4"));
        // 投影到 TaskRow（ui-logic）后展示字段齐全。
        let row = row_from_stored(
            &stored(TaskStatus::Downloading, 5, Some(10), Some(1024.0 * 1024.0)),
            Some(&meta),
        );
        assert_eq!(row.quality, "1080P");
        assert_eq!(row.percent_text, "50.0%");
        assert_eq!(row.speed_text, "1.0 MiB/s");
        assert_eq!(row.container, "mp4");
        // 交付路径透传到 TaskRow（前端「打开文件」来源）。
        assert_eq!(row.path.as_deref(), Some("D:\\out\\示例 视频.mp4"));
    }

    #[test]
    fn seed_speed_only_for_downloading_and_meta_optional() {
        let seed = seed_from_stored(&stored(TaskStatus::Paused, 5, Some(10), Some(99.0)), None);
        assert_eq!(seed.speed_bps, None, "非下载中不显示速度");
        assert!(seed.container.is_none());
        assert!(seed.list_name.is_none());
        assert!(seed.error.is_none());
        assert!(seed.cover_url.is_none());
        assert!(seed.path.is_none(), "无缓存时交付路径为 None");

        let mut failed = stored(TaskStatus::Failed, 1, Some(2), None);
        failed.completed_time = Some(1_700_000_100);
        let meta = TaskMeta {
            error: Some("网络错误".into()),
            ..TaskMeta::default()
        };
        let seed = seed_from_stored(&failed, Some(&meta));
        assert_eq!(seed.error.as_deref(), Some("网络错误"));
        assert_eq!(seed.finished_at, Some(1_700_000_100));
    }

    #[test]
    fn codec_and_audio_names_cover_known_ids() {
        assert_eq!(codec_name(7), "AVC");
        assert_eq!(codec_name(12), "HEVC");
        assert_eq!(codec_name(13), "AV1");
        assert_eq!(codec_name(0), "—");
        assert_eq!(audio_name(30280), "192K");
        assert_eq!(audio_name(30251), "Hi-Res 无损");
        assert_eq!(audio_name(30250), "杜比全景声");
        assert_eq!(audio_name(0), "—");
        assert_eq!(audio_name(9999), "audio-9999");
    }

    fn media() -> ResolvedMedia {
        ResolvedMedia {
            identity: identity(),
            title: "示例视频".into(),
            owner: "UP主".into(),
            cover_url: Some("https://example.invalid/cover.jpg".into()),
            duration: Some(600),
            pubdate: None,
            files: vec![
                FileSpec {
                    role: FileRole::Video,
                    url: "https://example.invalid/v.m4s".into(),
                    backup_urls: vec![],
                    size: None,
                    deadline: None,
                    qn: 80,
                    codecid: 7,
                    codecs: "avc1.640032".into(),
                    bandwidth: Some(4_000_000),
                },
                FileSpec {
                    role: FileRole::Audio,
                    url: "https://example.invalid/a.m4s".into(),
                    backup_urls: vec![],
                    size: None,
                    deadline: None,
                    qn: 30280,
                    codecid: 0,
                    codecs: "mp4a.40.2".into(),
                    bandwidth: Some(128_000),
                },
            ],
            is_drm: false,
            is_preview: false,
            preview_allowed: false,
            available_qns: vec![80],
            available_codecs: vec![7],
            available_audios: vec![30280],
            pages: vec![],
        }
    }

    #[test]
    fn preview_maps_real_files_and_estimates() {
        let preview = preview_from_resolved("BV1xx411c7mD", &media());
        assert_eq!(preview.kind, "video");
        assert_eq!(preview.title, "示例视频");
        assert_eq!(preview.duration_text, "10:00");
        assert_eq!(preview.qn, 80);
        assert_eq!(preview.quality, "1080P");
        assert_eq!(preview.codec, "AVC");
        assert_eq!(preview.audio_name, "192K");
        assert_eq!(preview.files.len(), 2);
        assert_eq!(preview.files[0].role, "video");
        assert_eq!(preview.files[0].estimated_bytes, Some(4_000_000 * 600 / 8));
        assert_eq!(preview.files[1].role, "audio");
        assert_eq!(preview.files[1].quality, "192K");
        assert!(preview.quality_hint.is_none());
        assert!(preview.pages.is_empty());
        assert_eq!(preview.estimated_bytes, Some(4_000_000 * 600 / 8));
    }

    #[test]
    fn preview_marks_drm_and_vip_hint() {
        let mut media = media();
        media.identity.qn = 126;
        media.is_drm = true;
        let preview = preview_from_resolved("ep1", &media);
        assert!(preview.is_drm);
        let hint = preview.quality_hint.unwrap();
        assert!(hint.contains("DRM"));
        assert!(hint.contains("大会员"));
    }

    fn list() -> MediaList {
        MediaList {
            title: Some("收藏夹".into()),
            total: Some(3),
            items: vec![
                ListItem {
                    kind: ListItemKind::Video,
                    bvid: Some("BV1xx411c7mD".into()),
                    aid: Some(1),
                    ep_id: None,
                    season_id: None,
                    page: None,
                    title: "视频一".into(),
                    owner: "UP".into(),
                    duration: Some(600),
                    pubdate: Some(1_700_000_000),
                    unsupported_reason: None,
                },
                ListItem {
                    kind: ListItemKind::Bangumi,
                    bvid: None,
                    aid: None,
                    ep_id: Some(100),
                    season_id: Some(9),
                    page: None,
                    title: "番剧一".into(),
                    owner: "出品".into(),
                    duration: None,
                    pubdate: None,
                    unsupported_reason: None,
                },
                ListItem {
                    kind: ListItemKind::Unsupported,
                    bvid: None,
                    aid: None,
                    ep_id: None,
                    season_id: None,
                    page: None,
                    title: "缺失身份".into(),
                    owner: "".into(),
                    duration: None,
                    pubdate: None,
                    unsupported_reason: Some("缺 bvid".into()),
                },
            ],
            warnings: vec!["第 2 页失败".into()],
        }
    }

    #[test]
    fn list_view_maps_counts_and_inputs() {
        let view = list_view_from_media("https://example.invalid/fav", &list());
        assert_eq!(view.title.as_deref(), Some("收藏夹"));
        assert_eq!(view.items.len(), 3);
        assert_eq!(view.supported, 2);
        assert_eq!(view.unsupported, 1);
        assert_eq!(view.warnings.len(), 1);
        assert_eq!(view.items[0].input.as_deref(), Some("BV1xx411c7mD"));
        assert_eq!(view.items[0].duration_text, "10:00");
        assert_eq!(view.items[0].date_text, "2023-11-14");
        assert_eq!(view.items[1].input.as_deref(), Some("ep100"));
        assert!(!view.items[2].supported);
    }

    #[test]
    fn payload_roundtrips_back_to_media_list() {
        let view = list_view_from_media("x", &list());
        let payload = ListPayload {
            title: view.title.clone(),
            total: view.total,
            items: view.items.clone(),
            warnings: view.warnings.clone(),
        };
        let rebuilt = media_list_from_payload(&payload);
        assert_eq!(rebuilt.title, view.title);
        assert_eq!(rebuilt.items.len(), 3);
        assert_eq!(rebuilt.items[1].kind, ListItemKind::Bangumi);
        assert_eq!(rebuilt.items[1].ep_id, Some(100));
        assert!(rebuilt.items[2].unsupported_reason.is_some());
    }

    fn event(stage: Stage, downloaded: u64, total: Option<u64>) -> ProgressEvent {
        ProgressEvent {
            task_id: "t1".into(),
            seq: 2,
            stage,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: Some(1024.0),
            percent: 42.5,
            message: "msg".into(),
        }
    }

    #[test]
    fn progress_view_uses_bytes_except_merge_percent() {
        let download = progress_view_from_event(&event(Stage::Download, 5, Some(10)));
        assert_eq!(download.task_id, "t1");
        assert_eq!(download.percent, Some(50.0));
        assert_eq!(download.percent_text, "50.0%");
        assert_eq!(download.status, TaskStatus::Downloading);

        let merge = progress_view_from_event(&event(Stage::Merge, 10, Some(10)));
        assert_eq!(merge.status, TaskStatus::Merging);
        assert_eq!(merge.percent, Some(42.5), "合并阶段用 ffmpeg 进度");
        assert_eq!(merge.percent_text, "42.5%");

        let cancelled = progress_view_from_event(&event(Stage::Cancelled, 1, Some(2)));
        assert_eq!(cancelled.status, TaskStatus::Paused);
        assert_eq!(stage_name(Stage::Cancelled), "cancelled");
    }

    #[test]
    fn batch_item_state_mapping_and_errors() {
        let batch_ref = BatchItemRef {
            index: 3,
            title: "条目".into(),
            bvid: Some("BV1".into()),
            aid: None,
            ep_id: None,
            input: Some("BV1".into()),
        };
        let mut item = batch_item_from_ref(&batch_ref);
        assert_eq!(item.index, 3);
        assert_eq!(item.state, BatchItemState::Pending);
        apply_batch_progress(&mut item, &event(Stage::Download, 7, Some(10)));
        assert_eq!(item.state, BatchItemState::Running);
        assert_eq!(item.downloaded_bytes, 7);
        assert_eq!(item.total_bytes, Some(10));

        let error = apply_batch_outcome(
            &mut item,
            &BatchOutcome::Failed {
                error: contract::Error::fatal(0, "网络错误"),
            },
        );
        assert_eq!(item.state, BatchItemState::Failed);
        assert_eq!(error.as_deref(), Some("网络错误"));
        assert_eq!(batch_outcome_name(&BatchOutcome::Paused), "paused");

        let mut item = batch_item_from_ref(&batch_ref);
        apply_batch_outcome(
            &mut item,
            &BatchOutcome::Completed {
                path: std::path::PathBuf::from("x.mp4"),
            },
        );
        assert_eq!(item.state, BatchItemState::Succeeded);
    }

    #[test]
    fn identity_input_covers_video_bangumi_and_missing() {
        assert_eq!(identity_input(&identity()).as_deref(), Some("BV1xx411c7mD"));
        let mut bangumi = identity();
        bangumi.kind = MediaKind::Bangumi;
        bangumi.ep_id = Some(100);
        assert_eq!(identity_input(&bangumi).as_deref(), Some("ep100"));
        bangumi.ep_id = None;
        bangumi.season_id = Some(9);
        assert_eq!(identity_input(&bangumi).as_deref(), Some("ss9"));
        let mut bare = identity();
        bare.bvid = None;
        bare.aid = Some(7);
        assert_eq!(identity_input(&bare).as_deref(), Some("av7"));
        bare.aid = None;
        assert!(identity_input(&bare).is_none());
    }

    #[test]
    fn container_from_path_lowercases_extension() {
        assert_eq!(
            container_from_path(Path::new("D:\\out\\a.MP4")).as_deref(),
            Some("mp4")
        );
        assert_eq!(container_from_path(Path::new("D:\\out\\noext")), None);
    }
}
