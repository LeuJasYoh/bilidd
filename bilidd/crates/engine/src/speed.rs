//! 3s 窗口平滑测速（纯函数，注入毫秒时钟）。
//!
//! 设计意图（D8 yt-dlp 修订）：瞬时速度抖动剧烈，直接上报会让 UI 数字
//! 疯狂跳动；用滑动窗口内的字节和 / 窗口时长平滑。时钟以 now_ms 参数
//! 注入——离线测试用假时钟穷举边界，不依赖真实睡眠。
//!
//! 口径：窗口 3s；speed = 窗口内字节和 / 实际覆盖时长（首个样本到 now，
//! 上限 3s）。窗口内无样本 → None（UI 显示 "--" 而不是假 0）。

use std::collections::VecDeque;

/// 平滑窗口：3 秒。
pub const SPEED_WINDOW_MS: u64 = 3_000;

/// 滑动窗口测速器（样本 = (时刻 ms, 字节数)）。
#[derive(Debug, Clone)]
pub struct SpeedMeter {
    samples: VecDeque<(u64, u64)>,
    window_ms: u64,
}

impl Default for SpeedMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeedMeter {
    /// 默认 3s 窗口。
    pub fn new() -> Self {
        Self {
            samples: VecDeque::new(),
            window_ms: SPEED_WINDOW_MS,
        }
    }

    /// 指定窗口（测试用）。
    pub fn with_window_ms(window_ms: u64) -> Self {
        Self {
            samples: VecDeque::new(),
            window_ms,
        }
    }

    /// 记录一笔落盘字节。
    pub fn record(&mut self, now_ms: u64, bytes: u64) {
        if bytes > 0 {
            self.samples.push_back((now_ms, bytes));
        }
        self.prune(now_ms);
    }

    /// 当前平滑速度（字节/秒）；窗口内无数据 → None。
    pub fn speed_bps(&mut self, now_ms: u64) -> Option<f64> {
        self.prune(now_ms);
        let (oldest_t, _) = self.samples.front().copied()?;
        let sum: u64 = self.samples.iter().map(|(_, b)| b).sum();
        let span_ms = now_ms.saturating_sub(oldest_t).min(self.window_ms);
        if span_ms == 0 {
            // 只有一个刚记录的样本：时长为 0，速度尚不可估。
            return None;
        }
        Some(sum as f64 / (span_ms as f64 / 1000.0))
    }

    /// 清空（暂停/恢复时旧速度无意义）。
    pub fn reset(&mut self) {
        self.samples.clear();
    }

    fn prune(&mut self, now_ms: u64) {
        let cutoff = now_ms.saturating_sub(self.window_ms);
        while self
            .samples
            .front()
            .map(|(t, _)| *t < cutoff)
            .unwrap_or(false)
        {
            self.samples.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_rate_over_window() {
        let mut m = SpeedMeter::new();
        // 每 500ms 落 500KiB → 1MiB/s。
        for i in 0..8 {
            m.record(i * 500, 512 * 1024);
        }
        let speed = m.speed_bps(3500).unwrap();
        // 窗口内样本 t>=500：7 笔 × 512KiB / 3s。
        let expect = 7.0 * 512.0 * 1024.0 / 3.0;
        assert!(
            (speed - expect).abs() < 1.0,
            "speed {speed} expect {expect}"
        );
    }

    #[test]
    fn early_phase_uses_actual_span() {
        let mut m = SpeedMeter::new();
        m.record(0, 1000);
        m.record(1000, 1000);
        // 覆盖 1s，2000 字节 → 2000B/s（不是除以 3s 低估）。
        assert_eq!(m.speed_bps(1000), Some(2000.0));
    }

    #[test]
    fn single_fresh_sample_is_none() {
        let mut m = SpeedMeter::new();
        m.record(5000, 1000);
        assert_eq!(m.speed_bps(5000), None);
    }

    #[test]
    fn idle_window_expires_to_none() {
        let mut m = SpeedMeter::new();
        m.record(0, 1000);
        m.record(1000, 1000);
        // t=4000：t=0 样本出窗，t=1000 仍在（边界保留）。
        assert!(m.speed_bps(4000).is_some());
        // t=4001：t=1000 出窗 → 无数据。
        assert_eq!(m.speed_bps(4001), None);
    }

    #[test]
    fn burst_then_idle_decays() {
        let mut m = SpeedMeter::new();
        m.record(0, 3_000_000);
        let early = m.speed_bps(1000).unwrap();
        assert!((early - 3_000_000.0).abs() < 1.0);
        // 3s 后突发样本出窗 → 速度归无（不是残留旧值）。
        assert_eq!(m.speed_bps(4000), None);
    }

    #[test]
    fn reset_clears_history() {
        let mut m = SpeedMeter::new();
        m.record(0, 1000);
        m.record(500, 1000);
        m.reset();
        assert_eq!(m.speed_bps(600), None);
    }

    #[test]
    fn zero_bytes_not_recorded() {
        let mut m = SpeedMeter::new();
        m.record(0, 0);
        assert_eq!(m.speed_bps(100), None);
    }

    #[test]
    fn custom_window() {
        let mut m = SpeedMeter::with_window_ms(1000);
        m.record(0, 1000);
        m.record(500, 1000);
        assert_eq!(m.speed_bps(900), Some(2000.0 / 0.9));
        // 1s 窗口：t=0 样本在 t=1001 出窗。
        assert_eq!(m.speed_bps(1600), None);
    }
}
