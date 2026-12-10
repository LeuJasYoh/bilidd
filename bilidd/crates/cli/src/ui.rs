//! 终端渲染：二维码 / 解析摘要 / 任务表 / 进度（CLI 展示层）。
//!
//! 展示层只消费 driver 的类型（ResolvedMedia/ProgressEvent/StoredTask），
//! 不直接依赖 net/resolver/engine 的内部类型。
//!
//! 进度有三档（[ProgressMode]）：
//! - TTY：indicatif 进度条（人看）；
//! - Plain：非 TTY（管道/CI）时改**行式**输出，每 5 秒或每 10% 一行，含百分比/
//!   字节/速率——既不刷屏也不静默；
//! - Quiet：--quiet / --json 时完全抑制进度。
//!
//! 进度一律写 stderr（与 indicatif 一致），stdout 留给最终结果/JSON。

use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use contract::{Error, ResolvedMedia, Result, TaskStatus};
use driver::{
    BatchCallback, BatchEvent, BatchEventKind, BatchItemReport, BatchOutcome, BatchReport,
    ListItem, ListItemKind, MediaList, ProgressCallback, ProgressEvent, Stage, StoredTask,
};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};

/// 非 TTY 行式进度的最小间隔。
const PLAIN_PROGRESS_INTERVAL: Duration = Duration::from_secs(5);
/// 非 TTY 行式进度的最小百分比增量（百分点）。
const PLAIN_PROGRESS_STEP: f64 = 10.0;

/// 进度输出模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressMode {
    /// 终端：indicatif 进度条。
    Tty,
    /// 非 TTY：行式进度（每 5 秒或每 10% 一行）。
    Plain,
    /// 静默（--quiet / --json）。
    Quiet,
}

impl ProgressMode {
    /// 依 --quiet/--json 与终端能力选模式（进度走 stderr，stdout 保持干净）。
    pub fn detect(quiet: bool, json: bool) -> Self {
        if quiet || json {
            ProgressMode::Quiet
        } else if std::io::stderr().is_terminal() {
            ProgressMode::Tty
        } else {
            ProgressMode::Plain
        }
    }
}

/// 非 TTY 行式进度是否该发一行：首次总是发；此后每满 5 秒或百分比涨 10 点发。
pub fn plain_progress_due(
    last_emit: Option<Instant>,
    last_percent: f64,
    now: Instant,
    percent: f64,
) -> bool {
    match last_emit {
        None => true,
        Some(last) => {
            now.saturating_duration_since(last) >= PLAIN_PROGRESS_INTERVAL
                || (percent - last_percent) >= PLAIN_PROGRESS_STEP
        }
    }
}

/// 进度条样式模板（静态常量，模板非法属于编码错误）。
fn download_style() -> ProgressStyle {
    ProgressStyle::with_template(
        "{msg}\n{bar:36.cyan/blue} {bytes:>10}/{total_bytes:<10} {bytes_per_sec:>12} 剩余 {eta}",
    )
    .expect("下载进度模板必须合法")
    .progress_chars("█▓░")
}

fn merge_style() -> ProgressStyle {
    ProgressStyle::with_template("{msg}\n{bar:36.green/blue} {pos:>3}%")
        .expect("合并进度模板必须合法")
        .progress_chars("█▓░")
}

/// 终端渲染二维码（unicode 半块字符；供扫码登录）。
pub fn print_qr(content: &str) -> Result<()> {
    let code = qrcode::QrCode::new(content.as_bytes())
        .map_err(|error| Error::fatal(0, format!("二维码生成失败: {error}")))?;
    let rendered = code
        .render::<qrcode::render::unicode::Dense1x2>()
        .quiet_zone(true)
        .build();
    for line in rendered.lines() {
        println!("  {line}");
    }
    Ok(())
}

/// 解析/登录等待用的转圈进度条；非 TTY/静默模式返回 None（由调用方改为阶段行）。
pub fn spinner(message: &str, mode: ProgressMode) -> Option<ProgressBar> {
    if mode != ProgressMode::Tty {
        return None;
    }
    let bar = ProgressBar::new_spinner();
    bar.set_style(
        ProgressStyle::with_template("{spinner:.cyan} {msg}").expect("spinner 模板必须合法"),
    );
    bar.set_message(message.to_owned());
    bar.enable_steady_tick(Duration::from_millis(100));
    Some(bar)
}

/// 非 TTY 时打印一行阶段提示（TTY 有 spinner，Quiet 不打扰）。
pub fn phase_message(mode: ProgressMode, message: &str) {
    if mode == ProgressMode::Plain {
        eprintln!("{message}");
    }
}

/// 字节数人话格式。
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// 速率人话格式。
pub fn human_speed(bps: f64) -> String {
    if !bps.is_finite() || bps <= 0.0 {
        return "-".to_owned();
    }
    format!("{}/s", human_bytes(bps.round() as u64))
}

/// 秒数 -> hh:mm:ss。
pub fn format_duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = seconds % 3600 / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

/// 解析结果摘要（下载前给用户确认信息）。
pub fn print_summary(media: &ResolvedMedia) {
    println!("标题: {}", media.title);
    if !media.owner.is_empty() {
        println!("UP主: {}", media.owner);
    }
    if let Some(duration) = media.duration {
        println!("时长: {}", format_duration(duration));
    }
    let identity = &media.identity;
    println!(
        "身份: kind={:?} cid={} qn={} codecid={} audio_id={}",
        identity.kind, identity.cid, identity.qn, identity.codecid, identity.audio_id
    );
    let video_count = media
        .files
        .iter()
        .filter(|spec| spec.role == contract::FileRole::Video)
        .count();
    let audio_count = media.files.len() - video_count;
    println!("分轨: 视频 {video_count} 路 / 音频 {audio_count} 路");
    for spec in &media.files {
        let bitrate = spec
            .bandwidth
            .map(|bps| format!("~{}/s", human_bytes(bps / 8)))
            .unwrap_or_else(|| "码率未知".to_owned());
        println!(
            "  - {:?}: qn={} codecs={}（{bitrate}，尺寸待 CDN 探测）",
            spec.role, spec.qn, spec.codecs
        );
    }
}

/// 打印任务列表分区。
pub fn print_tasks(heading: &str, tasks: &[StoredTask]) {
    println!("\n{heading}（{} 条）", tasks.len());
    if tasks.is_empty() {
        println!("  （无）");
        return;
    }
    println!("  {:<10} {:<6} {:>7}  标题", "任务", "状态", "进度");
    for task in tasks {
        let percent = match task.snapshot.total_bytes {
            Some(total) if total > 0 => format!(
                "{:.1}%",
                task.snapshot.downloaded_bytes as f64 / total as f64 * 100.0
            ),
            _ => "-".to_owned(),
        };
        let task_id: String = task.task_id().chars().take(10).collect();
        println!(
            "  {:<10} {:<6} {:>7}  {}",
            task_id,
            status_label(task.status()),
            percent,
            truncate(&task.title, 40)
        );
    }
}

/// 任务状态中文标签。
pub fn status_label(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Queued => "排队",
        TaskStatus::Parsing => "解析",
        TaskStatus::Downloading => "下载",
        TaskStatus::Paused => "暂停",
        TaskStatus::Merging => "合并",
        TaskStatus::Completed => "完成",
        TaskStatus::Failed => "失败",
    }
}

/// 按字符截断（中文安全）。
fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 非 TTY 行式进度状态（节流用）。
#[derive(Debug, Default)]
struct PlainState {
    last_emit: Option<Instant>,
    last_percent: f64,
}

/// 行式进度一行（纯函数，可单测）。
fn plain_line(title: &str, event: &ProgressEvent) -> String {
    let bytes = match event.total_bytes {
        Some(total) => format!(
            "{} / {}",
            human_bytes(event.downloaded_bytes),
            human_bytes(total)
        ),
        None => human_bytes(event.downloaded_bytes),
    };
    let speed = event
        .speed_bps
        .map(|bps| format!(" {}", human_speed(bps)))
        .unwrap_or_default();
    format!(
        "进度 [{}] {:>5.1}%  {}{}",
        truncate(title, 30),
        event.percent,
        bytes,
        speed
    )
}

/// 下载进度渲染器：TTY 两条 bar（下载字节 + 合并百分比）/ Plain 行式 / Quiet 静默，
/// 由 driver 的 ProgressEvent 驱动。
pub struct ProgressReporter {
    inner: ReporterInner,
}

enum ReporterInner {
    Tty {
        multi: MultiProgress,
        download: ProgressBar,
        merge: ProgressBar,
        title: String,
    },
    Plain {
        state: Arc<Mutex<PlainState>>,
        title: String,
    },
    Quiet,
}

impl ProgressReporter {
    /// 按标题与模式创建进度渲染器。
    pub fn new(title: &str, mode: ProgressMode) -> Self {
        let inner = match mode {
            ProgressMode::Tty => {
                let multi = MultiProgress::new();
                let download = multi.add(ProgressBar::new(0));
                download.set_style(download_style());
                download.set_message(format!("下载中 · {title}"));
                let merge = multi.add(ProgressBar::new(100));
                merge.set_style(merge_style());
                merge.set_message("等待合并");
                ReporterInner::Tty {
                    multi,
                    download,
                    merge,
                    title: title.to_owned(),
                }
            }
            ProgressMode::Plain => ReporterInner::Plain {
                state: Arc::new(Mutex::new(PlainState::default())),
                title: title.to_owned(),
            },
            ProgressMode::Quiet => ReporterInner::Quiet,
        };
        Self { inner }
    }

    /// 生成 driver::download 的进度回调。
    pub fn callback(&self) -> ProgressCallback {
        match &self.inner {
            ReporterInner::Tty {
                multi,
                download,
                merge,
                title,
            } => {
                let download = download.clone();
                let merge = merge.clone();
                let multi = multi.clone();
                let title = title.clone();
                Arc::new(move |event: &ProgressEvent| match event.stage {
                    Stage::Download => {
                        if let Some(total) = event.total_bytes {
                            if download.length() != Some(total) {
                                download.set_length(total);
                            }
                        }
                        download.set_position(event.downloaded_bytes);
                        download.set_message(format!("下载中 · {title}"));
                    }
                    Stage::Merge => {
                        merge.set_position(event.percent.round() as u64);
                        merge.set_message("合并中");
                    }
                    Stage::ReResolve => {
                        let _ = multi.println(format!("提示: {}", event.message));
                    }
                    Stage::Paused => {
                        download.set_message("已暂停（进度已保存，重跑可续传）");
                    }
                    Stage::Cancelled => {
                        download.set_message("已取消");
                    }
                    Stage::Failed => {
                        download.set_message(format!("失败: {}", event.message));
                    }
                    Stage::Completed => {
                        merge.set_position(100);
                        merge.set_message("合并完成");
                    }
                })
            }
            ReporterInner::Plain { state, title } => {
                let state = state.clone();
                let title = title.clone();
                Arc::new(move |event: &ProgressEvent| {
                    let mut guard = match state.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    let now = Instant::now();
                    match event.stage {
                        Stage::Download | Stage::Merge => {
                            if !plain_progress_due(
                                guard.last_emit,
                                guard.last_percent,
                                now,
                                event.percent,
                            ) {
                                return;
                            }
                            guard.last_emit = Some(now);
                            guard.last_percent = event.percent;
                            if event.stage == Stage::Merge {
                                eprintln!(
                                    "合并 [{}] {:>5.1}%",
                                    truncate(&title, 30),
                                    event.percent
                                );
                            } else {
                                eprintln!("{}", plain_line(&title, event));
                            }
                        }
                        Stage::ReResolve => eprintln!("提示: {}", event.message),
                        Stage::Paused => eprintln!("已暂停（进度已保存，重跑可续传）"),
                        Stage::Cancelled => eprintln!("已取消"),
                        Stage::Failed => eprintln!("失败: {}", event.message),
                        Stage::Completed => {}
                    }
                })
            }
            ReporterInner::Quiet => Arc::new(|_: &ProgressEvent| {}),
        }
    }

    /// 成功收尾（清掉进度条，由调用方打印最终路径）。
    pub fn finish_success(&self) {
        if let ReporterInner::Tty {
            download, merge, ..
        } = &self.inner
        {
            merge.set_position(100);
            download.finish_and_clear();
            merge.finish_and_clear();
        }
    }

    /// 失败收尾（保留已渲染的状态行；Plain/Quiet 无需额外动作）。
    pub fn finish_failure(&self) {
        if let ReporterInner::Tty {
            download, merge, ..
        } = &self.inner
        {
            download.abandon();
            merge.abandon();
        }
    }
}

// ---------- 列表预览 / 批量报告 / 批量进度（M3-3） ----------

/// 列表预览最多渲染的条目数（只截断显示；不影响实际下载与 --json 全量输出）。
const LIST_PREVIEW_LIMIT: usize = 200;

/// 列表条目身份列：不支持给原因，番剧给 ep/ss，投稿给 BV/av。
fn list_item_tail(item: &ListItem) -> String {
    if let Some(reason) = item
        .unsupported_reason
        .as_deref()
        .filter(|reason| !reason.trim().is_empty())
    {
        return format!("不支持：{reason}");
    }
    match item.kind {
        ListItemKind::Bangumi => item
            .ep_id
            .map(|ep_id| format!("ep{ep_id}"))
            .or_else(|| item.season_id.map(|season_id| format!("ss{season_id}")))
            .unwrap_or_else(|| "-".to_owned()),
        _ => item
            .bvid
            .as_deref()
            .map(str::trim)
            .filter(|bvid| !bvid.is_empty())
            .map(str::to_owned)
            .or_else(|| item.aid.map(|aid| format!("av{aid}")))
            .unwrap_or_else(|| "-".to_owned()),
    }
}

/// 列表预览（human）：标题/服务端总数/实际条目/支持与不支持数 + 条目表 + 警告。
///
/// 服务端 total（可能大于实际拿到）与 items.len() 分开展示，避免"服务端说 50 条
/// 却只显示 30 条"的误解；超出 LIST_PREVIEW_LIMIT 只截断**显示**。
pub fn print_media_list(list: &MediaList) {
    let supported = list.items.iter().filter(|item| item.is_supported()).count();
    let unsupported = list.items.len() - supported;
    let title = list
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("（未命名列表）");
    println!(
        "\n列表: {title}\n服务端报告 {} 条 / 实际解析 {} 条（支持 {supported}，不支持 {unsupported}）",
        list.total
            .map(|total| total.to_string())
            .unwrap_or_else(|| "未知".to_owned()),
        list.items.len(),
    );
    if list.items.is_empty() {
        println!("  （列表为空）");
    } else {
        println!(
            "  {:>4}  {:<8} {:>8}  {:<40}  {:<14}  BV/ep",
            "#", "类型", "时长", "标题", "UP主"
        );
        for (index, item) in list.items.iter().take(LIST_PREVIEW_LIMIT).enumerate() {
            println!(
                "  {:>4}  {:<8} {:>8}  {:<40}  {:<14}  {}",
                index + 1,
                item.kind.name(),
                item.duration
                    .map(format_duration)
                    .unwrap_or_else(|| "-".to_owned()),
                truncate(&item.title, 40),
                truncate(&item.owner, 14),
                truncate(&list_item_tail(item), 60),
            );
        }
        if list.items.len() > LIST_PREVIEW_LIMIT {
            println!(
                "  … 还有 {} 条未显示（下载仍会处理全部；--json 输出完整清单）",
                list.items.len() - LIST_PREVIEW_LIMIT
            );
        }
    }
    for warning in &list.warnings {
        println!("警告: {warning}");
    }
}

/// 批量报告（human）：状态/计数/已保存路径/失败与不支持明细/警告/暂停提示。
pub fn print_batch_report(report: &BatchReport, list_title: Option<&str>) {
    println!("\n批量下载报告");
    if let Some(title) = list_title.map(str::trim).filter(|title| !title.is_empty()) {
        println!("列表: {title}");
    }
    let mut counts = format!(
        "成功 {} / 失败 {} / 跳过 {} / 不支持 {}",
        report.succeeded, report.failed, report.skipped, report.unsupported
    );
    if report.paused > 0 {
        counts.push_str(&format!(" / 暂停 {}", report.paused));
    }
    if report.cancelled > 0 {
        counts.push_str(&format!(" / 取消 {}", report.cancelled));
    }
    println!(
        "状态: {} · 共 {} 条：{counts}",
        report.status.name(),
        report.total()
    );

    let paths: Vec<&Path> = report.completed_paths().collect();
    if !paths.is_empty() {
        println!("已保存（{} 个）：", paths.len());
        for path in paths {
            println!("  {}", path.display());
        }
    }
    let failed: Vec<&BatchItemReport> = report.failed_items().collect();
    if !failed.is_empty() {
        println!("失败（{}）：", failed.len());
        for item in failed {
            let message = item
                .outcome
                .error()
                .map(ToString::to_string)
                .unwrap_or_else(|| "未知错误".to_owned());
            println!(
                "  [{}] {}: {message}",
                item.item.index + 1,
                truncate(&item.item.title, 40)
            );
        }
    }
    let unsupported: Vec<&BatchItemReport> = report
        .items
        .iter()
        .filter(|item| matches!(item.outcome, BatchOutcome::Unsupported { .. }))
        .collect();
    if !unsupported.is_empty() {
        println!("不支持（{}）：", unsupported.len());
        for item in unsupported {
            let reason = match &item.outcome {
                BatchOutcome::Unsupported { reason } => reason.as_str(),
                _ => "",
            };
            println!(
                "  [{}] {}: {reason}",
                item.item.index + 1,
                truncate(&item.item.title, 40)
            );
        }
    }
    if report.paused > 0 {
        println!(
            "已暂停 {} 条：进度已保存，重跑同命令可续传（已完成项自动跳过；Ctrl+C 只暂停不丢进度）。",
            report.paused
        );
    }
    if report.cancelled > 0 {
        println!("已取消 {} 条（终态）。", report.cancelled);
    }
    for warning in &report.warnings {
        println!("警告: {warning}");
    }
}

/// 批量总进度文案（纯函数，可单测）。
fn batch_progress_message(event: &BatchEvent) -> String {
    format!(
        "总进度 {}/{}（成功 {} 失败 {} 跳过 {}）",
        event.finished, event.total, event.succeeded, event.failed, event.skipped
    )
}

/// 单项收尾文案（纯函数，可单测）。
fn batch_outcome_line(index: usize, total: usize, title: &str, outcome: &BatchOutcome) -> String {
    format!(
        "[{index}/{total}] {} {}",
        outcome.tag(),
        truncate(title, 40)
    )
}

fn batch_overall_style() -> ProgressStyle {
    ProgressStyle::with_template("{msg}\n{bar:36.cyan/blue} {pos}/{len}")
        .expect("批量总进度模板必须合法")
        .progress_chars("█▓░")
}

fn batch_item_style() -> ProgressStyle {
    ProgressStyle::with_template("  {msg}\n  {bar:26.cyan/blue} {pos}/{len}")
        .expect("批量单项进度模板必须合法")
        .progress_chars("█▓░")
}

/// 批量进度渲染器：TTY 总进度条 + 在跑项进度条（并发最多 3 条）/ 非 TTY 行式
/// （每 5 秒或每 10% 一行）/ Quiet 静默，由 driver 的 BatchEvent 驱动。
pub struct BatchProgress {
    inner: BatchProgressInner,
}

enum BatchProgressInner {
    /// 终端：总进度条 + 在跑项进度条（按条目下标管理）。
    Tty {
        multi: MultiProgress,
        overall: ProgressBar,
        items: Arc<Mutex<HashMap<usize, ProgressBar>>>,
    },
    /// 非 TTY：行式聚合（节流复用 plain_progress_due）。
    Plain { state: Arc<Mutex<PlainState>> },
    /// 静默（--quiet / --json）。
    Quiet,
}

impl BatchProgress {
    /// 按条目总数与进度模式创建渲染器。
    pub fn new(total: usize, mode: ProgressMode) -> Self {
        let inner = match mode {
            ProgressMode::Tty => {
                let multi = MultiProgress::new();
                let overall = multi.add(ProgressBar::new(total as u64));
                overall.set_style(batch_overall_style());
                overall.set_message(format!("总进度 0/{total}"));
                BatchProgressInner::Tty {
                    multi,
                    overall,
                    items: Arc::new(Mutex::new(HashMap::new())),
                }
            }
            ProgressMode::Plain => BatchProgressInner::Plain {
                state: Arc::new(Mutex::new(PlainState::default())),
            },
            ProgressMode::Quiet => BatchProgressInner::Quiet,
        };
        Self { inner }
    }

    /// 生成 driver::download_many 的批量进度回调。
    pub fn callback(&self) -> BatchCallback {
        match &self.inner {
            BatchProgressInner::Tty {
                multi,
                overall,
                items,
            } => {
                let multi = multi.clone();
                let overall = overall.clone();
                let items = items.clone();
                Arc::new(move |event: &BatchEvent| {
                    overall.set_position(event.finished as u64);
                    overall.set_message(batch_progress_message(event));
                    let mut bars = match items.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    match &event.kind {
                        BatchEventKind::ItemStarted { item } => {
                            bars.entry(item.index).or_insert_with(|| {
                                let bar = multi.add(ProgressBar::new(0));
                                bar.set_style(batch_item_style());
                                bar.set_message(format!(
                                    "[{}] {}",
                                    item.index + 1,
                                    truncate(&item.title, 26)
                                ));
                                bar
                            });
                        }
                        BatchEventKind::ItemProgress { item, event } => {
                            let bar = bars.entry(item.index).or_insert_with(|| {
                                let bar = multi.add(ProgressBar::new(0));
                                bar.set_style(batch_item_style());
                                bar
                            });
                            if let Some(total) = event.total_bytes {
                                if bar.length() != Some(total) {
                                    bar.set_length(total);
                                }
                            }
                            bar.set_position(event.downloaded_bytes);
                            let index = item.index + 1;
                            let title = truncate(&item.title, 24);
                            let message = match event.stage {
                                Stage::ReResolve => format!("[{index}] {title} 重取流"),
                                Stage::Paused => format!("[{index}] {title} 暂停"),
                                Stage::Cancelled => format!("[{index}] {title} 取消"),
                                Stage::Failed => format!("[{index}] {title} 失败"),
                                Stage::Merge => {
                                    format!("[{index}] {title} 合并 {:.0}%", event.percent)
                                }
                                Stage::Download | Stage::Completed => {
                                    format!("[{index}] {title} {:.1}%", event.percent)
                                }
                            };
                            bar.set_message(message);
                        }
                        BatchEventKind::ItemFinished { item, outcome, .. } => {
                            if let Some(bar) = bars.remove(&item.index) {
                                multi.remove(&bar);
                            }
                            let _ = multi.println(batch_outcome_line(
                                item.index + 1,
                                event.total,
                                &item.title,
                                outcome,
                            ));
                        }
                        BatchEventKind::Summary => {}
                    }
                })
            }
            BatchProgressInner::Plain { state } => {
                let state = state.clone();
                Arc::new(move |event: &BatchEvent| {
                    let mut guard = match state.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    match &event.kind {
                        BatchEventKind::ItemProgress { item, event } => {
                            let now = Instant::now();
                            if !plain_progress_due(
                                guard.last_emit,
                                guard.last_percent,
                                now,
                                event.percent,
                            ) {
                                return;
                            }
                            guard.last_emit = Some(now);
                            guard.last_percent = event.percent;
                            eprintln!(
                                "{}",
                                plain_line(&format!("[{}] {}", item.index + 1, item.title), event)
                            );
                        }
                        BatchEventKind::ItemFinished { item, outcome, .. } => {
                            eprintln!(
                                "{}",
                                batch_outcome_line(
                                    item.index + 1,
                                    event.total,
                                    &item.title,
                                    outcome
                                )
                            );
                        }
                        _ => {}
                    }
                })
            }
            BatchProgressInner::Quiet => Arc::new(|_: &BatchEvent| {}),
        }
    }

    /// 收掉进度区（随后由调用方打印最终报告）。
    pub fn finish(&self) {
        if let BatchProgressInner::Tty {
            multi,
            overall,
            items,
        } = &self.inner
        {
            let mut bars = match items.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            for (_, bar) in bars.drain() {
                multi.remove(&bar);
            }
            drop(bars);
            overall.finish_and_clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_bytes_scales() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1023), "1023 B");
        assert_eq!(human_bytes(1024), "1.0 KiB");
        assert_eq!(human_bytes(1024 * 1024), "1.0 MiB");
    }

    #[test]
    fn human_speed_formats() {
        assert_eq!(human_speed(0.0), "-");
        assert_eq!(human_speed(-1.0), "-");
        assert_eq!(human_speed(1024.0), "1.0 KiB/s");
        assert_eq!(human_speed(2.0 * 1024.0 * 1024.0), "2.0 MiB/s");
    }

    #[test]
    fn duration_formats() {
        assert_eq!(format_duration(0), "00:00");
        assert_eq!(format_duration(65), "01:05");
        assert_eq!(format_duration(3661), "01:01:01");
    }

    #[test]
    fn truncate_is_char_safe() {
        assert_eq!(truncate("标题", 5), "标题");
        assert_eq!(truncate("一二三四五", 3), "一二…");
    }

    #[test]
    fn progress_mode_quiet_wins() {
        assert_eq!(ProgressMode::detect(true, false), ProgressMode::Quiet);
        assert_eq!(ProgressMode::detect(false, true), ProgressMode::Quiet);
        assert_eq!(ProgressMode::detect(true, true), ProgressMode::Quiet);
        // 非静默时按终端能力选（测试环境不假定是否 TTY）。
        assert_ne!(ProgressMode::detect(false, false), ProgressMode::Quiet);
    }

    #[test]
    fn plain_progress_throttle_table() {
        let base = Instant::now();
        // 首次总是发。
        assert!(plain_progress_due(None, 0.0, base, 1.0));
        // 5 秒内且涨 <10% → 不发。
        assert!(!plain_progress_due(
            Some(base),
            10.0,
            base + Duration::from_millis(100),
            12.0
        ));
        // 涨到 10% 增量 → 发。
        assert!(plain_progress_due(
            Some(base),
            10.0,
            base + Duration::from_millis(100),
            20.0
        ));
        // 满 5 秒 → 发（即使百分比没动）。
        assert!(plain_progress_due(
            Some(base),
            10.0,
            base + Duration::from_secs(5),
            10.0
        ));
        // 4.9 秒且 <10% → 不发。
        assert!(!plain_progress_due(
            Some(base),
            10.0,
            base + Duration::from_millis(4900),
            19.0
        ));
    }

    #[test]
    fn plain_line_has_percent_bytes_and_speed() {
        let event = ProgressEvent {
            task_id: "t1".into(),
            seq: 1,
            stage: Stage::Download,
            downloaded_bytes: 5 * 1024 * 1024,
            total_bytes: Some(10 * 1024 * 1024),
            speed_bps: Some(1024.0 * 1024.0),
            percent: 50.0,
            message: "下载中".into(),
        };
        let line = plain_line("示例标题", &event);
        assert!(line.contains("50.0%"), "实际: {line}");
        assert!(line.contains("5.0 MiB / 10.0 MiB"), "实际: {line}");
        assert!(line.contains("1.0 MiB/s"), "实际: {line}");
        // 未知总大小只显示已下载字节。
        let event = ProgressEvent {
            total_bytes: None,
            speed_bps: None,
            ..event
        };
        let line = plain_line("标题", &event);
        assert!(!line.contains('/'), "实际: {line}");
    }

    #[test]
    fn quiet_reporter_callback_is_noop() {
        let reporter = ProgressReporter::new("标题", ProgressMode::Quiet);
        let callback = reporter.callback();
        callback(&ProgressEvent {
            task_id: "t1".into(),
            seq: 1,
            stage: Stage::Download,
            downloaded_bytes: 1,
            total_bytes: Some(2),
            speed_bps: None,
            percent: 50.0,
            message: String::new(),
        });
        reporter.finish_success();
        reporter.finish_failure();
    }

    // ---------- 列表 / 批量渲染（M3-3） ----------

    fn sample_item() -> ListItem {
        ListItem {
            kind: ListItemKind::Video,
            bvid: Some("BV1xx411c7mD".into()),
            aid: Some(1),
            ep_id: None,
            season_id: None,
            page: None,
            title: "标题".into(),
            owner: String::new(),
            duration: Some(60),
            pubdate: None,
            unsupported_reason: None,
        }
    }

    #[test]
    fn list_item_tail_prefers_identity_then_reason() {
        let video = sample_item();
        assert_eq!(list_item_tail(&video), "BV1xx411c7mD");
        assert_eq!(
            list_item_tail(&ListItem {
                bvid: None,
                ..video.clone()
            }),
            "av1"
        );
        let bangumi = ListItem {
            kind: ListItemKind::Bangumi,
            bvid: None,
            aid: None,
            ep_id: Some(111),
            season_id: Some(222),
            ..video.clone()
        };
        assert_eq!(list_item_tail(&bangumi), "ep111");
        assert_eq!(
            list_item_tail(&ListItem {
                ep_id: None,
                ..bangumi.clone()
            }),
            "ss222"
        );
        let unsupported = ListItem {
            kind: ListItemKind::Unsupported,
            unsupported_reason: Some("缺 ep".into()),
            ..video
        };
        assert_eq!(list_item_tail(&unsupported), "不支持：缺 ep");
    }

    #[test]
    fn batch_progress_message_summarizes_counts() {
        let event = BatchEvent {
            kind: BatchEventKind::Summary,
            total: 10,
            finished: 3,
            succeeded: 2,
            failed: 1,
            skipped: 0,
            unsupported: 0,
            paused: 0,
            cancelled: 0,
        };
        let message = batch_progress_message(&event);
        assert!(message.contains("3/10"), "实际: {message}");
        assert!(message.contains("成功 2"), "实际: {message}");
        assert!(message.contains("失败 1"), "实际: {message}");
    }

    #[test]
    fn batch_outcome_line_has_index_and_tag() {
        let line = batch_outcome_line(
            3,
            10,
            "标题",
            &BatchOutcome::Completed {
                path: std::path::PathBuf::from("x"),
            },
        );
        assert!(line.starts_with("[3/10] 完成"), "实际: {line}");
        let line = batch_outcome_line(
            4,
            10,
            "标题",
            &BatchOutcome::Failed {
                error: Error::fatal(1, "x"),
            },
        );
        assert!(line.contains("[4/10] 失败"), "实际: {line}");
    }
}
