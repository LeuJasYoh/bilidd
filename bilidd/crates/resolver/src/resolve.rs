//! 解析编排：链接 -> 元数据 -> 取流 -> DRM 守卫 -> 会员感知选流 -> 任务身份/文件规格。
//!
//! 双通道（设计草案 M1）：
//! - 投稿：view（wbi，D2 签名）-> /x/player/wbi/playurl（fnval=4048，dm_img）；
//! - 番剧：ep/ss/md -> season（不签名）-> /pgc/player/web/playurl（fnval=143312，
//!   默认旧版）或 v2（fnval=12240）；多集只取首集（整季展开属 M3 批量）。
//!
//! D1 纪律：输出的 TaskIdentity **不含任何 URL**（bvid/cid/ep/season/qn/codecid/
//! audio_id），URL/backup/deadline 只进 FileSpec（下载时新鲜解析），
//! size 留给 CDN 探测（resolver 不做字节数探测）。
//!
//! 所有 IO 都经 BiliApi trait，测试注入脚本化桩即可离线覆盖完整编排。

use std::time::{SystemTime, UNIX_EPOCH};

use contract::{
    Error, FileRole, FileSpec, MediaKind, MediaPage, ResolvedMedia, Result, StreamPreference,
    TaskIdentity,
};

use crate::api::BiliApi;
use crate::link::{self, LinkTarget};
use crate::params::PgcRoute;
use crate::parse::{self, Episode, PlayurlInfo, SeasonInfo};
use crate::select::{self, SelectedStreams};

/// 编排选项：选流偏好 + 番剧路线 + 分P 覆盖 + dm_img 熵种子。
#[derive(Debug, Clone, Default)]
pub struct ResolveOptions {
    /// 选流偏好（qn/codec_order/audio 优先级）。
    pub pref: StreamPreference,
    /// 番剧取流路线（默认旧版 143312）。
    pub route: PgcRoute,
    /// 分P 覆盖（None = 用链接 p 参数，再默认 1）。
    pub page: Option<u32>,
    /// dm_img 随机种子（None = 每次用系统熵；测试固定值）。
    pub dm_seed: Option<u64>,
}

/// 解析器：持有 API 接缝与选项，可复用于同一账号的一批任务。
pub struct Resolver<A: BiliApi> {
    api: A,
    options: ResolveOptions,
}

impl<A: BiliApi> Resolver<A> {
    /// 默认选项（自动最高画质、番剧旧版路线）。
    pub fn new(api: A) -> Self {
        Self::with_options(api, ResolveOptions::default())
    }

    /// 自定义选项。
    pub fn with_options(api: A, options: ResolveOptions) -> Self {
        Self { api, options }
    }

    /// API 接缝只读访问（诊断/测试断言用）。
    pub fn api(&self) -> &A {
        &self.api
    }

    /// 当前选项。
    pub fn options(&self) -> &ResolveOptions {
        &self.options
    }

    /// 用户输入（链接或裸 ID）-> 可下载任务（用构造时的选流偏好）。
    pub async fn resolve(&self, input: &str) -> Result<ResolvedMedia> {
        self.resolve_with_pref(input, &self.options.pref).await
    }

    /// 按**本次传入**的选流偏好解析（覆盖构造时的 `ResolveOptions.pref`）。
    ///
    /// 用途：GUI 下载页让用户手选画质/编码/音质后，单次解析按手选档位取流；
    /// 其余选项（番剧路线/分P 覆盖/dm 种子）仍用构造值，且 Resolver 自身的偏好
    /// 不被改动——同一个 Resolver 并发处理不同偏好的任务互不影响。
    pub async fn resolve_with_pref(
        &self,
        input: &str,
        pref: &StreamPreference,
    ) -> Result<ResolvedMedia> {
        let mut target = link::classify(input)?;
        // 短链最多展开两跳（b23.tv -> 内容页；防循环重定向）。
        for _ in 0..2 {
            let LinkTarget::Short { url } = &target else {
                return self.resolve_target_with_pref(target, pref).await;
            };
            let expanded = self.api.expand_short(url.clone()).await?;
            if !select::is_expanded(&expanded) {
                return Err(Error::fatal(
                    0,
                    format!("短链未能展开为B站内容页：{expanded}"),
                ));
            }
            target = link::classify(&expanded)?;
        }
        Err(Error::fatal(0, "短链展开次数超限（疑似循环重定向）"))
    }

    /// 已分类目标 -> 可下载任务（用构造时的选流偏好）。
    pub async fn resolve_target(&self, target: LinkTarget) -> Result<ResolvedMedia> {
        self.resolve_target_with_pref(target, &self.options.pref)
            .await
    }

    /// 已分类目标 + 本次选流偏好覆盖（供 driver 重解析/重试保留原流规格）。
    pub async fn resolve_target_with_pref(
        &self,
        target: LinkTarget,
        pref: &StreamPreference,
    ) -> Result<ResolvedMedia> {
        match target {
            LinkTarget::Video { bvid, aid, page } => {
                self.resolve_video(bvid, aid, page, pref).await
            }
            LinkTarget::BangumiEp { ep_id } => self.resolve_ep(ep_id, pref).await,
            LinkTarget::BangumiSeason { season_id } => self.resolve_season(season_id, pref).await,
            LinkTarget::BangumiMedia { media_id } => self.resolve_media(media_id, pref).await,
            LinkTarget::Short { url } => Err(Error::fatal(
                0,
                format!("短链未展开即进入编排：{url}（内部错误）"),
            )),
        }
    }

    /// 只取元数据（不取流）：批量列表/UI 预展示用，避免无谓消耗 playurl 配额。
    pub async fn describe(&self, input: &str) -> Result<MediaSummary> {
        let target = link::classify(input)?;
        match target {
            LinkTarget::Video { bvid, aid, .. } => {
                let view = self.api.view(bvid, aid).await?;
                Ok(MediaSummary {
                    kind: MediaKind::Video,
                    title: view.title.unwrap_or_default(),
                    owner: view.owner.and_then(|o| o.name).unwrap_or_default(),
                    cover_url: view.pic,
                    duration: view.duration,
                })
            }
            LinkTarget::BangumiEp { ep_id } => {
                self.describe_ep(self.api.season(Some(ep_id), None).await?, ep_id)
                    .await
            }
            LinkTarget::BangumiSeason { season_id } => {
                self.describe_ep(self.api.season(None, Some(season_id)).await?, 0)
                    .await
            }
            LinkTarget::BangumiMedia { media_id } => {
                let season_id = self.api.media_season(media_id).await?;
                self.describe_ep(self.api.season(None, Some(season_id)).await?, 0)
                    .await
            }
            LinkTarget::Short { .. } => {
                Err(Error::fatal(0, "describe 不支持短链（先 resolve 展开）"))
            }
        }
    }

    async fn describe_ep(&self, season: SeasonInfo, ep_id: u64) -> Result<MediaSummary> {
        let ep = if ep_id != 0 {
            season
                .episode(ep_id)
                .ok_or_else(|| Error::fatal(-404, format!("season 响应中没有 ep{ep_id}")))?
                .clone()
        } else {
            season
                .first_episode()
                .ok_or_else(|| Error::fatal(-404, "season 没有剧集"))?
                .clone()
        };
        let season_title = season.title.unwrap_or_default();
        let ep_title = ep.display_title();
        Ok(MediaSummary {
            kind: MediaKind::Bangumi,
            title: join_series_title(&season_title, &ep_title),
            owner: season.up_info.and_then(|o| o.name).unwrap_or_default(),
            cover_url: ep.cover.clone().or(season.cover).or(season.square_cover),
            duration: ep.duration.map(|ms| ms / 1000),
        })
    }

    // ---------- 各通道 ----------

    async fn resolve_video(
        &self,
        bvid: Option<String>,
        aid: Option<u64>,
        page: Option<u32>,
        pref: &StreamPreference,
    ) -> Result<ResolvedMedia> {
        let view = self.api.view(bvid.clone(), aid).await?;
        let page_no = self.options.page.or(page).unwrap_or(1);
        if page_no == 0 {
            return Err(Error::fatal(0, "分P 序号不可为 0"));
        }
        let page_info = view.page(page_no).cloned();
        if view.pages.len() > 1 && page_info.is_none() {
            return Err(Error::fatal(
                -404,
                format!("分P {page_no} 不存在（共 {} 页）", view.pages.len()),
            ));
        }
        let cid = page_info
            .as_ref()
            .map(|p| p.cid)
            .filter(|c| *c > 0)
            .or(view.cid.filter(|c| *c > 0))
            .ok_or_else(|| Error::fatal(-1, "view 响应缺 cid"))?;
        let identity_bvid = view.bvid.clone().or(bvid);
        let dm_seed = self.dm_seed();
        let info = self
            .api
            .playurl_video(identity_bvid.clone(), aid, cid, dm_seed)
            .await?;
        parse::reject_drm(&info)?;
        let dash = info.dash_required()?;
        let streams = select::select_streams(dash, pref)?;
        let files = build_files(&streams)?;
        let available_qns = select::available_video_qns(dash);
        let available_codecs = select::available_video_codecs(dash);
        let available_audios = select::available_audio_ids(dash);

        let base_title = view.title.clone().unwrap_or_default();
        let part = page_info
            .as_ref()
            .and_then(|p| p.part.clone())
            .filter(|p| !p.trim().is_empty());
        let title = if view.pages.len() > 1 {
            part.map(|part| format!("{base_title} - {part}"))
                .unwrap_or(base_title)
        } else {
            base_title
        };
        let duration = page_info
            .as_ref()
            .and_then(|p| p.duration)
            .or(view.duration)
            .or_else(|| info.duration_secs());
        let pages: Vec<MediaPage> = if view.pages.len() > 1 {
            view.pages
                .iter()
                .enumerate()
                .map(|(idx, p)| MediaPage {
                    page: p.page.unwrap_or(idx as u32 + 1),
                    cid: p.cid,
                    part: p.part.clone().unwrap_or_default(),
                    duration: p.duration,
                })
                .collect()
        } else {
            Vec::new()
        };

        Ok(ResolvedMedia {
            identity: TaskIdentity {
                kind: MediaKind::Video,
                bvid: identity_bvid,
                aid: view.aid.or(aid),
                cid,
                ep_id: None,
                season_id: None,
                qn: streams.video.as_ref().map(|v| v.id).unwrap_or(0),
                codecid: streams
                    .video
                    .as_ref()
                    .map(select::effective_codecid)
                    .unwrap_or(0),
                audio_id: streams.audio.as_ref().map(|a| a.id).unwrap_or(0),
            },
            title,
            owner: view.owner.and_then(|o| o.name).unwrap_or_default(),
            cover_url: view.pic,
            duration,
            pubdate: view.pubdate.filter(|t| *t > 0),
            files,
            is_drm: false,
            is_preview: info.is_preview,
            preview_allowed: pref.allow_preview,
            available_qns,
            available_codecs,
            available_audios,
            pages,
        })
    }

    async fn resolve_ep(&self, ep_id: u64, pref: &StreamPreference) -> Result<ResolvedMedia> {
        let season = self.api.season(Some(ep_id), None).await?;
        let episode = season
            .episode(ep_id)
            .cloned()
            .ok_or_else(|| Error::fatal(-404, format!("season 响应中没有 ep{ep_id}")))?;
        self.resolve_episode(&season, &episode, pref).await
    }

    async fn resolve_season(
        &self,
        season_id: u64,
        pref: &StreamPreference,
    ) -> Result<ResolvedMedia> {
        let season = self.api.season(None, Some(season_id)).await?;
        let episode = season
            .first_episode()
            .cloned()
            .ok_or_else(|| Error::fatal(-404, format!("season {season_id} 没有剧集")))?;
        self.resolve_episode(&season, &episode, pref).await
    }

    async fn resolve_media(&self, media_id: u64, pref: &StreamPreference) -> Result<ResolvedMedia> {
        let season_id = self.api.media_season(media_id).await?;
        self.resolve_season(season_id, pref).await
    }

    async fn resolve_episode(
        &self,
        season: &SeasonInfo,
        episode: &Episode,
        pref: &StreamPreference,
    ) -> Result<ResolvedMedia> {
        if episode.cid == 0 {
            return Err(Error::fatal(-1, format!("ep{} 缺 cid", episode.ep_id)));
        }
        let info = self
            .api
            .playurl_pgc(
                episode.ep_id,
                episode.cid,
                episode.bvid.clone(),
                self.options.route,
            )
            .await?;
        parse::reject_drm(&info)?;
        let dash = info.dash_required()?;
        let streams = select::select_streams(dash, pref)?;
        let files = build_files(&streams)?;
        let available_qns = select::available_video_qns(dash);
        let available_codecs = select::available_video_codecs(dash);
        let available_audios = select::available_audio_ids(dash);

        let is_preview = info.is_preview || looks_like_pgc_preview(episode, &info);
        let season_title = season.title.clone().unwrap_or_default();
        let ep_title = episode.display_title();
        let duration = info
            .duration_secs()
            .or_else(|| episode.duration.map(|ms| ms / 1000));
        let cover = episode
            .cover
            .clone()
            .or_else(|| season.cover.clone())
            .or_else(|| season.square_cover.clone());

        Ok(ResolvedMedia {
            identity: TaskIdentity {
                kind: MediaKind::Bangumi,
                bvid: episode.bvid.clone(),
                aid: episode.aid,
                cid: episode.cid,
                ep_id: Some(episode.ep_id),
                season_id: Some(season.season_id),
                qn: streams.video.as_ref().map(|v| v.id).unwrap_or(0),
                codecid: streams
                    .video
                    .as_ref()
                    .map(select::effective_codecid)
                    .unwrap_or(0),
                audio_id: streams.audio.as_ref().map(|a| a.id).unwrap_or(0),
            },
            title: join_series_title(&season_title, &ep_title),
            owner: season
                .up_info
                .as_ref()
                .and_then(|o| o.name.clone())
                .unwrap_or_default(),
            cover_url: cover,
            duration,
            pubdate: episode.pub_time.filter(|t| *t > 0),
            files,
            is_drm: false,
            is_preview,
            preview_allowed: pref.allow_preview,
            available_qns,
            available_codecs,
            available_audios,
            pages: Vec::new(),
        })
    }

    // ---------- 内部工具 ----------

    /// dm_img 熵种子：无固定种子时用系统时间纳秒 + 进程 id（每次随机有熵）。
    fn dm_seed(&self) -> u64 {
        if let Some(seed) = self.options.dm_seed {
            return seed;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        nanos ^ ((std::process::id() as u64) << 32)
    }
}

/// 元数据摘要（不取流；UI 预展示/批量列表用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSummary {
    /// 内容类型。
    pub kind: MediaKind,
    /// 标题。
    pub title: String,
    /// UP 主/出品方。
    pub owner: String,
    /// 封面。
    pub cover_url: Option<String>,
    /// 时长（秒）。
    pub duration: Option<u64>,
}

/// 番剧试看兜底判定：即使接口未返回 is_preview，若标有会员/付费角标且返回流
/// 时长显著短于正片时长（≤6分10秒且不足正片 60%），仍识别为试看片段。
fn looks_like_pgc_preview(episode: &Episode, info: &PlayurlInfo) -> bool {
    let badge = episode.badge.as_deref().unwrap_or("");
    let paid_badge = badge.contains("会员") || badge.contains("付费") || badge.contains("限免");
    if !paid_badge {
        return false;
    }
    match (episode.duration, info.timelength) {
        (Some(full_ms), Some(tl_ms)) if full_ms > 420_000 && tl_ms > 0 && tl_ms <= 370_000 => {
            tl_ms.saturating_mul(10) < full_ms.saturating_mul(6)
        }
        _ => false,
    }
}

/// 视频 / 音频 FileSpec（URL/backup/deadline 只在此层出现，D1；支持单轨）。
fn build_files(streams: &SelectedStreams) -> Result<Vec<FileSpec>> {
    let mut files = Vec::with_capacity(2);
    if let Some(video) = &streams.video {
        files.push(build_file(
            video,
            FileRole::Video,
            video.id,
            select::effective_codecid(video),
        )?);
    }
    if let Some(audio) = &streams.audio {
        files.push(build_file(audio, FileRole::Audio, audio.id, 0)?);
    }
    if files.is_empty() {
        return Err(Error::fatal(0, "未选中任何可下载的音视频流"));
    }
    Ok(files)
}

fn build_file(
    stream: &crate::parse::DashStream,
    role: FileRole,
    qn: u32,
    codecid: u32,
) -> Result<FileSpec> {
    let (url, backup_urls) = select::stream_urls(stream)?;
    Ok(FileSpec {
        role,
        deadline: select::deadline_from_url(&url),
        url,
        backup_urls,
        // size 留给下载时的 CDN 探测（resolver 不做 HEAD）。
        size: None,
        qn,
        codecid,
        codecs: stream.codecs.clone(),
        bandwidth: stream.bandwidth,
    })
}

/// 季标题 + 集标题拼接（任一为空则返回另一个）。
fn join_series_title(season_title: &str, ep_title: &str) -> String {
    let season_title = season_title.trim();
    let ep_title = ep_title.trim();
    match (season_title.is_empty(), ep_title.is_empty()) {
        (true, true) => String::new(),
        (true, false) => ep_title.to_owned(),
        (false, true) => season_title.to_owned(),
        (false, false) => format!("{season_title} - {ep_title}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_options_match_contract_defaults() {
        let o = ResolveOptions::default();
        assert_eq!(o.pref.codec_order, vec![13, 12, 7]);
        assert_eq!(o.route, PgcRoute::Legacy);
        assert!(o.page.is_none());
        assert!(o.dm_seed.is_none());
    }

    #[test]
    fn join_series_title_variants() {
        assert_eq!(join_series_title("", ""), "");
        assert_eq!(join_series_title("季", ""), "季");
        assert_eq!(join_series_title("", "集"), "集");
        assert_eq!(join_series_title("季", "集"), "季 - 集");
        assert_eq!(join_series_title(" 季 ", " 集 "), "季 - 集");
    }
}
