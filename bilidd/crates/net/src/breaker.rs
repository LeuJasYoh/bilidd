//! 四信号风控熔断器（M2 落地，设计草案 D7 细化 + M0 验证报告）。
//!
//! 输入是 [`RiskSignals`] 快照：HTTP 状态、根业务 code（-352/-412/-403）、
//! data.v_voucher、x-bili-gaia-vvoucher 响应头——任一命中即打开熔断。
//! 命中风控不是普通失败：冷却退避、暂停 API 请求，绝不傻重试把 IP 越打越死。
//!
//! 状态机（时钟注入，纯核心可离线穷举）：
//! - Closed：正常放行；
//! - Open：冷却中，API 请求**快速失败**（[`crate::client::HttpClient`] 返回
//!   ReResolve + 人话"风控熔断中，冷却 Xs"），不浪费限速令牌；
//! - HalfOpen：冷却到期自动半开，放行少量探测；探测成功 → Closed，
//!   再命中风控/半开失败 → 重新 Open 并重新计时冷却。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::classify::RiskSignals;
use crate::clock::{Clock, SystemClock};
use crate::guard::{BreakerState, CircuitBreaker};

/// 熔断参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BreakerConfig {
    /// 打开后的冷却时长（默认 60s，D7 冷却退避）。
    pub cooldown: Duration,
    /// 半开阶段允许的在飞探测请求数（默认 2）。
    pub half_open_probes: u32,
}

impl Default for BreakerConfig {
    fn default() -> Self {
        Self {
            cooldown: Duration::from_secs(60),
            half_open_probes: 2,
        }
    }
}

impl BreakerConfig {
    /// 只改冷却时长，其余取默认。
    pub fn with_cooldown(cooldown: Duration) -> Self {
        Self {
            cooldown,
            ..Self::default()
        }
    }
}

/// 纯状态机核心（毫秒时间点注入，零 IO、零锁）。
#[derive(Debug, Clone)]
pub struct BreakerCore {
    config: BreakerConfig,
    state: BreakerState,
    /// 最近一次进入 Open 的时刻（毫秒）。
    opened_at_ms: u64,
    /// 半开阶段已放行的在飞探测数。
    half_open_inflight: u32,
}

impl BreakerCore {
    /// 初始为 Closed（健康态）。
    pub fn new(config: BreakerConfig) -> Self {
        Self {
            config,
            state: BreakerState::Closed,
            opened_at_ms: 0,
            half_open_inflight: 0,
        }
    }

    /// 生效参数。
    pub fn config(&self) -> BreakerConfig {
        self.config
    }

    /// 冷却毫秒数（饱和转换，极端配置也不会溢出）。
    fn cooldown_ms(&self) -> u64 {
        u64::try_from(self.config.cooldown.as_millis()).unwrap_or(u64::MAX)
    }

    /// 惰性结算：Open 且冷却到期 → HalfOpen（清零探测计数）。
    fn refresh(&mut self, now_ms: u64) {
        if self.state == BreakerState::Open
            && now_ms.saturating_sub(self.opened_at_ms) >= self.cooldown_ms()
        {
            self.state = BreakerState::HalfOpen;
            self.half_open_inflight = 0;
        }
    }

    /// 当前状态（结算冷却到期后）。
    pub fn state_at(&mut self, now_ms: u64) -> BreakerState {
        self.refresh(now_ms);
        self.state
    }

    /// 是否放行一次请求；半开阶段每次放行占用一个探测名额。
    pub fn allow_at(&mut self, now_ms: u64) -> bool {
        self.refresh(now_ms);
        match self.state {
            BreakerState::Closed => true,
            BreakerState::Open => false,
            BreakerState::HalfOpen => {
                if self.half_open_inflight < self.config.half_open_probes {
                    self.half_open_inflight += 1;
                    true
                } else {
                    // 探测名额用尽：其余请求继续快速失败，等探测结果结算。
                    false
                }
            }
        }
    }

    /// 记录成功：半开探测成功 → 关闭；Closed 下无副作用。
    pub fn record_success_at(&mut self, _now_ms: u64) {
        if self.state == BreakerState::HalfOpen {
            self.state = BreakerState::Closed;
            self.half_open_inflight = 0;
        }
    }

    /// 记录非风控失败：仅半开探测失败会重新打开冷却（Closed 下普通失败不熔断）。
    pub fn record_failure_at(&mut self, now_ms: u64) {
        if self.state == BreakerState::HalfOpen {
            self.open(now_ms);
        }
    }

    /// 记录风控信号：命中才打开（非风控信号忽略）。
    pub fn record_risk_at(&mut self, now_ms: u64, signals: &RiskSignals) {
        if signals.is_risk_control() {
            self.open(now_ms);
        }
    }

    /// 距冷却结束的剩余时长（Open 才有值；HalfOpen/Closed → None）。
    pub fn cooldown_remaining_at(&mut self, now_ms: u64) -> Option<Duration> {
        self.refresh(now_ms);
        if self.state == BreakerState::Open {
            let elapsed_ms = now_ms.saturating_sub(self.opened_at_ms);
            Some(
                self.config
                    .cooldown
                    .saturating_sub(Duration::from_millis(elapsed_ms)),
            )
        } else {
            None
        }
    }

    fn open(&mut self, now_ms: u64) {
        self.state = BreakerState::Open;
        self.opened_at_ms = now_ms;
        self.half_open_inflight = 0;
    }
}

/// 生产熔断器：注入时钟 + Mutex 状态机（Arc 共享给 HttpClient 及其 clone）。
pub struct RiskBreaker {
    clock: Arc<dyn Clock>,
    core: Mutex<BreakerCore>,
}

impl RiskBreaker {
    /// 默认参数（冷却 60s、半开探测 2）+ 系统时钟。
    pub fn new() -> Self {
        Self::with_clock(BreakerConfig::default(), Arc::new(SystemClock::new()))
    }

    /// 指定参数 + 系统时钟。
    pub fn with_config(config: BreakerConfig) -> Self {
        Self::with_clock(config, Arc::new(SystemClock::new()))
    }

    /// 指定参数 + 注入时钟（测试用 [`crate::clock::ManualClock`]）。
    pub fn with_clock(config: BreakerConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            core: Mutex::new(BreakerCore::new(config)),
        }
    }

    /// 生效参数。
    pub fn config(&self) -> BreakerConfig {
        self.lock().config()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BreakerCore> {
        self.core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for RiskBreaker {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for RiskBreaker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let now_ms = self.clock.now_ms();
        let state = self.lock().state_at(now_ms);
        f.debug_struct("RiskBreaker")
            .field("state", &state)
            .field("config", &self.config())
            .finish_non_exhaustive()
    }
}

impl CircuitBreaker for RiskBreaker {
    fn state(&self) -> BreakerState {
        let now_ms = self.clock.now_ms();
        self.lock().state_at(now_ms)
    }

    fn allow_request(&self) -> bool {
        let now_ms = self.clock.now_ms();
        self.lock().allow_at(now_ms)
    }

    fn record_success(&self) {
        let now_ms = self.clock.now_ms();
        self.lock().record_success_at(now_ms);
    }

    fn record_failure(&self) {
        let now_ms = self.clock.now_ms();
        self.lock().record_failure_at(now_ms);
    }

    fn record_risk(&self, signals: &RiskSignals) {
        let now_ms = self.clock.now_ms();
        self.lock().record_risk_at(now_ms, signals);
    }

    fn cooldown_remaining(&self) -> Option<Duration> {
        let now_ms = self.clock.now_ms();
        self.lock().cooldown_remaining_at(now_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use std::sync::Arc;

    const COOLDOWN_MS: u64 = 60_000;

    fn risk(status: u16) -> RiskSignals {
        RiskSignals {
            http_status: status,
            ..RiskSignals::default()
        }
    }

    fn breaker() -> (Arc<RiskBreaker>, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::new());
        let breaker = Arc::new(RiskBreaker::with_clock(
            BreakerConfig::default(),
            clock.clone(),
        ));
        (breaker, clock)
    }

    // ---------- 纯状态机核心（注入时间点） ----------

    #[test]
    fn closed_allows_everything() {
        let mut core = BreakerCore::new(BreakerConfig::default());
        assert_eq!(core.state_at(0), BreakerState::Closed);
        for _ in 0..5 {
            assert!(core.allow_at(0));
        }
        assert_eq!(core.cooldown_remaining_at(0), None);
    }

    #[test]
    fn risk_opens_and_blocks() {
        let mut core = BreakerCore::new(BreakerConfig::default());
        core.record_risk_at(0, &risk(412));
        assert_eq!(core.state_at(0), BreakerState::Open);
        assert!(!core.allow_at(0));
        // 冷却中允许时间流逝但不提前放行。
        assert!(!core.allow_at(COOLDOWN_MS - 1));
        assert!(core.cooldown_remaining_at(COOLDOWN_MS - 1).is_some());
    }

    #[test]
    fn cooldown_expiry_half_opens_with_limited_probes() {
        let mut core = BreakerCore::new(BreakerConfig::default());
        core.record_risk_at(0, &risk(412));
        // 到点 → HalfOpen。
        assert_eq!(core.state_at(COOLDOWN_MS), BreakerState::HalfOpen);
        // 默认半开探测 2：前两次放行，第三次继续快速失败。
        assert!(core.allow_at(COOLDOWN_MS));
        assert!(core.allow_at(COOLDOWN_MS));
        assert!(!core.allow_at(COOLDOWN_MS));
        assert_eq!(core.cooldown_remaining_at(COOLDOWN_MS), None);
    }

    #[test]
    fn half_open_success_closes() {
        let mut core = BreakerCore::new(BreakerConfig::default());
        core.record_risk_at(0, &risk(412));
        assert!(core.allow_at(COOLDOWN_MS));
        core.record_success_at(COOLDOWN_MS);
        assert_eq!(core.state_at(COOLDOWN_MS), BreakerState::Closed);
        // 关闭后恢复全放行。
        for _ in 0..5 {
            assert!(core.allow_at(COOLDOWN_MS));
        }
    }

    #[test]
    fn half_open_failure_or_risk_reopens_with_fresh_cooldown() {
        // 失败重开。
        let mut core = BreakerCore::new(BreakerConfig::default());
        core.record_risk_at(0, &risk(412));
        assert!(core.allow_at(COOLDOWN_MS));
        core.record_failure_at(COOLDOWN_MS);
        assert_eq!(core.state_at(COOLDOWN_MS), BreakerState::Open);
        assert!(!core.allow_at(COOLDOWN_MS + 1));
        // 从重开时刻起重新计 60s。
        assert_eq!(core.state_at(COOLDOWN_MS * 2), BreakerState::HalfOpen);

        // 风控重开。
        let mut core = BreakerCore::new(BreakerConfig::default());
        core.record_risk_at(0, &risk(412));
        assert!(core.allow_at(COOLDOWN_MS));
        core.record_risk_at(COOLDOWN_MS, &risk(412));
        assert_eq!(core.state_at(COOLDOWN_MS), BreakerState::Open);
    }

    #[test]
    fn closed_failure_does_not_open() {
        let mut core = BreakerCore::new(BreakerConfig::default());
        core.record_failure_at(0);
        assert_eq!(core.state_at(0), BreakerState::Closed);
    }

    #[test]
    fn non_risk_signals_are_ignored() {
        let mut core = BreakerCore::new(BreakerConfig::default());
        // 404 / 普通业务码不是风控。
        core.record_risk_at(0, &RiskSignals::default());
        assert_eq!(core.state_at(0), BreakerState::Closed);
        let signals = RiskSignals {
            bili_code: Some(-404),
            ..RiskSignals::default()
        };
        core.record_risk_at(0, &signals);
        assert_eq!(core.state_at(0), BreakerState::Closed);
    }

    #[test]
    fn four_signals_all_open() {
        let cases: Vec<RiskSignals> = vec![
            // 信号1：HTTP 412。
            risk(412),
            // 信号2：根 code 风控族。
            RiskSignals {
                bili_code: Some(-352),
                ..RiskSignals::default()
            },
            RiskSignals {
                bili_code: Some(-412),
                ..RiskSignals::default()
            },
            RiskSignals {
                bili_code: Some(-403),
                ..RiskSignals::default()
            },
            // 信号3：data.v_voucher。
            RiskSignals {
                data_voucher: Some("v1".to_owned()),
                ..RiskSignals::default()
            },
            // 信号4：gaia 响应头。
            RiskSignals {
                gaia_voucher: Some("v2".to_owned()),
                ..RiskSignals::default()
            },
        ];
        for signals in cases {
            let mut core = BreakerCore::new(BreakerConfig::default());
            core.record_risk_at(0, &signals);
            assert_eq!(
                core.state_at(0),
                BreakerState::Open,
                "信号未触发熔断: {signals:?}"
            );
        }
    }

    #[test]
    fn custom_cooldown_and_probe_budget() {
        let config = BreakerConfig {
            cooldown: Duration::from_secs(5),
            half_open_probes: 1,
        };
        let mut core = BreakerCore::new(config);
        core.record_risk_at(0, &risk(412));
        assert_eq!(core.state_at(5_000), BreakerState::HalfOpen);
        assert!(core.allow_at(5_000));
        assert!(!core.allow_at(5_000), "半开探测 1：第二个请求须拒绝");
    }

    // ---------- 生产包装（注入时钟 + 共享） ----------

    #[test]
    fn breaker_wraps_core_with_clock_and_state() {
        let (breaker, clock) = breaker();
        assert_eq!(breaker.state(), BreakerState::Closed);
        breaker.record_risk(&risk(412));
        assert_eq!(breaker.state(), BreakerState::Open);
        assert!(!breaker.allow_request());
        let remaining = breaker.cooldown_remaining().unwrap();
        assert!(remaining <= Duration::from_secs(60));
        assert!(remaining >= Duration::from_secs(59));
        clock.advance_ms(COOLDOWN_MS);
        assert_eq!(breaker.state(), BreakerState::HalfOpen);
        assert!(breaker.allow_request());
        breaker.record_success();
        assert_eq!(breaker.state(), BreakerState::Closed);
        assert_eq!(breaker.cooldown_remaining(), None);
    }

    #[test]
    fn breaker_is_shared_across_clones() {
        let (breaker, clock) = breaker();
        let clone = breaker.clone();
        clone.record_risk(&risk(412));
        // 共享同一状态机：一个 clone 打开，另一个立刻看到。
        assert_eq!(breaker.state(), BreakerState::Open);
        clock.advance_ms(COOLDOWN_MS);
        assert!(breaker.allow_request());
    }

    #[test]
    fn cooldown_remaining_shrinks_with_time() {
        let (breaker, clock) = breaker();
        breaker.record_risk(&risk(412));
        let first = breaker.cooldown_remaining().unwrap();
        clock.advance_ms(30_000);
        let later = breaker.cooldown_remaining().unwrap();
        assert!(later < first);
        clock.advance_ms(30_000);
        assert_eq!(breaker.cooldown_remaining(), None);
        assert_eq!(breaker.state(), BreakerState::HalfOpen);
    }
}
