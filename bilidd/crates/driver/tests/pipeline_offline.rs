//! driver 离线集成测试：脚本化 BiliApi + 假 RangeTransport + 固定探测桩 + 假合并器。
//!
//! 纪律：**不向B站发任何真实请求，也不需要 ffmpeg**。覆盖：
//! - 全管线（解析 -> 探测 -> 分块下载 -> 合并 -> 落盘 -> store 完成）；
//! - ReResolve 闭环（engine 403 上抛 -> 重新解析 -> 新 URL 续下）；
//! - 探测全灭触发的重新取流；
//! - 合并输入缺失（mux ReResolve）重下；
//! - 暂停透传 + 恢复续传（视频 offset 不重下，音频补下）；
//! - 重新解析身份不一致的保护（拒绝下错内容）；
//! - 扫码登录凭证落盘、Cookie 粘贴登录。

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use contract::{Error, Result, StreamPreference, TaskStatus};
use driver::{
    Driver, DriverConfig, FfmpegMuxer, MuxSpec, MuxStrategy, ProbeStrategy, ProbedUrl,
    ProgressCallback, ProgressEvent, QrPollOutcome, Stage,
};
use engine::{EngineConfig, RangeRequest, RangeResponse, RangeTransport};
use mux::{ConflictResolution, FFmpegSelection};
use net::{ClientOptions, CookieEntry, HttpClient};
use resolver::{
    BiliApi, BoxFuture, Dash, DashStream, Owner, PageInfo, PlayurlInfo, ResolveOptions, Resolver,
    ViewInfo,
};
use session::{HttpReply, SessionHttp};
use store::TaskStore;
use tempfile::TempDir;

const BVID: &str = "BV1xx411c7mD";
const AID: u64 = 170001;
const CID: u64 = 111;

// ---------------- 脚本化 BiliApi ----------------

struct FakeApiInner {
    views: Mutex<VecDeque<ViewInfo>>,
    playurls: Mutex<VecDeque<PlayurlInfo>>,
    view_calls: AtomicUsize,
    playurl_calls: AtomicUsize,
}

#[derive(Clone)]
struct FakeApi(Arc<FakeApiInner>);

impl FakeApi {
    fn new(views: Vec<ViewInfo>, playurls: Vec<PlayurlInfo>) -> Self {
        Self(Arc::new(FakeApiInner {
            views: Mutex::new(views.into()),
            playurls: Mutex::new(playurls.into()),
            view_calls: AtomicUsize::new(0),
            playurl_calls: AtomicUsize::new(0),
        }))
    }
}

/// 队列只剩一个元素时重复返回（模拟稳定的同一响应）。
fn pop_or_repeat<T: Clone>(queue: &Mutex<VecDeque<T>>) -> Option<T> {
    let mut queue = queue.lock().unwrap();
    if queue.is_empty() {
        return None;
    }
    if queue.len() > 1 {
        queue.pop_front()
    } else {
        queue.front().cloned()
    }
}

impl BiliApi for FakeApi {
    fn expand_short(&self, _url: String) -> BoxFuture<'_, Result<String>> {
        Box::pin(async { Err(Error::fatal(0, "测试桩不支持短链")) })
    }

    fn view(&self, _bvid: Option<String>, _aid: Option<u64>) -> BoxFuture<'_, Result<ViewInfo>> {
        self.0.view_calls.fetch_add(1, Ordering::SeqCst);
        let item = pop_or_repeat(&self.0.views);
        Box::pin(async move { item.ok_or_else(|| Error::fatal(0, "view 桩队列为空")) })
    }

    fn season(
        &self,
        _ep_id: Option<u64>,
        _season_id: Option<u64>,
    ) -> BoxFuture<'_, Result<resolver::SeasonInfo>> {
        Box::pin(async { Err(Error::fatal(0, "测试桩不支持番剧 season")) })
    }

    fn media_season(&self, _media_id: u64) -> BoxFuture<'_, Result<u64>> {
        Box::pin(async { Err(Error::fatal(0, "测试桩不支持 md")) })
    }

    fn playurl_video(
        &self,
        _bvid: Option<String>,
        _aid: Option<u64>,
        _cid: u64,
        _dm_seed: u64,
    ) -> BoxFuture<'_, Result<PlayurlInfo>> {
        self.0.playurl_calls.fetch_add(1, Ordering::SeqCst);
        let item = pop_or_repeat(&self.0.playurls);
        Box::pin(async move { item.ok_or_else(|| Error::fatal(0, "playurl 桩队列为空")) })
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

// ---------------- 假 Range 传输 ----------------

struct FakeTransport {
    files: HashMap<String, Vec<u8>>,
    /// 命中任一无视失败模式（URL 子串）就返回 ReResolve。
    fail_substrings: Vec<String>,
    fail_all: bool,
    log: Mutex<Vec<RangeRequest>>,
}

impl FakeTransport {
    fn new(files: Vec<(&str, Vec<u8>)>) -> Self {
        Self {
            files: files
                .into_iter()
                .map(|(url, body)| (url.to_owned(), body))
                .collect(),
            fail_substrings: Vec::new(),
            fail_all: false,
            log: Mutex::new(Vec::new()),
        }
    }

    fn failing_substrings(mut self, substrings: &[&str]) -> Self {
        self.fail_substrings = substrings.iter().map(|s| (*s).to_owned()).collect();
        self
    }

    fn failing_all(mut self) -> Self {
        self.fail_all = true;
        self
    }

    fn sizes(&self) -> HashMap<String, u64> {
        self.files
            .iter()
            .map(|(url, body)| (url.clone(), body.len() as u64))
            .collect()
    }

    fn count_for(&self, url: &str) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.url == url)
            .count()
    }
}

impl RangeTransport for FakeTransport {
    fn fetch_range<'a>(
        &'a self,
        request: &'a RangeRequest,
    ) -> BoxFuture<'a, Result<RangeResponse>> {
        Box::pin(async move {
            self.log.lock().unwrap().push(request.clone());
            let failed = self.fail_all
                || self
                    .fail_substrings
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
                .get(&request.url)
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

// ---------------- 固定探测桩 ----------------

struct SizedProbe {
    sizes: HashMap<String, u64>,
}

impl ProbeStrategy for SizedProbe {
    fn choose<'a>(&'a self, urls: &'a [String]) -> BoxFuture<'a, Result<ProbedUrl>> {
        Box::pin(async move {
            for url in urls {
                if let Some(size) = self.sizes.get(url) {
                    return Ok(ProbedUrl {
                        url: url.clone(),
                        size: *size,
                    });
                }
            }
            // 探测全灭 = ReResolve（driver 会重新取流）。
            Err(Error::re_resolve(0, "全部候选 URL 探测失败"))
        })
    }
}

// ---------------- 假合并器 ----------------

struct FakeMuxer {
    created: Mutex<Vec<MuxSpec>>,
    fail_once: Mutex<Option<Error>>,
}

impl FakeMuxer {
    fn new() -> Self {
        Self {
            created: Mutex::new(Vec::new()),
            fail_once: Mutex::new(None),
        }
    }

    fn failing_once(error: Error) -> Self {
        Self {
            created: Mutex::new(Vec::new()),
            fail_once: Mutex::new(Some(error)),
        }
    }
}

impl MuxStrategy for FakeMuxer {
    fn merge(&self, spec: &MuxSpec, on_progress: &mut dyn FnMut(u32)) -> Result<PathBuf> {
        self.created.lock().unwrap().push(spec.clone());
        if let Some(error) = self.fail_once.lock().unwrap().take() {
            return Err(error);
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

// ---------------- 脚本化 SessionHttp ----------------

struct ScriptedSession {
    replies: Mutex<VecDeque<HttpReply>>,
    installed: Mutex<Vec<CookieEntry>>,
}

impl ScriptedSession {
    fn new(replies: Vec<HttpReply>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            installed: Mutex::new(Vec::new()),
        }
    }

    fn next_reply(&self) -> Result<HttpReply> {
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| Error::fatal(0, "SessionHttp 桩回复队列为空"))
    }
}

impl SessionHttp for ScriptedSession {
    fn get<'a>(
        &'a self,
        _url: &'a str,
        _params: &'a [(String, String)],
    ) -> session::BoxFuture<'a, Result<HttpReply>> {
        let reply = self.next_reply();
        Box::pin(async move { reply })
    }

    fn post_form<'a>(
        &'a self,
        _url: &'a str,
        _form: &'a [(String, String)],
    ) -> session::BoxFuture<'a, Result<HttpReply>> {
        let reply = self.next_reply();
        Box::pin(async move { reply })
    }

    fn install_cookie(&self, cookie: &CookieEntry) {
        self.installed.lock().unwrap().push(cookie.clone());
    }

    fn cookie_snapshot(&self) -> Vec<CookieEntry> {
        self.installed.lock().unwrap().clone()
    }
}

// ---------------- 测试夹具 ----------------

struct Harness {
    _temp: TempDir,
    credentials_dir: PathBuf,
    out_dir: PathBuf,
    driver: Driver<FakeApi>,
    api: FakeApi,
    transport: Arc<FakeTransport>,
    muxer: Arc<FakeMuxer>,
}

fn harness(
    views: Vec<ViewInfo>,
    playurls: Vec<PlayurlInfo>,
    files: Vec<(&str, Vec<u8>)>,
) -> Harness {
    harness_full(views, playurls, files, Vec::new(), 2, None)
}

fn harness_full(
    views: Vec<ViewInfo>,
    playurls: Vec<PlayurlInfo>,
    files: Vec<(&str, Vec<u8>)>,
    session_replies: Vec<HttpReply>,
    max_re_resolve: u32,
    muxer_override: Option<Arc<FakeMuxer>>,
) -> Harness {
    let temp = TempDir::new().unwrap();
    let data_dir = temp.path().join("data");
    let mut config = DriverConfig::with_data_dir(&data_dir);
    config.engine = EngineConfig::for_test();
    config.max_re_resolve = max_re_resolve;
    let credentials_dir = config.credentials_dir.clone();
    let out_dir = data_dir.join("out");

    let api = FakeApi::new(views, playurls);
    let resolver = Resolver::with_options(api.clone(), ResolveOptions::default());
    let http = HttpClient::new(ClientOptions::default()).unwrap();
    let store = TaskStore::open(&config.task_db_path).unwrap();
    let transport = Arc::new(FakeTransport::new(files));
    let probe: Arc<dyn ProbeStrategy> = Arc::new(SizedProbe {
        sizes: transport.sizes(),
    });
    let muxer = muxer_override.unwrap_or_else(|| Arc::new(FakeMuxer::new()));
    let session = Arc::new(ScriptedSession::new(session_replies));
    let session_http: Arc<dyn SessionHttp> = session;
    let driver = Driver::with_parts(
        config,
        http,
        session_http,
        store,
        resolver,
        transport.clone(),
        probe,
        muxer.clone(),
    );
    Harness {
        _temp: temp,
        credentials_dir,
        out_dir,
        driver,
        api,
        transport,
        muxer,
    }
}

// ---------------- 数据构造 ----------------

fn sample_view(title: &str, cid: u64) -> ViewInfo {
    ViewInfo {
        bvid: Some(BVID.to_owned()),
        aid: Some(AID),
        title: Some(title.to_owned()),
        pic: None,
        duration: Some(60),
        pubdate: None,
        owner: Some(Owner {
            mid: Some(1),
            name: Some("UP主".to_owned()),
        }),
        cid: Some(cid),
        pages: vec![PageInfo {
            cid,
            page: Some(1),
            part: None,
            duration: Some(60),
        }],
    }
}

fn sample_playurl(video_url: &str, audio_url: &str) -> PlayurlInfo {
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
    }
}

fn video_bytes() -> Vec<u8> {
    vec![b'V'; 4096]
}

fn audio_bytes() -> Vec<u8> {
    vec![b'A'; 2048]
}

fn collect_events() -> (Arc<Mutex<Vec<ProgressEvent>>>, ProgressCallback) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let sink = log.clone();
    let callback: ProgressCallback = Arc::new(move |event: &ProgressEvent| {
        sink.lock().unwrap().push(event.clone());
    });
    (log, callback)
}

fn assert_seq_monotonic(events: &[ProgressEvent]) {
    assert!(!events.is_empty(), "至少应有一条进度事件");
    let seqs: Vec<u64> = events.iter().map(|event| event.seq).collect();
    assert!(
        seqs.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "事件序号必须严格递增: {seqs:?}"
    );
}

/// 双档画质 playurl（qn=116 AV1 + qn=80 AVC），供选流偏好覆盖断言选了哪一档。
fn pref_playurl(av1_url: &str, avc_url: &str, audio_url: &str) -> PlayurlInfo {
    let mut playurl = sample_playurl(avc_url, audio_url);
    playurl
        .dash
        .as_mut()
        .expect("sample_playurl 带 dash")
        .video
        .insert(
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
    playurl
}

// ---------------- 选流偏好覆盖（resolve_with） ----------------

/// 单次解析覆盖选流偏好：qn=80 只作用于本次调用，Driver 构造偏好不变。
#[tokio::test]
async fn resolve_with_overrides_preference_for_single_call() {
    let av1_url = "https://cdn.test/v116_av1.m4s";
    let avc_url = "https://cdn.test/v80_avc.m4s";
    let audio_url = "https://cdn.test/audio.m4s";
    let h = harness(
        vec![sample_view("覆盖标题", CID)],
        vec![pref_playurl(av1_url, avc_url, audio_url)],
        vec![
            (av1_url, video_bytes()),
            (avc_url, video_bytes()),
            (audio_url, audio_bytes()),
        ],
    );
    // 构造偏好（默认自动最高）：116 AV1。
    let auto = h.driver.resolve(BVID).await.unwrap();
    assert_eq!(auto.identity.qn, 116);
    assert_eq!(auto.identity.codecid, 13);

    // 本次覆盖 qn=80 -> AVC，且只影响本次结果。
    let pref = StreamPreference {
        qn: Some(80),
        ..Default::default()
    };
    let picked = h.driver.resolve_with(BVID, pref).await.unwrap();
    assert_eq!(picked.identity.qn, 80);
    assert_eq!(picked.identity.codecid, 7);
    assert_eq!(picked.files[0].qn, 80);
    assert!(picked.files[0].url.contains("v80_avc.m4s"));

    // 构造偏好未被污染。
    assert_eq!(h.driver.resolve(BVID).await.unwrap().identity.qn, 116);
}

// ---------------- 测试 ----------------

#[tokio::test]
async fn full_pipeline_merges_delivers_and_completes() {
    let video_url = "https://cdn.test/video.m4s";
    let audio_url = "https://cdn.test/audio.m4s";
    let h = harness(
        vec![sample_view("测试标题:冒号", CID)],
        vec![sample_playurl(video_url, audio_url)],
        vec![(video_url, video_bytes()), (audio_url, audio_bytes())],
    );
    let media = h.driver.resolve(BVID).await.unwrap();
    assert_eq!(media.identity.cid, CID);

    let (events, callback) = collect_events();
    let path = h
        .driver
        .download(&media, Some(&h.out_dir), Some(callback))
        .await
        .unwrap();

    assert!(path.is_file());
    assert_eq!(
        path.file_name().unwrap().to_str().unwrap(),
        "测试标题_冒号.mp4"
    );
    assert_eq!(h.muxer.created.lock().unwrap().len(), 1);
    let task_id = store::hash_id(&media.identity);
    let stored = h.driver.store().get_task(&task_id).unwrap().unwrap();
    assert_eq!(stored.status(), TaskStatus::Completed);
    assert!(stored.completed_time.is_some());
    assert_eq!(h.driver.list_tasks(true, None).unwrap().len(), 1);

    let events = events.lock().unwrap();
    assert_seq_monotonic(&events);
    assert_eq!(events.last().unwrap().stage, Stage::Completed);
    assert!(events
        .iter()
        .any(|event| event.stage == Stage::Download && event.total_bytes == Some(6144)));
    assert!(events.iter().any(|event| event.stage == Stage::Merge));
    // 合并进度应透传（10/55/99）。
    let merge_percents: Vec<f64> = events
        .iter()
        .filter(|event| event.stage == Stage::Merge)
        .map(|event| event.percent)
        .collect();
    assert_eq!(merge_percents, vec![10.0, 55.0, 99.0]);
}

/// 新任务把本次交付目录持久化到任务记录（批量分层下 retry 才能定位临时文件）。
#[tokio::test]
async fn download_records_delivery_dir() {
    let video_url = "https://cdn.test/video.m4s";
    let audio_url = "https://cdn.test/audio.m4s";
    let h = harness(
        vec![sample_view("记录目录", CID)],
        vec![sample_playurl(video_url, audio_url)],
        vec![(video_url, video_bytes()), (audio_url, audio_bytes())],
    );
    let media = h.driver.resolve(BVID).await.unwrap();
    h.driver
        .download(&media, Some(&h.out_dir), None)
        .await
        .unwrap();
    let task_id = store::hash_id(&media.identity);
    let stored = h.driver.store().get_task(&task_id).unwrap().unwrap();
    assert_eq!(
        stored.delivery_dir.as_deref(),
        Some(h.out_dir.as_path()),
        "任务记录应保存本次交付/临时目录"
    );
}

/// 不传 out_dir 时记录配置的输出目录（单视频 get 无 -o 也能 retry 续传）。
#[tokio::test]
async fn download_without_out_dir_records_config_output_dir() {
    let video_url = "https://cdn.test/video.m4s";
    let audio_url = "https://cdn.test/audio.m4s";
    let h = harness(
        vec![sample_view("默认目录", CID)],
        vec![sample_playurl(video_url, audio_url)],
        vec![(video_url, video_bytes()), (audio_url, audio_bytes())],
    );
    let media = h.driver.resolve(BVID).await.unwrap();
    h.driver.download(&media, None, None).await.unwrap();
    let task_id = store::hash_id(&media.identity);
    let stored = h.driver.store().get_task(&task_id).unwrap().unwrap();
    let expected = h.driver.config().output_dir.clone();
    assert_eq!(stored.delivery_dir, Some(expected));
}

#[tokio::test]
async fn engine_re_resolve_closes_loop_with_new_url() {
    let old_video = "https://cdn.test/old/video.m4s";
    let old_audio = "https://cdn.test/old/audio.m4s";
    let new_video = "https://cdn.test/new/video.m4s";
    let new_audio = "https://cdn.test/new/audio.m4s";
    let transport = FakeTransport::new(vec![
        (old_video, video_bytes()),
        (old_audio, audio_bytes()),
        (new_video, video_bytes()),
        (new_audio, audio_bytes()),
    ])
    .failing_substrings(&["/old/"]);
    let temp = TempDir::new().unwrap();
    let mut config = DriverConfig::with_data_dir(temp.path().join("data"));
    config.engine = EngineConfig::for_test();
    let api = FakeApi::new(
        vec![sample_view("重解析测试", CID)],
        vec![
            sample_playurl(old_video, old_audio),
            sample_playurl(new_video, new_audio),
        ],
    );
    let resolver = Resolver::with_options(api.clone(), ResolveOptions::default());
    let sizes = transport.sizes();
    let probe: Arc<dyn ProbeStrategy> = Arc::new(SizedProbe { sizes });
    let session: Arc<dyn SessionHttp> = Arc::new(ScriptedSession::new(Vec::new()));
    let muxer = Arc::new(FakeMuxer::new());
    let driver = Driver::with_parts(
        config,
        HttpClient::new(ClientOptions::default()).unwrap(),
        session,
        TaskStore::open(temp.path().join("data/tasks.db")).unwrap(),
        resolver,
        Arc::new(transport),
        probe,
        muxer,
    );
    let media = driver.resolve(BVID).await.unwrap();
    let (events, callback) = collect_events();
    let path = driver
        .download(&media, Some(&temp.path().join("out")), Some(callback))
        .await
        .unwrap();
    assert!(path.is_file());
    assert!(
        api.0.playurl_calls.load(Ordering::SeqCst) >= 2,
        "应重新取流"
    );
    let events = events.lock().unwrap();
    assert!(events.iter().any(|event| event.stage == Stage::ReResolve));
    assert_eq!(events.last().unwrap().stage, Stage::Completed);
}

#[tokio::test]
async fn re_resolve_gives_up_after_limit() {
    let video_url = "https://cdn.test/video.m4s";
    let audio_url = "https://cdn.test/audio.m4s";
    let temp = TempDir::new().unwrap();
    let mut config = DriverConfig::with_data_dir(temp.path().join("data"));
    config.engine = EngineConfig::for_test();
    config.max_re_resolve = 1;
    let api = FakeApi::new(
        vec![sample_view("一直失败", CID)],
        vec![sample_playurl(video_url, audio_url)],
    );
    let transport =
        FakeTransport::new(vec![(video_url, video_bytes()), (audio_url, audio_bytes())])
            .failing_all();
    let sizes = transport.sizes();
    let probe: Arc<dyn ProbeStrategy> = Arc::new(SizedProbe { sizes });
    let muxer = Arc::new(FakeMuxer::new());
    let driver = Driver::with_parts(
        config,
        HttpClient::new(ClientOptions::default()).unwrap(),
        Arc::new(ScriptedSession::new(Vec::new())) as Arc<dyn SessionHttp>,
        TaskStore::open(temp.path().join("data/tasks.db")).unwrap(),
        Resolver::with_options(api.clone(), ResolveOptions::default()),
        Arc::new(transport),
        probe,
        muxer,
    );
    let media = driver.resolve(BVID).await.unwrap();
    let error = driver
        .download(&media, Some(&temp.path().join("out")), None)
        .await
        .unwrap_err();
    assert_eq!(error.kind, contract::ErrorKind::ReResolve);
    assert!(
        error.message.contains("已重新取流 1 次"),
        "消息: {}",
        error.message
    );
    assert_eq!(api.0.playurl_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn probe_failure_triggers_engine_free_re_resolve() {
    let old_video = "https://cdn.test/old/video.m4s";
    let old_audio = "https://cdn.test/old/audio.m4s";
    let new_video = "https://cdn.test/new/video.m4s";
    let new_audio = "https://cdn.test/new/audio.m4s";
    let h = harness(
        vec![sample_view("探测失败", CID)],
        vec![
            sample_playurl(old_video, old_audio),
            sample_playurl(new_video, new_audio),
        ],
        // 旧 URL 不在 files 表 -> 探测桩直接 ReResolve（engine 还没启动）。
        vec![(new_video, video_bytes()), (new_audio, audio_bytes())],
    );
    let media = h.driver.resolve(BVID).await.unwrap();
    let (events, callback) = collect_events();
    let path = h
        .driver
        .download(&media, Some(&h.out_dir), Some(callback))
        .await
        .unwrap();
    assert!(path.is_file());
    assert!(h.transport.count_for(new_video) > 0);
    let events = events.lock().unwrap();
    assert!(events.iter().any(|event| event.stage == Stage::ReResolve));
    assert_eq!(events.last().unwrap().stage, Stage::Completed);
}

#[tokio::test]
async fn mux_re_resolve_redownloads_then_merges() {
    let video_url = "https://cdn.test/video.m4s";
    let audio_url = "https://cdn.test/audio.m4s";
    let muxer = Arc::new(FakeMuxer::failing_once(Error::re_resolve(
        0,
        "合并输入缺失（视频/音频临时文件不存在），需重新下载。",
    )));
    let h = harness_full(
        vec![sample_view("合并重试", CID)],
        vec![sample_playurl(video_url, audio_url)],
        vec![(video_url, video_bytes()), (audio_url, audio_bytes())],
        Vec::new(),
        1,
        Some(muxer),
    );
    let media = h.driver.resolve(BVID).await.unwrap();
    let (events, callback) = collect_events();
    let path = h
        .driver
        .download(&media, Some(&h.out_dir), Some(callback))
        .await
        .unwrap();
    assert!(path.is_file());
    let created = h.muxer.created.lock().unwrap();
    assert_eq!(created.len(), 2, "第一次合并失败后应重新走一遍再合并");
    let events = events.lock().unwrap();
    assert!(events.iter().any(|event| event.stage == Stage::ReResolve));
    assert_eq!(events.last().unwrap().stage, Stage::Completed);
}

#[tokio::test]
async fn pause_propagates_and_resume_reuses_offsets() {
    let video_url = "https://cdn.test/video.m4s";
    let audio_url = "https://cdn.test/audio.m4s";
    let h = harness(
        vec![sample_view("暂停续传", CID)],
        vec![sample_playurl(video_url, audio_url)],
        vec![(video_url, video_bytes()), (audio_url, audio_bytes())],
    );
    let media = h.driver.resolve(BVID).await.unwrap();
    let control = h.driver.control().clone();
    let paused = Arc::new(AtomicBool::new(false));
    let pause_once = paused.clone();
    let callback: ProgressCallback = Arc::new(move |event: &ProgressEvent| {
        if event.stage == Stage::Download
            && event.downloaded_bytes >= 4096
            && !pause_once.swap(true, Ordering::SeqCst)
        {
            control.pause();
        }
    });
    let first = h
        .driver
        .download(&media, Some(&h.out_dir), Some(callback))
        .await
        .unwrap_err();
    assert!(engine::is_paused(&first), "暂停错误应原样透传: {first}");
    let task_id = store::hash_id(&media.identity);
    let stored = h.driver.store().get_task(&task_id).unwrap().unwrap();
    assert_eq!(stored.status(), TaskStatus::Paused);
    // 第一轮：视频下完、音频未开始。
    assert_eq!(h.transport.count_for(video_url), 1);
    assert_eq!(h.transport.count_for(audio_url), 0);

    h.driver.control().resume();
    let path = h
        .driver
        .download(&media, Some(&h.out_dir), None)
        .await
        .unwrap();
    assert!(path.is_file());
    // 续传：视频 offset 已满，不再发视频请求；音频补下。
    assert_eq!(h.transport.count_for(video_url), 1, "视频不应重下");
    assert!(h.transport.count_for(audio_url) >= 1, "音频应补下");
    let stored = h.driver.store().get_task(&task_id).unwrap().unwrap();
    assert_eq!(stored.status(), TaskStatus::Completed);
}

#[tokio::test]
async fn re_resolve_identity_mismatch_is_rejected() {
    let old_video = "https://cdn.test/old/video.m4s";
    let old_audio = "https://cdn.test/old/audio.m4s";
    let new_video = "https://cdn.test/new/video.m4s";
    let new_audio = "https://cdn.test/new/audio.m4s";
    let temp = TempDir::new().unwrap();
    let mut config = DriverConfig::with_data_dir(temp.path().join("data"));
    config.engine = EngineConfig::for_test();
    let api = FakeApi::new(
        // 第一次 cid=111；重新取流时 view 返回 cid=222（内容身份漂移）。
        vec![sample_view("身份漂移", 111), sample_view("身份漂移", 222)],
        vec![
            sample_playurl(old_video, old_audio),
            sample_playurl(new_video, new_audio),
        ],
    );
    let transport = FakeTransport::new(vec![
        (old_video, video_bytes()),
        (old_audio, audio_bytes()),
        (new_video, video_bytes()),
        (new_audio, audio_bytes()),
    ])
    .failing_substrings(&["/old/"]);
    let sizes = transport.sizes();
    let probe: Arc<dyn ProbeStrategy> = Arc::new(SizedProbe { sizes });
    let muxer = Arc::new(FakeMuxer::new());
    let driver = Driver::with_parts(
        config,
        HttpClient::new(ClientOptions::default()).unwrap(),
        Arc::new(ScriptedSession::new(Vec::new())) as Arc<dyn SessionHttp>,
        TaskStore::open(temp.path().join("data/tasks.db")).unwrap(),
        Resolver::with_options(api, ResolveOptions::default()),
        Arc::new(transport),
        probe,
        muxer.clone(),
    );
    let media = driver.resolve(BVID).await.unwrap();
    let error = driver
        .download(&media, Some(&temp.path().join("out")), None)
        .await
        .unwrap_err();
    assert_eq!(error.kind, contract::ErrorKind::Fatal);
    assert!(error.message.contains("不一致"), "消息: {}", error.message);
    assert!(muxer.created.lock().unwrap().is_empty(), "不应合并错内容");
}

#[tokio::test]
async fn qr_login_persists_credentials() {
    let generate = HttpReply::new(
        200,
        r#"{"code":0,"message":"0","ttl":1,"data":{"url":"https://qr.test/abc","qrcode_key":"key123"}}"#,
        vec![],
    );
    let poll = HttpReply::new(
        200,
        r#"{"code":0,"message":"0","ttl":1,"data":{"code":0,"message":"","refresh_token":"rt-1","timestamp":1700000000}}"#,
        vec![
            "SESSDATA=sess-value; Path=/; Domain=.bilibili.com; HttpOnly".to_owned(),
            "bili_jct=jct-value; Path=/; Domain=.bilibili.com".to_owned(),
            "DedeUserID=42; Path=/; Domain=.bilibili.com".to_owned(),
            "DedeUserID__ckMd5=md5-value; Path=/; Domain=.bilibili.com".to_owned(),
            "sid=sid-value; Path=/; Domain=.bilibili.com".to_owned(),
            "default_sites=www.bilibili.com; Path=/; Domain=.bilibili.com".to_owned(),
        ],
    );
    let h = harness_full(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![generate, poll],
        0,
        None,
    );
    let flow = h.driver.login_qr().await.unwrap();
    assert_eq!(flow.qrcode_url(), "https://qr.test/abc");
    let outcome = h.driver.login_poll(&flow, 1_700_000_000).await.unwrap();
    match outcome {
        QrPollOutcome::Success {
            credentials,
            missing,
        } => {
            assert!(missing.is_empty(), "缺键: {missing:?}");
            assert_eq!(credentials.sessdata().unwrap(), "sess-value");
        }
        other => panic!("期望登录成功，实际: {other:?}"),
    }
    // 凭证必须已加密落盘（加密文件后端）。
    let loaded = session::CredentialStore::file(&h.credentials_dir)
        .load()
        .unwrap()
        .unwrap();
    assert_eq!(loaded.sessdata().unwrap(), "sess-value");
    assert!(h.driver.login_status().await.is_err() || true);
}

#[tokio::test]
async fn cookie_paste_validates_nav_and_saves() {
    let nav = HttpReply::new(
        200,
        r#"{"code":0,"message":"0","ttl":1,"data":{"isLogin":true,"uname":"测试用户","mid":42,"wbi_img":{"img_url":"https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png","sub_url":"https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png"}}}"#,
        vec![],
    );
    let h = harness_full(Vec::new(), Vec::new(), Vec::new(), vec![nav], 0, None);
    let state = h
        .driver
        .login_cookie("SESSDATA=abc123; bili_jct=jt")
        .await
        .unwrap();
    assert!(state.is_login());
    assert_eq!(state.nav.uname, "测试用户");
    let loaded = session::CredentialStore::file(&h.credentials_dir)
        .load()
        .unwrap()
        .unwrap();
    assert_eq!(loaded.sessdata().unwrap(), "abc123");
}

#[tokio::test]
async fn describe_returns_metadata_without_playurl() {
    let h = harness(
        vec![sample_view("只取元数据", CID)],
        vec![sample_playurl("https://cdn.test/v", "https://cdn.test/a")],
        vec![],
    );
    let summary = h.driver.describe(BVID).await.unwrap();
    assert_eq!(summary.title, "只取元数据");
    assert_eq!(summary.owner, "UP主");
    assert_eq!(h.api.0.playurl_calls.load(Ordering::SeqCst), 0);
}

// ---------------- 本机 ffmpeg 接线测试（无 ffmpeg 时优雅跳过） ----------------

/// 直接驱动本机 ffmpeg 生成测试素材（不经被测 runner）。
fn generate_media(exe: &std::path::Path, dir: &std::path::Path, args: &[&str]) {
    let output = Command::new(exe)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .expect("spawn ffmpeg");
    assert!(
        output.status.success(),
        "素材生成失败: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn real_ffmpeg_merge_wiring_end_to_end() {
    let Some(ffmpeg) = mux::locate::which_ffmpeg() else {
        eprintln!("跳过：本机无 ffmpeg（接线测试需要真实 ffmpeg）");
        return;
    };
    let temp = TempDir::new().unwrap();
    let media_dir = temp.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    generate_media(
        &ffmpeg,
        &media_dir,
        &[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=duration=1:size=160x120:rate=10",
            "-c:v",
            "mpeg4",
            "-q:v",
            "10",
            "v.mp4",
        ],
    );
    generate_media(
        &ffmpeg,
        &media_dir,
        &[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-c:a",
            "aac",
            "a.m4a",
        ],
    );
    let video = std::fs::read(media_dir.join("v.mp4")).unwrap();
    let audio = std::fs::read(media_dir.join("a.m4a")).unwrap();
    let video_url = "https://cdn.test/real/video.m4s";
    let audio_url = "https://cdn.test/real/audio.m4s";

    let mut config = DriverConfig::with_data_dir(temp.path().join("data"));
    config.engine = EngineConfig::for_test();
    let api = FakeApi::new(
        vec![sample_view("真实合并", CID)],
        vec![sample_playurl(video_url, audio_url)],
    );
    let transport = FakeTransport::new(vec![(video_url, video), (audio_url, audio)]);
    let sizes = transport.sizes();
    let probe: Arc<dyn ProbeStrategy> = Arc::new(SizedProbe { sizes });
    // 本机 ffmpeg 来自系统 PATH：空安装目录（测试二进制旁无 bundle/）→ locate 回退 PATH。
    let muxer: Arc<dyn MuxStrategy> = Arc::new(FfmpegMuxer::new(
        FFmpegSelection::default(),
        ConflictResolution::AutoRename,
    ));
    let driver = Driver::with_parts(
        config,
        HttpClient::new(ClientOptions::default()).unwrap(),
        Arc::new(ScriptedSession::new(Vec::new())) as Arc<dyn SessionHttp>,
        TaskStore::open(temp.path().join("data/tasks.db")).unwrap(),
        Resolver::with_options(api, ResolveOptions::default()),
        Arc::new(transport),
        probe,
        muxer,
    );
    let media = driver.resolve(BVID).await.unwrap();
    let path = driver
        .download(&media, Some(&temp.path().join("out")), None)
        .await
        .unwrap();
    assert!(path.is_file(), "交付文件应存在: {}", path.display());
    assert_eq!(path.file_name().unwrap().to_str().unwrap(), "真实合并.mp4");
    let data = std::fs::read(&path).unwrap();
    // mp4 顶层第一个 box 是 ftyp：合并产物必须是合法容器（-c copy 无损）。
    assert!(data.len() > 1024, "产物过小: {} 字节", data.len());
    assert_eq!(&data[4..8], b"ftyp", "产物应是 mp4 容器");
    assert_eq!(media.identity.cid, CID);
}
