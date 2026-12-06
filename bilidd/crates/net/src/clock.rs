//! 可注入单调时钟（毫秒）—— 限速器 / 风控熔断器 / host 健康表共用。
//!
//! 为什么抽象时钟：三块 M2 逻辑的时序语义（令牌补充、冷却到期、半开探测）
//! 全部以"毫秒时间点"为输入。生产用 [`SystemClock`]（进程内单调 Instant），
//! 测试用 [`ManualClock`] 手动推进——**测试零睡眠、不依赖墙钟**，
//! 与 protocol 纯函数范式一致（设计草案纪律：核心逻辑注入时钟可离线测试）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// 毫秒级单调时钟（只用于时长计算，不对应 unix 时间；永不回退）。
pub trait Clock: Send + Sync {
    /// 当前时刻（毫秒，单调）。
    fn now_ms(&self) -> u64;
}

/// 生产时钟：以构造时刻为原点的单调 [`Instant`]。
#[derive(Debug)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// 以当前时刻为原点。
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        // Instant 单调不回退；u128→u64 截断在可预见的时间内不会发生。
        self.origin.elapsed().as_millis() as u64
    }
}

/// 测试/诊断时钟：手动设置与推进（默认 0）。
#[derive(Debug, Default)]
pub struct ManualClock {
    now_ms: AtomicU64,
}

impl ManualClock {
    /// 从 0 开始。
    pub fn new() -> Self {
        Self::default()
    }

    /// 从指定毫秒时刻开始。
    pub fn from_ms(now_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(now_ms),
        }
    }

    /// 直接设置当前时刻（测试专用，正常应只增不减）。
    pub fn set_ms(&self, now_ms: u64) {
        self.now_ms.store(now_ms, Ordering::SeqCst);
    }

    /// 前进 delta 毫秒，返回新的当前时刻。
    pub fn advance_ms(&self, delta: u64) -> u64 {
        self.now_ms.fetch_add(delta, Ordering::SeqCst) + delta
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_set_and_advance() {
        let clock = ManualClock::new();
        assert_eq!(clock.now_ms(), 0);
        clock.set_ms(1_500);
        assert_eq!(clock.now_ms(), 1_500);
        assert_eq!(clock.advance_ms(500), 2_000);
        assert_eq!(clock.now_ms(), 2_000);
        assert_eq!(ManualClock::from_ms(42).now_ms(), 42);
    }

    #[test]
    fn system_clock_is_monotonic() {
        let clock = SystemClock::new();
        let a = clock.now_ms();
        let b = clock.now_ms();
        assert!(b >= a);
    }

    #[test]
    fn clock_is_object_safe() {
        let clock: std::sync::Arc<dyn Clock> = std::sync::Arc::new(ManualClock::from_ms(7));
        assert_eq!(clock.now_ms(), 7);
    }
}
