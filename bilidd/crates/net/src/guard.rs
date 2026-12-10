//! 全局 API 限速器 + 风控熔断器的 **trait 契约**（设计草案 D7）。
//!
//! M2 落实现分别在：
//! - [`crate::token_bucket`]：令牌桶限速器（默认保守 1 req/s + 突发 2，注入时钟），
//!   所有 API 请求先 acquire 再发出，媒体/CDN 请求不走；
//! - [`crate::breaker`]：四信号风控熔断器（输入即 classify::RiskSignals：HTTP 状态 +
//!   根 code + data.v_voucher + x-bili-gaia-vvoucher 头），命中 -352/-403/412
//!   不是普通失败——打开熔断、暂停批量、冷却退避、通知用户，
//!   而不是傻重试把 IP 越打越死（stanzhai/bilidowndown 的共同教训）。
//!
//! [`NoopRateLimiter`] / [`NoopBreaker`] 是无操作占位（默认关闭限速/熔断时用），
//! 接口本身保持对象安全（M2 以 Arc<dyn …> 注入客户端）。

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::classify::RiskSignals;

/// 全局 API 限速器契约（M2 落实现见 [`crate::token_bucket`]）。
pub trait RateLimiter: Send + Sync {
    /// 等待一个令牌。实现必须异步让出（不得阻塞执行器线程）；
    /// 返回的 Future 在获得许可时完成。
    fn acquire(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

/// 无操作限速器：不限速（立即放行）。显式关闭限速时注入（测试/内网）。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopRateLimiter;

impl RateLimiter for NoopRateLimiter {
    fn acquire(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
}

/// 熔断器状态机（M2 落实现见 [`crate::breaker`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    /// 关闭：正常放行。
    Closed,
    /// 打开：风控冷却中，拒绝新请求（调用方应暂停/退避，不是重试）。
    Open,
    /// 半开：冷却到期，放行少量探测请求验证恢复。
    HalfOpen,
}

/// 风控熔断器。
pub trait CircuitBreaker: Send + Sync {
    /// 当前状态（实现可惰性结算冷却到期 → HalfOpen）。
    fn state(&self) -> BreakerState;
    /// 是否允许发出请求（Open 时 false；HalfOpen 放行少量探测）。
    fn allow_request(&self) -> bool;
    /// 记录一次成功（半开探测成功 → 关闭）。
    fn record_success(&self);
    /// 记录一次非风控失败（半开探测失败 → 重新冷却；普通占位实现可忽略）。
    fn record_failure(&self) {}
    /// 记录风控信号（四信号任一命中 → 打开 + 冷却）。
    fn record_risk(&self, signals: &RiskSignals);
    /// 距冷却结束的剩余时长（Open 才有值）；占位实现默认不知道 → None。
    ///
    /// HttpClient 用它生成人话错误"风控熔断中，冷却 Xs"。
    fn cooldown_remaining(&self) -> Option<Duration> {
        None
    }
}

/// 无操作熔断器：永远关闭、永远放行。显式关闭熔断时注入（测试/内网）。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopBreaker;

impl CircuitBreaker for NoopBreaker {
    fn state(&self) -> BreakerState {
        BreakerState::Closed
    }
    fn allow_request(&self) -> bool {
        true
    }
    fn record_success(&self) {}
    fn record_risk(&self, _signals: &RiskSignals) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn noop_rate_limiter_allows_immediately() {
        let limiter = NoopRateLimiter;
        // 占位实现不等待：多次 acquire 均立即完成。
        for _ in 0..3 {
            limiter.acquire().await;
        }
    }

    #[test]
    fn noop_breaker_stays_closed() {
        let breaker = NoopBreaker;
        assert_eq!(breaker.state(), BreakerState::Closed);
        assert!(breaker.allow_request());
        // 即使喂风控信号，占位实现也不打开（Wave1 无熔断逻辑，M2 实现）。
        let signals = RiskSignals {
            http_status: 412,
            ..RiskSignals::default()
        };
        breaker.record_risk(&signals);
        assert!(breaker.allow_request());
        breaker.record_success();
        assert_eq!(breaker.state(), BreakerState::Closed);
    }

    #[test]
    fn traits_are_object_safe() {
        // 接口位必须可 dyn 分发（M2 以 Arc<dyn …> 注入客户端）。
        let limiter: std::sync::Arc<dyn RateLimiter> = std::sync::Arc::new(NoopRateLimiter);
        let breaker: std::sync::Arc<dyn CircuitBreaker> = std::sync::Arc::new(NoopBreaker);
        assert!(breaker.allow_request());
        drop(limiter.acquire());
    }
}
