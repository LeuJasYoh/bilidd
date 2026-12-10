//! M1 回归：下载完成 / 合并未完成的中间态必须走续传，而不是 recreate_task 重下。
//!
//! 场景（端到端实测踩到）：engine 快照可能已经把任务标成 Completed（分块全部落盘），
//! 但 driver 还没合并交付，所以任务仍留在 download 表、completed_time 为 None。
//! 旧实现按"快照 Completed"就调 recreate_task，而该任务不在 completed 表 →
//! 直接 Fatal（"已完成任务不存在"）。正确语义：只有 completed_time 有值
//! （真正移表到 completed）才重下；这种中间态必须用旧快照做续传种子。
//!
//! 纪律：本文件自带全部离线桩（脚本化 BiliApi / 假 RangeTransport / 固定探测桩 /
//! 假合并器 / 假 SessionHttp），不引用 pipeline_offline.rs 的私有项，
//! **不向B站发任何真实请求，也不需要 ffmpeg**。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use contract::TaskStatus;
use contract::{Error, FileRole, FileSpec, MediaKind, ProgressSnapshot, ResolvedMedia, Result};
use driver::{Driver, DriverConfig, MuxSpec, MuxStrategy, ProbeStrategy, ProbedUrl};
use engine::{EngineConfig, RangeRequest, RangeResponse, RangeTransport};
use net::{ClientOptions, CookieEntry, HttpClient};
use resolver::{BiliApi, BoxFuture, PlayurlInfo, ResolveOptions, Resolver, SeasonInfo, ViewInfo};
use session::{HttpReply, SessionHttp};
use store::{StoredTask, TaskStore};
use tempfile::TempDir;

const BVID: &str = "BV1xx411c7mD";
const AID: u64 = 170_001;
const CID: u64 = 111;
const VIDEO_URL: &str = "https://cdn.test/video.m4s";
const AUDIO_URL: &str = "https://cdn.test/audio.m4s";
const VIDEO_LEN: u64 = 4096;
const AUDIO_LEN: u64 = 2048;

// ---------------- 自包含离线桩 ----------------

/// 不应被调用的 BiliApi：中间态续传成功时 driver 不需要重新解析。
struct UnusedApi;

fn unused(what: &str) -> Error {
    Error::fatal(0, format!("测试桩不应调用 {what}"))
}

impl BiliApi for UnusedApi {
    fn expand_short(&self, _url: String) -> BoxFuture<'_, Result<String>> {
        Box::pin(async { Err(unused("expand_short")) })
    }

    fn view(&self, _bvid: Option<String>, _aid: Option<u64>) -> BoxFuture<'_, Result<ViewInfo>> {
        Box::pin(async { Err(unused("view")) })
    }

    fn season(
        &self,
        _ep_id: Option<u64>,
        _season_id: Option<u64>,
    ) -> BoxFuture<'_, Result<SeasonInfo>> {
        Box::pin(async { Err(unused("season")) })
    }

    fn media_season(&self, _media_id: u64) -> BoxFuture<'_, Result<u64>> {
        Box::pin(async { Err(unused("media_season")) })
    }

    fn playurl_video(
        &self,
        _bvid: Option<String>,
        _aid: Option<u64>,
        _cid: u64,
        _dm_seed: u64,
    ) -> BoxFuture<'_, Result<PlayurlInfo>> {
        Box::pin(async { Err(unused("playurl_video")) })
    }

    fn playurl_pgc(
        &self,
        _ep_id: u64,
        _cid: u64,
        _bvid: Option<String>,
        _route: resolver::PgcRoute,
    ) -> BoxFuture<'_, Result<PlayurlInfo>> {
        Box::pin(async { Err(unused("playurl_pgc")) })
    }
}

/// 假 Range 传输：任何请求都算"重下"，计数并返回 Fatal。
#[derive(Default)]
struct NeverTransport {
    calls: AtomicUsize,
}

impl RangeTransport for NeverTransport {
    fn fetch_range<'a>(
        &'a self,
        _request: &'a RangeRequest,
    ) -> BoxFuture<'a, Result<RangeResponse>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(Error::fatal(0, "中间态续传不应触发任何重新下载")) })
    }
}

/// 固定探测桩：URL → 尺寸（driver 只把尺寸注入 FileSpec，不发起真实探测）。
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
            Err(Error::re_resolve(0, "固定探测桩：未知 URL"))
        })
    }
}

/// 假合并器：记录 spec 并写交付文件（不碰 ffmpeg）。
#[derive(Default)]
struct RecordingMuxer {
    specs: Mutex<Vec<MuxSpec>>,
}

impl MuxStrategy for RecordingMuxer {
    fn merge(&self, spec: &MuxSpec, on_progress: &mut dyn FnMut(u32)) -> Result<PathBuf> {
        self.specs.lock().unwrap().push(spec.clone());
        let path = spec
            .dir
            .join(format!("{}.{}", spec.final_stem, spec.out_ext));
        std::fs::write(&path, b"merged")
            .map_err(|error| Error::fatal(0, format!("写合并产物失败: {error}")))?;
        on_progress(50);
        Ok(path)
    }
}

/// 假 SessionHttp：本测试不碰登录链路。
struct UnusedSessionHttp;

impl SessionHttp for UnusedSessionHttp {
    fn get<'a>(
        &'a self,
        _url: &'a str,
        _params: &'a [(String, String)],
    ) -> session::BoxFuture<'a, Result<HttpReply>> {
        Box::pin(async { Err(unused("session get")) })
    }

    fn post_form<'a>(
        &'a self,
        _url: &'a str,
        _form: &'a [(String, String)],
    ) -> session::BoxFuture<'a, Result<HttpReply>> {
        Box::pin(async { Err(unused("session post_form")) })
    }

    fn install_cookie(&self, _cookie: &CookieEntry) {}

    fn cookie_snapshot(&self) -> Vec<CookieEntry> {
        Vec::new()
    }
}

// ---------------- 数据构造 ----------------

fn identity() -> contract::TaskIdentity {
    contract::TaskIdentity {
        kind: MediaKind::Video,
        bvid: Some(BVID.to_owned()),
        aid: Some(AID),
        cid: CID,
        ep_id: None,
        season_id: None,
        qn: 80,
        codecid: 7,
        audio_id: 30280,
    }
}

fn file_spec(role: FileRole, url: &str, qn: u32, codecid: u32, codecs: &str) -> FileSpec {
    FileSpec {
        role,
        url: url.to_owned(),
        backup_urls: Vec::new(),
        size: None,
        deadline: None,
        qn,
        codecid,
        codecs: codecs.to_owned(),
        bandwidth: None,
    }
}

fn media() -> ResolvedMedia {
    ResolvedMedia {
        identity: identity(),
        title: "中间态回归".to_owned(),
        owner: "UP主".to_owned(),
        cover_url: None,
        duration: Some(60),
        pubdate: None,
        is_drm: false,
        is_preview: false,
        preview_allowed: false,
        available_qns: vec![80],
        available_codecs: vec![7],
        available_audios: vec![30280],
        pages: vec![],
        files: vec![
            file_spec(FileRole::Video, VIDEO_URL, 80, 7, "avc1.640033"),
            file_spec(FileRole::Audio, AUDIO_URL, 30280, 0, "mp4a.40.2"),
        ],
    }
}

/// 测试装配：预置"下载完成但合并未完成"的任务行 + 已落盘的完整临时文件。
struct Harness {
    _temp: TempDir,
    driver: Driver<UnusedApi>,
    transport: Arc<NeverTransport>,
    muxer: Arc<RecordingMuxer>,
    out_dir: PathBuf,
    media: ResolvedMedia,
    task_id: String,
}

fn harness() -> Harness {
    let temp = TempDir::new().expect("临时目录");
    let data_dir = temp.path().join("data");
    let mut config = DriverConfig::with_data_dir(&data_dir);
    config.engine = EngineConfig::for_test();
    let out_dir = data_dir.join("out");
    std::fs::create_dir_all(&out_dir).expect("创建输出目录");

    let media = media();
    let task_id = store::hash_id(&media.identity);
    let store = TaskStore::open(&config.task_db_path).expect("打开任务库");
    store
        .add_task(&intermediate_task(&task_id))
        .expect("预置中间态任务行");

    // 分块已全部落盘（下载完成），只是还没合并交付。
    std::fs::write(
        out_dir.join(mux::merge::temp_video_name(&task_id, "m4s")),
        vec![b'V'; VIDEO_LEN as usize],
    )
    .expect("写视频临时文件");
    std::fs::write(
        out_dir.join(mux::merge::temp_audio_name(&task_id, "m4a")),
        vec![b'A'; AUDIO_LEN as usize],
    )
    .expect("写音频临时文件");

    let transport = Arc::new(NeverTransport::default());
    let probe: Arc<dyn ProbeStrategy> = Arc::new(SizedProbe {
        sizes: HashMap::from([
            (VIDEO_URL.to_owned(), VIDEO_LEN),
            (AUDIO_URL.to_owned(), AUDIO_LEN),
        ]),
    });
    let muxer = Arc::new(RecordingMuxer::default());
    let driver = Driver::with_parts(
        config,
        HttpClient::new(ClientOptions::default()).expect("构建 HttpClient"),
        Arc::new(UnusedSessionHttp) as Arc<dyn SessionHttp>,
        store,
        Resolver::with_options(UnusedApi, ResolveOptions::default()),
        transport.clone(),
        probe,
        muxer.clone(),
    );
    Harness {
        _temp: temp,
        driver,
        transport,
        muxer,
        out_dir,
        media,
        task_id,
    }
}

/// 中间态任务行：快照 Completed + offset 全满，但 completed_time=None（未移表）。
fn intermediate_task(task_id: &str) -> StoredTask {
    let mut task = StoredTask::new(task_id, identity(), "中间态回归", 1000);
    let mut offsets = BTreeMap::new();
    offsets.insert("video:0".to_owned(), VIDEO_LEN);
    offsets.insert("audio:0".to_owned(), AUDIO_LEN);
    task.snapshot = ProgressSnapshot {
        task_id: task_id.to_owned(),
        seq: 42,
        status: TaskStatus::Completed,
        downloaded_bytes: VIDEO_LEN + AUDIO_LEN,
        total_bytes: Some(VIDEO_LEN + AUDIO_LEN),
        speed_bps: None,
        chunk_offsets: offsets,
    };
    task.completed_time = None;
    task
}

// ---------------- 回归测试 ----------------

/// 快照 Completed 但 completed_time=None → 走续传种子（零重下），不得 recreate_task。
#[tokio::test]
async fn completed_snapshot_without_completed_time_resumes_instead_of_recreate() {
    let harness = harness();

    // 前置：任务行确实是"下载完成 / 合并未完成"的中间态。
    let before = harness
        .driver
        .store()
        .get_task(&harness.task_id)
        .expect("读任务")
        .expect("任务应存在");
    assert_eq!(before.status(), TaskStatus::Completed);
    assert!(
        before.completed_time.is_none(),
        "中间态 completed_time 必须为空（未移入 completed 表）"
    );
    assert_eq!(before.snapshot.chunk_offsets.len(), 2);
    assert_eq!(harness.driver.store().count_tasks(true).unwrap(), 0);

    let delivered = harness
        .driver
        .download(&harness.media, Some(&harness.out_dir), None)
        .await
        .expect("中间态必须走续传；旧实现会 recreate 找不到 completed 行而 Fatal");

    assert!(
        delivered.is_file(),
        "交付文件应存在: {}",
        delivered.display()
    );
    // 核心断言：续传种子生效，engine 没发任何 Range 请求（没有重下）。
    assert_eq!(
        harness.transport.calls.load(Ordering::SeqCst),
        0,
        "已完成分块不得重新下载（必须用旧快照做续传种子）"
    );
    // 照常合并 + 收尾：任务真正移入 completed 表。
    assert_eq!(harness.muxer.specs.lock().unwrap().len(), 1);
    let after = harness
        .driver
        .store()
        .get_task(&harness.task_id)
        .unwrap()
        .expect("任务仍应存在");
    assert_eq!(after.status(), TaskStatus::Completed);
    assert!(
        after.completed_time.is_some(),
        "合并交付完成后必须写入 completed_time"
    );
    assert_eq!(harness.driver.store().count_tasks(false).unwrap(), 0);
    assert_eq!(harness.driver.store().count_tasks(true).unwrap(), 1);
}
