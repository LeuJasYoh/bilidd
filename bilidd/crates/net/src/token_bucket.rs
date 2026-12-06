//! 全局 API 令牌桶限速器（M2 落地，设计草案 D7）。
//!
//! 语义：
//! - **只对 API host 生效**（门禁在 [`crate::client::HttpClient`] 的请求前置检查里），
//!   媒体/CDN 下载请求绝不走这里——大流量限速是 engine 自己的下载令牌桶；
//! - 默认保守参数：1 req/s + 突发 2（一次解析的 nav+playurl 连发不必等，
//!   批量翻页天然 ≥1s 间隔）；
//! - **纯数学核心** [`TokenBucketCore`] 以毫秒时间点为输入，零 IO、零锁，
//!   注入时钟即可离线覆盖全部边界（补充速率、桶容量、预支排队）；
//! - 生产包装 [`TokenBucketLimiter`]：Mutex 保护核心 + `tokio::time::sleep`
//!   **异步让出**（绝不阻塞执行器线程），实现 [`crate::guard::RateLimiter`]。

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::clock::{Clock, SystemClock};
use crate::guard::RateLimiter;

/// 令牌桶参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TokenBucketConfig {
    /// 每秒补充的令牌数（请求速率）。
    pub rate_per_sec: f64,
    /// 桶容量：允许的瞬时突发请求数（至少 1）。
    pub burst: f64,
}

impl TokenBucketConfig {
    /// 保守默认：1 req/s、突发 2（D7 要求默认保守，把 IP 保护在风控线内）。
    pub const CONSERVATIVE: TokenBucketConfig = TokenBucketConfig {
        rate_per_sec: 1.0,
        burst: 2.0,
    };

    /// 显式参数（非法值在构造核心时兜底，不 panic）。
    pub fn new(rate_per_sec: f64, burst: f64) -> Self {
        Self {
            rate_per_sec,
            burst,
        }
    }

    /// 参数兜底：非有限/非正速率回落保守默认；桶容量不足 1 枚按 1 枚算。
    fn sanitized(self) -> Self {
        let rate_per_sec = if self.rate_per_sec.is_finite() && self.rate_per_sec > 0.0 {
            self.rate_per_sec
        } else {
            Self::CONSERVATIVE.rate_per_sec
        };
        let burst = if self.burst.is_finite() && self.burst >= 1.0 {
            self.burst
        } else {
            Self::CONSERVATIVE.burst
        };
        Self {
            rate_per_sec,
            burst,
        }
    }
}

impl Default for TokenBucketConfig {
    fn default() -> Self {
        Self::CONSERVATIVE
    }
}

/// 纯数学令牌桶核心（注入时间点，离线穷举测试）。
///
/// 用"预约"语义而非"轮询"：[`TokenBucketCore::reserve`] 一次算出要等多久，
/// 并把下一次记账点推到未来——多个并发 acquire 在锁内串行预约，天然排队且
/// 不需要醒来后重试（避免多执行器下的惊群与死循环）。
#[derive(Debug, Clone)]
pub struct TokenBucketCore {
    config: TokenBucketConfig,
    /// 当前存量令牌（浮点支持亚秒速率）。
    tokens: f64,
    /// 存量对应的记账时刻（毫秒）；预支时可能大于当前时刻。
    last_refill_ms: u64,
}

impl TokenBucketCore {
    /// 以 now_ms 为起点构造：初始桶是满的（允许一次突发）。
    pub fn new(config: TokenBucketConfig, now_ms: u64) -> Self {
        let config = config.sanitized();
        Self {
            config,
            tokens: config.burst,
            last_refill_ms: now_ms,
        }
    }

    /// 生效参数（已兜底）。
    pub fn config(&self) -> TokenBucketConfig {
        self.config
    }

    /// 当前存量令牌数（诊断/测试用）。
    pub fn tokens(&self) -> f64 {
        self.tokens
    }

    /// 预订一枚令牌，返回需要等待的时长（0 = 立即可发）。
    ///
    /// 不足一枚时按"预支"处理：把记账点推到未来，保证后续预约依次排队。
    pub fn reserve(&mut self, now_ms: u64) -> Duration {
        let rate = self.config.rate_per_sec;
        // 1) 把时钟推进到 now：按速率补充，存量封顶桶容量。
        if now_ms > self.last_refill_ms {
            let elapsed_sec = (now_ms - self.last_refill_ms) as f64 / 1000.0;
            self.tokens = (self.tokens + elapsed_sec * rate).min(self.config.burst);
            self.last_refill_ms = now_ms;
        }
        // 2) 记账点在未来的（已被前序预约占用）还要等它到点。
        let base_wait_ms = self.last_refill_ms.saturating_sub(now_ms);
        // 3) 有存量直接扣；否则预约下一枚令牌的补充时刻。
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            return Duration::from_millis(base_wait_ms);
        }
        let deficit = 1.0 - self.tokens;
        let refill_wait_ms = ((deficit * 1000.0 / rate).ceil() as u64).max(1);
        self.last_refill_ms = self.last_refill_ms.saturating_add(refill_wait_ms);
        self.tokens = 0.0;
        Duration::from_millis(base_wait_ms + refill_wait_ms)
    }
}

/// 生产限速器：注入时钟 + Mutex 保护纯核心，acquire 通过 tokio sleep 异步等待。
pub struct TokenBucketLimiter {
    core: Mutex<TokenBucketCore>,
    clock: Arc<dyn Clock>,
}

impl TokenBucketLimiter {
    /// 用保守默认参数 + 系统时钟构造。
    pub fn new() -> Self {
        Self::with_clock(TokenBucketConfig::default(), Arc::new(SystemClock::new()))
    }

    /// 指定参数 + 系统时钟。
    pub fn with_config(config: TokenBucketConfig) -> Self {
        Self::with_clock(config, Arc::new(SystemClock::new()))
    }

    /// 指定参数 + 注入时钟（测试用 [`crate::clock::ManualClock`]）。
    pub fn with_clock(config: TokenBucketConfig, clock: Arc<dyn Clock>) -> Self {
        let now_ms = clock.now_ms();
        Self {
            core: Mutex::new(TokenBucketCore::new(config, now_ms)),
            clock,
        }
    }

    /// 同步预约（诊断/测试入口）：返回需等待时长。
    pub fn reserve(&self) -> Duration {
        let now_ms = self.clock.now_ms();
        self.core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .reserve(now_ms)
    }

    /// 生效参数（已兜底）。
    pub fn config(&self) -> TokenBucketConfig {
        self.core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .config()
    }
}

impl Default for TokenBucketLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for TokenBucketLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenBucketLimiter")
            .field("config", &self.config())
            .finish_non_exhaustive()
    }
}

impl RateLimiter for TokenBucketLimiter {
    fn acquire(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let wait = self.reserve();
            if !wait.is_zero() {
                // 异步让出：等待期间不占执行器线程。
                tokio::time::sleep(wait).await;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::NoopRateLimiter;

    /// 保守参数：1 req/s、突发 2。
    fn conservative() -> TokenBucketConfig {
        TokenBucketConfig::new(1.0, 2.0)
    }

    // ---------- 纯数学核心（注入时间点，零睡眠） ----------

    #[test]
    fn burst_is_available_immediately() {
        let mut core = TokenBucketCore::new(conservative(), 0);
        // 突发 2：前两次立即放行。
        assert_eq!(core.reserve(0), Duration::ZERO);
        assert_eq!(core.reserve(0), Duration::ZERO);
        // 第三次必须等一枚令牌补满（1 req/s → 1000ms）。
        assert_eq!(core.reserve(0), Duration::from_millis(1000));
    }

    #[test]
    fn refill_is_proportional_to_elapsed_time() {
        let mut core = TokenBucketCore::new(conservative(), 0);
        assert_eq!(core.reserve(0), Duration::ZERO);
        assert_eq!(core.reserve(0), Duration::ZERO);
        // 500ms 后存量 0.5 枚，还差 0.5 枚 → 500ms。
        assert_eq!(core.reserve(500), Duration::from_millis(500));
    }

    #[test]
    fn idle_refill_caps_at_burst() {
        let mut core = TokenBucketCore::new(conservative(), 0);
        core.reserve(0);
        core.reserve(0);
        // 空桶闲置一整天也只回到桶容量 2（不会攒出无限突发）。
        assert_eq!(core.reserve(86_400_000), Duration::ZERO);
        assert_eq!(core.reserve(86_400_000), Duration::ZERO);
        assert_eq!(core.reserve(86_400_000), Duration::from_millis(1000));
        assert_eq!(core.config().burst, 2.0);
    }

    #[test]
    fn reservations_queue_into_future() {
        // 突发 1、速率 1/s：连续三次预约应排队 0 / 1000 / 2000ms，绝不并发打穿。
        let mut core = TokenBucketCore::new(TokenBucketConfig::new(1.0, 1.0), 0);
        assert_eq!(core.reserve(0), Duration::ZERO);
        assert_eq!(core.reserve(0), Duration::from_millis(1000));
        assert_eq!(core.reserve(0), Duration::from_millis(2000));
        // 到点后补上的是"下一枚"：从 2000ms 起再等 1s。
        assert_eq!(core.reserve(2000), Duration::from_millis(1000));
    }

    #[test]
    fn fast_rate_bounds_wait_to_one_millisecond() {
        // 极高速率也不返回 0 等待（否则异步 acquire 会忙等）。
        let mut core = TokenBucketCore::new(TokenBucketConfig::new(1_000_000.0, 1.0), 0);
        assert_eq!(core.reserve(0), Duration::ZERO);
        assert!(core.reserve(0) >= Duration::from_millis(1));
    }

    #[test]
    fn invalid_config_falls_back_to_conservative() {
        for config in [
            TokenBucketConfig::new(0.0, 0.0),
            TokenBucketConfig::new(-5.0, -1.0),
            TokenBucketConfig::new(f64::NAN, f64::INFINITY),
            TokenBucketConfig::new(f64::INFINITY, f64::NAN),
            TokenBucketConfig::new(1.0, 0.5),
        ] {
            let core = TokenBucketCore::new(config, 0);
            assert_eq!(core.config(), TokenBucketConfig::CONSERVATIVE, "{config:?}");
        }
    }

    // ---------- 生产包装（注入时钟 + 异步等待） ----------

    #[test]
    fn limiter_with_manual_clock_reports_wait() {
        let clock = Arc::new(crate::clock::ManualClock::new());
        let limiter =
            TokenBucketLimiter::with_clock(TokenBucketConfig::new(1.0, 1.0), clock.clone());
        assert_eq!(limiter.reserve(), Duration::ZERO);
        // 时钟前进 1s：空桶补回一枚令牌，立即可发。
        clock.advance_ms(1000);
        assert_eq!(limiter.reserve(), Duration::ZERO);
        // 桶又空了：预支下一枚，须等 1s。
        assert_eq!(limiter.reserve(), Duration::from_millis(1000));
    }

    #[tokio::test]
    async fn acquire_yields_without_spinning() {
        // 速率放大到 1000/s：第二次 acquire 只等 ~1ms，测试快且不会忙等。
        let limiter = TokenBucketLimiter::with_config(TokenBucketConfig::new(1000.0, 1.0));
        tokio::time::timeout(Duration::from_secs(2), async {
            limiter.acquire().await;
            limiter.acquire().await;
            limiter.acquire().await;
        })
        .await
        .expect("限速器必须异步完成，不得挂死");
    }

    #[test]
    fn limiter_and_noop_are_object_safe() {
        let _: Box<dyn RateLimiter> = Box::new(TokenBucketLimiter::new());
        let _: Box<dyn RateLimiter> = Box::new(NoopRateLimiter);
    }
}
