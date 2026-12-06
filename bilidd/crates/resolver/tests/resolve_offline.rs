//! resolver 离线集成测试：注入脚本化 BiliApi 桩，覆盖完整编排链路。
//!
//! 纪律：**不发任何真实网络请求**。所有响应来自 tests/fixtures/*.json
//! （投稿 view / 投稿 playurl / Hi-Res flac / 番剧 HDR / 番剧 DRM / v2 / season /
//! review），HTTP 边界被 StubApi 完全替换。
//!
//! 覆盖点：BV/av/p 参数/ep/ss/md/短链分类到身份；会员感知选流（AV1 默认偏好、
//! HEVC 可配、HDR 仅 HEVC、flac 优先）；FileSpec 的 URL/backup/deadline；
//! DRM 守卫；风控码 -> ReResolve；未知链接 -> Fatal；两种番剧路线转发。

use std::sync::Mutex;

use contract::{ErrorKind, FileRole, MediaKind, ResolvedMedia, StreamPreference};
use resolver::api::{BiliApi, BoxFuture};
use resolver::params::PgcRoute;
use resolver::parse;
use resolver::parse::{PlayurlInfo, SeasonInfo, ViewInfo};
use resolver::{ResolveOptions, Resolver};
use serde_json::Value;

const VIEW_VIDEO: &str = include_str!("fixtures/view_video.json");
const VIEW_MUSIC: &str = include_str!("fixtures/view_music.json");
const PLAYURL_VIDEO: &str = include_str!("fixtures/playurl_video.json");
const PLAYURL_FLAC: &str = include_str!("fixtures/playurl_flac.json");
const PLAYURL_HDR_PGC: &str = include_str!("fixtures/playurl_hdr_pgc.json");
const PLAYURL_DRM_PGC: &str = include_str!("fixtures/playurl_drm_pgc.json");
const PLAYURL_V2: &str = include_str!("fixtures/playurl_v2.json");
const SEASON_PGC: &str = include_str!("fixtures/season_pgc.json");
const REVIEW_USER: &str = include_str!("fixtures/review_user.json");

fn value(text: &str) -> Value {
    serde_json::from_str(text).expect("fixture JSON")
}

/// 脚本化 API 桩：固定响应 + 调用记录（断言路由/参数是否正确转发）。
struct StubApi {
    view: Value,
    season: Value,
    review: Value,
    video_play: Value,
    pgc_play: Value,
    expanded: String,
    calls: Mutex<Vec<String>>,
}

impl StubApi {
    fn fixtures() -> Self {
        Self {
            view: value(VIEW_VIDEO),
            season: value(SEASON_PGC),
            review: value(REVIEW_USER),
            video_play: value(PLAYURL_VIDEO),
            pgc_play: value(PLAYURL_HDR_PGC),
            expanded: "https://www.bilibili.com/video/BV1Mr1ezGEva".to_owned(),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn with_view(mut self, text: &str) -> Self {
        self.view = value(text);
        self
    }

    fn with_video_play(mut self, text: &str) -> Self {
        self.video_play = value(text);
        self
    }

    fn with_pgc_play(mut self, text: &str) -> Self {
        self.pgc_play = value(text);
        self
    }

    fn with_expanded(mut self, url: &str) -> Self {
        self.expanded = url.to_owned();
        self
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}

impl BiliApi for StubApi {
    fn expand_short(&self, url: String) -> BoxFuture<'_, contract::Result<String>> {
        self.record(format!("expand:{url}"));
        let expanded = self.expanded.clone();
        Box::pin(async move { Ok(expanded) })
    }

    fn view(
        &self,
        bvid: Option<String>,
        aid: Option<u64>,
    ) -> BoxFuture<'_, contract::Result<ViewInfo>> {
        self.record(format!("view:{bvid:?}:{aid:?}"));
        let raw = self.view.clone();
        Box::pin(async move { parse::parse_view(&raw) })
    }

    fn season(
        &self,
        ep_id: Option<u64>,
        season_id: Option<u64>,
    ) -> BoxFuture<'_, contract::Result<SeasonInfo>> {
        self.record(format!("season:{ep_id:?}:{season_id:?}"));
        let raw = self.season.clone();
        Box::pin(async move { parse::parse_season(&raw) })
    }

    fn media_season(&self, media_id: u64) -> BoxFuture<'_, contract::Result<u64>> {
        self.record(format!("media_season:{media_id}"));
        let raw = self.review.clone();
        Box::pin(async move { parse::parse_review_season(&raw) })
    }

    fn playurl_video(
        &self,
        bvid: Option<String>,
        aid: Option<u64>,
        cid: u64,
        dm_seed: u64,
    ) -> BoxFuture<'_, contract::Result<PlayurlInfo>> {
        self.record(format!("playurl_video:{bvid:?}:{aid:?}:{cid}:{dm_seed}"));
        let raw = self.video_play.clone();
        Box::pin(async move { parse::parse_playurl(&raw) })
    }

    fn playurl_pgc(
        &self,
        ep_id: u64,
        cid: u64,
        bvid: Option<String>,
        route: PgcRoute,
    ) -> BoxFuture<'_, contract::Result<PlayurlInfo>> {
        self.record(format!(
            "playurl_pgc:{}:{ep_id}:{cid}:{bvid:?}",
            route.name()
        ));
        let raw = self.pgc_play.clone();
        Box::pin(async move { parse::parse_playurl(&raw) })
    }
}

fn resolver(api: StubApi) -> Resolver<StubApi> {
    Resolver::with_options(
        api,
        ResolveOptions {
            dm_seed: Some(42),
            ..Default::default()
        },
    )
}

fn hevc_pref() -> StreamPreference {
    StreamPreference {
        codec_order: vec![12, 7, 13],
        ..Default::default()
    }
}

// ---------- 投稿通道 ----------

#[tokio::test]
async fn bv_link_resolves_to_video_identity_and_files() {
    let api = StubApi::fixtures();
    let r = resolver(api);
    let media = r
        .resolve("https://www.bilibili.com/video/BV1Mr1ezGEva")
        .await
        .unwrap();

    // 稳定身份（D1：不含 URL）。
    assert_eq!(media.identity.kind, MediaKind::Video);
    assert_eq!(media.identity.bvid.as_deref(), Some("BV1Mr1ezGEva"));
    assert_eq!(media.identity.aid, Some(113456789012345));
    assert_eq!(media.identity.cid, 44077418578);
    assert_eq!(media.identity.ep_id, None);
    assert_eq!(media.identity.season_id, None);
    // 默认 codec_order [13,12,7] -> AV1；qn 取最高 116。
    assert_eq!(media.identity.qn, 116);
    assert_eq!(media.identity.codecid, 13);
    assert_eq!(media.identity.audio_id, 30280);
    assert!(!media.is_drm);
    // 元数据。
    assert_eq!(media.owner, "端粒酶劫");
    assert!(media.title.contains("我乘着风飞过来"));
    assert!(
        media.title.contains("P1 完整版"),
        "多P 标题带分P: {}",
        media.title
    );
    assert_eq!(media.duration, Some(213));
    assert_eq!(
        media.cover_url.as_deref(),
        Some("https://i0.hdslb.com/bfs/archive/cover_video.jpg")
    );

    // 文件规格：视频一条 + 音频一条。
    assert_eq!(media.files.len(), 2);
    let video = &media.files[0];
    assert_eq!(video.role, FileRole::Video);
    assert_eq!(video.qn, 116);
    assert_eq!(video.codecid, 13);
    assert!(video.url.contains("v116_av1.m4s"));
    assert!(video.codecs.starts_with("av01"));
    assert_eq!(video.bandwidth, Some(952502));
    assert_eq!(video.size, None, "size 留给 CDN 探测");
    assert_eq!(video.deadline, Some(1796480981));
    let audio = &media.files[1];
    assert_eq!(audio.role, FileRole::Audio);
    assert_eq!(audio.qn, 30280);
    assert_eq!(audio.codecid, 0);
    assert_eq!(audio.codecs, "mp4a.40.2");
    assert!(audio.url.contains("a30280.m4s"));
    assert_eq!(audio.deadline, Some(1796480981));

    // D1 序列化守卫：身份不出现 URL。
    let json = serde_json::to_string(&media.identity).unwrap();
    assert!(!json.contains("http"), "identity 不应含 URL: {json}");
}

#[tokio::test]
async fn hevc_preference_switches_codec_and_keeps_backup_url() {
    let api = StubApi::fixtures();
    let r = Resolver::with_options(
        api,
        ResolveOptions {
            pref: hevc_pref(),
            dm_seed: Some(42),
            ..Default::default()
        },
    );
    let media = r.resolve("BV1Mr1ezGEva").await.unwrap();
    assert_eq!(media.identity.qn, 116);
    assert_eq!(media.identity.codecid, 12);
    let video = &media.files[0];
    assert!(video.codecs.starts_with("hvc1"));
    // v116_hevc 有 1 条 backupUrl（cdn 镜像候选交给 engine/net 探测）。
    assert_eq!(video.backup_urls.len(), 1);
    assert!(video.backup_urls[0].contains("upos-sz-mirrorcos"));
}

/// 单次调用的选流偏好覆盖：qn=80 只作用于本次解析，不污染 Resolver 构造偏好。
#[tokio::test]
async fn resolve_with_pref_downgrades_qn_for_one_call_only() {
    let r = resolver(StubApi::fixtures());
    let downgraded = StreamPreference {
        qn: Some(80),
        ..Default::default()
    };
    let media = r
        .resolve_with_pref("BV1Mr1ezGEva", &downgraded)
        .await
        .unwrap();
    // 80 档同时有 AVC/HEVC，默认 codec_order [13,12,7] 在缺 AV1 时先 HEVC。
    assert_eq!(media.identity.qn, 80);
    assert_eq!(media.identity.codecid, 12);
    assert_eq!(media.files[0].qn, 80);
    assert!(media.files[0].url.contains("v80_hevc.m4s"));

    // 构造偏好未被覆盖：下一次 resolve 仍自动取最高 116 AV1。
    let again = r.resolve("BV1Mr1ezGEva").await.unwrap();
    assert_eq!(again.identity.qn, 116);
    assert_eq!(again.identity.codecid, 13);
    assert_eq!(r.options().pref.codec_order, vec![13, 12, 7]);
}

/// 单次调用的编码偏好覆盖：HEVC 优先只在本次解析生效。
#[tokio::test]
async fn resolve_with_pref_overrides_codec_order_for_one_call_only() {
    let r = resolver(StubApi::fixtures());
    let media = r
        .resolve_with_pref("BV1Mr1ezGEva", &hevc_pref())
        .await
        .unwrap();
    assert_eq!(media.identity.qn, 116);
    assert_eq!(media.identity.codecid, 12);
    assert!(media.files[0].codecs.starts_with("hvc1"));
    // 构造偏好仍是默认 AV1 序。
    assert_eq!(r.options().pref.codec_order, vec![13, 12, 7]);
}

#[tokio::test]
async fn page_param_selects_cid_and_title() {
    let api = StubApi::fixtures();
    let r = resolver(api);
    let media = r
        .resolve("https://www.bilibili.com/video/BV1Mr1ezGEva?p=2")
        .await
        .unwrap();
    assert_eq!(media.identity.cid, 44077418579);
    assert!(media.title.contains("P2 分镜版"));
    assert_eq!(media.duration, Some(120));
    // 取流转发的是第二分P 的 cid。
    let calls = r.api().calls();
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("playurl_video:") && c.contains(":44077418579:")),
        "calls={calls:?}"
    );

    // p 越界 -> Fatal。
    let api = StubApi::fixtures();
    let r = resolver(api);
    let e = r
        .resolve("https://www.bilibili.com/video/BV1Mr1ezGEva?p=9")
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Fatal);
}

#[tokio::test]
async fn hi_res_flac_audio_preferred() {
    let api = StubApi::fixtures()
        .with_view(VIEW_MUSIC)
        .with_video_play(PLAYURL_FLAC);
    let r = resolver(api);
    let media = r
        .resolve("https://www.bilibili.com/video/BV1gM4y1i7zj")
        .await
        .unwrap();
    assert_eq!(media.identity.qn, 120);
    assert_eq!(media.identity.codecid, 13);
    // Hi-Res：flac 节点有真实 30251 流。
    assert_eq!(media.identity.audio_id, 30251);
    let audio = &media.files[1];
    assert_eq!(audio.qn, 30251);
    assert_eq!(audio.codecs, "fLaC");
    assert!(audio.url.contains("a30251_flac"));
    assert_eq!(audio.backup_urls.len(), 1);
}

// ---------- 番剧通道 ----------

fn ep_media(media: &ResolvedMedia) {
    assert_eq!(media.identity.kind, MediaKind::Bangumi);
    assert_eq!(media.identity.bvid.as_deref(), Some("BV1KPDmY5ExB"));
    assert_eq!(media.identity.cid, 27108771611);
    assert_eq!(media.identity.ep_id, Some(1113720));
    assert_eq!(media.identity.season_id, Some(48831));
    // HDR(125) 仅 HEVC：自动最高选 125 + codecid 12。
    assert_eq!(media.identity.qn, 125);
    assert_eq!(media.identity.codecid, 12);
    assert_eq!(media.identity.audio_id, 30280);
    assert!(!media.is_drm);
    assert_eq!(media.owner, "哔哩哔哩番剧");
    assert_eq!(media.duration, Some(2400));
    assert_eq!(media.title, "英雄联盟：双城之战 第二季 - 1 欢迎来到新世界");
    let video = &media.files[0];
    assert_eq!(video.qn, 125);
    assert_eq!(video.codecid, 12);
    assert!(video.codecs.starts_with("hvc1.2.4.H150"));
    assert_eq!(video.deadline, Some(1796480981));
}

#[tokio::test]
async fn ep_link_resolves_bangumi_with_hdr_hevc() {
    let api = StubApi::fixtures();
    let r = resolver(api);
    let media = r
        .resolve("https://www.bilibili.com/bangumi/play/ep1113720")
        .await
        .unwrap();
    ep_media(&media);
    // 默认旧版路线 fnval=143312，ep/cid 正确转发。
    let calls = r.api().calls();
    assert!(
        calls
            .iter()
            .any(|c| c.contains("playurl_pgc:pgc-legacy:1113720:27108771611")),
        "calls={calls:?}"
    );
}

#[tokio::test]
async fn ss_link_resolves_first_episode() {
    let api = StubApi::fixtures();
    let r = resolver(api);
    let media = r
        .resolve("https://www.bilibili.com/bangumi/play/ss48831")
        .await
        .unwrap();
    ep_media(&media);
    assert!(r
        .api()
        .calls()
        .iter()
        .any(|c| c == "season:None:Some(48831)"));
}

#[tokio::test]
async fn md_link_goes_through_review_user() {
    let api = StubApi::fixtures();
    let r = resolver(api);
    let media = r
        .resolve("https://www.bilibili.com/bangumi/media/md24097891")
        .await
        .unwrap();
    ep_media(&media);
    let calls = r.api().calls();
    assert!(calls.iter().any(|c| c == "media_season:24097891"));
    assert!(calls.iter().any(|c| c == "season:None:Some(48831)"));
}

#[tokio::test]
async fn pgc_v2_route_is_forwarded() {
    let api = StubApi::fixtures().with_pgc_play(PLAYURL_V2);
    let r = Resolver::with_options(
        api,
        ResolveOptions {
            route: PgcRoute::V2,
            dm_seed: Some(42),
            ..Default::default()
        },
    );
    let media = r.resolve("ep1113720").await.unwrap();
    // v2 fixture：qn 80 有 HEVC/AVC，默认偏好先 HEVC(12)。
    assert_eq!(media.identity.kind, MediaKind::Bangumi);
    assert_eq!(media.identity.qn, 80);
    assert_eq!(media.identity.codecid, 12);
    let calls = r.api().calls();
    assert!(
        calls
            .iter()
            .any(|c| c.contains("playurl_pgc:pgc-v2:1113720")),
        "calls={calls:?}"
    );
}

// ---------- 短链 / 错误 / 守卫 ----------

#[tokio::test]
async fn short_link_expands_then_resolves() {
    let api = StubApi::fixtures();
    let r = resolver(api);
    let media = r.resolve("https://b23.tv/abc123").await.unwrap();
    assert_eq!(media.identity.bvid.as_deref(), Some("BV1Mr1ezGEva"));
    let calls = r.api().calls();
    assert!(calls.iter().any(|c| c == "expand:https://b23.tv/abc123"));
}

#[tokio::test]
async fn short_link_expansion_failure_is_fatal() {
    let api = StubApi::fixtures().with_expanded("https://example.com/not-bilibili");
    let r = resolver(api);
    let e = r.resolve("https://b23.tv/abc123").await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Fatal);
}

#[tokio::test]
async fn risk_code_maps_to_re_resolve() {
    let api = StubApi::fixtures().with_video_play(r#"{"code": -352, "message": "风控校验失败"}"#);
    let r = resolver(api);
    let e = r
        .resolve("https://www.bilibili.com/video/BV1Mr1ezGEva")
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::ReResolve);
    assert_eq!(e.code, -352);
}

#[tokio::test]
async fn drm_content_is_rejected() {
    let api = StubApi::fixtures().with_pgc_play(PLAYURL_DRM_PGC);
    let r = resolver(api);
    let e = r
        .resolve("https://www.bilibili.com/bangumi/play/ep1113720")
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Fatal);
    assert!(e.message.contains("DRM"));
    assert!(e.message.contains("拒绝下载"));
}

#[tokio::test]
async fn unknown_link_is_fatal_without_api_calls() {
    let api = StubApi::fixtures();
    let r = resolver(api);
    let e = r
        .resolve("https://example.com/some/page")
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Fatal);
    assert!(r.api().calls().is_empty());
}

// ---------- 元数据摘要 ----------

#[tokio::test]
async fn describe_returns_metadata_without_playurl() {
    let api = StubApi::fixtures();
    let r = resolver(api);
    let s = r
        .describe("https://www.bilibili.com/video/BV1Mr1ezGEva")
        .await
        .unwrap();
    assert_eq!(s.kind, MediaKind::Video);
    assert_eq!(s.owner, "端粒酶劫");
    assert!(s.title.contains("我乘着风飞过来"));
    // 不消耗 playurl 配额。
    assert!(r.api().calls().iter().all(|c| !c.starts_with("playurl")));
}
