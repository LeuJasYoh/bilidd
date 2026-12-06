//! -progress 进度解析与百分比计算（纯函数，配测试）。
//!
//! ffmpeg 的 -progress pipe:1 输出 key=value 行。关键quirk（历史遗留，
//! 官方文档已注明）：out_time_ms 的单位其实是微秒而非毫秒；新版 ffmpeg
//! 同时输出 out_time_us（也是微秒）。本机 2026 构建实测两者并存且等值。
//! 两个键都接受，值一律按微秒处理。
//!
//! 总时长解析（借 stanzhai progress.rs 设计，GPL 只借设计）：
//! - 调用方预设（来自 ResolvedMedia.duration，单位秒）只作下限兜底；
//! - ffmpeg 自报 Duration:（stderr）一旦出现就完全接管——多输入合并时
//!   取各路最长者作为输出真实时长；
//! - 两者混在一个 max() 里会让虚高的预设把百分比永远钉在 0，故分组。
//!
//! 百分比封顶 99：ffmpeg 退出后还有改名/清理等收尾，停在 100% 会像卡死。

/// 解析 out_time_us= / out_time_ms= 行 → 微秒（N/A、负数、非数字 → None）。
pub fn out_time_micros(line: &str) -> Option<u64> {
    let value = line
        .strip_prefix("out_time_us=")
        .or_else(|| line.strip_prefix("out_time_ms="))?
        .trim();
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// 从一行文本扫描所有 Duration: H+:MM:SS.frac → 秒（N/A 等不可解析跳过）。
///
/// ffmpeg 格式固定，手写扫描器即可，不引 regex 依赖。合并有多路输入，
/// 每路各报一个 Duration，全部返回由调用方取最长。
pub fn scan_durations(line: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(idx) = rest.find("Duration:") {
        rest = &rest[idx + "Duration:".len()..];
        // Duration 字段以逗号结束（后面是 start/bitrate）。
        let end = rest.find(',').unwrap_or(rest.len());
        let field = rest[..end].trim();
        rest = &rest[end..];
        if let Some(secs) = parse_hms(field) {
            out.push(secs);
        }
    }
    out
}

/// H+:MM:SS.frac → 秒；段数不对/含非数字（如 N/A）→ None。
fn parse_hms(field: &str) -> Option<f64> {
    let mut parts = field.split(':');
    let h = parts.next()?;
    let m = parts.next()?;
    let s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let (sec, frac) = match s.split_once('.') {
        Some((sec, frac)) => (sec, frac),
        None => (s, ""),
    };
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(h) || !digits(m) || !digits(sec) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: f64 = h.parse().ok()?;
    let m: f64 = m.parse().ok()?;
    let sec: f64 = sec.parse().ok()?;
    let frac_val: f64 = if frac.is_empty() {
        0.0
    } else {
        frac.parse::<f64>().ok()? / 10f64.powi(frac.len() as i32)
    };
    Some(h * 3600.0 + m * 60.0 + sec + frac_val)
}

/// 进度解析器：预设时长 + ffmpeg 自报时长 → 百分比。
#[derive(Debug, Default)]
pub struct ProgressParser {
    /// 调用方预设（秒），仅兜底。
    preset: f64,
    /// ffmpeg 自报的最长 Duration（秒），一旦 >0 完全接管。
    probed: f64,
}

impl ProgressParser {
    /// preset 来自任务元数据时长；0/负数忽略。
    pub fn new(preset_duration_secs: Option<f64>) -> Self {
        let preset = preset_duration_secs.unwrap_or(0.0);
        Self {
            preset: if preset > 0.0 { preset } else { 0.0 },
            probed: 0.0,
        }
    }

    /// 当前生效的总时长（秒）。
    pub fn total(&self) -> f64 {
        if self.probed > 0.0 {
            self.probed
        } else {
            self.preset
        }
    }

    /// 喂一行 stderr：记录 ffmpeg 自报 Duration（多输入取最长）。
    pub fn feed_stderr(&mut self, line: &str) {
        for secs in scan_durations(line) {
            if secs > self.probed {
                self.probed = secs;
            }
        }
    }

    /// 喂一行 -progress stdout → 新百分比（0-99）。
    ///
    /// 无可用时长或行内无有效 out_time 时返回 None（不是错误：
    /// 时长未知的流百分比不可算，界面显示不确定态即可）。
    pub fn percent_from_line(&self, line: &str) -> Option<u32> {
        let micros = out_time_micros(line)?;
        let total = self.total();
        if total <= 0.0 {
            return None;
        }
        let percent = micros as f64 / 1_000_000.0 / total * 100.0;
        Some(percent.clamp(0.0, 99.0) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_time_ms_is_microseconds_quirk() {
        // 名为 ms 实为 µs：5_000_000 = 5 秒。
        assert_eq!(out_time_micros("out_time_ms=5000000"), Some(5_000_000));
        assert_eq!(out_time_micros("out_time_us=5000000"), Some(5_000_000));
    }

    #[test]
    fn out_time_invalid_values() {
        assert_eq!(out_time_micros("out_time_ms=N/A"), None);
        assert_eq!(out_time_micros("out_time_ms=-100"), None);
        assert_eq!(out_time_micros("out_time_ms="), None);
        assert_eq!(out_time_micros("out_time_ms=12x"), None);
        assert_eq!(out_time_micros("frame=12"), None);
        assert_eq!(out_time_micros("progress=end"), None);
    }

    #[test]
    fn percent_math_and_cap() {
        let parser = ProgressParser::new(Some(10.0));
        assert_eq!(parser.percent_from_line("out_time_ms=5000000"), Some(50));
        assert_eq!(parser.percent_from_line("out_time_ms=0"), Some(0));
        // 超出总时长封顶 99（收尾阶段不在 ffmpeg 内）。
        assert_eq!(parser.percent_from_line("out_time_ms=10000000"), Some(99));
        assert_eq!(parser.percent_from_line("out_time_ms=99999999"), Some(99));
    }

    #[test]
    fn no_duration_means_no_percent() {
        let parser = ProgressParser::new(None);
        assert_eq!(parser.percent_from_line("out_time_ms=5000000"), None);
        let parser = ProgressParser::new(Some(0.0));
        assert_eq!(parser.percent_from_line("out_time_ms=5000000"), None);
    }

    #[test]
    fn probed_duration_takes_over_preset() {
        let mut parser = ProgressParser::new(Some(100.0));
        // 预设 100s 时 5s 只有 5%。
        assert_eq!(parser.percent_from_line("out_time_ms=5000000"), Some(5));
        // ffmpeg 自报 10s → 完全接管（不是 max(100,10)）。
        parser.feed_stderr("  Duration: 00:00:10.00, start: 0.000000, bitrate: 1234 kb/s");
        assert_eq!(parser.total(), 10.0);
        assert_eq!(parser.percent_from_line("out_time_ms=5000000"), Some(50));
    }

    #[test]
    fn multi_input_duration_takes_longest() {
        let mut parser = ProgressParser::new(None);
        parser.feed_stderr("Input #0, mov,mp4: Duration: 00:00:10.00, start: 0");
        parser.feed_stderr("Input #1, mov,mp4: Duration: 00:00:12.50, start: 0");
        parser.feed_stderr("  Duration: 00:00:09.00, start: 0");
        assert_eq!(parser.total(), 12.5);
    }

    #[test]
    fn duration_scanner_shapes() {
        assert_eq!(
            scan_durations("  Duration: 00:01:40.00, start: 0.000000, bitrate: 1234 kb/s"),
            vec![100.0]
        );
        assert_eq!(scan_durations("Duration: 12:34:56.789, x"), vec![45296.789]);
        assert!(scan_durations("  Duration: N/A, start: 0.000000").is_empty());
        // 一行两个 Duration 都扫出来。
        assert_eq!(
            scan_durations("Duration: 00:00:01.00, a Duration: 00:00:02.00,"),
            vec![1.0, 2.0]
        );
        // 无小数段也容忍。
        assert_eq!(scan_durations("Duration: 00:00:07, x"), vec![7.0]);
    }

    #[test]
    fn preset_only_used_before_probe() {
        let mut parser = ProgressParser::new(Some(2.0));
        assert_eq!(parser.percent_from_line("out_time_ms=1000000"), Some(50));
        parser.feed_stderr("Duration: 00:00:04.00, start: 0");
        assert_eq!(parser.percent_from_line("out_time_ms=1000000"), Some(25));
    }
}
