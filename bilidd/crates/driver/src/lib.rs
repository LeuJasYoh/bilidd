//! # driver —— bilidd 内核门面（M1）
//!
//! 职责：把 Wave1/Wave2 的零件编排成一条可用的下载管线，**库层不碰终端**：
//!
//! 登录（session）→ 解析（resolver）→ CDN 探测（net）→ 分块下载（engine，
//! 含 ReResolve 闭环）→ 合并交付（mux）→ 任务库状态收尾（store）。
//!
//! ## 关键编排语义
//!
//! - **ReResolve 闭环**：engine 遇到 401/403/URL 过期/非 206 会原样上抛
//!   ReResolve；driver 用稳定 TaskIdentity 重新 resolve 取新 FileSpec，并校验
//!   新身份与旧身份一致（cid/ep 相同）才继续，**绝不原地重试死链接**；重试
//!   次数受 DriverConfig.max_re_resolve 限制，耗尽后带说明上抛，不吞错误。
//! - **断点续传**：任务 id = store::hash_id(TaskIdentity)（稳定、不含 URL）；
//!   每次 engine 快照都会落库并捕获，重取流/暂停恢复时用最新快照的
//!   chunk_offsets 做 seed（engine 的 with_seed_snapshot 语义）。
//! - **暂停/取消透传**：engine 的 Paused/Cancelled 原样返回给调用方，
//!   driver 不把暂停伪装成失败、也不自动重跑。
//! - **CDN 探测**：下载前先用 ProbeStrategy 选一条可用链接并拿到真实尺寸，
//!   探测全灭同样是 ReResolve（走重新取流）。
//! - **进度**：engine 快照经 Sink 落库（seq 由 engine 保证单调）+ 归一成
//!   driver::ProgressEvent 交给界面回调；合并进度也进同一条事件流。
//!
//! ## 可测试性
//!
//! 生产构造 Driver::new 组装真实 HttpClient/TaskStore/Resolver/Engine；
//! 单元/集成测试用 Driver::with_parts 注入脚本化 BiliApi、假 RangeTransport、
//! 固定探测桩与假合并器——**测试不向B站发任何真实请求，也不需要 ffmpeg**。
//!
//! ## 许可证纪律
//!
//! stanzhai-bilidown（GPL-3.0）只借设计不抄代码；yt-dlp（Unlicense）的分块/
//! 容器规则等可借鉴点已在各模块注释标注。本 crate 全部自研实现。

mod batch;
mod config;
mod download;
mod filename;
mod muxer;
mod naming;
mod probe;
mod progress;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use contract::{Error, MediaKind, ResolvedMedia, Result, StreamPreference, TaskIdentity};
use engine::{DownloadControl, Engine, RangeTransport};
use net::{ClientOptions, HttpClient, WbiKeyStore, WbiSigner};
use resolver::{
    BiliApi, BoxFuture, HttpApi, LinkTarget, ListApi, ListOptions, ListPage, ListResolver,
    MediaSummary, ResolveOptions, Resolver, ViewInfo,
};
use session::{CredentialStore, LoginService, NetSessionHttp, SessionHttp};
use store::TaskStore;

pub use config::{default_data_dir, DriverConfig, VaultBackend, DEFAULT_MAX_RE_RESOLVE};
// 批量编排（M3-2）：CLI 只依赖 driver，批量类型全部经门面重导出。
pub use batch::{
    BatchCallback, BatchEvent, BatchEventKind, BatchItemRef, BatchItemReport, BatchOptions,
    BatchOutcome, BatchReport, BatchStatus, DEFAULT_BATCH_CONCURRENCY, MAX_BATCH_CONCURRENCY,
};
// 命名模板纯函数（CLI 可提前校验/预览；批量内部同一套实现）。
pub use naming::{
    format_pubdate_date, render_final_stem, render_name_template, validate_name_template,
    NameContext, NAME_PLACEHOLDERS,
};
// 列表解析结果的类型/选项：download_many 入参与 resolve_list_with 选项经门面可见。
pub use resolver::{classify_list, ListItem, ListItemKind, ListTarget, MediaList};
// 代理模式属于"可配置入口"，经门面重导出，CLI 仍只依赖 driver。
pub use filename::sanitize_stem;
// 交付重名策略（CLI --on-conflict 的映射目标）。
pub use mux::ConflictResolution;
// 暂停/取消判定：CLI 据此把"暂停"与"失败"区分开（暂停不是失败）。
pub use engine::{is_cancelled, is_paused};
pub use muxer::{FfmpegMuxer, MuxSpec, MuxStrategy};
pub use net::ProxyMode;
pub use probe::{NetProbe, ProbeStrategy, ProbedUrl};
pub use progress::{ProgressCallback, ProgressEvent, Stage};
pub use session::qrcode::{QR_POLL_INTERVAL_MS, QR_TTL_SECONDS};
pub use session::{BackendKind, LoginState, NavInfo, QrLoginFlow, QrPollOutcome, RefreshOutcome};
// ConfigStore：CLI 配置落盘用（沿用"CLI 只依赖 driver"的薄壳纪律，不直接依赖 store）。
pub use store::{ConfigStore, StoredTask};

/// 当前 unix 秒（凭证时间戳/完成时刻/CLI 轮询驱动用）。
pub fn now_unix() -> u64 {
    session::login::system_now_unix()
}

/// 任务 id（稳定内容身份摘要，与下载落库的主键一致）。
///
/// 供界面层在"暂停/续传提示"里展示任务 id；CLI 不直接依赖 store 的 hash 实现。
pub fn task_id_for(identity: &contract::TaskIdentity) -> String {
    store::hash_id(identity)
}

/// 内核门面。默认 A = HttpApi（生产）；测试用 with_parts 注入脚本化 BiliApi。
pub struct Driver<A: BiliApi = HttpApi> {
    config: DriverConfig,
    http: HttpClient,
    session_http: Arc<dyn SessionHttp>,
    store: TaskStore,
    resolver: Resolver<A>,
    engine: Engine,
    control: DownloadControl,
    /// 运行中的单任务子控制句柄（task_id → child DownloadControl，支持逐任务暂停/恢复/取消）。
    task_controls: Arc<Mutex<HashMap<String, DownloadControl>>>,
    probe: Arc<dyn ProbeStrategy>,
    muxer: Arc<dyn MuxStrategy>,
    /// 列表解析接缝（生产 = HttpApi 包共享 HttpClient；测试可注入脚本化桩）。
    list_api: Arc<dyn ListApi>,
    /// 列表默认分页选项（生产 2s 节流；测试 no_throttle）。
    list_options: ListOptions,
}

impl Driver<HttpApi> {
    /// 生产构造：共享 HttpClient（WBI 签名 + 凭证回放）+ TaskStore + Resolver + Engine。
    ///
    /// 凭证回放：从保险库读出上次登录的 cookie 装进共享 jar（缺失/损坏则报错，
    /// 由调用方决定提示重登；不静默吞掉凭证损坏）。
    pub fn new(config: DriverConfig) -> Result<Self> {
        let signer = Arc::new(WbiSigner::new(WbiKeyStore::new()));
        let mut options = ClientOptions {
            signer: Some(signer.clone()),
            // CLI --proxy 的落点：None=直连（默认，与旧行为一致）、System=跟随环境、
            // Manual=手动 URL（非法 URL 在构建客户端时即 Fatal，不拖到下载途中）。
            proxy: config.proxy.clone(),
            ..Default::default()
        };
        let credentials = credential_store_for(&config);
        if let Some(bundle) = credentials.load()? {
            options.cookies = bundle.cookie_entries().to_vec();
        }
        let http = HttpClient::new(options)?;
        let store = TaskStore::open(&config.task_db_path)?;
        let api = HttpApi::new(http.clone(), Some(signer.clone()));
        // 列表能力走同一个共享 HttpClient：限速/熔断/WBI host 门禁对列表请求同样生效。
        let list_api: Arc<dyn ListApi> = Arc::new(HttpApi::new(http.clone(), Some(signer)));
        let resolver = Resolver::with_options(
            api,
            ResolveOptions {
                pref: config.pref.clone(),
                ..Default::default()
            },
        );
        let transport: Arc<dyn RangeTransport> = Arc::new(engine::HttpTransport::from_net(&http));
        // D9 镜像层默认启用：area 未显式配置时按国内直连（D7）用 CN 镜像。
        // 动机（端到端实测）：B站有时只下发某个镜像/PCDN 链接，该节点可能 403/
        // 跳转到不可达 PCDN；改写 host 保留 path+query 后其他镜像可直出 206
        // （M0 A7 已证鉴权随 query 走），所以候选里默认带上镜像层。
        let mut cdn_config = config.cdn.clone();
        if cdn_config.area.is_none() {
            cdn_config.area = Some(net::Area::Cn);
        }
        let probe: Arc<dyn ProbeStrategy> = Arc::new(NetProbe::new(
            http.clone(),
            cdn_config,
            config.probe_min_size,
        ));
        let muxer: Arc<dyn MuxStrategy> =
            Arc::new(FfmpegMuxer::new(config.ffmpeg.clone(), config.conflict));
        let session_http: Arc<dyn SessionHttp> = Arc::new(NetSessionHttp::new(http.clone()));
        let mut driver = Self::with_parts(
            config,
            http,
            session_http,
            store,
            resolver,
            transport,
            probe,
            muxer,
        );
        driver.list_api = list_api;
        Ok(driver)
    }
}

impl<A: BiliApi> Driver<A> {
    /// 组件注入构造（测试接缝；生产用 Driver::new）。
    ///
    /// transport/probe/muxer 都是 trait 对象：测试可完全离线地驱动整条管线；
    /// session_http 是登录链路接缝（生产 = NetSessionHttp 包共享客户端）。
    #[allow(clippy::too_many_arguments)]
    pub fn with_parts(
        config: DriverConfig,
        http: HttpClient,
        session_http: Arc<dyn SessionHttp>,
        store: TaskStore,
        resolver: Resolver<A>,
        transport: Arc<dyn RangeTransport>,
        probe: Arc<dyn ProbeStrategy>,
        muxer: Arc<dyn MuxStrategy>,
    ) -> Self {
        let control = DownloadControl::new();
        let engine = Engine::with_control(config.engine.clone(), transport, control.clone());
        // 默认列表实现：共享同一 HttpClient（既有 8 参接缝的测试不用列表能力，
        // 需要时用 with_list_api 注入离线桩）。
        let list_api: Arc<dyn ListApi> = Arc::new(HttpApi::new(http.clone(), None));
        Self {
            config,
            http,
            session_http,
            store,
            resolver,
            engine,
            control,
            task_controls: Arc::new(Mutex::new(HashMap::new())),
            probe,
            muxer,
            list_api,
            list_options: ListOptions::default(),
        }
    }

    /// 配置只读。
    pub fn config(&self) -> &DriverConfig {
        &self.config
    }

    /// 任务库句柄（转交列表/错误槽等只读能力）。
    pub fn store(&self) -> &TaskStore {
        &self.store
    }

    /// 共享 HTTP 客户端（诊断/探测复用）。
    pub fn http(&self) -> &HttpClient {
        &self.http
    }

    /// 下载控制句柄（跨 download 调用持有 pause/resume/cancel）。
    pub fn control(&self) -> &DownloadControl {
        &self.control
    }

    /// 运行中热调全局下载限速（字节/秒；0 = 不限，立即作用到令牌桶）。
    pub fn set_rate_limit(&self, rate_bps: f64) {
        self.engine.set_rate(rate_bps);
    }

    /// 暂停指定任务（仅影响该任务，不波及同进程其它正在跑的任务）。
    pub fn pause_task(&self, task_id: &str) -> bool {
        self.task_controls
            .lock()
            .ok()
            .and_then(|map| map.get(task_id).cloned())
            .is_some_and(|ctrl| ctrl.pause())
    }

    /// 恢复指定任务（仅对该任务的运行态子句柄有效；若已落盘退出，应走重试续传）。
    pub fn resume_task(&self, task_id: &str) -> bool {
        self.task_controls
            .lock()
            .ok()
            .and_then(|map| map.get(task_id).cloned())
            .is_some_and(|ctrl| ctrl.resume())
    }

    /// 取消指定任务（仅终止该任务，不波及同进程其它正在跑的任务）。
    pub fn cancel_task(&self, task_id: &str) -> bool {
        self.task_controls
            .lock()
            .ok()
            .and_then(|map| map.get(task_id).cloned())
            .is_some_and(|ctrl| ctrl.cancel())
    }

    /// 为本次下载注册一个从全局控制派生的子控制句柄（RAII 离开作用域自动摘除）。
    pub(crate) fn register_task_control(&self, task_id: &str) -> TaskControlGuard {
        let child = self.control.child();
        if let Ok(mut map) = self.task_controls.lock() {
            map.insert(task_id.to_owned(), child.clone());
        }
        TaskControlGuard {
            task_id: task_id.to_owned(),
            control: child,
            registry: Arc::clone(&self.task_controls),
        }
    }

    /// 注入列表 API 接缝（测试离线桩；生产 Driver::new 已注入共享 HttpClient 实现）。
    pub fn with_list_api(mut self, api: Arc<dyn ListApi>) -> Self {
        self.list_api = api;
        self
    }

    /// 覆盖列表默认分页选项（生产默认 2s 节流；测试用 ListOptions::no_throttle）。
    pub fn with_list_options(mut self, options: ListOptions) -> Self {
        self.list_options = options;
        self
    }

    // ---------- 登录 ----------

    fn login_service(&self) -> LoginService {
        LoginService::new(
            self.session_http.clone(),
            credential_store_for(&self.config),
        )
    }

    /// 申请扫码二维码（返回可反复轮询的流程对象；二维码渲染是界面层职责）。
    pub async fn login_qr(&self) -> Result<QrLoginFlow> {
        self.login_service().begin_qr().await
    }

    /// 轮询一次扫码状态（成功时凭证已加密落盘）。
    pub async fn login_poll(&self, flow: &QrLoginFlow, now_unix: u64) -> Result<QrPollOutcome> {
        self.login_service().poll_qr(flow, now_unix).await
    }

    /// 用系统时钟轮询一次。
    pub async fn login_poll_now(&self, flow: &QrLoginFlow) -> Result<QrPollOutcome> {
        self.login_poll(flow, now_unix()).await
    }

    /// Cookie 粘贴登录（nav 校验通过才落盘；失败回滚）。
    pub async fn login_cookie(&self, raw: &str) -> Result<LoginState> {
        self.login_service().paste_cookie(raw, now_unix()).await
    }

    /// 启动恢复：读凭证 -> 装 jar -> nav 校验。None = 从未登录。
    pub async fn login_status(&self) -> Result<Option<LoginState>> {
        self.login_service().restore().await
    }

    /// 当前凭证后端（CLI 提示用户凭证存于何处）。
    pub fn credential_backend(&self) -> BackendKind {
        credential_store_for(&self.config).backend()
    }

    // ---------- 登录态维护（M2） ----------

    /// 强制执行一次 cookie 刷新四步（M0 B3 实测流程）。
    ///
    /// 服务端的 refresh=false 只是建议，显式命令按强制刷新处理；
    /// 新凭证由 RefreshService 原子落盘后才 confirm，confirm 失败不丢新凭证。
    pub async fn refresh(&self) -> Result<RefreshOutcome> {
        let store = credential_store_for(&self.config);
        let bundle = store
            .load()?
            .ok_or_else(|| Error::fatal(0, "没有可刷新的凭证，请先扫码登录或粘贴 Cookie"))?;
        let service = session::RefreshService::with_system_clock(self.session_http.clone(), store)?;
        service.refresh_forced(&bundle).await
    }

    /// 导入凭证包（cookies 键值 + 可选 refresh_token），加密落盘并装进共享 jar。
    ///
    /// 用途：从探测工具/其它客户端迁移登录态；cookie 统一按域 cookie
    /// .bilibili.com 保存（B站全站域）。
    pub fn import_credentials(
        &self,
        cookies: &[(String, String)],
        refresh_token: Option<String>,
    ) -> Result<()> {
        let entries: Vec<net::CookieEntry> = cookies
            .iter()
            .map(|(name, value)| net::CookieEntry::new(name, value, ".bilibili.com", "/"))
            .collect();
        let bundle =
            session::CredentialBundle::new(entries, refresh_token, now_unix(), None, None)?;
        credential_store_for(&self.config).save(&bundle)?;
        for cookie in bundle.cookie_entries() {
            self.http
                .set_cookie(&cookie.name, &cookie.value, &cookie.domain, &cookie.path);
        }
        Ok(())
    }

    /// nav 心跳：检查登录态（未登录 → NeedRelogin，不误判成网络错误）。
    pub async fn check_health(&self) -> Result<NavInfo> {
        let store = credential_store_for(&self.config);
        let service = session::RefreshService::with_system_clock(self.session_http.clone(), store)?;
        service.check_health().await
    }

    /// 认证失败时的自动刷新：必须重登 → 明确 ReResolve（暂停任务而非丢弃数据）。
    pub async fn ensure_refreshed(&self) -> Result<()> {
        match self.refresh().await {
            Ok(RefreshOutcome::NeedRelogin { reason }) => Err(Error::re_resolve(
                0,
                format!("登录态必须重新扫码登录：{reason}"),
            )),
            Ok(_) => Ok(()),
            Err(error) => Err(Error::re_resolve(
                error.code,
                format!("登录态刷新失败：{error}（可重新登录后重跑续传）"),
            )),
        }
    }

    // ---------- 解析 ----------

    /// 用户输入（链接/裸 ID）-> 下载任务（含会员感知选流；用配置里的选流偏好）。
    pub async fn resolve(&self, input: &str) -> Result<ResolvedMedia> {
        self.resolver.resolve(input).await
    }

    /// 按**本次传入**的选流偏好解析（GUI 下载页手选画质/编码/音质的落点）。
    ///
    /// 只覆盖本次解析的选流偏好（qn/codec_order/audio 等），构造时的
    /// `DriverConfig.pref` 与其余解析选项保持不变；`resolve` 的签名与行为不变。
    /// 批量下载的逐项覆盖见 `BatchOptions::pref` / `BatchOptions::with_preference`。
    pub async fn resolve_with(&self, input: &str, pref: StreamPreference) -> Result<ResolvedMedia> {
        self.resolver.resolve_with_pref(input, &pref).await
    }

    /// 只取元数据摘要（不取流）。
    pub async fn describe(&self, input: &str) -> Result<MediaSummary> {
        self.resolver.describe(input).await
    }

    // ---------- 列表（M3-2 批量） ----------

    /// 列表链接/裸列表 ID -> MediaList（经 ListResolver，默认 2s 页间隔）。
    ///
    /// 失败语义同 M3-1：**首页失败原样上抛**（contract 三分类）；后续页失败降级为
    /// `MediaList.warnings` 并保留已得条目；跨页已去重。批量下载前先用本方法
    /// 预览/确认，确认后把 MediaList 交给 download_many（不重复翻页）。
    pub async fn resolve_list(&self, input: &str) -> Result<MediaList> {
        self.resolve_list_with(input, self.list_options.clone())
            .await
    }

    /// 指定列表选项的版本（测试 `ListOptions::no_throttle` / CLI 自定义页间隔）。
    ///
    /// 除六类标准列表外，亦支持将**整季番剧**（`ss`/`md`）与**多P 投稿**
    /// （`pages.len() > 1`）展开为 `MediaList`，统一供批量预览勾选。
    pub async fn resolve_list_with(&self, input: &str, options: ListOptions) -> Result<MediaList> {
        if resolver::classify_list(input).is_ok() {
            let api = SharedListApi(Arc::clone(&self.list_api));
            return ListResolver::with_options(api, options)
                .collect(input)
                .await;
        }
        // 尝试按整季番剧 / 多P 投稿展开（若为短链先展开至多两跳）。
        let mut current = input.trim().to_owned();
        for _ in 0..2 {
            if resolver::classify_list(&current).is_ok() {
                let api = SharedListApi(Arc::clone(&self.list_api));
                return ListResolver::with_options(api, options)
                    .collect(&current)
                    .await;
            }
            match resolver::classify(&current) {
                Ok(LinkTarget::Short { url }) => {
                    current = self.resolver.api().expand_short(url).await?;
                }
                Ok(LinkTarget::BangumiSeason { season_id }) => {
                    let season = self.resolver.api().season(None, Some(season_id)).await?;
                    return Ok(resolver::media_list_from_season(&season));
                }
                Ok(LinkTarget::BangumiMedia { media_id }) => {
                    let season_id = self.resolver.api().media_season(media_id).await?;
                    let season = self.resolver.api().season(None, Some(season_id)).await?;
                    return Ok(resolver::media_list_from_season(&season));
                }
                Ok(LinkTarget::Video { bvid, aid, .. }) => {
                    let view = self.resolver.api().view(bvid, aid).await?;
                    if view.pages.len() > 1 {
                        return Ok(resolver::media_list_from_view(&view));
                    }
                    return Err(Error::fatal(
                        0,
                        format!("该视频仅 1 个分P，请使用单视频解析下载：{input}"),
                    ));
                }
                _ => break,
            }
        }
        let api = SharedListApi(Arc::clone(&self.list_api));
        ListResolver::with_options(api, options)
            .collect(&current)
            .await
    }

    // ---------- 下载 ----------

    /// 解析结果 -> 下载合并落盘，返回交付文件路径。
    ///
    /// - out_dir：None 用 DriverConfig.output_dir；
    /// - on_event：界面进度回调（None = 只要结果）。
    pub async fn download(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<&Path>,
        on_event: Option<ProgressCallback>,
    ) -> Result<PathBuf> {
        download::download(self, media, out_dir, None, on_event).await
    }

    /// 带自定义交付主干的下载（批量命名模板用；既有 download 行为不变）。
    ///
    /// final_stem 只覆盖**主干**（这里会再净化一次，空则兜底任务 id）；
    /// 扩展名/容器决策、重名策略、临时文件、断点续传与 ReResolve 闭环全部沿用
    /// download 的既有路径。
    pub async fn download_with_stem(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<&Path>,
        final_stem: &str,
        on_event: Option<ProgressCallback>,
    ) -> Result<PathBuf> {
        download::download(self, media, out_dir, Some(final_stem), on_event).await
    }

    // ---------- 批量（M3-2） ----------

    /// 批量下载已解析列表：逐条 resolve -> 限并发下载 -> 汇总报告。
    ///
    /// 语义见 batch 模块文档：并发 1..=3、已完成跳过、单项失败隔离、共享 control
    /// 的批量暂停/取消、命名模板与目录分层、批量进度事件聚合。**单项错误不返回
    /// Err**（进报告 `BatchOutcome::Failed`）；只有配置错误（命名模板非法）与
    /// 批量输出目录创建失败才 Err。
    pub async fn download_many(
        &self,
        list: &MediaList,
        out_dir: Option<&Path>,
        options: BatchOptions,
        on_event: Option<BatchCallback>,
    ) -> Result<BatchReport> {
        batch::download_many(self, list, out_dir, options, on_event).await
    }

    /// 任务列表（store list_tasks 透传；completed=false 为进行中表）。
    pub fn list_tasks(&self, completed: bool, limit: Option<usize>) -> Result<Vec<StoredTask>> {
        self.store.list_tasks(completed, limit)
    }

    /// 删除一条任务记录（CLI tasks clean / GUI 清理用；completed 选择删哪张表）。
    ///
    /// 语义与 store 一致：先丢弃该任务的待定快照再删，避免对已删行做 UPDATE；
    /// 删除**未完成**任务（completed=false）时，尽力清理磁盘上残留的 `video_/audio_/
    /// output_/remux_` 临时文件以回收空间；已完成任务绝不误删交付成品。
    pub fn delete_task(&self, task_id: &str, completed: bool) -> Result<()> {
        let temp_dir = if !completed {
            self.store
                .get_task(task_id)?
                .and_then(|task| task.delivery_dir)
                .or_else(|| Some(self.config.output_dir.clone()))
        } else {
            None
        };
        self.store.delete_task(task_id, completed)?;
        if let Some(dir) = temp_dir {
            download::cleanup_task_temp_files(&dir, task_id);
        }
        Ok(())
    }

    /// 取走异步写错误槽（界面层展示/记日志）。
    pub fn take_store_errors(&self) -> Vec<Error> {
        self.store.take_errors()
    }

    /// 确定性关闭（flush 全部已排队写 + join 写线程）。
    pub fn shutdown(&self) -> Result<()> {
        self.store.shutdown()
    }

    /// 用稳定身份重新取流：投稿按 cid 反查分P，番剧按 ep_id 重取。
    ///
    /// 供 download 的 ReResolve 闭环与任务重试调用：优先按 `identity` 记录的
    /// `(qn, codecid, audio_id)` 精确还原选流偏好，避免手选画质在重取流时
    /// 漂移回默认画质；若原音质已因权限变化不可用，再回退到自动选音质
    /// （上层 download 会检测流规格变化并重置失配临时文件，防止跨流拼接）。
    pub(crate) async fn re_resolve(&self, identity: &TaskIdentity) -> Result<ResolvedMedia> {
        let target = match identity.kind {
            MediaKind::Bangumi => {
                let ep_id = identity.ep_id.ok_or_else(|| {
                    Error::fatal(0, "番剧任务身份缺 ep_id，无法重新取流（需重新输入链接）")
                })?;
                LinkTarget::BangumiEp { ep_id }
            }
            _ => {
                if identity.bvid.is_none() && identity.aid.is_none() {
                    return Err(Error::fatal(
                        0,
                        "任务身份缺 BV/av 号，无法重新取流（需重新输入链接）",
                    ));
                }
                let view = self
                    .resolver
                    .api()
                    .view(identity.bvid.clone(), identity.aid)
                    .await?;
                let page = locate_page(&view, identity.cid);
                LinkTarget::Video {
                    bvid: identity.bvid.clone().or(view.bvid.clone()),
                    aid: identity.aid.or(view.aid),
                    page,
                }
            }
        };
        let exact_pref = preference_from_identity(identity);
        let media = match self
            .resolver
            .resolve_target_with_pref(target.clone(), &exact_pref)
            .await
        {
            Ok(media) => media,
            Err(error) if exact_pref.audio_id.is_some() && error.message.contains("请求音质") =>
            {
                let mut fallback = exact_pref;
                fallback.audio_id = None;
                self.resolver
                    .resolve_target_with_pref(target, &fallback)
                    .await?
            }
            Err(error) => return Err(error),
        };
        verify_same_identity(identity, &media.identity)?;
        Ok(media)
    }

    /// 按任务身份重新解析（供 CLI/GUI 重试任务保留原分P、画质、编码与音质）。
    pub async fn resolve_for_identity(&self, identity: &TaskIdentity) -> Result<ResolvedMedia> {
        self.re_resolve(identity).await
    }
}

/// 从已持久化的任务身份还原选流偏好（重试/ReResolve 共用，避免回退成默认自动画质）。
pub fn preference_from_identity(identity: &TaskIdentity) -> StreamPreference {
    let mut pref = StreamPreference::default();
    if identity.qn == 0 && identity.audio_id != 0 {
        pref.audio_only = true;
    } else if identity.qn != 0 {
        pref.qn = Some(identity.qn);
    }
    if identity.codecid != 0 {
        let mut order = vec![identity.codecid];
        for codec in [13, 12, 7] {
            if !order.contains(&codec) {
                order.push(codec);
            }
        }
        pref.codec_order = order;
    }
    if identity.audio_id != 0 {
        pref.audio_id = Some(identity.audio_id);
        pref.prefer_hires = identity.audio_id == 30251;
        pref.prefer_dolby = identity.audio_id == 30250;
    }
    pref
}

/// 单任务子控制句柄的 RAII 守卫：下载结束/异常/取消离开作用域时自动从注册表移除。
pub(crate) struct TaskControlGuard {
    task_id: String,
    control: DownloadControl,
    registry: Arc<Mutex<HashMap<String, DownloadControl>>>,
}

impl TaskControlGuard {
    pub(crate) fn control(&self) -> &DownloadControl {
        &self.control
    }
}

impl Drop for TaskControlGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.registry.lock() {
            map.remove(&self.task_id);
        }
    }
}

/// `Arc<dyn ListApi>` 的本地新类型包装。
///
/// ListResolver 按值持有一个具体 ListApi 类型；Arc<dyn ListApi> 是外部类型，
/// 无法在 driver 里直接实现外部 trait（孤儿规则），故用本地包装层转发。
struct SharedListApi(Arc<dyn ListApi>);

impl ListApi for SharedListApi {
    fn fav_page(&self, media_id: u64, pn: u32) -> BoxFuture<'_, Result<ListPage>> {
        self.0.fav_page(media_id, pn)
    }

    fn season_page(
        &self,
        mid: u64,
        season_id: u64,
        page_num: u32,
    ) -> BoxFuture<'_, Result<ListPage>> {
        self.0.season_page(mid, season_id, page_num)
    }

    fn series_page(&self, mid: u64, series_id: u64, pn: u32) -> BoxFuture<'_, Result<ListPage>> {
        self.0.series_page(mid, series_id, pn)
    }

    fn space_page(
        &self,
        mid: u64,
        keyword: Option<String>,
        pn: u32,
        dm_seed: u64,
    ) -> BoxFuture<'_, Result<ListPage>> {
        self.0.space_page(mid, keyword, pn, dm_seed)
    }

    fn toview_page(&self) -> BoxFuture<'_, Result<ListPage>> {
        self.0.toview_page()
    }

    fn medialist_page(&self, biz_id: u64, cursor: Option<u64>) -> BoxFuture<'_, Result<ListPage>> {
        self.0.medialist_page(biz_id, cursor)
    }
}

/// 凭证存储（按配置选择后端；每次新建，vault 本身无状态）。
fn credential_store_for(config: &DriverConfig) -> CredentialStore {
    match config.vault_backend {
        VaultBackend::File => CredentialStore::file(&config.credentials_dir),
        VaultBackend::Keyring => CredentialStore::keyring(),
    }
}

/// 在 view.pages 里按 cid 反查分P 序号（1 起；找不到返回 None）。
fn locate_page(view: &ViewInfo, cid: u64) -> Option<u32> {
    if let Some(index) = view.pages.iter().position(|page| page.cid == cid) {
        return Some(view.pages[index].page.unwrap_or(index as u32 + 1));
    }
    if view.cid == Some(cid) {
        return Some(1);
    }
    None
}

/// 校验重新解析结果与任务身份一致：内容身份（kind/cid/bvid/aid/ep）必须相同，
/// qn/codecid/audio_id 允许随账号权益变化（同一集/同一分P 的内容身份不变）。
fn verify_same_identity(expected: &TaskIdentity, actual: &TaskIdentity) -> Result<()> {
    let same = expected.kind == actual.kind
        && expected.cid == actual.cid
        && expected.bvid == actual.bvid
        && expected.aid == actual.aid
        && expected.ep_id == actual.ep_id;
    if same {
        return Ok(());
    }
    Err(Error::fatal(
        -1,
        format!(
            "重新解析结果与任务身份不一致（期望 {}，实际 {}），已拒绝继续下载以免下错内容",
            describe_identity(expected),
            describe_identity(actual)
        ),
    ))
}

/// 身份人话描述（错误消息/日志用）。
fn describe_identity(identity: &TaskIdentity) -> String {
    format!(
        "kind={:?} bvid={:?} aid={:?} cid={} ep={:?}",
        identity.kind, identity.bvid, identity.aid, identity.cid, identity.ep_id
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ErrorKind;

    fn identity(cid: u64) -> TaskIdentity {
        TaskIdentity {
            kind: MediaKind::Video,
            bvid: Some("BV1xx411c7mD".into()),
            aid: Some(1),
            cid,
            ep_id: None,
            season_id: None,
            qn: 80,
            codecid: 7,
            audio_id: 30280,
        }
    }

    /// 任务 id 与 store 落库主键一致：同一身份稳定、不同身份不同。
    #[test]
    fn task_id_for_is_stable_and_matches_store_hash() {
        let id = identity(11);
        assert_eq!(task_id_for(&id), store::hash_id(&id));
        assert_eq!(task_id_for(&id), task_id_for(&id));
        assert_ne!(task_id_for(&id), task_id_for(&identity(22)));
        // 任务 id 不含 URL（D1：只存内容身份）。
        assert!(!task_id_for(&id).contains("http"));
    }

    #[test]
    fn locate_page_by_cid_then_index() {
        let view = ViewInfo {
            bvid: Some("BV1xx411c7mD".into()),
            aid: Some(1),
            cid: Some(11),
            pages: vec![
                resolver::PageInfo {
                    cid: 11,
                    page: Some(1),
                    ..Default::default()
                },
                resolver::PageInfo {
                    cid: 22,
                    page: None,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(locate_page(&view, 22), Some(2));
        assert_eq!(locate_page(&view, 11), Some(1));
        assert_eq!(locate_page(&view, 33), None);
    }

    #[test]
    fn identity_mismatch_is_fatal() {
        assert!(verify_same_identity(&identity(1), &identity(1)).is_ok());
        let err = verify_same_identity(&identity(1), &identity(2)).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Fatal);
        assert!(err.message.contains("不一致"));
    }

    #[test]
    fn identity_mismatch_on_ep_is_fatal() {
        let mut expected = identity(1);
        expected.kind = MediaKind::Bangumi;
        expected.ep_id = Some(100);
        let mut actual = expected.clone();
        actual.ep_id = Some(101);
        assert!(verify_same_identity(&expected, &actual).is_err());
    }

    #[test]
    fn invalid_manual_proxy_is_fatal_at_construction() {
        let dir = tempfile::tempdir().expect("临时目录");
        let config = DriverConfig::with_data_dir(dir.path())
            .with_proxy(ProxyMode::Manual("::bad-proxy::".into()));
        let err = match Driver::new(config) {
            Ok(_) => panic!("非法代理应在构建客户端时失败"),
            Err(error) => error,
        };
        assert_eq!(err.kind, ErrorKind::Fatal);
        assert!(
            err.message.contains("代理配置非法"),
            "实际: {}",
            err.message
        );
    }

    #[test]
    fn valid_manual_proxy_constructs_driver_without_connecting() {
        let dir = tempfile::tempdir().expect("临时目录");
        let config = DriverConfig::with_data_dir(dir.path())
            .with_proxy(ProxyMode::Manual("http://127.0.0.1:7890".into()))
            .with_rate_limit(1024.0 * 1024.0);
        let driver = Driver::new(config).expect("合法代理 URL 应能构建（构造期不连接）");
        assert_eq!(
            driver.config().proxy,
            ProxyMode::Manual("http://127.0.0.1:7890".into())
        );
        assert_eq!(driver.config().engine.rate_bps, 1024.0 * 1024.0);
    }

    #[test]
    fn preference_from_identity_locks_exact_rendition() {
        let mut id = identity(11);
        id.qn = 80;
        id.codecid = 7;
        id.audio_id = 30251;
        let pref = preference_from_identity(&id);
        assert_eq!(pref.qn, Some(80));
        assert_eq!(pref.codec_order.first().copied(), Some(7));
        assert_eq!(pref.audio_id, Some(30251));
        assert!(pref.prefer_hires);
        assert!(!pref.prefer_dolby);
    }

    #[test]
    fn delete_unfinished_task_cleans_temp_files_but_completed_keeps_delivery() {
        let dir = tempfile::tempdir().expect("临时目录");
        let data_dir = dir.path().join("data");
        let out_dir = dir.path().join("out");
        std::fs::create_dir_all(&out_dir).unwrap();
        let config = DriverConfig::with_data_dir(&data_dir).with_output_dir(&out_dir);
        let driver = Driver::new(config).unwrap();

        let id = identity(99);
        let tid = task_id_for(&id);
        let mut stored = StoredTask::new(&tid, id.clone(), "清理测试", 1000);
        stored.delivery_dir = Some(out_dir.clone());
        driver.store().add_task(&stored).unwrap();

        let v_tmp = out_dir.join(format!("video_{tid}.m4s"));
        let a_tmp = out_dir.join(format!("audio_{tid}.m4a"));
        let o_tmp = out_dir.join(format!("output_{tid}.mp4"));
        let final_mp4 = out_dir.join("成品视频.mp4");
        std::fs::write(&v_tmp, b"v").unwrap();
        std::fs::write(&a_tmp, b"a").unwrap();
        std::fs::write(&o_tmp, b"o").unwrap();
        std::fs::write(&final_mp4, b"final").unwrap();

        driver.delete_task(&tid, false).unwrap();
        assert!(!v_tmp.exists());
        assert!(!a_tmp.exists());
        assert!(!o_tmp.exists());
        assert!(final_mp4.exists(), "成品视频不得被误删");

        // 已完成任务删除记录时不得删除交付成品。
        driver.store().add_task(&stored).unwrap();
        driver
            .store()
            .complete_task_with_path(&tid, 2000, Some(final_mp4.clone()))
            .unwrap();
        driver.delete_task(&tid, true).unwrap();
        assert!(final_mp4.exists());
    }
}
