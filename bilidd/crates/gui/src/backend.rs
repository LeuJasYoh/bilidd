//! 内核接缝：命令层只依赖这个 trait（生产 = Driver，测试 = 脚本桩，夹具 = FixtureBackend）。
//!
//! 为什么不让命令直接调 Driver：
//! - Tauri 命令需要可离线单测（R10）：脚本桩按调用返回固定数据/事件，不发真实请求；
//! - Driver 是泛型 + 私有字段（仅 Driver::with_parts 可注入，且需要 net/session/engine
//!   等内部 crate 的类型），GUI 不应为了测试引入整条内核构造链；
//! - 门面方法签名集中在这里，G4 前端契约一眼可见。

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use contract::{ResolvedMedia, Result, StreamPreference, TaskIdentity};
use driver::{
    BatchCallback, BatchOptions, BatchReport, Driver, LoginState, MediaList, ProgressCallback,
    QrLoginFlow, QrPollOutcome, RefreshOutcome, StoredTask,
};

/// 命令层内核接缝（异步方法；实现必须 Send + Sync）。
#[async_trait]
pub trait Backend: Send + Sync {
    // ---------- 登录 ----------
    /// 启动恢复：读凭证 -> 装 jar -> nav 校验。None = 从未登录。
    async fn login_status(&self) -> Result<Option<LoginState>>;
    /// 申请扫码二维码流程。
    async fn login_qr(&self) -> Result<QrLoginFlow>;
    /// 轮询一次扫码状态（成功时凭证已落盘）。
    async fn login_poll(&self, flow: &QrLoginFlow) -> Result<QrPollOutcome>;
    /// Cookie 粘贴登录（nav 校验通过才落盘）。
    async fn login_cookie(&self, raw: &str) -> Result<LoginState>;
    /// 强制刷新 cookie 四步。
    async fn refresh(&self) -> Result<RefreshOutcome>;
    /// 导入凭证包（加密落盘 + 装入共享 jar）。
    fn import_credentials(
        &self,
        cookies: &[(String, String)],
        refresh_token: Option<String>,
    ) -> Result<()>;

    // ---------- 解析 ----------
    /// 完整解析（含真实档位/文件规格）。
    async fn resolve(&self, input: &str) -> Result<ResolvedMedia>;
    /// 按**本次传入**的选流偏好解析（GUI 下载页手选画质/编码/音质的落点）。
    ///
    /// 只覆盖本次解析的选流偏好，不改动 Driver 构造时的配置；不手选时命令层
    /// 仍走 [`Backend::resolve`]。
    async fn resolve_with(&self, input: &str, pref: StreamPreference) -> Result<ResolvedMedia>;
    /// 列表解析（收藏夹/合集/系列/空间/稍后再看/合集列表）。
    async fn resolve_list(&self, input: &str) -> Result<MediaList>;

    // ---------- 下载 ----------
    /// 单任务下载（回调进度；返回交付路径）。
    async fn download(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<PathBuf>,
        on_event: Option<ProgressCallback>,
    ) -> Result<PathBuf>;
    /// 指定交付主干的单任务下载（命名模板渲染结果）。
    async fn download_with_stem(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<PathBuf>,
        final_stem: &str,
        on_event: Option<ProgressCallback>,
    ) -> Result<PathBuf>;
    /// 批量下载（回调批量事件；单项失败进报告不返回 Err）。
    async fn download_many(
        &self,
        list: &MediaList,
        out_dir: Option<PathBuf>,
        options: BatchOptions,
        on_event: Option<BatchCallback>,
    ) -> Result<BatchReport>;

    // ---------- 控制 ----------
    /// 暂停全部（单进程共享 DownloadControl）。
    fn pause(&self) -> bool;
    /// 恢复全部。
    fn resume(&self) -> bool;
    /// 取消全部（终态）。
    fn cancel(&self) -> bool;

    // ---------- 任务库 ----------
    /// 任务列表（completed=false 为进行中表）。
    fn list_tasks(&self, completed: bool, limit: Option<usize>) -> Result<Vec<StoredTask>>;
    /// 删除一条任务记录（completed 选择删哪张表）。
    fn delete_task(&self, task_id: &str, completed: bool) -> Result<()>;
    /// 取走异步写错误槽。
    fn take_store_errors(&self) -> Vec<contract::Error>;
    /// 稳定任务 id（与 store 主键一致）。
    fn task_id_for(&self, identity: &TaskIdentity) -> String;
    /// 确定性关闭（flush 写队列）。
    fn shutdown(&self) -> Result<()>;
}

/// 生产实现：包一层 driver 门面。
pub struct DriverBackend {
    driver: Arc<Driver>,
}

impl DriverBackend {
    /// 由已构造的 Driver 建立接缝。
    pub fn new(driver: Driver) -> Self {
        Self {
            driver: Arc::new(driver),
        }
    }

    /// 共享同一个 Driver（事件回调/命令共用）。
    pub fn from_shared(driver: Arc<Driver>) -> Self {
        Self { driver }
    }

    /// 底层 Driver（诊断用）。
    pub fn driver(&self) -> &Arc<Driver> {
        &self.driver
    }
}

#[async_trait]
impl Backend for DriverBackend {
    async fn login_status(&self) -> Result<Option<LoginState>> {
        self.driver.login_status().await
    }

    async fn login_qr(&self) -> Result<QrLoginFlow> {
        self.driver.login_qr().await
    }

    async fn login_poll(&self, flow: &QrLoginFlow) -> Result<QrPollOutcome> {
        self.driver.login_poll_now(flow).await
    }

    async fn login_cookie(&self, raw: &str) -> Result<LoginState> {
        self.driver.login_cookie(raw).await
    }

    async fn refresh(&self) -> Result<RefreshOutcome> {
        self.driver.refresh().await
    }

    fn import_credentials(
        &self,
        cookies: &[(String, String)],
        refresh_token: Option<String>,
    ) -> Result<()> {
        self.driver.import_credentials(cookies, refresh_token)
    }

    async fn resolve(&self, input: &str) -> Result<ResolvedMedia> {
        self.driver.resolve(input).await
    }

    async fn resolve_with(&self, input: &str, pref: StreamPreference) -> Result<ResolvedMedia> {
        self.driver.resolve_with(input, pref).await
    }

    async fn resolve_list(&self, input: &str) -> Result<MediaList> {
        self.driver.resolve_list(input).await
    }

    async fn download(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<PathBuf>,
        on_event: Option<ProgressCallback>,
    ) -> Result<PathBuf> {
        self.driver
            .download(media, out_dir.as_deref(), on_event)
            .await
    }

    async fn download_with_stem(
        &self,
        media: &ResolvedMedia,
        out_dir: Option<PathBuf>,
        final_stem: &str,
        on_event: Option<ProgressCallback>,
    ) -> Result<PathBuf> {
        self.driver
            .download_with_stem(media, out_dir.as_deref(), final_stem, on_event)
            .await
    }

    async fn download_many(
        &self,
        list: &MediaList,
        out_dir: Option<PathBuf>,
        options: BatchOptions,
        on_event: Option<BatchCallback>,
    ) -> Result<BatchReport> {
        // driver 的批量 future 内部持有 Pin<Box<dyn Future>>（非 Send），不能直接在
        // tauri/tokio 的多线程 async 命令里 await。这里用专职线程 + 单线程 runtime
        // 运行批量管线（每批一个线程，批量生命周期内独占），结果经 oneshot 送回。
        let driver = self.driver.clone();
        let list = list.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("bilidd-batch".to_owned())
            .spawn(move || {
                let result = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(driver.download_many(
                        &list,
                        out_dir.as_deref(),
                        options,
                        on_event,
                    )),
                    Err(error) => Err(contract::Error::fatal(
                        0,
                        format!("批量任务运行时创建失败: {error}"),
                    )),
                };
                let _ = tx.send(result);
            })
            .map_err(|error| contract::Error::fatal(0, format!("启动批量任务线程失败: {error}")))?;
        rx.await
            .map_err(|_| contract::Error::fatal(0, "批量任务线程中断（未返回结果）"))?
    }

    fn pause(&self) -> bool {
        self.driver.control().pause()
    }

    fn resume(&self) -> bool {
        self.driver.control().resume()
    }

    fn cancel(&self) -> bool {
        self.driver.control().cancel()
    }

    fn list_tasks(&self, completed: bool, limit: Option<usize>) -> Result<Vec<StoredTask>> {
        self.driver.list_tasks(completed, limit)
    }

    fn delete_task(&self, task_id: &str, completed: bool) -> Result<()> {
        self.driver.delete_task(task_id, completed)
    }

    fn take_store_errors(&self) -> Vec<contract::Error> {
        self.driver.take_store_errors()
    }

    fn task_id_for(&self, identity: &TaskIdentity) -> String {
        driver::task_id_for(identity)
    }

    fn shutdown(&self) -> Result<()> {
        self.driver.shutdown()
    }
}
