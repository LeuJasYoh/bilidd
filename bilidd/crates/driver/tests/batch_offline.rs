//! driver 批量编排离线集成测试（M3-2）：脚本化 BiliApi/ListApi + 假 RangeTransport +
//! 实时探测桩 + 假合并器。
//!
//! 纪律：**不向B站发任何真实请求，也不需要 ffmpeg**。覆盖：
//! - resolve_list 六类目标透传 + 首页失败三分类上抛；
//! - 并发上限（记录型 API 桩断言同时在跑 ≤ concurrency）；
//! - 已完成跳过 / 批内去重 / 单项失败隔离 / Unsupported 不解析；
//! - 批量暂停（未启动项不再启动、resume 重跑续传 seed 生效）、批量取消；
//! - 命名模板渲染/净化/目录分层/未知占位符 Fatal/date 兜底；
//! - 批量进度事件聚合（总数/当前项/终态）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use contract::{Error, ErrorKind, Result, StreamPreference};
use driver::{
    BatchCallback, BatchEvent, BatchEventKind, BatchOptions, BatchOutcome, BatchStatus, Driver,
    DriverConfig, MuxSpec, MuxStrategy, ProbeStrategy, ProbedUrl,
};
use engine::{EngineConfig, RangeRequest, RangeResponse, RangeTransport};
use net::{ClientOptions, HttpClient};
use resolver::{
    BiliApi, BoxFuture, Dash, DashStream, ListApi, ListItem, ListItemKind, ListOptions, ListPage,
    MediaList, Owner, PageInfo, PlayurlInfo, ResolveOptions, Resolver, ViewInfo,
};
use session::{HttpReply, SessionHttp};
use store::TaskStore;
use tempfile::TempDir;

// ---------------- 脚本化 BiliApi ----------------

struct ApiInner {
    views: Mutex<HashMap<String, ViewInfo>>,
    playurls: Mutex<HashMap<String, PlayurlInfo>>,
    fail_views: Mutex<HashSet<String>>,
    view_calls: Mutex<HashMap<String, usize>>,
    playurl_calls: Mutex<HashMap<String, usize>>,
    active_views: AtomicUsize,
    max_active_views: AtomicUsize,
    view_delay: Mutex<Duration>,
}

#[derive(Clone)]
struct ScriptedApi(Arc<ApiInner>);

/// 单内容解析的 API 键：bvid 优先，其次 av 号（与 resolver 输入形态一致）。
fn api_key(bvid: Option<&str>, aid: Option<u64>) -> String {
    bvid.map(str::to_owned)
        .unwrap_or_else(|| format!("av{}", aid.unwrap_or(0)))
}

impl ScriptedApi {
    fn new() -> Self {
        Self(Arc::new(ApiInner {
            views: Mutex::new(HashMap::new()),
            playurls: Mutex::new(HashMap::new()),
            fail_views: Mutex::new(HashSet::new()),
            view_calls: Mutex::new(HashMap::new()),
            playurl_calls: Mutex::new(HashMap::new()),
            active_views: AtomicUsize::new(0),
            max_active_views: AtomicUsize::new(0),
            view_delay: Mutex::new(Duration::ZERO),
        }))
    }

    /// 登记一条投稿视频（view + playurl；不含媒体文件，文件由 transport 决定）。
    #[allow(clippy::too_many_arguments)]
    fn add_video(
        &self,
        bvid: &str,
        aid: u64,
        cid: u64,
        title: &str,
        owner: &str,
        video_url: &str,
        audio_url: &str,
    ) {
        let key = api_key(Some(bvid), Some(aid));
        self.0.views.lock().unwrap().insert(
            key.clone(),
            ViewInfo {
                bvid: Some(bvid.to_owned()),
                aid: Some(aid),
                title: Some(title.to_owned()),
                pic: None,
                duration: Some(60),
                pubdate: None,
                owner: Some(Owner {
                    mid: Some(1),
                    name: Some(owner.to_owned()),
                }),
                cid: Some(cid),
                pages: vec![PageInfo {
                    cid,
                    page: Some(1),
                    part: None,
                    duration: Some(60),
                }],
            },
        );
        self.0.playurls.lock().unwrap().insert(
            key,
            PlayurlInfo {
                quality: Some(80),
                timelength: Some(60_000),
                accept_quality: vec![80],
                accept_description: vec![],
                support_formats: vec![],
                dash: Some(Dash {
                    duration: Some(60),
                    video: vec![DashStream {
                        id: 80,
                        base_url: video_url.to_owned(),
                        backup_url: vec![],
                        bandwidth: Some(1_000_000),
                        codecs: "avc1.640033".to_owned(),
                        codecid: 7,
                        ..Default::default()
                    }],
                    audio: vec![DashStream {
                        id: 30280,
                        base_url: audio_url.to_owned(),
                        backup_url: vec![],
                        bandwidth: Some(128_000),
                        codecs: "mp4a.40.2".to_owned(),
                        codecid: 0,
                        ..Default::default()
                    }],
                    flac: None,
                    dolby: None,
                }),
                durl: vec![],
                is_drm: false,
                drm_tech_type: None,
                is_preview: false,
            },
        );
    }

    /// 登记一条双档画质投稿（qn=116 AV1 + qn=80 AVC），供选流偏好覆盖测试。
    ///
    /// 复用 add_video 的 view/playurl 骨架，再插入一条 116 档 AV1 流；
    /// 媒体文件由测试按返回的两条 URL 自行挂到 transport。
    #[allow(clippy::too_many_arguments)]
    fn add_multi_pref_video(
        &self,
        bvid: &str,
        aid: u64,
        cid: u64,
        title: &str,
        owner: &str,
        av1_url: &str,
        avc_url: &str,
        audio_url: &str,
    ) {
        self.add_video(bvid, aid, cid, title, owner, avc_url, audio_url);
        let key = api_key(Some(bvid), Some(aid));
        let mut playurls = self.0.playurls.lock().unwrap();
        let playurl = playurls.get_mut(&key).expect("add_video 刚插入 playurl");
        let dash = playurl.dash.as_mut().expect("add_video 带 dash");
        dash.video.insert(
            0,
            DashStream {
                id: 116,
                base_url: av1_url.to_owned(),
                backup_url: vec![],
                bandwidth: Some(2_000_000),
                codecs: "av01.0.09M.08".to_owned(),
                codecid: 13,
                ..Default::default()
            },
        );
        playurl.quality = Some(116);
        playurl.accept_quality = vec![116, 80];
    }

    fn fail_view(&self, key: &str) {
        self.0.fail_views.lock().unwrap().insert(key.to_owned());
    }

    fn set_view_delay(&self, delay: Duration) {
        *self.0.view_delay.lock().unwrap() = delay;
    }

    fn view_calls(&self, key: &str) -> usize {
        *self.0.view_calls.lock().unwrap().get(key).unwrap_or(&0)
    }

    fn total_view_calls(&self) -> usize {
        self.0.view_calls.lock().unwrap().values().sum()
    }

    fn max_active_views(&self) -> usize {
        self.0.max_active_views.load(Ordering::SeqCst)
    }
}

impl BiliApi for ScriptedApi {
    fn expand_short(&self, _url: String) -> BoxFuture<'_, Result<String>> {
        Box::pin(async { Err(Error::fatal(0, "测试桩不支持短链")) })
    }

    fn view(&self, bvid: Option<String>, aid: Option<u64>) -> BoxFuture<'_, Result<ViewInfo>> {
        let key = api_key(bvid.as_deref(), aid);
        Box::pin(async move {
            *self
                .0
                .view_calls
                .lock()
                .unwrap()
                .entry(key.clone())
                .or_insert(0) += 1;
            let active = self.0.active_views.fetch_add(1, Ordering::SeqCst) + 1;
            self.0.max_active_views.fetch_max(active, Ordering::SeqCst);
            let delay = *self.0.view_delay.lock().unwrap();
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let failed = self.0.fail_views.lock().unwrap().contains(&key);
            self.0.active_views.fetch_sub(1, Ordering::SeqCst);
            if failed {
                return Err(Error::fatal(404, format!("view 桩指定失败: {key}")));
            }
            self.0
                .views
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .ok_or_else(|| Error::fatal(404, format!("view 桩无数据: {key}")))
        })
    }

    fn season(
        &self,
        _ep_id: Option<u64>,
        _season_id: Option<u64>,
    ) -> BoxFuture<'_, Result<resolver::SeasonInfo>> {
        Box::pin(async {
            Err(Error::fatal(
                0,
                "测试桩不支持番剧 season（本组测试只验输入映射）",
            ))
        })
    }

    fn media_season(&self, _media_id: u64) -> BoxFuture<'_, Result<u64>> {
        Box::pin(async { Err(Error::fatal(0, "测试桩不支持 md")) })
    }

    fn playurl_video(
        &self,
        bvid: Option<String>,
        aid: Option<u64>,
        _cid: u64,
        _dm_seed: u64,
    ) -> BoxFuture<'_, Result<PlayurlInfo>> {
        let key = api_key(bvid.as_deref(), aid);
        Box::pin(async move {
            *self
                .0
                .playurl_calls
                .lock()
                .unwrap()
                .entry(key.clone())
                .or_insert(0) += 1;
            self.0
                .playurls
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .ok_or_else(|| Error::fatal(404, format!("playurl 桩无数据: {key}")))
        })
    }

    fn playurl_pgc(
        &self,
        _ep_id: u64,
        _cid: u64,
        _bvid: Option<String>,
        _route: resolver::PgcRoute,
    ) -> BoxFuture<'_, Result<PlayurlInfo>> {
        Box::pin(async { Err(Error::fatal(0, "测试桩不支持番剧取流")) })
    }
}

// ---------------- 脚本化 ListApi ----------------

#[derive(Default)]
struct ListStub {
    calls: Mutex<Vec<String>>,
    fav: Mutex<VecDeque<Result<ListPage>>>,
    season: Mutex<VecDeque<Result<ListPage>>>,
    series: Mutex<VecDeque<Result<ListPage>>>,
    space: Mutex<VecDeque<Result<ListPage>>>,
    toview: Mutex<VecDeque<Result<ListPage>>>,
    medialist: Mutex<VecDeque<Result<ListPage>>>,
}

impl ListStub {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn push_fav(&self, page: ListPage) {
        self.fav.lock().unwrap().push_back(Ok(page));
    }

    fn push_fav_err(&self, error: Error) {
        self.fav.lock().unwrap().push_back(Err(error));
    }

    fn push_season(&self, page: ListPage) {
        self.season.lock().unwrap().push_back(Ok(page));
    }

    fn push_series(&self, page: ListPage) {
        self.series.lock().unwrap().push_back(Ok(page));
    }

    fn push_space(&self, page: ListPage) {
        self.space.lock().unwrap().push_back(Ok(page));
    }

    fn push_toview(&self, page: ListPage) {
        self.toview.lock().unwrap().push_back(Ok(page));
    }

    fn push_medialist(&self, page: ListPage) {
        self.medialist.lock().unwrap().push_back(Ok(page));
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

fn take(queue: &Mutex<VecDeque<Result<ListPage>>>, label: &str) -> Result<ListPage> {
    queue
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| Err(Error::fatal(0, format!("{label} 桩队列为空"))))
}

impl ListApi for ListStub {
    fn fav_page(&self, media_id: u64, pn: u32) -> BoxFuture<'_, Result<ListPage>> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("fav:{media_id}:{pn}"));
        let page = take(&self.fav, "收藏夹");
        Box::pin(async move { page })
    }

    fn season_page(
        &self,
        mid: u64,
        season_id: u64,
        page_num: u32,
    ) -> BoxFuture<'_, Result<ListPage>> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("season:{mid}:{season_id}:{page_num}"));
        let page = take(&self.season, "合集");
        Box::pin(async move { page })
    }

    fn series_page(&self, mid: u64, series_id: u64, pn: u32) -> BoxFuture<'_, Result<ListPage>> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("series:{mid}:{series_id}:{pn}"));
        let page = take(&self.series, "系列");
        Box::pin(async move { page })
    }

    fn space_page(
        &self,
        mid: u64,
        _keyword: Option<String>,
        pn: u32,
        _dm_seed: u64,
    ) -> BoxFuture<'_, Result<ListPage>> {
        self.calls.lock().unwrap().push(format!("space:{mid}:{pn}"));
        let page = take(&self.space, "空间");
        Box::pin(async move { page })
    }

    fn toview_page(&self) -> BoxFuture<'_, Result<ListPage>> {
        self.calls.lock().unwrap().push("toview".to_owned());
        let page = take(&self.toview, "稍后再看");
        Box::pin(async move { page })
    }

    fn medialist_page(&self, biz_id: u64, cursor: Option<u64>) -> BoxFuture<'_, Result<ListPage>> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("medialist:{biz_id}:{cursor:?}"));
        let page = take(&self.medialist, "播放列表");
        Box::pin(async move { page })
    }
}

// ---------------- 假 Range 传输 ----------------

#[derive(Default)]
struct FakeTransport {
    files: Mutex<HashMap<String, Vec<u8>>>,
    fail_substrings: Mutex<Vec<String>>,
    log: Mutex<Vec<RangeRequest>>,
}

impl FakeTransport {
    fn add_file(&self, url: &str, body: Vec<u8>) {
        self.files.lock().unwrap().insert(url.to_owned(), body);
    }

    fn fail_substrings(&self, substrings: &[&str]) {
        self.fail_substrings
            .lock()
            .unwrap()
            .extend(substrings.iter().map(|text| (*text).to_owned()));
    }

    fn count_for(&self, url: &str) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.url == url)
            .count()
    }

    fn total_requests(&self) -> usize {
        self.log.lock().unwrap().len()
    }

    fn size_of(&self, url: &str) -> Option<u64> {
        self.files
            .lock()
            .unwrap()
            .get(url)
            .map(|body| body.len() as u64)
    }
}

impl RangeTransport for FakeTransport {
    fn fetch_range<'a>(
        &'a self,
        request: &'a RangeRequest,
    ) -> BoxFuture<'a, Result<RangeResponse>> {
        Box::pin(async move {
            self.log.lock().unwrap().push(request.clone());
            let failed = self
                .fail_substrings
                .lock()
                .unwrap()
                .iter()
                .any(|needle| request.url.contains(needle.as_str()));
            if failed {
                return Err(Error::re_resolve(
                    403,
                    format!("URL 已失效: {}", request.url),
                ));
            }
            let data = self
                .files
                .lock()
                .unwrap()
                .get(&request.url)
                .cloned()
                .ok_or_else(|| Error::fatal(404, format!("未知 URL: {}", request.url)))?;
            let len = data.len() as u64;
            let start = request.start.min(len);
            let end = (request.end + 1).min(len);
            let body = if start < end {
                data[start as usize..end as usize].to_vec()
            } else {
                Vec::new()
            };
            Ok(RangeResponse {
                status: 206,
                content_range: Some(engine::ContentRange {
                    start: Some(request.start),
                    end: Some(request.end),
                    total: Some(len),
                }),
                content_length: Some(body.len() as u64),
                body,
            })
        })
    }
}

// ---------------- 实时探测桩（读 transport 文件表） ----------------

struct LiveProbe {
    transport: Arc<FakeTransport>,
}

impl ProbeStrategy for LiveProbe {
    fn choose<'a>(&'a self, urls: &'a [String]) -> BoxFuture<'a, Result<ProbedUrl>> {
        Box::pin(async move {
            for url in urls {
                if let Some(size) = self.transport.size_of(url) {
                    return Ok(ProbedUrl {
                        url: url.clone(),
                        size,
                    });
                }
            }
            Err(Error::re_resolve(0, "全部候选 URL 探测失败"))
        })
    }
}

// ---------------- 假合并器 ----------------

struct FakeMuxer {
    created: Mutex<Vec<MuxSpec>>,
    fail_substrings: Mutex<Vec<String>>,
}

impl FakeMuxer {
    fn new() -> Self {
        Self {
            created: Mutex::new(Vec::new()),
            fail_substrings: Mutex::new(Vec::new()),
        }
    }

    fn specs(&self) -> Vec<MuxSpec> {
        self.created.lock().unwrap().clone()
    }

    fn fail_substrings(&self, substrings: &[&str]) {
        self.fail_substrings
            .lock()
            .unwrap()
            .extend(substrings.iter().map(|text| (*text).to_owned()));
    }
}

impl MuxStrategy for FakeMuxer {
    fn merge(&self, spec: &MuxSpec, on_progress: &mut dyn FnMut(u32)) -> Result<PathBuf> {
        self.created.lock().unwrap().push(spec.clone());
        let failed = self
            .fail_substrings
            .lock()
            .unwrap()
            .iter()
            .any(|needle| spec.final_stem.contains(needle.as_str()));
        if failed {
            return Err(Error::fatal(
                0,
                format!("合并桩指定失败: {}", spec.final_stem),
            ));
        }
        for percent in [10u32, 55, 99] {
            on_progress(percent);
        }
        let path = spec
            .dir
            .join(format!("{}.{}", spec.final_stem, spec.out_ext));
        std::fs::write(&path, b"merged")
            .map_err(|e| Error::fatal(0, format!("写合并产物失败: {e}")))?;
        Ok(path)
    }
}

// ---------------- 脚本化 SessionHttp（批量测试不触登录链） ----------------

struct ScriptedSession;

impl SessionHttp for ScriptedSession {
    fn get<'a>(
        &'a self,
        _url: &'a str,
        _params: &'a [(String, String)],
    ) -> session::BoxFuture<'a, Result<HttpReply>> {
        Box::pin(async { Err(Error::fatal(0, "批量测试不发 session 请求")) })
    }

    fn post_form<'a>(
        &'a self,
        _url: &'a str,
        _form: &'a [(String, String)],
    ) -> session::BoxFuture<'a, Result<HttpReply>> {
        Box::pin(async { Err(Error::fatal(0, "批量测试不发 session 请求")) })
    }

    fn install_cookie(&self, _cookie: &net::CookieEntry) {}

    fn cookie_snapshot(&self) -> Vec<net::CookieEntry> {
        Vec::new()
    }
}

// ---------------- 测试夹具 ----------------

struct Harness {
    _temp: TempDir,
    out_dir: PathBuf,
    driver: Driver<ScriptedApi>,
    api: ScriptedApi,
    list_api: Arc<ListStub>,
    transport: Arc<FakeTransport>,
    muxer: Arc<FakeMuxer>,
}

/// 默认夹具（DriverConfig.pref 与 Resolver 构造偏好都取默认）。
fn harness() -> Harness {
    harness_with_pref(StreamPreference::default())
}

/// 同 harness，但 DriverConfig.pref（及 Resolver 构造偏好）用传入值：
/// 供「batch 未给 pref 时沿用 config.pref」的回归测试使用。
fn harness_with_pref(pref: StreamPreference) -> Harness {
    let temp = TempDir::new().unwrap();
    let data_dir = temp.path().join("data");
    let mut config = DriverConfig::with_data_dir(&data_dir);
    config.engine = EngineConfig::for_test();
    // 批量失败隔离测试要快速失败：不重试重新取流。
    config.max_re_resolve = 0;
    config.pref = pref;
    let out_dir = data_dir.join("out");

    let api = ScriptedApi::new();
    let resolver = Resolver::with_options(
        api.clone(),
        ResolveOptions {
            pref: config.pref.clone(),
            ..Default::default()
        },
    );
    let http = HttpClient::new(ClientOptions::default()).unwrap();
    let store = TaskStore::open(&config.task_db_path).unwrap();
    let transport = Arc::new(FakeTransport::default());
    let probe: Arc<dyn ProbeStrategy> = Arc::new(LiveProbe {
        transport: transport.clone(),
    });
    let muxer = Arc::new(FakeMuxer::new());
    let session_http: Arc<dyn SessionHttp> = Arc::new(ScriptedSession);
    let list_api = ListStub::new();
    let driver = Driver::with_parts(
        config.clone(),
        http,
        session_http,
        store,
        resolver,
        transport.clone(),
        probe,
        muxer.clone(),
    )
    .with_list_api(list_api.clone())
    .with_list_options(ListOptions::no_throttle());
    Harness {
        _temp: temp,
        out_dir,
        driver,
        api,
        list_api,
        transport,
        muxer,
    }
}

impl Harness {
    /// 登记一条可完整下载的投稿视频（view + playurl + 媒体文件）。
    #[allow(clippy::too_many_arguments)]
    fn add_video(&self, bvid: &str, aid: u64, cid: u64, title: &str, owner: &str) {
        let video_url = video_url(bvid);
        let audio_url = audio_url(bvid);
        self.api
            .add_video(bvid, aid, cid, title, owner, &video_url, &audio_url);
        self.transport.add_file(&video_url, vec![b'V'; 4096]);
        self.transport.add_file(&audio_url, vec![b'A'; 2048]);
    }

    /// 只登记元数据、不加媒体文件：下载会在 CDN 探测阶段失败（可预测的单项失败）。
    fn add_video_without_files(&self, bvid: &str, aid: u64, cid: u64, title: &str, owner: &str) {
        self.api.add_video(
            bvid,
            aid,
            cid,
            title,
            owner,
            &video_url(bvid),
            &audio_url(bvid),
        );
    }

    /// 登记一条双档画质视频（qn=116 AV1 / qn=80 AVC）并挂好两条视频流媒体文件。
    ///
    /// 返回 (AV1 URL, AVC URL)，供断言本次实际选了哪一档。
    #[allow(clippy::too_many_arguments)]
    fn add_multi_pref_video(
        &self,
        bvid: &str,
        aid: u64,
        cid: u64,
        title: &str,
        owner: &str,
    ) -> (String, String) {
        let av1_url = format!("https://cdn.test/{bvid}/v116_av1.m4s");
        let avc_url = format!("https://cdn.test/{bvid}/v80_avc.m4s");
        self.api.add_multi_pref_video(
            bvid,
            aid,
            cid,
            title,
            owner,
            &av1_url,
            &avc_url,
            &audio_url(bvid),
        );
        self.transport.add_file(&av1_url, vec![b'V'; 4096]);
        self.transport.add_file(&avc_url, vec![b'V'; 4096]);
        self.transport.add_file(&audio_url(bvid), vec![b'A'; 2048]);
        (av1_url, avc_url)
    }

    fn out(&self) -> Option<&Path> {
        Some(self.out_dir.as_path())
    }
}

fn video_url(bvid: &str) -> String {
    format!("https://cdn.test/{bvid}/video.m4s")
}

fn audio_url(bvid: &str) -> String {
    format!("https://cdn.test/{bvid}/audio.m4s")
}

// ---------------- 数据构造 ----------------

fn video_item(bvid: &str, title: &str, owner: &str, pubdate: Option<u64>) -> ListItem {
    ListItem {
        kind: ListItemKind::Video,
        bvid: Some(bvid.to_owned()),
        aid: Some(1),
        ep_id: None,
        season_id: None,
        page: None,
        title: title.to_owned(),
        owner: owner.to_owned(),
        duration: Some(60),
        pubdate,
        unsupported_reason: None,
    }
}

fn bangumi_item(ep_id: Option<u64>, season_id: Option<u64>, title: &str) -> ListItem {
    ListItem {
        kind: ListItemKind::Bangumi,
        bvid: None,
        aid: None,
        ep_id,
        season_id,
        page: None,
        title: title.to_owned(),
        owner: String::new(),
        duration: Some(1440),
        pubdate: None,
        unsupported_reason: None,
    }
}

fn unsupported_item(title: &str, reason: &str) -> ListItem {
    ListItem {
        kind: ListItemKind::Unsupported,
        bvid: None,
        aid: None,
        ep_id: None,
        season_id: None,
        page: None,
        title: title.to_owned(),
        owner: String::new(),
        duration: None,
        pubdate: None,
        unsupported_reason: Some(reason.to_owned()),
    }
}

fn page(items: Vec<ListItem>) -> ListPage {
    ListPage {
        title: None,
        items,
        total: Some(1),
        has_more: Some(false),
        next_cursor: None,
        page_size: None,
    }
}

fn page_with_title(title: &str, items: Vec<ListItem>) -> ListPage {
    ListPage {
        title: Some(title.to_owned()),
        ..page(items)
    }
}

fn media_list(title: Option<&str>, items: Vec<ListItem>) -> MediaList {
    MediaList {
        title: title.map(str::to_owned),
        total: Some(items.len() as u64),
        items,
        warnings: Vec::new(),
    }
}

fn collect_events() -> (Arc<Mutex<Vec<BatchEvent>>>, BatchCallback) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let sink = log.clone();
    let callback: BatchCallback = Arc::new(move |event: &BatchEvent| {
        sink.lock().unwrap().push(event.clone());
    });
    (log, callback)
}

// ---------------- resolve_list ----------------

/// 六类列表目标：分类 -> 对应 ListApi 端点 -> MediaList 透传。
#[tokio::test]
async fn resolve_list_passes_six_target_kinds() {
    let h = harness();
    h.list_api.push_fav(page_with_title(
        "收藏夹A",
        vec![video_item("BVfav", "收藏条目", "UP", None)],
    ));
    h.list_api.push_season(page_with_title(
        "合集B",
        vec![video_item("BVseason", "合集条目", "", None)],
    ));
    h.list_api.push_series(page_with_title(
        "系列C",
        vec![video_item("BVseries", "系列条目", "", None)],
    ));
    h.list_api.push_space(page_with_title(
        "空间D",
        vec![video_item("BVspace", "空间条目", "UP", None)],
    ));
    h.list_api
        .push_toview(page(vec![video_item("BVtoview", "稍后条目", "UP", None)]));
    h.list_api
        .push_medialist(page(vec![video_item("BVml", "播放列表条目", "UP", None)]));

    let fav = h
        .driver
        .resolve_list("space.bilibili.com/123/favlist?fid=456")
        .await
        .unwrap();
    assert_eq!(fav.title.as_deref(), Some("收藏夹A"));
    assert_eq!(fav.items[0].bvid.as_deref(), Some("BVfav"));

    let season = h
        .driver
        .resolve_list("space.bilibili.com/123/lists/789")
        .await
        .unwrap();
    assert_eq!(season.title.as_deref(), Some("合集B"));

    let series = h
        .driver
        .resolve_list("space.bilibili.com/123/lists/790?type=series")
        .await
        .unwrap();
    assert_eq!(series.title.as_deref(), Some("系列C"));

    let space = h
        .driver
        .resolve_list("space.bilibili.com/123/video")
        .await
        .unwrap();
    assert_eq!(space.title.as_deref(), Some("空间D"));

    let toview = h
        .driver
        .resolve_list("www.bilibili.com/watchlater")
        .await
        .unwrap();
    // 稍后再看固定展示名，条目透传。
    assert_eq!(toview.title.as_deref(), Some("稍后再看"));
    assert_eq!(toview.items[0].bvid.as_deref(), Some("BVtoview"));

    let medialist = h
        .driver
        .resolve_list("www.bilibili.com/list/ml555")
        .await
        .unwrap();
    assert_eq!(medialist.items[0].bvid.as_deref(), Some("BVml"));

    assert_eq!(
        h.list_api.calls(),
        vec![
            "fav:456:1",
            "season:123:789:1",
            "series:123:790:1",
            "space:123:1",
            "toview",
            "medialist:555:None",
        ]
    );
}

/// 首页失败原样上抛（contract 三分类不被批量层改写）。
#[tokio::test]
async fn resolve_list_first_page_failure_propagates_classification() {
    for kind in [
        ErrorKind::Fatal,
        ErrorKind::ReResolve,
        ErrorKind::RetryBlock,
    ] {
        let h = harness();
        h.list_api
            .push_fav_err(Error::new(kind, 401, "首页失败（脚本化）"));
        let error = h.driver.resolve_list("fav123").await.unwrap_err();
        assert_eq!(error.kind, kind);
        assert_eq!(h.list_api.calls(), vec!["fav:123:1"]);
    }
}

// ---------------- download_many：并发 / 跳过 / 隔离 / 去重 / 不支持 ----------------

#[tokio::test]
async fn download_many_runs_concurrently_up_to_option() {
    let h = harness();
    let mut items = Vec::new();
    for index in 0..5u64 {
        let bvid = format!("BV1cc411c7m{index}");
        h.add_video(&bvid, index + 1, 100 + index, &format!("并发{index}"), "UP");
        items.push(video_item(&bvid, &format!("并发{index}"), "UP", None));
    }
    h.api.set_view_delay(Duration::from_millis(20));
    let list = media_list(None, items);
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_concurrency(2),
            None,
        )
        .await
        .unwrap();
    assert_eq!(report.status, BatchStatus::Completed);
    assert_eq!(report.succeeded, 5);
    assert_eq!(report.failed, 0);
    let max_active = h.api.max_active_views();
    assert!(
        max_active <= 2,
        "同时在跑的解析必须 ≤ 并发，实际 {max_active}"
    );
    assert_eq!(max_active, 2, "并发 2 应真的并行两路，实际 {max_active}");
    assert_eq!(h.muxer.specs().len(), 5);
}

#[tokio::test]
async fn download_many_clamps_concurrency_to_three() {
    let h = harness();
    let mut items = Vec::new();
    for index in 0..5u64 {
        let bvid = format!("BV1cl411c7m{index}");
        h.add_video(&bvid, index + 1, 200 + index, &format!("夹{index}"), "UP");
        items.push(video_item(&bvid, &format!("夹{index}"), "UP", None));
    }
    h.api.set_view_delay(Duration::from_millis(20));
    let list = media_list(None, items);
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_concurrency(10),
            None,
        )
        .await
        .unwrap();
    assert_eq!(report.succeeded, 5);
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("夹到 3")),
        "warnings: {:?}",
        report.warnings
    );
    let max_active = h.api.max_active_views();
    assert!(max_active <= 3, "并发上限必须夹到 3，实际 {max_active}");
    assert_eq!(max_active, 3);
}

// ---------------- 选流偏好覆盖（BatchOptions.pref） ----------------

/// 批量给了 pref：逐项都按该偏好解析（qn=80 覆盖自动最高 116），且实际下载的
/// 是 80 档 URL，116 档一次都没碰。
#[tokio::test]
async fn download_many_pref_override_applies_to_each_item() {
    let h = harness();
    let (av1_a, avc_a) = h.add_multi_pref_video("BV1pa411c7m1", 1, 11, "甲", "UP");
    let (av1_b, avc_b) = h.add_multi_pref_video("BV1pb411c7m2", 2, 22, "乙", "UP");
    let list = media_list(
        None,
        vec![
            video_item("BV1pa411c7m1", "甲", "UP", None),
            video_item("BV1pb411c7m2", "乙", "UP", None),
        ],
    );
    let options = BatchOptions::default()
        .with_name_template("{title}-{qn}")
        .with_preference(StreamPreference {
            qn: Some(80),
            ..Default::default()
        });
    let report = h
        .driver
        .download_many(&list, h.out(), options, None)
        .await
        .unwrap();
    assert_eq!(report.status, BatchStatus::Completed);
    assert_eq!(report.succeeded, 2);
    for item in &report.items {
        match &item.outcome {
            BatchOutcome::Completed { path } => {
                let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
                assert!(stem.ends_with("-80"), "应按 qn=80 渲染主干，实际 {stem}");
            }
            other => panic!("期望完成，实际 {}", other.tag()),
        }
    }
    assert!(h.transport.count_for(&avc_a) > 0);
    assert!(h.transport.count_for(&avc_b) > 0);
    assert_eq!(h.transport.count_for(&av1_a), 0, "不应下载 AV1 116 档");
    assert_eq!(h.transport.count_for(&av1_b), 0, "不应下载 AV1 116 档");
}

/// pref=None 回归：沿用 DriverConfig.pref（本夹具 config 手选 qn=80）。
#[tokio::test]
async fn download_many_without_pref_keeps_config_preference() {
    let h = harness_with_pref(StreamPreference {
        qn: Some(80),
        ..Default::default()
    });
    let (av1, avc) = h.add_multi_pref_video("BV1pc411c7m3", 3, 33, "丙", "UP");
    let list = media_list(None, vec![video_item("BV1pc411c7m3", "丙", "UP", None)]);
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_name_template("{title}-{qn}"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(report.succeeded, 1);
    let path = report.completed_paths().next().expect("应交付一条");
    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
    assert!(
        stem.ends_with("-80"),
        "应沿用 config.pref 的 qn=80，实际 {stem}"
    );
    assert!(h.transport.count_for(&avc) > 0);
    assert_eq!(h.transport.count_for(&av1), 0);
}

/// 显式 pref 覆盖优先于 DriverConfig.pref（config qn=80，批量给 qn=116）。
#[tokio::test]
async fn download_many_pref_override_beats_config_preference() {
    let h = harness_with_pref(StreamPreference {
        qn: Some(80),
        ..Default::default()
    });
    let (av1, avc) = h.add_multi_pref_video("BV1pd411c7m4", 4, 44, "丁", "UP");
    let list = media_list(None, vec![video_item("BV1pd411c7m4", "丁", "UP", None)]);
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default()
                .with_name_template("{title}-{qn}")
                .with_preference(StreamPreference {
                    qn: Some(116),
                    ..Default::default()
                }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(report.succeeded, 1);
    let path = report.completed_paths().next().expect("应交付一条");
    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
    assert!(stem.ends_with("-116"), "显式覆盖应取 qn=116，实际 {stem}");
    assert!(h.transport.count_for(&av1) > 0);
    assert_eq!(h.transport.count_for(&avc), 0);
}

#[tokio::test]
async fn rerun_skips_completed_tasks_without_redownload() {
    let h = harness();
    h.add_video("BV1do411c7m1", 1, 11, "完成", "UP");
    h.add_video("BV1ne411c7m2", 2, 22, "新", "UP");
    let list = media_list(
        None,
        vec![
            video_item("BV1do411c7m1", "完成", "UP", None),
            video_item("BV1ne411c7m2", "新", "UP", None),
        ],
    );
    let options = BatchOptions::default().with_concurrency(1);
    let first = h
        .driver
        .download_many(&list, h.out(), options.clone(), None)
        .await
        .unwrap();
    assert_eq!(first.status, BatchStatus::Completed);
    assert_eq!(first.succeeded, 2);

    let requests_before = h.transport.total_requests();
    let second = h
        .driver
        .download_many(&list, h.out(), options, None)
        .await
        .unwrap();
    assert_eq!(second.status, BatchStatus::Completed);
    assert_eq!(second.succeeded, 0);
    assert_eq!(second.skipped, 2);
    assert_eq!(second.finished(), 2);
    for item in &second.items {
        match &item.outcome {
            BatchOutcome::Skipped { reason } => assert!(reason.contains("已完成")),
            other => panic!("期望 Skipped，实际 {}", other.tag()),
        }
        assert!(item.task_id.is_some(), "跳过项也应带任务 id");
    }
    assert_eq!(
        h.transport.total_requests(),
        requests_before,
        "已完成任务不应重下"
    );

    // skip_completed=false：按单任务 download 语义 recreate 重下（不是跳过）。
    let requests_before = h.transport.total_requests();
    let redownload = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default()
                .with_concurrency(1)
                .with_skip_completed(false),
            None,
        )
        .await
        .unwrap();
    assert_eq!(redownload.status, BatchStatus::Completed);
    assert_eq!(redownload.succeeded, 2);
    assert_eq!(redownload.skipped, 0);
    assert!(
        h.transport.total_requests() > requests_before,
        "关闭跳过开关后应真正重下"
    );
}

#[tokio::test]
async fn pre_existing_completed_task_is_skipped() {
    let h = harness();
    h.add_video("BV1pd411c7m1", 1, 11, "预置完成", "UP");
    h.add_video("BV1pd411c7m2", 2, 22, "新任务", "UP");
    // 先用单任务管线把第一项下载完成（模拟任务库里已有的历史完成记录）。
    let media = h.driver.resolve("BV1pd411c7m1").await.unwrap();
    let path = h.driver.download(&media, h.out(), None).await.unwrap();
    assert!(path.is_file());

    let list = media_list(
        None,
        vec![
            video_item("BV1pd411c7m1", "预置完成", "UP", None),
            video_item("BV1pd411c7m2", "新任务", "UP", None),
        ],
    );
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_concurrency(1),
            None,
        )
        .await
        .unwrap();
    assert_eq!(report.status, BatchStatus::Completed);
    assert_eq!(report.skipped, 1);
    assert_eq!(report.succeeded, 1);
    match &report.items[0].outcome {
        BatchOutcome::Skipped { reason } => assert!(reason.contains("已完成")),
        other => panic!("期望 Skipped，实际 {}", other.tag()),
    }
    // 第一项媒体只被单任务下载过一次，批量没有重下。
    assert_eq!(h.transport.count_for(&video_url("BV1pd411c7m1")), 1);
}

#[tokio::test]
async fn single_item_failures_are_isolated_and_reported() {
    let h = harness();
    h.add_video("BV1ok411c7m1", 1, 11, "好一", "UP");
    h.add_video("BV1ok411c7m2", 2, 22, "好二", "UP");
    // 失败形态一：view 接口失败（解析阶段）。
    h.add_video("BV1vf411c7m1", 3, 33, "坏解析", "UP");
    h.api.fail_view(&api_key(Some("BV1vf411c7m1"), Some(3)));
    // 失败形态二：元数据全有、但没有媒体文件 -> CDN 探测失败。
    h.add_video_without_files("BV1nf411c7m1", 4, 44, "坏探测", "UP");
    // 失败形态三：媒体 Range 请求失败（探测成功、下载失败）。
    h.add_video("BV1br411c7m1", 5, 55, "坏下载", "UP");
    // 失败形态四：合并失败（下载完成、交付失败）。
    h.add_video("BV1mx411c7m1", 6, 66, "坏合并", "UP");
    h.transport.fail_substrings(&["BV1br411c7m1"]);
    h.muxer.fail_substrings(&["坏合并"]);
    let list = MediaList {
        warnings: vec!["列表解析警告".to_owned()],
        ..media_list(
            None,
            vec![
                video_item("BV1ok411c7m1", "好一", "UP", None),
                video_item("BV1vf411c7m1", "坏解析", "UP", None),
                video_item("BV1nf411c7m1", "坏探测", "UP", None),
                video_item("BV1br411c7m1", "坏下载", "UP", None),
                video_item("BV1mx411c7m1", "坏合并", "UP", None),
                video_item("BV1ok411c7m2", "好二", "UP", None),
            ],
        )
    };
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_concurrency(1),
            None,
        )
        .await
        .unwrap();

    assert_eq!(report.status, BatchStatus::PartiallyFailed);
    assert_eq!(report.succeeded, 2);
    assert_eq!(report.failed, 4);
    assert_eq!(report.items.len(), 6);
    assert!(matches!(
        report.items[0].outcome,
        BatchOutcome::Completed { .. }
    ));
    for (index, item) in report.items.iter().enumerate().take(5).skip(1) {
        assert!(
            matches!(item.outcome, BatchOutcome::Failed { .. }),
            "第 {index} 项应失败，实际 {}",
            item.outcome.tag()
        );
    }
    assert!(matches!(
        report.items[5].outcome,
        BatchOutcome::Completed { .. }
    ));
    // 失败原因原样保留（不吞成一句"失败"）。
    let error = report.items[1].outcome.error().unwrap();
    assert!(
        error.message.contains("BV1vf411c7m1"),
        "消息: {}",
        error.message
    );
    // 列表 warnings 透传。
    assert!(report
        .warnings
        .iter()
        .any(|warning| warning.contains("列表解析警告")));
    // 成功的两项确实落盘。
    for path in report.completed_paths() {
        assert!(path.is_file(), "交付文件应存在: {}", path.display());
    }
}

#[tokio::test]
async fn bangumi_entries_map_to_ep_and_ss_inputs() {
    let h = harness();
    let list = media_list(
        None,
        vec![
            bangumi_item(Some(1113720), None, "番剧单集"),
            bangumi_item(None, Some(48831), "番剧整季"),
        ],
    );
    let report = h
        .driver
        .download_many(&list, h.out(), BatchOptions::default(), None)
        .await
        .unwrap();
    assert_eq!(report.items[0].item.input.as_deref(), Some("ep1113720"));
    assert_eq!(report.items[1].item.input.as_deref(), Some("ss48831"));
    // 桩不支持番剧 season：两项都失败，但输入映射已按设计走 ep/ss。
    assert_eq!(report.failed, 2);
    assert_eq!(report.status, BatchStatus::PartiallyFailed);
}

#[tokio::test]
async fn unsupported_entries_are_reported_without_resolve() {
    let h = harness();
    h.add_video("BV1ok411c7m3", 1, 11, "好", "UP");
    let list = media_list(
        Some("列表"),
        vec![
            unsupported_item("占位条目", "合集占位条目"),
            video_item("BV1ok411c7m3", "好", "UP", None),
        ],
    );
    let report = h
        .driver
        .download_many(&list, h.out(), BatchOptions::default(), None)
        .await
        .unwrap();
    assert_eq!(report.status, BatchStatus::Completed);
    assert_eq!(report.unsupported, 1);
    assert_eq!(report.succeeded, 1);
    match &report.items[0].outcome {
        BatchOutcome::Unsupported { reason } => assert_eq!(reason, "合集占位条目"),
        other => panic!("期望 Unsupported，实际 {}", other.tag()),
    }
    assert!(report.items[0].item.input.is_none());
    assert_eq!(h.api.total_view_calls(), 1, "Unsupported 条目不应发起解析");
}

#[tokio::test]
async fn duplicate_entries_in_batch_are_skipped_once() {
    let h = harness();
    h.add_video("BV1du411c7m1", 1, 11, "去重", "UP");
    let list = media_list(
        None,
        vec![
            video_item("BV1du411c7m1", "第一次出现", "UP", None),
            video_item("BV1du411c7m1", "第二次出现", "UP", None),
        ],
    );
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_concurrency(1),
            None,
        )
        .await
        .unwrap();
    assert_eq!(report.status, BatchStatus::Completed);
    assert_eq!(report.succeeded, 1);
    assert_eq!(report.skipped, 1);
    match &report.items[1].outcome {
        BatchOutcome::Skipped { reason } => assert!(reason.contains("批内重复")),
        other => panic!("期望 Skipped，实际 {}", other.tag()),
    }
    assert_eq!(h.api.view_calls("BV1du411c7m1"), 1);
    assert_eq!(h.muxer.specs().len(), 1);
}

// ---------------- 批量暂停 / 取消 ----------------

#[tokio::test]
async fn batch_pause_stops_new_items_and_resume_continues_with_seed() {
    let h = harness();
    for index in 0..3u64 {
        let bvid = format!("BV1pa411c7m{index}");
        h.add_video(&bvid, index + 1, 300 + index, &format!("暂停{index}"), "UP");
    }
    let list = media_list(
        None,
        vec![
            video_item("BV1pa411c7m0", "暂停0", "UP", None),
            video_item("BV1pa411c7m1", "暂停1", "UP", None),
            video_item("BV1pa411c7m2", "暂停2", "UP", None),
        ],
    );
    let control = h.driver.control().clone();
    let paused_once = Arc::new(AtomicBool::new(false));
    let log = Arc::new(Mutex::new(Vec::new()));
    let log_sink = log.clone();
    let pause_once = paused_once.clone();
    let callback: BatchCallback = Arc::new(move |event: &BatchEvent| {
        log_sink.lock().unwrap().push(event.clone());
        if let BatchEventKind::ItemProgress { item, event } = &event.kind {
            if item.index == 0
                && event.downloaded_bytes >= 4096
                && !pause_once.swap(true, Ordering::SeqCst)
            {
                control.pause();
            }
        }
    });
    let options = BatchOptions::default().with_concurrency(1);
    let first = h
        .driver
        .download_many(&list, h.out(), options.clone(), Some(callback))
        .await
        .unwrap();

    assert_eq!(first.status, BatchStatus::Paused);
    assert_eq!(first.succeeded, 0);
    assert_eq!(first.paused, 3, "在跑项与未启动项都记暂停");
    assert_eq!(first.failed, 0);
    // 未启动项不再发起解析（只有第 0 项 view 了一次）。
    assert_eq!(h.api.total_view_calls(), 1, "暂停后未启动项不应发起解析");
    // 视频轨已下完、音频轨未开始（与单任务暂停测试同款语义）。
    assert_eq!(h.transport.count_for(&video_url("BV1pa411c7m0")), 1);
    assert_eq!(h.transport.count_for(&audio_url("BV1pa411c7m0")), 0);

    let events = log.lock().unwrap().clone();
    let started = events
        .iter()
        .filter(|event| matches!(event.kind, BatchEventKind::ItemStarted { .. }))
        .count();
    let finished = events
        .iter()
        .filter(|event| matches!(event.kind, BatchEventKind::ItemFinished { .. }))
        .count();
    assert_eq!(started, 1, "暂停后只启动过第一项");
    assert_eq!(finished, 3, "三项都应以暂停终态收尾");
    let summary = events.last().unwrap();
    assert!(matches!(summary.kind, BatchEventKind::Summary));
    assert_eq!(summary.paused, 3);

    // 恢复后重跑：暂停项续传（seed），其余正常完成。
    h.driver.control().resume();
    let second = h
        .driver
        .download_many(&list, h.out(), options, None)
        .await
        .unwrap();
    assert_eq!(second.status, BatchStatus::Completed);
    assert_eq!(second.succeeded, 3);
    assert_eq!(
        h.transport.count_for(&video_url("BV1pa411c7m0")),
        1,
        "续传不应重下已完成的视频轨"
    );
    assert!(
        h.transport.count_for(&audio_url("BV1pa411c7m0")) >= 1,
        "音频轨应补下"
    );
    // 第三轮：全部已完成 -> 全部跳过，不再发媒体请求。
    let requests_before = h.transport.total_requests();
    let third = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_concurrency(1),
            None,
        )
        .await
        .unwrap();
    assert_eq!(third.status, BatchStatus::Completed);
    assert_eq!(third.skipped, 3);
    assert_eq!(third.succeeded, 0);
    assert_eq!(
        h.transport.total_requests(),
        requests_before,
        "已完成任务不应重下"
    );
}

#[tokio::test]
async fn batch_cancel_marks_running_and_pending_as_cancelled() {
    let h = harness();
    for index in 0..3u64 {
        let bvid = format!("BV1ca411c7m{index}");
        h.add_video(&bvid, index + 1, 400 + index, &format!("取消{index}"), "UP");
    }
    let list = media_list(
        None,
        vec![
            video_item("BV1ca411c7m0", "取消0", "UP", None),
            video_item("BV1ca411c7m1", "取消1", "UP", None),
            video_item("BV1ca411c7m2", "取消2", "UP", None),
        ],
    );
    let control = h.driver.control().clone();
    let cancelled_once = Arc::new(AtomicBool::new(false));
    let cancel_once = cancelled_once.clone();
    let callback: BatchCallback = Arc::new(move |event: &BatchEvent| {
        if let BatchEventKind::ItemProgress { event, .. } = &event.kind {
            if event.downloaded_bytes >= 4096 && !cancel_once.swap(true, Ordering::SeqCst) {
                control.cancel();
            }
        }
    });
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_concurrency(1),
            Some(callback),
        )
        .await
        .unwrap();
    assert_eq!(report.status, BatchStatus::Cancelled);
    assert_eq!(report.cancelled, 3);
    assert_eq!(report.succeeded, 0);
    assert_eq!(report.failed, 0);
    assert_eq!(h.api.total_view_calls(), 1, "取消后未启动项不应发起解析");
    assert!(h.driver.control().is_cancelled());
}

// ---------------- 命名模板 / 目录分层 ----------------

#[tokio::test]
async fn naming_template_renders_layers_and_sanitizes() {
    let h = harness();
    h.add_video("BV1nm411c7m1", 1, 11, "标题:一", "UP:主");
    // 解析结果 owner 为空：分层与命名回落到列表条目的 owner。
    h.add_video("BV1nm411c7m2", 2, 22, "标题二", "");
    h.add_video("BV1nm411c7m4", 3, 33, "标题三", "");
    let list = media_list(
        Some("收藏夹:测试"),
        vec![
            video_item("BV1nm411c7m1", "标题:一", "UP:主", Some(1_700_000_000)),
            video_item("BV1nm411c7m2", "标题二", "列表UP", None),
            video_item("BV1nm411c7m4", "标题三", "", None),
        ],
    );
    let options = BatchOptions::default()
        .with_concurrency(1)
        .with_name_template("{date}_{title}_{owner}_{qn}_{bvid}")
        .with_list_subdir(true)
        .with_owner_subdir(true);
    let report = h
        .driver
        .download_many(&list, h.out(), options, None)
        .await
        .unwrap();
    assert_eq!(report.succeeded, 3, "warnings: {:?}", report.warnings);
    let paths: Vec<&Path> = report.completed_paths().collect();
    assert_eq!(
        paths[0],
        h.out_dir
            .join("收藏夹_测试")
            .join("UP_主")
            .join("2023-11-14_标题_一_UP_主_80_BV1nm411c7m1.mp4")
    );
    // 解析 owner 为空 -> 用列表 owner 分层与命名；date 为空 -> 渲染为空串。
    assert_eq!(
        paths[1],
        h.out_dir
            .join("收藏夹_测试")
            .join("列表UP")
            .join("_标题二_列表UP_80_BV1nm411c7m2.mp4")
    );
    // owner 全空 + date 为空 -> 不加 owner 层，文件名以模板分隔符开头。
    assert_eq!(
        paths[2],
        h.out_dir
            .join("收藏夹_测试")
            .join("_标题三__80_BV1nm411c7m4.mp4")
    );
    for path in paths {
        assert!(path.is_file());
    }
    // 交付主干只由模板决定：容器/扩展名仍走 mux 既有决策（此处 avc+mp4a -> mp4）。
    assert!(h.muxer.specs().iter().all(|spec| spec.out_ext == "mp4"));
}

/// 批量分层目录必须落进任务记录：retry 才能回到子目录续传（否则临时文件找不到）。
#[tokio::test]
async fn batch_records_layered_delivery_dir() {
    let h = harness();
    h.add_video("BV1dd411c7m1", 1, 11, "分层一", "UP主");
    h.add_video("BV1dd411c7m2", 2, 22, "分层二", "UP主");
    let list = media_list(
        Some("收藏夹:测试"),
        vec![
            video_item("BV1dd411c7m1", "分层一", "UP主", None),
            video_item("BV1dd411c7m2", "分层二", "UP主", None),
        ],
    );
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default()
                .with_concurrency(1)
                .with_list_subdir(true),
            None,
        )
        .await
        .unwrap();
    assert_eq!(report.succeeded, 2, "warnings: {:?}", report.warnings);
    let layer = h.out_dir.join("收藏夹_测试");
    for path in report.completed_paths() {
        assert_eq!(
            path.parent(),
            Some(layer.as_path()),
            "交付应在分层目录: {path:?}"
        );
    }
    // 已完成任务移入 completed 表，但 data JSON 里的 delivery_dir 必须保留。
    let completed = h.driver.list_tasks(true, None).unwrap();
    assert_eq!(completed.len(), 2);
    for task in &completed {
        assert_eq!(
            task.delivery_dir.as_deref(),
            Some(layer.as_path()),
            "任务 {} 应记录批量分层目录",
            task.task_id()
        );
    }
}

#[tokio::test]
async fn unknown_placeholder_fails_before_any_work() {
    let h = harness();
    h.add_video("BV1nm411c7m3", 1, 11, "标题", "UP");
    let list = media_list(None, vec![video_item("BV1nm411c7m3", "标题", "UP", None)]);
    let error = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_name_template("{unknown}"),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Fatal);
    assert!(
        error.message.contains("未知占位符"),
        "消息: {}",
        error.message
    );
    assert_eq!(h.api.total_view_calls(), 0, "配置错误应启动即失败");
    assert!(h.muxer.specs().is_empty());
}

#[tokio::test]
async fn date_placeholder_falls_back_to_task_id_when_missing() {
    let h = harness();
    h.add_video("BV1dt411c7m1", 1, 11, "有日期", "UP");
    // 先解析拿到任务 id（同一定身份稳定，批量内解析结果一致）。
    let media = h.driver.resolve("BV1dt411c7m1").await.unwrap();
    let task_id = driver::task_id_for(&media.identity);
    let list = media_list(None, vec![video_item("BV1dt411c7m1", "有日期", "UP", None)]);
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default()
                .with_concurrency(1)
                .with_name_template("{date}"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(report.succeeded, 1);
    let path = report.completed_paths().next().unwrap();
    assert_eq!(
        path.file_name().unwrap().to_str().unwrap(),
        format!("{task_id}.mp4")
    );
}

#[tokio::test]
async fn date_placeholder_renders_pubdate() {
    let h = harness();
    h.add_video("BV1dt411c7m2", 1, 11, "有日期", "UP");
    let list = media_list(
        None,
        vec![video_item(
            "BV1dt411c7m2",
            "有日期",
            "UP",
            Some(1_700_000_000),
        )],
    );
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default()
                .with_concurrency(1)
                .with_name_template("{date}"),
            None,
        )
        .await
        .unwrap();
    let path = report.completed_paths().next().unwrap();
    assert_eq!(
        path.file_name().unwrap().to_str().unwrap(),
        "2023-11-14.mp4"
    );
}

// ---------------- 批量进度事件聚合 ----------------

#[tokio::test]
async fn batch_progress_events_aggregate_total_and_current_item() {
    let h = harness();
    h.add_video("BV1pr411c7m0", 1, 11, "进度零", "UP");
    h.add_video("BV1pr411c7m1", 2, 22, "进度一", "UP");
    let list = media_list(
        None,
        vec![
            video_item("BV1pr411c7m0", "进度零", "UP", None),
            video_item("BV1pr411c7m1", "进度一", "UP", None),
        ],
    );
    let (log, callback) = collect_events();
    let report = h
        .driver
        .download_many(
            &list,
            h.out(),
            BatchOptions::default().with_concurrency(1),
            Some(callback),
        )
        .await
        .unwrap();
    assert_eq!(report.succeeded, 2);

    let events = log.lock().unwrap().clone();
    assert!(events.len() > 4, "事件流应含开始/进度/终态/汇总");
    assert!(events.iter().all(|event| event.total == 2));

    let started: Vec<usize> = events
        .iter()
        .filter_map(|event| match &event.kind {
            BatchEventKind::ItemStarted { item } => Some(item.index),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec![0, 1]);

    let finished: Vec<(usize, &'static str, usize)> = events
        .iter()
        .filter_map(|event| match &event.kind {
            BatchEventKind::ItemFinished { item, outcome, .. } => {
                Some((item.index, outcome.tag(), event.finished))
            }
            _ => None,
        })
        .collect();
    assert_eq!(finished, vec![(0, "完成", 1), (1, "完成", 2)]);

    // 当前项进度：转发单任务事件并带条目定位（task_id 非空）。
    let progress: Vec<(usize, String)> = events
        .iter()
        .filter_map(|event| match &event.kind {
            BatchEventKind::ItemProgress { item, event } => {
                Some((item.index, event.task_id.clone()))
            }
            _ => None,
        })
        .collect();
    assert!(!progress.is_empty(), "应有当前项进度事件");
    assert!(progress.iter().any(|(index, _)| *index == 0));
    assert!(progress.iter().all(|(_, task_id)| !task_id.is_empty()));

    let summary = events.last().unwrap();
    assert!(matches!(summary.kind, BatchEventKind::Summary));
    assert_eq!(summary.finished, 2);
    assert_eq!(summary.succeeded, 2);
    assert_eq!(summary.failed, 0);
}
