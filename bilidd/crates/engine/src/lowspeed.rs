//! 持续低速检测（纯逻辑，注入毫秒时钟；M2 修订 D9）。
//!
//! ## 为什么不是"原地换连接重试"
//!
//! yt-dlp 的 `ThrottledDownload`（http.py:315-325）是 `ReExtractInfo` 子类：
//! 速度持续低于 `--throttled-rate` 3 秒时，它**不重试当前连接**，而是让外层
//! 回到解析阶段重新取 URL（YoutubeDL.py:1726-1737 的 while 重取循环）。
//! 原因是"被服务端限速"通常属于**节点/线路**问题，同 URL 重试只会让限速更狠；
//! 换 CDN 节点才是有效手段（契合 D1 的 URL 易变设计）。
//!
//! 本引擎只负责判定：持续低速成立时返回 `ReResolve`，由 driver 的重新取流
//! 闭环换节点；**绝不**在同一 URL 上原地换连接死磕。
//!
//! ## 口径
//!
//! - 只统计**成功完成的传输**（实收字节 / 传输耗时）；失败请求没有有效吞吐样本。
//! - 3s 滑动窗口内：窗口速度 = 窗口内累计字节 / 从最早样本起点到当前的时间。
//!   单笔传输耗时超过窗口时按它自己的速率计——长传输不会因采样粒度被误判成快。
//! - 窗口速度连续低于阈值满一个窗口 → 触发；速度回升或空闲超过窗口 → 累计清零。
//! - 窗口 = 0 或阈值 <= 0 → 禁用（EngineConfig 里 0 即关闭）。
//!
//! 引擎的边界：一次 Range 请求的传输期间没有流式样本（传输层返回整块 body），
//! 所以判定发生在请求完成之后——它"止损"而非"中途掐断"；卡死/超时归 net 层。

use std::collections::VecDeque;

/// 默认检测窗口：3 秒（与 yt-dlp "速度低于阈值持续 3 秒"口径对齐）。
pub const DEFAULT_WINDOW_MS: u64 = 3_000;
/// 默认低速阈值：50KiB/s（低于这个速度下载已无实用意义，换节点更划算）。
pub const DEFAULT_THRESHOLD_BPS: f64 = 50.0 * 1024.0;

/// 持续低速检测配置。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LowSpeedConfig {
    /// 测速/累计窗口（毫秒；0 = 禁用）。
    pub window_ms: u64,
    /// 低速阈值（字节/秒；<=0 = 禁用）。
    pub threshold_bps: f64,
}

impl Default for LowSpeedConfig {
    fn default() -> Self {
        Self {
            window_ms: DEFAULT_WINDOW_MS,
            threshold_bps: DEFAULT_THRESHOLD_BPS,
        }
    }
}

impl LowSpeedConfig {
    /// 构造。
    pub fn new(window_ms: u64, threshold_bps: f64) -> Self {
        Self {
            window_ms,
            threshold_bps,
        }
    }

    /// 窗口为 0 或阈值非正 = 关闭。
    pub fn is_enabled(&self) -> bool {
        self.window_ms > 0 && self.threshold_bps > 0.0
    }
}

#[derive(Debug, Clone, Copy)]
struct TransferSample {
    start_ms: u64,
    end_ms: u64,
    bytes: u64,
}

/// 持续低速检测器（注入时钟；同一文件开始时 `reset`）。
#[derive(Debug, Clone)]
pub struct LowSpeedDetector {
    config: LowSpeedConfig,
    samples: VecDeque<TransferSample>,
    /// 低速起始时刻（毫秒）；None = 当前不在低速状态。
    low_since_ms: Option<u64>,
    /// 最近一次样本结束时刻（空闲超窗后清零低速累计）。
    last_end_ms: Option<u64>,
}

impl LowSpeedDetector {
    /// 新建。
    pub fn new(config: LowSpeedConfig) -> Self {
        Self {
            config,
            samples: VecDeque::new(),
            low_since_ms: None,
            last_end_ms: None,
        }
    }

    /// 配置（只读）。
    pub fn config(&self) -> LowSpeedConfig {
        self.config
    }

    /// 是否启用。
    pub fn is_enabled(&self) -> bool {
        self.config.is_enabled()
    }

    /// 清空（暂停/恢复/换文件时旧样本无意义）。
    pub fn reset(&mut self) {
        self.samples.clear();
        self.low_since_ms = None;
        self.last_end_ms = None;
    }

    /// 记录一次成功传输（起止毫秒 + 实收字节）。
    ///
    /// 返回 `Some(窗口速度 B/s)` 表示"持续低速"已成立，调用方应立即返回
    /// `ReResolve`（交上层换 CDN 重取流）；`None` 表示未触发。
    pub fn on_transfer(&mut self, start_ms: u64, end_ms: u64, bytes: u64) -> Option<f64> {
        if !self.is_enabled() {
            return None;
        }
        let start_ms = start_ms.min(end_ms);
        // 空闲超过一个窗口：上一段低速累计作废（暂停后恢复/换文件不冤枉新连接）。
        if let Some(last_end) = self.last_end_ms {
            if start_ms.saturating_sub(last_end) > self.config.window_ms {
                self.low_since_ms = None;
            }
        }
        self.samples.push_back(TransferSample {
            start_ms,
            end_ms,
            bytes,
        });
        self.prune(end_ms);
        self.last_end_ms = Some(end_ms);

        let Some(speed) = self.window_speed_bps(end_ms) else {
            return None;
        };
        if speed < self.config.threshold_bps {
            let window_start = self.samples.front().map(|s| s.start_ms).unwrap_or(end_ms);
            let since = *self.low_since_ms.get_or_insert(window_start);
            if end_ms.saturating_sub(since) >= self.config.window_ms {
                return Some(speed);
            }
            None
        } else {
            // 速度回升：低速累计清零，重新计时。
            self.low_since_ms = None;
            None
        }
    }

    /// 当前窗口速度（字节/秒）；无有效样本 → None。
    pub fn window_speed_bps(&self, now_ms: u64) -> Option<f64> {
        let first = self.samples.front()?;
        let last = self.samples.back()?;
        let span_ms = now_ms.saturating_sub(first.start_ms);
        if span_ms > 0 {
            let total: u64 = self.samples.iter().map(|s| s.bytes).sum();
            return Some(total as f64 * 1000.0 / span_ms as f64);
        }
        // 同一毫秒完成的样本：用最近一笔传输自身耗时兜底（长传输不能算 ∞）。
        let duration_ms = last.end_ms.saturating_sub(last.start_ms);
        if duration_ms == 0 {
            return None;
        }
        Some(last.bytes as f64 * 1000.0 / duration_ms as f64)
    }

    fn prune(&mut self, now_ms: u64) {
        let cutoff = now_ms.saturating_sub(self.config.window_ms);
        while self
            .samples
            .front()
            .map(|s| s.end_ms < cutoff)
            .unwrap_or(false)
        {
            self.samples.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(window_ms: u64, threshold_bps: f64) -> LowSpeedConfig {
        LowSpeedConfig::new(window_ms, threshold_bps)
    }

    // ---------- 禁用 ----------

    #[test]
    fn zero_window_or_threshold_disables() {
        assert!(!cfg(0, 1024.0).is_enabled());
        assert!(!cfg(3000, 0.0).is_enabled());
        assert!(!cfg(3000, -1.0).is_enabled());
        assert!(cfg(3000, 1024.0).is_enabled());

        let mut off = LowSpeedDetector::new(cfg(0, 1024.0));
        assert_eq!(off.on_transfer(0, 100_000, 4 << 20), None);
        let mut off = LowSpeedDetector::new(cfg(3000, 0.0));
        assert_eq!(off.on_transfer(0, 100_000, 4 << 20), None);
        assert!(!off.is_enabled());
    }

    // ---------- 单笔长传输 ----------

    #[test]
    fn single_long_slow_transfer_triggers_immediately() {
        // 4MiB / 100s = 41.9KiB/s < 50KiB/s，且持续 100s ≥ 3s → 立即触发。
        let mut d = LowSpeedDetector::new(cfg(3000, 50.0 * 1024.0));
        let speed = d.on_transfer(0, 100_000, 4 << 20).expect("应触发");
        let expect = (4 << 20) as f64 / 100.0;
        assert!(
            (speed - expect).abs() < 1.0,
            "speed={speed} expect={expect}"
        );
    }

    #[test]
    fn single_long_fast_transfer_never_triggers() {
        // 4MiB / 100s 才算慢；1s 下载 100MiB 显然不慢。
        let mut d = LowSpeedDetector::new(cfg(3000, 50.0 * 1024.0));
        assert_eq!(d.on_transfer(0, 1000, 100 << 20), None);
    }

    #[test]
    fn single_short_slow_transfer_needs_full_window() {
        // 3s 窗口：一笔 1s 的慢传输只累计 1s，还不够判"持续"。
        let mut d = LowSpeedDetector::new(cfg(3000, (2 << 20) as f64));
        assert_eq!(d.on_transfer(0, 1000, 1 << 20), None); // 1MiB/s < 2MiB/s
        assert_eq!(d.on_transfer(1000, 2000, 1 << 20), None);
        assert!(d.on_transfer(2000, 3000, 1 << 20).is_some());
    }

    #[test]
    fn bursty_fast_transfers_never_trigger() {
        let mut d = LowSpeedDetector::new(cfg(3000, 50.0 * 1024.0));
        for i in 0..10 {
            let t = i * 300;
            assert_eq!(d.on_transfer(t, t + 100, 8 << 20), None);
        }
    }

    // ---------- 恢复 / 空闲 ----------

    #[test]
    fn recovered_speed_resets_low_window() {
        let mut d = LowSpeedDetector::new(cfg(100, (1 << 20) as f64));
        // 低速 50ms/1KiB（20KiB/s < 1MiB/s）：累计 50ms。
        assert_eq!(d.on_transfer(0, 50, 1024), None);
        // 恢复：10MiB / 10ms = 1GiB/s → 窗口速度被拉高，低速累计清零。
        assert_eq!(d.on_transfer(50, 60, 10 << 20), None);
        // 再次低速 200-250ms：旧样本已出窗，低速重新计时，尚不足 100ms。
        assert_eq!(d.on_transfer(200, 250, 1024), None);
        // 250-300ms：窗口覆盖 100ms 且仍低速 → 触发。
        assert!(d.on_transfer(250, 300, 1024).is_some());
    }

    #[test]
    fn idle_gap_resets_low_accumulation() {
        let mut d = LowSpeedDetector::new(cfg(100, (1 << 20) as f64));
        assert_eq!(d.on_transfer(0, 80, 1024), None); // 低速 80ms
                                                      // 空闲 420ms > 窗口 100ms：旧低速累计作废。
        assert_eq!(d.on_transfer(500, 580, 1024), None);
        // 580-660ms：窗口覆盖 160ms ≥ 100ms 且低速 → 触发。
        assert!(d.on_transfer(580, 660, 1024).is_some());
    }

    // ---------- 边界 ----------

    #[test]
    fn exactly_threshold_is_not_below() {
        // 1 KiB / 1s = 1024B/s，恰好等于阈值 → 不算"低于"。
        let mut d = LowSpeedDetector::new(cfg(1000, 1024.0));
        assert_eq!(d.on_transfer(0, 1000, 1024), None);
        // 少 1 字节 → 低于阈值且持续满窗 → 触发。
        let mut d = LowSpeedDetector::new(cfg(1000, 1024.0));
        let speed = d.on_transfer(0, 1000, 1023).expect("应触发");
        assert!(speed < 1024.0);
    }

    #[test]
    fn window_speed_is_bytes_over_span() {
        let mut d = LowSpeedDetector::new(cfg(3000, 1.0)); // 阈值极低，不会触发
        d.on_transfer(0, 1000, 1 << 20);
        d.on_transfer(1000, 2000, 1 << 20);
        d.on_transfer(2000, 3000, 1 << 20);
        let speed = d.window_speed_bps(3000).unwrap();
        let expect = (1 << 20) as f64; // 3MiB / 3s = 1MiB/s
        assert!(
            (speed - expect).abs() < 1.0,
            "speed={speed} expect={expect}"
        );
    }

    #[test]
    fn same_millisecond_transfer_uses_own_duration() {
        let mut d = LowSpeedDetector::new(cfg(3000, 50.0 * 1024.0));
        // 零耗时：无法估速 → None（不误判）。
        assert_eq!(d.on_transfer(0, 0, 1 << 20), None);
        // 起止同毫秒但时长信息来自 start<end 时不会出现；这里验证 reset 后状态干净。
        d.reset();
        assert_eq!(d.window_speed_bps(0), None);
    }

    #[test]
    fn reset_clears_history() {
        let mut d = LowSpeedDetector::new(cfg(100, (1 << 20) as f64));
        d.on_transfer(0, 80, 1024);
        d.reset();
        assert_eq!(d.on_transfer(100, 150, 1024), None); // 重新计时，不足 100ms
        assert!(d.on_transfer(150, 220, 1024).is_some());
    }
}
