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

use std::io::IsTerminal;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use contract::{Error, ResolvedMedia, Result, TaskStatus};
use driver::{ProgressCallback, ProgressEvent, Stage, StoredTask};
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
    println!("  {:<10} {:<6} {:>7}  {}", "任务", "状态", "进度", "标题");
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
}
