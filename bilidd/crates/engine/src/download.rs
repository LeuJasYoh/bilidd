//! 分块下载引擎主循环（D8 五不变量落地）。
//!
//! ## 结构
//!
//! - Engine：配置 + 传输 + 控制 + 全局令牌桶；同一 Engine 可反复调用
//!   download（每次一个任务），任务级 seq 计数器跨轮次保持单调。
//! - RunState：单次下载的运行态（offset 表 / 分块规划 / 测速 / 上报器 /
//!   generation 凭证）。
//! - 文件粒度串行（video → audio）：offset 键按角色隔离，串行天然无锁，
//!   错误语义清晰；"简单并发"留到 M2 批量标准时再评估。
//!
//! ## 一次 download 的流程
//!
//! 1. 解析每个文件的 size（FileSpec::size 缺省时用 Range bytes=0-0
//!    探测），建 ChunkPlan 并交叉校验；
//! 2. 初始快照（Downloading，带种子 offset）→ 调用方/界面立刻看到续传位置；
//! 3. 逐文件：不变量③（文件消失清零）→ 打开文件 → 不变量②③（按真实长度
//!    clamp）→ 逐块下载；
//! 4. 每块：令牌桶预扣 → Range 请求 → 校验/裁决（classify）→ 每 1MiB
//!    flush 后 commit → 上报进度；
//! 5. 块级 RetryBlock 退避 1/2/4/8s 后重试，耗尽升任务级 30→300s；
//!    ReResolve/Fatal 立即上抛（绝不重试死链接）；
//! 6. 完成发 Completed；失败发 Failed/暂停发 Paused 后上抛。
//!
//! ## M2 增量（健壮性）
//!
//! - **动态块大小**（sizing）：请求长度 = min(动态块, 逻辑槽剩余)，初始 4MiB，
//!   每次成功传输后按实测速率决策下一块（0.5x~2x、[512KiB, 4MiB]）；
//!   `dynamic_chunk_size=false` 时固定 4MiB（M1 行为）。
//! - **持续低速**（lowspeed）：每次成功传输喂给 3s 窗口检测器；窗口速度连续
//!   低于阈值（默认 50KiB/s）→ 上抛 `ReResolve`，由 driver 换 CDN 重取流；
//!   已 commit 的 offset 保留（快照照常上报），不是失败丢进度。
//! - **文件访问硬化**（fsretry/recovery）：open/write/flush/set_len/seek 对
//!   EACCES/EINVAL 少量重试、其余 IO 错误 Fatal；启动时用真实文件长度校正
//!   offset（含"文件消失只清该文件"和"长度不足截断到最后一致位置"）。

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use contract::{Error, ErrorKind, FileSpec, ProgressSink, ProgressSnapshot, Result, TaskStatus};

use crate::backoff;
use crate::bucket::TokenBucket;
use crate::chunk::{self, ChunkPlan};
use crate::classify::{self, RangeVerdict};
use crate::control::{self, DownloadControl, GenerationToken};
use crate::fsretry;
use crate::lowspeed::{LowSpeedConfig, LowSpeedDetector};
use crate::offset::OffsetTable;
use crate::progress::{NoopSink, PlanSet, Reporter};
use crate::recovery::{self, FileProbe, ProbeOutcome};
use crate::sizing::{ChunkSizeConfig, ChunkSizer};
use crate::speed::SpeedMeter;
use crate::transport::{RangeRequest, RangeTransport};

/// 引擎配置。生产默认值钉死 D8 参数；测试可用 EngineConfig::for_test
/// 把退避压到毫秒级（不改变算法）。
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// 确认落盘粒度（默认 1MiB，D8①）。
    pub flush_interval: u64,
    /// 块级计费尝试上限（默认 5：1/2/4/8s 四次退避 + 第五次失败升任务级）。
    pub max_chunk_attempts: u32,
    /// 单块轮次硬上限（默认 20，防"每轮 1 字节"永远下不完）。
    pub max_rounds: u32,
    /// 任务级重试上限（默认 5：30/60/120/240/300s）。
    pub max_task_retries: u32,
    /// 块级退避基数（默认 1s → 1/2/4/8s，封顶 8s）。
    pub block_backoff_base: Duration,
    /// 任务级退避基数（默认 30s → 30/60/120/240/300s，封顶 300s）。
    pub task_backoff_base: Duration,
    /// 全局限速（字节/秒；0 = 不限）。
    pub rate_bps: f64,
    /// M2 动态块大小开关（默认开；false = 固定 4MiB，退回 M1 行为）。
    pub dynamic_chunk_size: bool,
    /// M2 动态块大小下界（默认 512KiB；构造时夹到 [512KiB, 4MiB]）。
    pub chunk_size_min: u64,
    /// M2 动态块大小上界（默认 4MiB，同时是初始块大小）。
    pub chunk_size_max: u64,
    /// M2 持续低速检测窗口（毫秒；默认 3000；0 = 禁用）。
    pub low_speed_window_ms: u64,
    /// M2 持续低速阈值（字节/秒；默认 50KiB/s；<=0 = 禁用）。
    pub low_speed_threshold_bps: f64,
    /// M2 文件访问错误重试次数（含首次；默认 3，仅 EACCES/EINVAL 类错误重试）。
    pub file_access_retries: u32,
    /// M2 文件访问重试间隔基数（默认 10ms；按次数线性递增，封顶 200ms）。
    pub file_access_retry_delay: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            flush_interval: chunk::FLUSH_INTERVAL,
            max_chunk_attempts: backoff::MAX_CHUNK_ATTEMPTS,
            max_rounds: backoff::MAX_ROUNDS,
            max_task_retries: backoff::MAX_TASK_RETRIES,
            block_backoff_base: Duration::from_secs(1),
            task_backoff_base: Duration::from_secs(30),
            rate_bps: 0.0,
            dynamic_chunk_size: true,
            chunk_size_min: crate::sizing::MIN_CHUNK_SIZE,
            chunk_size_max: crate::sizing::MAX_CHUNK_SIZE,
            low_speed_window_ms: crate::lowspeed::DEFAULT_WINDOW_MS,
            low_speed_threshold_bps: crate::lowspeed::DEFAULT_THRESHOLD_BPS,
            file_access_retries: fsretry::DEFAULT_FILE_ACCESS_RETRIES,
            file_access_retry_delay: Duration::from_millis(10),
        }
    }
}

impl EngineConfig {
    /// 离线/集成测试用：毫秒级退避、不限速（算法与生产完全一致）。
    pub fn for_test() -> Self {
        Self {
            block_backoff_base: Duration::from_millis(1),
            task_backoff_base: Duration::from_millis(2),
            file_access_retry_delay: Duration::from_millis(1),
            ..Self::default()
        }
    }
}

/// 一个待下载文件：spec（URL/size/角色）+ 落盘路径。
#[derive(Debug, Clone)]
pub struct FileTarget {
    /// resolver 产出的易变文件规格。
    pub spec: FileSpec,
    /// 目标路径（engine 直接写入；临时名/最终名由调用方决定）。
    pub path: PathBuf,
}

impl FileTarget {
    /// 构造。
    pub fn new(spec: FileSpec, path: impl Into<PathBuf>) -> Self {
        Self {
            spec,
            path: path.into(),
        }
    }
}

/// 一次下载请求。
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    /// 任务 id（进度快照主键，store latest-wins 用）。
    pub task_id: String,
    /// 待下载文件（角色必须唯一）。
    pub files: Vec<FileTarget>,
    /// 续传种子：store 快照的 chunk_offsets。
    pub seed_offsets: BTreeMap<String, u64>,
    /// seq 起点：进程重启后从 store 快照 seq 接续（0 = 进程内自增）。
    pub seq_start: u64,
    /// 可选任务级控制句柄（通常由 engine.control().child() 派生；None 用引擎全局控制）。
    pub control: Option<DownloadControl>,
}

impl DownloadRequest {
    /// 新任务。
    pub fn new(task_id: impl Into<String>, files: Vec<FileTarget>) -> Self {
        Self {
            task_id: task_id.into(),
            files,
            seed_offsets: BTreeMap::new(),
            seq_start: 0,
            control: None,
        }
    }

    /// 注入任务级控制句柄（单任务暂停/取消不影响其它并发任务）。
    pub fn with_control(mut self, control: DownloadControl) -> Self {
        self.control = Some(control);
        self
    }

    /// 注入续传 offset 表。
    pub fn with_seed(mut self, offsets: OffsetTable) -> Self {
        self.seed_offsets = offsets.into_map();
        self
    }

    /// 从 store 进度快照恢复：offset 表 + seq 起点一起接续。
    pub fn with_seed_snapshot(mut self, snapshot: &ProgressSnapshot) -> Self {
        self.seed_offsets = snapshot.chunk_offsets.clone();
        self.seq_start = snapshot.seq;
        self
    }

    /// 指定 seq 起点（进程重启接续用；进程内计数器取 max）。
    pub fn with_seq_start(mut self, seq: u64) -> Self {
        self.seq_start = seq;
        self
    }
}

/// 一次下载的结果。
#[derive(Debug, Clone)]
pub struct DownloadReport {
    /// 任务 id。
    pub task_id: String,
    /// 最终 offset 表（调用方也可从最终快照里取）。
    pub offsets: OffsetTable,
    /// 已确认落盘总字节。
    pub downloaded_bytes: u64,
    /// 总字节（所有文件 size 之和）。
    pub total_bytes: u64,
    /// 是否全部完成。
    pub completed: bool,
    /// 最终快照（Completed）。
    pub snapshot: ProgressSnapshot,
}

/// 下载引擎（Clone 共享 transport/control/桶/seq 计数器）。
#[derive(Clone)]
pub struct Engine {
    config: EngineConfig,
    transport: Arc<dyn RangeTransport>,
    control: DownloadControl,
    bucket: TokenBucket,
    /// task_id → 跨轮次单调 seq 计数器（进程内）。
    seqs: Arc<Mutex<HashMap<String, Arc<AtomicU64>>>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("config", &self.config)
            .field("control", &self.control)
            .finish_non_exhaustive()
    }
}

/// 单次下载的运行态。
struct RunState {
    offsets: OffsetTable,
    plans: PlanSet,
    reporter: Reporter,
    speed: SpeedMeter,
    /// M2：动态块大小会话状态（每个文件开始时重置为初始 4MiB）。
    sizer: ChunkSizer,
    /// M2：持续低速检测器（每个文件开始时重置；注入毫秒时钟可离线测试）。
    low_speed: LowSpeedDetector,
    start: Instant,
    control: DownloadControl,
    ticket: GenerationToken,
}

impl RunState {
    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// 上报当前进度（seq 单调由 Reporter 保证）。
    fn emit(&mut self, status: TaskStatus) -> ProgressSnapshot {
        let downloaded = self.plans.downloaded(&self.offsets);
        let total = self.plans.total_bytes();
        let now = self.now_ms();
        let speed = self.speed.speed_bps(now);
        self.reporter
            .emit(status, downloaded, Some(total), speed, &self.offsets)
    }
}

impl Engine {
    /// 新引擎（自建控制句柄，rate 来自配置）。
    pub fn new(config: EngineConfig, transport: Arc<dyn RangeTransport>) -> Self {
        let control = DownloadControl::new();
        let bucket = TokenBucket::with_halt(config.rate_bps, control.halt_flag());
        Self {
            config,
            transport,
            control,
            bucket,
            seqs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 用外部控制句柄构造（调用方跨多次 download 持有 pause/resume/cancel）。
    pub fn with_control(
        config: EngineConfig,
        transport: Arc<dyn RangeTransport>,
        control: DownloadControl,
    ) -> Self {
        let bucket = TokenBucket::with_halt(config.rate_bps, control.halt_flag());
        Self {
            config,
            transport,
            control,
            bucket,
            seqs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 配置只读。
    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// 控制句柄（pause/resume/cancel）。
    pub fn control(&self) -> &DownloadControl {
        &self.control
    }

    /// 暂停（下轮 download 前需 resume）。
    pub fn pause(&self) -> bool {
        self.control.pause()
    }

    /// 恢复。
    pub fn resume(&self) -> bool {
        self.control.resume()
    }

    /// 取消（终态）。
    pub fn cancel(&self) -> bool {
        self.control.cancel()
    }

    /// 运行中调速（0 = 不限）。
    pub fn set_rate(&self, rate_bps: f64) {
        self.bucket.set_rate(rate_bps);
    }

    /// 当前速率。
    pub fn rate_bps(&self) -> f64 {
        self.bucket.rate()
    }

    /// M2 动态块大小配置（由 EngineConfig 派生并夹到合法边界）。
    fn chunk_size_config(&self) -> ChunkSizeConfig {
        ChunkSizeConfig::new(
            self.config.dynamic_chunk_size,
            self.config.chunk_size_min,
            self.config.chunk_size_max,
        )
    }

    /// M2 持续低速检测配置（窗口/阈值可配，0 = 禁用）。
    fn low_speed_config(&self) -> LowSpeedConfig {
        LowSpeedConfig::new(
            self.config.low_speed_window_ms,
            self.config.low_speed_threshold_bps,
        )
    }

    /// 带少量重试的文件操作：仅 EACCES/EINVAL 类错误重试，其余立即 Fatal。
    /// 传入的操作必须幂等或可安全重放（open/seek+write 同段/flush/set_len）。
    fn io_retry<T>(
        &self,
        context: &str,
        path: &Path,
        op: impl FnMut() -> std::io::Result<T>,
    ) -> Result<T> {
        fsretry::retry_file_access(
            context,
            path,
            self.config.file_access_retries,
            self.config.file_access_retry_delay,
            op,
        )
    }

    /// 启动时探测目标文件（M2 硬化）：只有 NotFound 才算"文件消失"；
    /// 访问错误重试后仍失败 → Fatal，**绝不清零 offsets**（那才是真丢进度）。
    fn probe_target(&self, path: &Path) -> Result<FileProbe> {
        let result = fsretry::retry_file_access_io(
            self.config.file_access_retries,
            self.config.file_access_retry_delay,
            || std::fs::metadata(path).map(|meta| meta.len()),
        );
        match recovery::classify_metadata(&result) {
            ProbeOutcome::Missing => Ok(FileProbe::Missing),
            ProbeOutcome::Len(len) => Ok(FileProbe::Len(len)),
            ProbeOutcome::Error => {
                let err = result.expect_err("ProbeOutcome::Error 必然对应 Err");
                Err(fsretry::io_error("探测目标文件", path, &err))
            }
        }
    }

    /// 取（或新建）任务级 seq 计数器；seq_start 来自持久化快照。
    fn seq_counter(&self, task_id: &str, seq_start: u64) -> Arc<AtomicU64> {
        let mut map = self.seqs.lock().unwrap_or_else(|p| p.into_inner());
        let counter = map
            .entry(task_id.to_owned())
            .or_insert_with(|| Arc::new(AtomicU64::new(seq_start)));
        // 进程重启/换 Engine 时 counters 为空，用快照 seq 抬起起点。
        if seq_start > counter.load(Ordering::SeqCst) {
            counter.store(seq_start, Ordering::SeqCst);
        }
        counter.clone()
    }

    /// 下载一组文件（串行）。返回时文件已完整落盘并 flush；合并归 mux。
    pub async fn download(
        &self,
        req: &DownloadRequest,
        sink: Option<Arc<dyn ProgressSink>>,
    ) -> Result<DownloadReport> {
        let sink: Arc<dyn ProgressSink> = sink.unwrap_or_else(|| Arc::new(NoopSink));
        let counter = self.seq_counter(&req.task_id, req.seq_start);
        let control = req.control.clone().unwrap_or_else(|| self.control.clone());
        let mut st = RunState {
            offsets: OffsetTable::from_map(req.seed_offsets.clone()),
            plans: PlanSet::new(),
            reporter: Reporter::with_counter(&req.task_id, sink, counter),
            speed: SpeedMeter::new(),
            sizer: ChunkSizer::new(self.chunk_size_config()),
            low_speed: LowSpeedDetector::new(self.low_speed_config()),
            start: Instant::now(),
            ticket: control.ticket(),
            control,
        };
        // 初始快照：让界面/store 立刻看到续传种子位置。
        st.emit(TaskStatus::Downloading);

        let result = async {
            self.resolve_plans(&mut st, &req.files).await?;
            st.emit(TaskStatus::Downloading);
            for target in &req.files {
                self.wait_running(&st)?;
                self.download_file(&mut st, target).await?;
            }
            Ok(())
        }
        .await;

        match result {
            Ok(()) => {
                let snapshot = st.emit(TaskStatus::Completed);
                Ok(DownloadReport {
                    task_id: req.task_id.clone(),
                    offsets: st.offsets.clone(),
                    downloaded_bytes: snapshot.downloaded_bytes,
                    total_bytes: snapshot.total_bytes.unwrap_or(0),
                    completed: true,
                    snapshot,
                })
            }
            Err(e) => {
                // 暂停 → Paused（进度保留）；其余（含取消）→ Failed。
                let status = if control::is_paused(&e) {
                    TaskStatus::Paused
                } else {
                    TaskStatus::Failed
                };
                st.emit(status);
                // 不变量⑤：失败 bump 本任务 generation，使本任务在飞块任务自我丢弃（不误伤其它并发任务）。
                if !control::is_paused(&e) && !control::is_cancelled(&e) {
                    st.control.bump_generation();
                }
                Err(e)
            }
        }
    }

    /// 解析/校验每个文件的分块规划（size 缺省时探测）。
    async fn resolve_plans(&self, st: &mut RunState, files: &[FileTarget]) -> Result<()> {
        for target in files {
            let role = chunk::role_str(target.spec.role);
            if st.plans.contains(role) {
                return Err(Error::fatal(0, format!("重复的文件角色: {role}")));
            }
            let size = match target.spec.size {
                Some(size) => size,
                None => self.probe_size(&target.spec.url).await?,
            };
            let plan = ChunkPlan::new(size);
            if !plan.cross_check() {
                // 借 yt-dlp fragment.py:195-205 的"索引×文件大小"自洽校验。
                return Err(Error::fatal(
                    0,
                    format!("分块规划自校验失败: role={role} size={size}"),
                ));
            }
            st.plans.insert(role, plan);
        }
        Ok(())
    }

    /// Range bytes=0-0 探测远端文件大小（FileSpec::size 缺省时）。
    async fn probe_size(&self, url: &str) -> Result<u64> {
        let resp = self
            .transport
            .fetch_range(&RangeRequest::new(url.to_owned(), 0, 0))
            .await?;
        classify::size_from_probe(&resp)
    }

    /// 检查"运行中 + 本凭证未过期"。
    ///
    /// 暂停/取消语义：**立即上抛错误**（快照已带 offset 表），由调用方持久化
    /// 后择机重跑；不一味挂起等待，避免 CLI/队列层把暂停当成"卡住"。
    /// （需要挂起等待的调用方可用 control().wait_until_running()。）
    fn wait_running(&self, st: &RunState) -> Result<()> {
        st.control.check()?;
        if st.control.is_stale(&st.ticket) {
            return Err(control::stale_error());
        }
        Ok(())
    }

    /// 下载单个文件（含任务级重试 + M2 跨进程恢复硬化）。
    async fn download_file(&self, st: &mut RunState, target: &FileTarget) -> Result<()> {
        let role = chunk::role_str(target.spec.role);
        let plan = st
            .plans
            .get(role)
            .ok_or_else(|| Error::fatal(0, format!("缺失分块规划: {role}")))?
            .clone();

        if let Some(parent) = target.path.parent() {
            if !parent.as_os_str().is_empty() {
                self.io_retry("创建下载目录", parent, || {
                    std::fs::create_dir_all(parent)
                })?;
            }
        }

        // M2：每个文件重新开始动态块大小与低速检测（上一个文件的速率不代表本文件）。
        st.sizer.reset();
        st.low_speed.reset();

        // 不变量③ + M2 硬化：只有"文件不存在"才清零 offset；EACCES/EINVAL 等
        // 访问错误重试后 Fatal，绝不当成文件消失（否则真丢进度）。
        let probe = self.probe_target(&target.path)?;
        if probe == FileProbe::Missing && st.offsets.clear_role(role) {
            st.emit(TaskStatus::Downloading);
        }

        let mut file = self.io_retry("打开目标文件", &target.path, || {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&target.path)
        })?;

        // 文件比规划长（旧内容）→ 截断；再按真实长度校正记录值（不变量②③）。
        let mut actual_len = self.io_retry("读取文件长度", &target.path, || {
            file.metadata().map(|meta| meta.len())
        })?;
        if actual_len > plan.size {
            self.io_retry("截断超长文件", &target.path, || {
                file.set_len(plan.size)
            })?;
            actual_len = plan.size;
        }
        // M2 启动一致性校验：tmp 文件长度 < offsets 蕴含量 → 截断到最后一致位置。
        let report =
            recovery::reconcile_with_file(&mut st.offsets, role, &plan, FileProbe::Len(actual_len));
        if report.changed() {
            st.emit(TaskStatus::Downloading);
        }

        let mut task_retries = 0u32;
        loop {
            self.wait_running(st)?;
            let before = st.offsets.downloaded_role(role, &plan);
            match self.attempt_file(st, target, &mut file, &plan).await {
                Ok(()) => {
                    self.io_retry("对齐文件长度", &target.path, || {
                        file.set_len(plan.size)
                    })?;
                    self.io_retry("最终 flush", &target.path, || file.flush())?;
                    st.emit(TaskStatus::Downloading);
                    return Ok(());
                }
                Err(e) if e.kind != ErrorKind::RetryBlock => return Err(e),
                Err(e) => {
                    let after = st.offsets.downloaded_role(role, &plan);
                    if after > before {
                        // 有进展的轮次免费：不计任务级配额、不退避，继续跑。
                        task_retries = 0;
                        continue;
                    }
                    if task_retries >= self.config.max_task_retries {
                        return Err(e);
                    }
                    st.control
                        .sleep_interruptible(backoff::task_backoff(
                            task_retries,
                            self.config.task_backoff_base,
                        ))
                        .await?;
                    task_retries += 1;
                }
            }
        }
    }

    /// 一次"从头到尾把缺的块补齐"的尝试（任务级重试的单元）。
    async fn attempt_file(
        &self,
        st: &mut RunState,
        target: &FileTarget,
        file: &mut File,
        plan: &ChunkPlan,
    ) -> Result<()> {
        let role = chunk::role_str(target.spec.role);
        for index in 0..plan.count {
            let key = chunk::chunk_key(role, index);
            let capacity = plan.capacity(index);
            let mut written = st.offsets.get_clamped(&key, capacity);
            if written >= capacity {
                continue;
            }
            let (start, end) = plan
                .range(index)
                .ok_or_else(|| Error::fatal(0, format!("块索引越界: {key}")))?;
            let mut billed = 0u32;
            let mut rounds = 0u32;

            loop {
                rounds += 1;
                if rounds > self.config.max_rounds {
                    return Err(Error::retry_block(0, format!("块 {key} 轮次耗尽")));
                }
                self.wait_running(st)?;

                // 块内续传：从 start+written 请求到槽尾（D8）；M2 动态块大小
                // 只把"本次请求长度"收窄到 min(动态块, 槽剩余)，绝不跨逻辑槽。
                let req_start = start + written;
                let slot_left = end - req_start + 1;
                let req_len = st.sizer.request_len(slot_left);
                let req_end = req_start + req_len - 1;

                // 令牌桶：按本次请求字节预扣，让限速作用在网络请求粒度。
                // halt（全局或本任务暂停/取消）会让等待立即让出。
                let task_halt = st.control.halt_flag();
                self.bucket.consume_with_halt(req_len, &task_halt).await;
                self.wait_running(st)?;

                let before = written;
                let request = RangeRequest::new(target.spec.url.clone(), req_start, req_end);
                let transfer_started_ms = st.now_ms();
                let fetched = self.transport.fetch_range(&request).await;
                let transfer_ended_ms = st.now_ms();

                // 不变量⑤：await 前后都可能被暂停/取消/失效——过期响应绝不写盘。
                // 先判暂停/取消（语义更具体），再判 generation 过期。
                st.control.check()?;
                if st.control.is_stale(&st.ticket) {
                    return Err(control::stale_error());
                }
                // 传输错误与"响应体截断"（classify 也返回 RetryBlock）统一走
                // 块级退避：先得到裁决，再分派。
                let verdict = match fetched {
                    Ok(resp) => {
                        let file_len = self.io_retry("读取文件长度", &target.path, || {
                            file.metadata().map(|meta| meta.len())
                        })?;
                        classify::classify_range_response(
                            resp, req_start, req_end, plan.size, file_len,
                        )
                    }
                    Err(e) => Err(e),
                };
                match verdict {
                    Ok(RangeVerdict::Partial(body)) => {
                        let received = body.len() as u64;
                        written = self.write_payload(
                            st,
                            file,
                            &target.path,
                            &key,
                            capacity,
                            req_start,
                            written,
                            &body,
                        )?;
                        // M2 动态块大小：用"实收字节 / 传输耗时"决策下一块请求长度。
                        let elapsed = Duration::from_millis(
                            transfer_ended_ms.saturating_sub(transfer_started_ms),
                        );
                        st.sizer.observe(received, elapsed);
                        // M2 持续低速：窗口速度连续低于阈值 → ReResolve 交上层换 CDN。
                        // 本文件已完成时不再触发（最后一笔慢没有重取价值）。
                        if st.offsets.downloaded_role(role, plan) < plan.size {
                            if let Some(speed) = st.low_speed.on_transfer(
                                transfer_started_ms,
                                transfer_ended_ms,
                                received,
                            ) {
                                return Err(low_speed_error(speed, &self.config));
                            }
                        }
                        if written >= capacity {
                            break;
                        }
                        // 服务器把范围截短（end < req_end）时继续补请求。
                    }
                    Ok(RangeVerdict::AlreadyComplete) => {
                        // 416 容差判「文件已完整」：补齐 offset 与长度。
                        st.offsets.mark_role_complete(role, plan);
                        self.io_retry("对齐文件长度", &target.path, || {
                            file.set_len(plan.size)
                        })?;
                        self.io_retry("flush", &target.path, || file.flush())?;
                        st.emit(TaskStatus::Downloading);
                        return Ok(());
                    }
                    Ok(RangeVerdict::RestartFromScratch) => {
                        // 本地文件与远端不匹配：清空该文件 offset 从头下。
                        st.offsets.clear_role(role);
                        self.io_retry("清空目标文件", &target.path, || file.set_len(0))?;
                        self.io_retry("回绕目标文件", &target.path, || {
                            file.seek(SeekFrom::Start(0))
                        })?;
                        st.emit(TaskStatus::Downloading);
                        return Err(Error::retry_block(
                            416,
                            format!("块 {key} 收到 416 且长度不匹配，已清空重下"),
                        ));
                    }
                    Ok(RangeVerdict::DiscardRound) => {
                        // 不变量④：非 206 整轮丢弃，绝不写盘。
                        // 同一 URL 再试大概率还是整文件 → 交调用方重取流。
                        return Err(Error::re_resolve(
                            0,
                            format!("块 {key} Range 响应非 206，整轮丢弃（需重新取流）"),
                        ));
                    }
                    Err(e) if e.kind == ErrorKind::RetryBlock => {
                        if written > before {
                            // 有进展的轮次免费：不消耗重试配额、不退避。
                            billed = 0;
                            continue;
                        }
                        billed += 1;
                        if billed >= self.config.max_chunk_attempts {
                            return Err(e);
                        }
                        // 1/2/4/8s（base 可配），暂停/取消可立即打断。
                        st.control
                            .sleep_interruptible(backoff::block_backoff(
                                billed - 1,
                                self.config.block_backoff_base,
                            ))
                            .await?;
                    }
                    // ReResolve / Fatal：原样上抛，绝不重试死链接（D8 避坑）。
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    /// 把一段响应体写入文件：每累计 flush_interval 字节 flush 后 commit
    /// （不变量①：记录值永不超前真实落盘），并上报进度/记录测速。
    ///
    /// M2：seek+write 作为一个可安全重放的整体套文件访问重试（部分写入后
    /// 重新 seek 到同偏移重写同样字节，不产生错位/重复）；flush 同样套重试。
    #[allow(clippy::too_many_arguments)]
    fn write_payload(
        &self,
        st: &mut RunState,
        file: &mut File,
        path: &Path,
        key: &str,
        capacity: u64,
        body_start: u64,
        mut written: u64,
        body: &[u8],
    ) -> Result<u64> {
        let flush_interval = self.config.flush_interval.max(1);
        let mut pos = body_start;
        let mut off = 0usize;
        let mut pending = 0u64;

        while off < body.len() {
            let block_left = capacity.saturating_sub(written);
            if block_left == 0 {
                break;
            }
            let take = (body.len() - off)
                .min(block_left as usize)
                .min((flush_interval - pending) as usize);
            self.io_retry("定位并写入目标文件", path, || {
                file.seek(SeekFrom::Start(pos))?;
                file.write_all(&body[off..off + take])
            })?;
            pos += take as u64;
            off += take;
            written += take as u64;
            pending += take as u64;

            let now = st.now_ms();
            st.speed.record(now, take as u64);

            if pending >= flush_interval {
                // 不变量①：先 flush 成功，再 commit。
                self.io_retry("flush 目标文件", path, || file.flush())?;
                st.offsets.commit(key, written);
                pending = 0;
                st.emit(TaskStatus::Downloading);
            }
        }
        if pending > 0 {
            self.io_retry("flush 目标文件", path, || file.flush())?;
            st.offsets.commit(key, written);
            st.emit(TaskStatus::Downloading);
        }
        Ok(written)
    }
}

/// 持续低速 → ReResolve（M2 D9）：交给上层重新取流换 CDN，绝不原地死磕。
/// 消息里带窗口速度/配置阈值，界面可直接展示成人话。
fn low_speed_error(speed_bps: f64, config: &EngineConfig) -> Error {
    Error::re_resolve(
        0,
        format!(
            "持续低速：窗口速度 {:.1} KiB/s 连续低于阈值 {:.1} KiB/s（窗口 {}ms），             回解析阶段换 CDN 后重取流",
            speed_bps / 1024.0,
            config.low_speed_threshold_bps / 1024.0,
            config.low_speed_window_ms
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::CHUNK_SIZE;
    use crate::classify::ContentRange;
    use crate::control::{is_cancelled, is_paused, is_stale};
    use crate::transport::{BoxFuture, RangeResponse};
    use contract::{FileRole, ProgressSink};
    use std::sync::atomic::AtomicUsize;

    // ---------- 测试替身 ----------

    /// 函数式假传输：离线、确定性、可记录请求。
    struct FnTransport<F>(F);

    impl<F> RangeTransport for FnTransport<F>
    where
        F: Fn(&RangeRequest) -> Result<RangeResponse> + Send + Sync,
    {
        fn fetch_range<'a>(
            &'a self,
            req: &'a RangeRequest,
        ) -> BoxFuture<'a, Result<RangeResponse>> {
            let out = (self.0)(req);
            Box::pin(async move { out })
        }
    }

    #[derive(Default)]
    struct RecordingSink {
        seen: Mutex<Vec<ProgressSnapshot>>,
    }

    impl ProgressSink for RecordingSink {
        fn on_progress(&self, snapshot: &ProgressSnapshot) {
            self.seen.lock().unwrap().push(snapshot.clone());
        }
    }

    fn spec(size: Option<u64>) -> FileSpec {
        FileSpec {
            role: FileRole::Video,
            url: "http://mock.invalid/video.m4s".into(),
            backup_urls: Vec::new(),
            size,
            deadline: None,
            qn: 80,
            codecid: 12,
            codecs: "hev1.1.6.L120".into(),
            bandwidth: None,
        }
    }

    fn audio_spec(size: u64) -> FileSpec {
        FileSpec {
            role: FileRole::Audio,
            url: "http://mock.invalid/audio.m4s".into(),
            qn: 30280,
            codecid: 0,
            codecs: "mp4a.40.2".into(),
            ..spec(Some(size))
        }
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    /// 标准 206 应答（按请求裁剪）。
    fn range_ok(data: &[u8], req: &RangeRequest) -> Result<RangeResponse> {
        let total = data.len() as u64;
        if total == 0 || req.start >= total {
            return Ok(RangeResponse {
                status: 416,
                content_range: Some(ContentRange {
                    start: None,
                    end: None,
                    total: Some(total),
                }),
                content_length: Some(0),
                body: Vec::new(),
            });
        }
        let end = req.end.min(total - 1);
        let body = data[req.start as usize..=end as usize].to_vec();
        Ok(RangeResponse {
            status: 206,
            content_range: Some(ContentRange {
                start: Some(req.start),
                end: Some(end),
                total: Some(total),
            }),
            content_length: Some(body.len() as u64),
            body,
        })
    }

    fn engine_with<F>(config: EngineConfig, f: F) -> Arc<Engine>
    where
        F: Fn(&RangeRequest) -> Result<RangeResponse> + Send + Sync + 'static,
    {
        Arc::new(Engine::new(config, Arc::new(FnTransport(f))))
    }

    fn read(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap()
    }

    // ---------- 基本下载 ----------

    #[tokio::test]
    async fn downloads_two_chunks_and_reports_completed() {
        let data = pattern(CHUNK_SIZE as usize + 17);
        let payload = data.clone();
        let engine = engine_with(EngineConfig::for_test(), move |req| range_ok(&payload, req));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video.m4s");
        let sink = Arc::new(RecordingSink::default());
        let req = DownloadRequest::new(
            "task-1",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        );

        let report = engine.download(&req, Some(sink.clone())).await.unwrap();

        assert!(report.completed);
        assert_eq!(read(&path), data);
        assert_eq!(report.total_bytes, data.len() as u64);
        assert_eq!(report.downloaded_bytes, data.len() as u64);
        assert_eq!(
            report.offsets.get_clamped("video:0", CHUNK_SIZE),
            CHUNK_SIZE
        );
        assert_eq!(report.offsets.get_clamped("video:1", CHUNK_SIZE), 17);
        assert_eq!(report.snapshot.status, TaskStatus::Completed);
        assert_eq!(report.snapshot.chunk_offsets.len(), 2);

        let seen = sink.seen.lock().unwrap();
        assert!(seen.iter().any(|s| s.status == TaskStatus::Downloading));
        assert_eq!(seen.last().unwrap().status, TaskStatus::Completed);
        assert!(seen.windows(2).all(|w| w[0].seq < w[1].seq), "seq 必须单调");
    }

    #[tokio::test]
    async fn empty_file_completes_without_requests() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let engine = engine_with(EngineConfig::for_test(), move |_req| {
            c.fetch_add(1, Ordering::SeqCst);
            Err(Error::retry_block(0, "不应发请求"))
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.m4s");
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(0)), path.clone())]);
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(read(&path), Vec::<u8>::new());
    }

    // ---------- 续传 / clamp / 文件消失 ----------

    #[tokio::test]
    async fn resume_requests_only_remaining_bytes() {
        let data = pattern(CHUNK_SIZE as usize + 100);
        let payload = data.clone();
        let requests = Arc::new(Mutex::new(Vec::<(u64, u64)>::new()));
        let rq = requests.clone();
        let engine = engine_with(EngineConfig::for_test(), move |req| {
            rq.lock().unwrap().push((req.start, req.end));
            range_ok(&payload, req)
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video.m4s");
        // 模拟上次运行已成功落盘前 1MiB（flush 后 commit 的粒度）。
        const DONE: u64 = 1024 * 1024;
        std::fs::write(&path, &data[..DONE as usize]).unwrap();
        let mut seed = OffsetTable::default();
        seed.commit("video:0", DONE);

        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        )
        .with_seed(seed);
        let report = engine.download(&req, None).await.unwrap();

        assert!(report.completed);
        assert_eq!(read(&path), data);
        let got = requests.lock().unwrap().clone();
        assert_eq!(got.first().unwrap().0, DONE, "必须从已确认位置续传");
        // 首个请求越过已落盘前缀，绝不重下。
        assert!(got.iter().all(|(s, _)| *s >= DONE));
    }

    #[tokio::test]
    async fn vanished_file_clears_offsets_and_redownloads() {
        let data = pattern(4096);
        let payload = data.clone();
        let requests = Arc::new(Mutex::new(Vec::<u64>::new()));
        let rq = requests.clone();
        let engine = engine_with(EngineConfig::for_test(), move |req| {
            rq.lock().unwrap().push(req.start);
            range_ok(&payload, req)
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video.m4s");
        // offset 说有进度，但目标文件不存在（被用户删了）。
        let mut seed = OffsetTable::default();
        seed.commit("video:0", 2048);

        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        )
        .with_seed(seed);
        let report = engine.download(&req, None).await.unwrap();

        assert!(report.completed);
        assert_eq!(read(&path), data, "必须从 0 重下完整文件");
        assert_eq!(requests.lock().unwrap()[0], 0, "文件消失后 offset 必须清零");
    }

    // ---------- 响应裁决 ----------

    #[tokio::test]
    async fn non_206_discards_round_without_writing() {
        let engine = engine_with(EngineConfig::for_test(), |_req| {
            Ok(RangeResponse {
                status: 200,
                content_range: None,
                content_length: Some(1024),
                body: Vec::new(), // 传输层对非 206 不读 body
            })
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(1024)), path.clone())]);
        let err = engine.download(&req, None).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::ReResolve);
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            0,
            "整轮丢弃，绝不写盘"
        );
    }

    #[tokio::test]
    async fn four_one_six_within_tolerance_completes() {
        let data = pattern(2048);
        // 本地文件完整，但 offset 表为空（例如 store 丢了进度）。
        let engine = engine_with(EngineConfig::for_test(), |_req| {
            Ok(RangeResponse {
                status: 416,
                content_range: Some(ContentRange {
                    start: None,
                    end: None,
                    total: Some(2048),
                }),
                content_length: Some(0),
                body: Vec::new(),
            })
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        std::fs::write(&path, &data).unwrap();
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(2048)), path.clone())]);
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(report.offsets.get_clamped("video:0", 2048), 2048);
        assert_eq!(read(&path), data);
    }

    #[tokio::test]
    async fn four_one_six_outside_tolerance_restarts_download() {
        // 本地文件只有 1000 字节，远端 2048 → 416 不匹配 → 清空重下。
        let data = pattern(2048);
        let payload = data.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let engine = engine_with(EngineConfig::for_test(), move |req| {
            if c.fetch_add(1, Ordering::SeqCst) == 0 {
                // 第一次假装 416（本地文件长度已由外层预置为 1000）。
                return Ok(RangeResponse {
                    status: 416,
                    content_range: Some(ContentRange {
                        start: None,
                        end: None,
                        total: Some(2048),
                    }),
                    content_length: Some(0),
                    body: Vec::new(),
                });
            }
            range_ok(&payload, req)
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        std::fs::write(&path, &data[..1000]).unwrap();
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(2048)), path.clone())]);
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(read(&path), data);
        assert!(calls.load(Ordering::SeqCst) >= 2);
    }

    // ---------- 重试 / 错误分类 ----------

    #[tokio::test]
    async fn retry_block_then_success() {
        let data = pattern(512);
        let payload = data.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let engine = engine_with(EngineConfig::for_test(), move |req| {
            if c.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(Error::retry_block(503, "HTTP 503"));
            }
            range_ok(&payload, req)
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(512)), path.clone())]);
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(read(&path), data);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn truncated_206_body_is_retried_at_block_level() {
        // Content-Range 声明 1024 字节，实收 10 字节 → classify 判 RetryBlock；
        // 必须走块级 1/2/4/8s 退避（而不是直接升任务级）。
        let data = pattern(1024);
        let payload = data.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let engine = engine_with(EngineConfig::for_test(), move |req| {
            if c.fetch_add(1, Ordering::SeqCst) == 0 {
                return Ok(RangeResponse {
                    status: 206,
                    content_range: Some(ContentRange {
                        start: Some(req.start),
                        end: Some(req.end),
                        total: Some(payload.len() as u64),
                    }),
                    content_length: Some(req.end - req.start + 1),
                    body: vec![0u8; 10],
                });
            }
            range_ok(&payload, req)
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(1024)), path.clone())]);
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(read(&path), data);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn retry_block_exhaustion_escalates_then_fails() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let engine = engine_with(EngineConfig::for_test(), move |_req| {
            c.fetch_add(1, Ordering::SeqCst);
            Err(Error::retry_block(500, "HTTP 500"))
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(16)), path.clone())]);
        let err = engine.download(&req, None).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::RetryBlock);
        // 块级 5 次失败/轮 × 任务级 6 轮（1 初次 + 5 重试）= 30 次，硬上限。
        let n = calls.load(Ordering::SeqCst);
        assert_eq!(n, 30, "块级×任务级重试预算必须精确有界");
    }

    #[tokio::test]
    async fn re_resolve_is_never_retried() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let engine = engine_with(EngineConfig::for_test(), move |_req| {
            c.fetch_add(1, Ordering::SeqCst);
            Err(Error::re_resolve(403, "URL 过期"))
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(16)), path.clone())]);
        let err = engine.download(&req, None).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::ReResolve);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "死链接绝不重试");
    }

    #[tokio::test]
    async fn fatal_is_never_retried() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let engine = engine_with(EngineConfig::for_test(), move |_req| {
            c.fetch_add(1, Ordering::SeqCst);
            Err(Error::fatal(404, "HTTP 404"))
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(16)), path.clone())]);
        let err = engine.download(&req, None).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Fatal);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    // ---------- 暂停 / 取消 / generation ----------

    /// 第一次请求在 gate 上等待（可控暂停点），后续立即应答。
    struct GatedTransport {
        data: Vec<u8>,
        started: Arc<tokio::sync::Notify>,
        gate: Arc<tokio::sync::Notify>,
        first: AtomicUsize,
    }

    impl RangeTransport for GatedTransport {
        fn fetch_range<'a>(
            &'a self,
            req: &'a RangeRequest,
        ) -> BoxFuture<'a, Result<RangeResponse>> {
            let data = self.data.clone();
            let started = self.started.clone();
            let gate = self.gate.clone();
            let req = req.clone();
            let index = self.first.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if index == 0 {
                    started.notify_one();
                    gate.notified().await;
                }
                range_ok(&data, &req)
            })
        }
    }

    #[tokio::test]
    async fn pause_during_fetch_discards_response_and_resume_continues() {
        let data = pattern(1024);
        let started = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(tokio::sync::Notify::new());
        let transport = Arc::new(GatedTransport {
            data: data.clone(),
            started: started.clone(),
            gate: gate.clone(),
            first: AtomicUsize::new(0),
        });
        let engine = Engine::new(EngineConfig::for_test(), transport);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        );
        let sink = Arc::new(RecordingSink::default());

        let task = tokio::spawn({
            let engine = engine.clone();
            let req = req.clone();
            let sink = sink.clone();
            async move { engine.download(&req, Some(sink)).await }
        });
        started.notified().await;
        assert!(engine.pause());
        gate.notify_one();
        let err = task.await.unwrap().unwrap_err();
        assert!(is_paused(&err), "暂停应上抛 Paused 语义错误: {err:?}");
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            0,
            "过期响应体必须丢弃，不写盘"
        );
        let paused_snapshot = sink.seen.lock().unwrap().last().unwrap().clone();
        assert_eq!(paused_snapshot.status, TaskStatus::Paused);
        assert!(paused_snapshot.chunk_offsets.is_empty());

        // 恢复后从种子继续；seq 跨轮次仍单调。
        let snapshot = paused_snapshot;
        assert!(engine.resume());
        let req2 = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        )
        .with_seed_snapshot(&snapshot);
        let report = engine.download(&req2, Some(sink.clone())).await.unwrap();
        assert!(report.completed);
        assert_eq!(read(&path), data);
        let seen = sink.seen.lock().unwrap();
        assert!(
            seen.windows(2).all(|w| w[0].seq < w[1].seq),
            "跨轮次 seq 必须单调"
        );
    }

    #[tokio::test]
    async fn generation_invalidation_discards_inflight_block() {
        let data = pattern(1024);
        let started = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(tokio::sync::Notify::new());
        let transport = Arc::new(GatedTransport {
            data: data.clone(),
            started: started.clone(),
            gate: gate.clone(),
            first: AtomicUsize::new(0),
        });
        let engine = Engine::new(EngineConfig::for_test(), transport);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        );
        let task = tokio::spawn({
            let engine = engine.clone();
            let req = req.clone();
            async move { engine.download(&req, None).await }
        });
        started.notified().await;
        // 失败失效：不暂停，只 bump generation。
        engine.control().bump_generation();
        gate.notify_one();
        let err = task.await.unwrap().unwrap_err();
        assert!(is_stale(&err));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
    }

    #[tokio::test]
    async fn cancel_before_start_returns_cancelled() {
        let engine = engine_with(EngineConfig::for_test(), |req| range_ok(&pattern(16), req));
        engine.cancel();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(Some(16)), path)]);
        let err = engine.download(&req, None).await.unwrap_err();
        assert!(is_cancelled(&err));
        assert!(!engine.resume(), "取消是终态");
    }

    // ---------- 大小探测 / 双文件 ----------

    #[tokio::test]
    async fn probes_size_when_spec_has_none() {
        let data = pattern(3000);
        let payload = data.clone();
        let engine = engine_with(EngineConfig::for_test(), move |req| {
            if req.start == 0 && req.end == 0 {
                // 探测：只回 1 字节 + Content-Range total。
                return Ok(RangeResponse {
                    status: 206,
                    content_range: Some(ContentRange {
                        start: Some(0),
                        end: Some(0),
                        total: Some(payload.len() as u64),
                    }),
                    content_length: Some(1),
                    body: vec![payload[0]],
                });
            }
            range_ok(&payload, req)
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new("t", vec![FileTarget::new(spec(None), path.clone())]);
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(report.total_bytes, 3000);
        assert_eq!(read(&path), data);
    }

    #[tokio::test]
    async fn downloads_video_and_audio_serially() {
        let video = pattern(2000);
        let audio = pattern(777);
        let (v, a) = (video.clone(), audio.clone());
        let engine = engine_with(EngineConfig::for_test(), move |req| {
            if req.url.contains("audio") {
                range_ok(&a, req)
            } else {
                range_ok(&v, req)
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let video_path = dir.path().join("video.m4s");
        let audio_path = dir.path().join("audio.m4s");
        let req = DownloadRequest::new(
            "t",
            vec![
                FileTarget::new(spec(Some(video.len() as u64)), video_path.clone()),
                FileTarget::new(audio_spec(audio.len() as u64), audio_path.clone()),
            ],
        );
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(read(&video_path), video);
        assert_eq!(read(&audio_path), audio);
        assert_eq!(report.offsets.get_clamped("video:0", 4096), 2000);
        assert_eq!(report.offsets.get_clamped("audio:0", 4096), 777);
        assert_eq!(report.total_bytes, 2777);
    }

    #[tokio::test]
    async fn duplicate_roles_are_rejected() {
        let engine = engine_with(EngineConfig::for_test(), |req: &RangeRequest| {
            range_ok(&pattern(16), req)
        });
        let dir = tempfile::tempdir().unwrap();
        let req = DownloadRequest::new(
            "t",
            vec![
                FileTarget::new(spec(Some(16)), dir.path().join("a.m4s")),
                FileTarget::new(spec(Some(16)), dir.path().join("b.m4s")),
            ],
        );
        let err = engine.download(&req, None).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Fatal);
        assert!(err.message.contains("重复"));
    }

    // ---------- 令牌桶限速 ----------

    #[tokio::test(start_paused = true)]
    async fn token_bucket_limits_download_rate() {
        let data = pattern(1024 * 1024); // 1MiB = 单块
        let payload = data.clone();
        let transport = Arc::new(FnTransport(move |req: &RangeRequest| {
            range_ok(&payload, req)
        }));
        let mut config = EngineConfig::for_test();
        config.rate_bps = 512.0 * 1024.0; // 512KiB/s：1MiB 请求需等 ~1s
        let engine = Engine::new(config, transport);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path)],
        );
        let start = tokio::time::Instant::now();
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert!(
            start.elapsed() >= Duration::from_millis(900),
            "限速未生效，耗时 {:?}",
            start.elapsed()
        );
    }

    // ---------- 配置/纯函数细节 ----------

    #[test]
    fn default_config_pins_d8_parameters() {
        let c = EngineConfig::default();
        assert_eq!(c.flush_interval, 1024 * 1024);
        assert_eq!(c.max_chunk_attempts, 5);
        assert_eq!(c.max_task_retries, 5);
        assert_eq!(c.block_backoff_base, Duration::from_secs(1));
        assert_eq!(c.task_backoff_base, Duration::from_secs(30));
        assert_eq!(c.rate_bps, 0.0);
        // M2 默认值：动态块开、初始/上界 4MiB、下界 512KiB；
        // 低速窗口 3s、阈值 50KiB/s；文件访问重试 3 次。
        assert!(c.dynamic_chunk_size);
        assert_eq!(c.chunk_size_min, 512 * 1024);
        assert_eq!(c.chunk_size_max, 4 * 1024 * 1024);
        assert_eq!(c.low_speed_window_ms, 3000);
        assert_eq!(c.low_speed_threshold_bps, 50.0 * 1024.0);
        assert_eq!(c.file_access_retries, 3);
        assert!(!c.file_access_retry_delay.is_zero());
    }

    #[test]
    fn engine_rate_can_change_at_runtime() {
        let engine = engine_with(EngineConfig::for_test(), |req| range_ok(&pattern(1), req));
        assert_eq!(engine.rate_bps(), 0.0);
        engine.set_rate(1024.0);
        assert_eq!(engine.rate_bps(), 1024.0);
    }

    // ---------- M2：动态块大小 / 低速检测 / 跨进程一致性 ----------

    /// 可延迟应答的假传输（测持续低速用；真实 tokio 时钟，测试耗时可接受）。
    struct DelayedTransport {
        data: Vec<u8>,
        delay: Duration,
    }

    impl RangeTransport for DelayedTransport {
        fn fetch_range<'a>(
            &'a self,
            req: &'a RangeRequest,
        ) -> BoxFuture<'a, Result<RangeResponse>> {
            let data = self.data.clone();
            let req = req.clone();
            let delay = self.delay;
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                range_ok(&data, &req)
            })
        }
    }

    /// 脚本化传输：第 1 次只回 request 的前 1MiB（服务器截短范围），之后正常。
    fn partial_first_mib(
        payload: Vec<u8>,
        requests: Arc<Mutex<Vec<(u64, u64)>>>,
        calls: Arc<AtomicUsize>,
    ) -> impl Fn(&RangeRequest) -> Result<RangeResponse> + Send + Sync + 'static {
        move |req: &RangeRequest| {
            requests.lock().unwrap().push((req.start, req.end));
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                let total = payload.len() as u64;
                let end = (req.start + 1024 * 1024 - 1).min(req.end);
                let body = payload[req.start as usize..=end as usize].to_vec();
                return Ok(RangeResponse {
                    status: 206,
                    content_range: Some(ContentRange {
                        start: Some(req.start),
                        end: Some(end),
                        total: Some(total),
                    }),
                    content_length: Some(body.len() as u64),
                    body,
                });
            }
            range_ok(&payload, req)
        }
    }

    #[tokio::test]
    async fn dynamic_chunk_size_adapts_after_partial_response() {
        let data = pattern(CHUNK_SIZE as usize);
        let requests = Arc::new(Mutex::new(Vec::<(u64, u64)>::new()));
        let calls = Arc::new(AtomicUsize::new(0));
        let engine = engine_with(
            EngineConfig::for_test(),
            partial_first_mib(data.clone(), requests.clone(), calls),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        );
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(read(&path), data);

        let got = requests.lock().unwrap().clone();
        assert_eq!(got[0], (0, CHUNK_SIZE - 1), "初始块 = 4MiB");
        assert_eq!(got[1].0, 1024 * 1024, "从已确认位置继续");
        let second_len = got[1].1 - got[1].0 + 1;
        // 上一块实测 1MiB → 下一块必须落在 0.5x~2x（[512KiB, 2MiB]）。
        assert!(
            (512 * 1024..=2 * 1024 * 1024).contains(&second_len),
            "动态块未按 0.5x~2x 自适应: {second_len}"
        );
        assert!(
            got.len() >= 3,
            "动态缩块后请求次数应多于固定 4MiB 的 2 次: {got:?}"
        );
    }

    #[tokio::test]
    async fn disabled_dynamic_chunk_size_keeps_fixed_4mib_requests() {
        let data = pattern(CHUNK_SIZE as usize);
        let requests = Arc::new(Mutex::new(Vec::<(u64, u64)>::new()));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut config = EngineConfig::for_test();
        config.dynamic_chunk_size = false;
        let engine = engine_with(
            config,
            partial_first_mib(data.clone(), requests.clone(), calls),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        );
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(read(&path), data);
        let got = requests.lock().unwrap().clone();
        assert_eq!(got.len(), 2, "固定 4MiB：一次补 1MiB 后第二次请求收尾");
        assert_eq!(got[0], (0, CHUNK_SIZE - 1));
        assert_eq!(got[1], (1024 * 1024, CHUNK_SIZE - 1));
    }

    #[tokio::test]
    async fn sustained_low_speed_returns_re_resolve_and_keeps_committed_progress() {
        // 每个请求都慢 120ms；阈值设到 1GiB/s（回环也不可能有这么快）→ 必触发。
        let data = pattern(CHUNK_SIZE as usize + 16);
        let transport = Arc::new(DelayedTransport {
            data: data.clone(),
            delay: Duration::from_millis(120),
        });
        let mut config = EngineConfig::for_test();
        config.low_speed_window_ms = 60;
        config.low_speed_threshold_bps = 1024.0 * 1024.0 * 1024.0;
        let engine = Engine::new(config, transport);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let sink = Arc::new(RecordingSink::default());
        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        );

        let err = engine.download(&req, Some(sink.clone())).await.unwrap_err();

        assert!(err.is_re_resolve(), "持续低速必须 ReResolve: {err:?}");
        assert!(
            err.message.contains("低速"),
            "错误消息应是人话: {}",
            err.message
        );
        // 第一槽已落盘并 commit：进度保留，重取流后从这里续传。
        assert_eq!(std::fs::metadata(&path).unwrap().len(), CHUNK_SIZE);
        let last = sink.seen.lock().unwrap().last().unwrap().clone();
        assert_eq!(last.status, TaskStatus::Failed);
        assert_eq!(last.chunk_offsets.get("video:0"), Some(&CHUNK_SIZE));
    }

    #[tokio::test]
    async fn low_speed_detection_can_be_disabled() {
        // 同样的慢传输，窗口=0 → 不判定低速，正常下完。
        let data = pattern(CHUNK_SIZE as usize + 16);
        let transport = Arc::new(DelayedTransport {
            data: data.clone(),
            delay: Duration::from_millis(120),
        });
        let mut config = EngineConfig::for_test();
        config.low_speed_window_ms = 0;
        let engine = Engine::new(config, transport);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        );
        let report = engine.download(&req, None).await.unwrap();
        assert!(report.completed);
        assert_eq!(read(&path), data);
    }

    #[tokio::test]
    async fn startup_truncates_offsets_beyond_tmp_file_length() {
        // 崩溃现场：offset 说两块都下完，tmp 实际只有 4MiB+200 字节。
        let data = pattern(CHUNK_SIZE as usize + 1000);
        let payload = data.clone();
        let requests = Arc::new(Mutex::new(Vec::<(u64, u64)>::new()));
        let rq = requests.clone();
        let engine = engine_with(EngineConfig::for_test(), move |req| {
            rq.lock().unwrap().push((req.start, req.end));
            range_ok(&payload, req)
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.m4s");
        std::fs::write(&path, &data[..(CHUNK_SIZE + 200) as usize]).unwrap();
        let mut seed = OffsetTable::default();
        seed.commit("video:0", CHUNK_SIZE);
        seed.commit("video:1", 1000);
        let req = DownloadRequest::new(
            "t",
            vec![FileTarget::new(spec(Some(data.len() as u64)), path.clone())],
        )
        .with_seed(seed);

        let report = engine.download(&req, None).await.unwrap();

        assert!(report.completed);
        assert_eq!(read(&path), data);
        let got = requests.lock().unwrap().clone();
        assert_eq!(
            got[0].0,
            CHUNK_SIZE + 200,
            "记录值超过文件尾 → 必须截断到最后一致位置，绝不跳过未落盘字节"
        );
    }
}
