//! 终端渲染：二维码 / 解析摘要 / 任务表 / indicatif 进度条（CLI 展示层）。
//!
//! 展示层只消费 driver 的类型（ResolvedMedia/ProgressEvent/StoredTask），
//! 不直接依赖 net/resolver/engine 的内部类型。

use std::sync::Arc;
use std::time::Duration;

use contract::{Error, ResolvedMedia, Result, TaskStatus};
use driver::{ProgressCallback, ProgressEvent, Stage, StoredTask};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};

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

/// 解析/登录等待用的转圈进度条。
pub fn spinner(message: &str) -> ProgressBar {
    let bar = ProgressBar::new_spinner();
    bar.set_style(
        ProgressStyle::with_template("{spinner:.cyan} {msg}").expect("spinner 模板必须合法"),
    );
    bar.set_message(message.to_owned());
    bar.enable_steady_tick(Duration::from_millis(100));
    bar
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
fn status_label(status: TaskStatus) -> &'static str {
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

/// 下载进度渲染器：两条 bar（下载字节 + 合并百分比），由 driver 的 ProgressEvent 驱动。
pub struct ProgressPrinter {
    multi: MultiProgress,
    download: ProgressBar,
    merge: ProgressBar,
    title: String,
}

impl ProgressPrinter {
    /// 按标题创建进度条（下载 + 合并两阶段）。
    pub fn new(title: &str) -> Self {
        let multi = MultiProgress::new();
        let download = multi.add(ProgressBar::new(0));
        download.set_style(download_style());
        download.set_message(format!("下载中 · {title}"));
        let merge = multi.add(ProgressBar::new(100));
        merge.set_style(merge_style());
        merge.set_message("等待合并");
        Self {
            multi,
            download,
            merge,
            title: title.to_owned(),
        }
    }

    /// 生成 driver::download 的进度回调。
    pub fn callback(&self) -> ProgressCallback {
        let download = self.download.clone();
        let merge = self.merge.clone();
        let multi = self.multi.clone();
        let title = self.title.clone();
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

    /// 成功收尾（清掉进度条，由调用方打印最终路径）。
    pub fn finish_success(&self) {
        self.merge.set_position(100);
        self.download.finish_and_clear();
        self.merge.finish_and_clear();
    }

    /// 失败收尾（保留已渲染的状态行）。
    pub fn finish_failure(&self) {
        self.download.abandon();
        self.merge.abandon();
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
}
