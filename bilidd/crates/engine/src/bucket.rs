//! 令牌桶限速：纯核心（注入时钟）+ 异步外壳（切片睡眠可中断）。
//!
//! 设计意图（D8 保留项，优于 yt-dlp 的无全局限速）：
//! - rate 字节/秒，0 = 不限；桶容量 = 1s 突发（rate 个令牌），
//!   refill 按经过时间线性补，封顶防"闲时攒币、忙时爆冲"；
//! - **预约制**（reservation）：`consume(amount)` 立即把 amount 记入欠账
//!   （余额可为负），按欠账算出还需等待多久，等待后才发请求。这样一块
//!   4MiB 在 512KiB/s 上限下只等 (4MiB - 1s突发)/rate ≈ 7s；旧实现每轮
//!   只补 1s 令牌再按剩余欠账重睡，块越大等得越离谱（4MiB 被拖成 ~33s，
//!   端到端 --limit-rate E2E 实测发现），预约制让总时长回到 size/rate；
//! - 纯核心 BucketCore 只做算术（advance/reserve），离线用假时钟穷举；
//! - 异步外壳把等待切成 100ms 片并检查停止标志——暂停/取消必须秒级落地，
//!   不能睡死在长等待里（借 stanzhai bucket 的切片设计，自研实现）；
//! - Clone 共享同一桶：全局限速，所有块任务从同一桶预约。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 纯核心：令牌算术，零 IO 零时钟依赖（elapsed 由调用方注入）。
///
/// `tokens` 可以为负：负数表示已经预约（欠账）但还没偿还的字节。
#[derive(Debug, Clone)]
pub struct BucketCore {
    rate: f64,
    tokens: f64,
}

impl BucketCore {
    /// rate 字节/秒；初始令牌 = rate（1s 突发）。rate<=0/非有限值视为不限。
    pub fn new(rate: f64) -> Self {
        let rate = normalize_rate(rate);
        Self {
            rate,
            tokens: rate.max(0.0),
        }
    }

    /// 改速：重置令牌与欠账为新 rate（立即生效，不影响已发出的请求）。
    pub fn set_rate(&mut self, rate: f64) {
        self.rate = normalize_rate(rate);
        self.tokens = self.rate.max(0.0);
    }

    /// 当前速率（字节/秒；0 = 不限）。
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// 当前余额（负 = 已预约未偿还的字节；供测试/诊断）。
    pub fn tokens(&self) -> f64 {
        self.tokens
    }

    /// 按经过时间补令牌，封顶 1s 突发。
    pub fn advance(&mut self, elapsed: Duration) {
        if self.rate <= 0.0 {
            return;
        }
        self.tokens = (self.tokens + elapsed.as_secs_f64() * self.rate).min(self.rate);
    }

    /// 预约 amount 字节：立即记账（余额可为负），返回需要等待的时长。
    /// 不限速时零等待、余额不变（不需要记账）。
    pub fn reserve(&mut self, amount: u64) -> Duration {
        if self.rate <= 0.0 || amount == 0 {
            return Duration::ZERO;
        }
        self.tokens -= amount as f64;
        self.debt()
    }

    /// 当前欠账还需等待的时长（余额 >=0 或不限速时为 0）。
    ///
    /// 极端小 rate 下欠账可能超出 Duration 表示范围：夹到上限；调用方总是
    /// 与 100ms 切片取 min 后再睡，因此不会真的睡这么一大段。
    pub fn debt(&self) -> Duration {
        if self.rate <= 0.0 || self.tokens >= 0.0 {
            return Duration::ZERO;
        }
        Duration::try_from_secs_f64(-self.tokens / self.rate).unwrap_or(Duration::MAX)
    }

    /// 退还一笔预约（暂停/取消打断等待时用）：余额加上 amount，最多回到
    /// 1s 突发上限，避免"已预约但没发请求"的欠账拖慢恢复后的首次等待。
    pub fn refund(&mut self, amount: u64) {
        if self.rate <= 0.0 || amount == 0 {
            return;
        }
        self.tokens = (self.tokens + amount as f64).min(self.rate);
    }
}

/// rate 归一化：非有限值/非正数一律视为"不限"（0）。
fn normalize_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        0.0
    }
}

/// 共享异步令牌桶（Clone 共享同一桶与停止标志）。
#[derive(Clone)]
pub struct TokenBucket {
    state: Arc<Mutex<BucketState>>,
    halt: Arc<AtomicBool>,
}

struct BucketState {
    core: BucketCore,
    /// 上次 advance 的时刻；跨 consume 调用累计经过时间（空闲时间也补令牌）。
    last: tokio::time::Instant,
}

impl std::fmt::Debug for TokenBucket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenBucket")
            .field("rate", &self.rate())
            .finish_non_exhaustive()
    }
}

impl TokenBucket {
    /// 新桶（独立停止标志，永不停）。
    pub fn new(rate: f64) -> Self {
        Self::with_halt(rate, Arc::new(AtomicBool::new(false)))
    }

    /// 挂接引擎 halt 标志：暂停/取消置位后，等待中的预约立即让出。
    pub fn with_halt(rate: f64, halt: Arc<AtomicBool>) -> Self {
        Self {
            state: Arc::new(Mutex::new(BucketState {
                core: BucketCore::new(rate),
                last: tokio::time::Instant::now(),
            })),
            halt,
        }
    }

    /// 改速（全局生效）。
    ///
    /// 注意：不会唤醒/重算已经进入等待的 `consume`（其等待时长在预约时已定），
    /// 变速只影响此后新预约的字节。当前生产代码没有运行中变速调用方。
    pub fn set_rate(&self, rate: f64) {
        self.state.lock().unwrap().core.set_rate(rate);
    }

    /// 当前速率。
    pub fn rate(&self) -> f64 {
        self.state.lock().unwrap().core.rate()
    }

    /// 退还预约（halt 打断等待时调用，见 [`BucketCore::refund`]）。
    fn refund(&self, amount: u64) {
        if amount == 0 {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let now = tokio::time::Instant::now();
        let elapsed = now.duration_since(state.last);
        state.last = now;
        state.core.advance(elapsed);
        state.core.refund(amount);
    }

    /// 预约 amount 字节并等到允许下发请求为止；halt 置位提前返回（调用方
    /// 随后自查 generation/stop 丢弃本轮）。睡眠切片 100ms 保证响应性。
    ///
    /// 预约在加锁时一次性记账：并发调用方按先来后到各自承担自己的欠账，
    /// 总吞吐不会超过 rate。
    pub async fn consume(&self, amount: u64) {
        self.consume_inner(amount, None).await;
    }

    /// 带额外单任务中断标志的预约等待（子任务暂停/取消时仅打断本任务等待，不中断兄弟任务）。
    pub async fn consume_with_halt(&self, amount: u64, extra_halt: &AtomicBool) {
        self.consume_inner(amount, Some(extra_halt)).await;
    }

    async fn consume_inner(&self, amount: u64, extra_halt: Option<&AtomicBool>) {
        let is_halted = || {
            self.halt.load(Ordering::Relaxed)
                || extra_halt.is_some_and(|flag| flag.load(Ordering::Relaxed))
        };
        if amount == 0 || is_halted() {
            return;
        }
        // 1) 预约：先按经过时间补令牌，再把本次字节记入欠账。
        let wait = {
            let mut state = self.state.lock().unwrap();
            let now = tokio::time::Instant::now();
            let elapsed = now.duration_since(state.last);
            state.last = now;
            state.core.advance(elapsed);
            state.core.reserve(amount)
        };
        if wait.is_zero() {
            return;
        }
        // 2) 切片等待：每片按经过时间补令牌并重算欠账，余额 >=0 才放行。
        //    用"余额"而不是"deadline"判断，避免极大欠账时 Instant 加法溢出；
        //    其他并发预约会把余额推负，本调用方随之继续等（仍严格不超 rate）。
        let mut remaining = wait;
        while !remaining.is_zero() {
            if is_halted() {
                // 预约了但没发请求：退款，否则暂停/取消会让恢复后的首块多等
                // 一份已放弃的欠账（4MiB@512KiB/s ≈ 多 7s，低速时更明显）。
                self.refund(amount);
                return;
            }
            tokio::time::sleep(remaining.min(Duration::from_millis(100))).await;
            remaining = {
                let mut state = self.state.lock().unwrap();
                let now = tokio::time::Instant::now();
                let elapsed = now.duration_since(state.last);
                state.last = now;
                state.core.advance(elapsed);
                state.core.debt()
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------- 纯核心（假时钟） ----------

    #[test]
    fn unlimited_reserves_immediately() {
        let mut c = BucketCore::new(0.0);
        assert_eq!(c.reserve(u64::MAX / 2), Duration::ZERO);
        c.advance(Duration::from_secs(3600));
        assert_eq!(c.reserve(1000), Duration::ZERO);
    }

    #[test]
    fn initial_burst_is_one_second() {
        let mut c = BucketCore::new(1000.0);
        // 初始 1000 令牌：1500 全预约，欠 500 → 等 0.5s。
        assert_eq!(c.reserve(1500), Duration::from_millis(500));
        // 补 0.5s → 欠账还清（余额回到 0），再预约 500 又要等 0.5s。
        c.advance(Duration::from_millis(500));
        assert_eq!(c.tokens(), 0.0);
        assert_eq!(c.reserve(500), Duration::from_millis(500));
    }

    #[test]
    fn refill_caps_at_one_second() {
        let mut c = BucketCore::new(1000.0);
        assert_eq!(c.reserve(1000), Duration::ZERO); // 清空
        c.advance(Duration::from_secs(3600)); // 闲一小时
                                              // 封顶 1000：不能攒出 3600000 令牌爆冲。
        assert_eq!(c.reserve(2000), Duration::from_millis(1000));
    }

    #[test]
    fn debt_is_paid_by_advance() {
        let mut c = BucketCore::new(1000.0);
        // 预约 3000：初始 1000、欠 2000 → 等 2s。
        assert_eq!(c.reserve(3000), Duration::from_secs(2));
        assert_eq!(c.debt(), Duration::from_secs(2));
        c.advance(Duration::from_secs(1));
        assert_eq!(c.tokens(), -1000.0);
        assert_eq!(c.debt(), Duration::from_secs(1));
        // 再预约 1 字节：欠账 1001 → 等 1.001s（旧断言用 reserve(0) 是空测试）。
        assert_eq!(c.debt(), Duration::from_secs(1));
        assert_eq!(c.reserve(1), Duration::from_millis(1001));
        c.advance(Duration::from_millis(1001));
        // f64 秒->纳秒有 1e-13 级舍入残差，生产语义无影响。
        assert!(c.tokens().abs() < 1e-9, "tokens={}", c.tokens());
        assert_eq!(c.debt(), Duration::ZERO);
    }

    #[test]
    fn refund_restores_tokens_and_caps_burst() {
        let mut c = BucketCore::new(1000.0);
        assert_eq!(c.reserve(3000), Duration::from_secs(2));
        assert_eq!(c.tokens(), -2000.0);
        c.advance(Duration::from_secs(1)); // 还 1000，仍欠 1000
        assert_eq!(c.tokens(), -1000.0);
        c.refund(3000);
        // 退还后余额最多回到 1s 突发（不能借退款攒出爆冲）。
        assert_eq!(c.tokens(), 1000.0);
        assert_eq!(c.debt(), Duration::ZERO);
        assert_eq!(c.reserve(500), Duration::ZERO);
        // 不限速时退款是 no-op。
        let mut free = BucketCore::new(0.0);
        free.refund(999_999);
        assert_eq!(free.debt(), Duration::ZERO);
    }

    #[test]
    fn tiny_rate_debt_is_capped_without_panic() {
        // 极端参数不能 panic（Duration::try_from_secs_f64 超出表示范围时夹到上限）。
        let mut c = BucketCore::new(1e-300);
        let wait = c.reserve(1);
        assert_eq!(wait, Duration::MAX);
        assert_eq!(c.debt(), Duration::MAX);
    }

    #[test]
    fn large_reservation_waits_proportional_not_geometric() {
        // 回归：旧实现把 4MiB@512KiB/s 拖成 ~33s（每轮只补 1s 令牌再重睡）。
        let rate = 512.0 * 1024.0;
        let mut c = BucketCore::new(rate);
        let wait = c.reserve(4 * 1024 * 1024);
        let expected = (4.0 * 1024.0 * 1024.0 - rate) / rate; // ≈ 7s
        assert!(
            (wait.as_secs_f64() - expected).abs() < 0.01,
            "wait={:?} expected≈{expected}s",
            wait
        );
    }

    #[test]
    fn concurrent_reservations_compound_debt() {
        let rate = 512.0 * 1024.0;
        let mut c = BucketCore::new(rate);
        assert_eq!(c.reserve(4 * 1024 * 1024).as_secs_f64().round(), 7.0);
        // 过了 3s 又预约 4MiB：先看第一笔还剩多少，再叠加新的 4MiB。
        // 第一笔欠账 = 4MiB - 1s突发；3s 已偿还 3s*rate。
        c.advance(Duration::from_secs(3));
        let wait = c.reserve(4 * 1024 * 1024);
        let expected = (4.0 * 1024.0 * 1024.0 - rate - 3.0 * rate + 4.0 * 1024.0 * 1024.0) / rate;
        assert!(
            (wait.as_secs_f64() - expected).abs() < 0.01,
            "wait={:?} expected≈{expected}s",
            wait
        );
    }

    #[test]
    fn set_rate_resets_tokens_and_debt() {
        let mut c = BucketCore::new(1000.0);
        assert_eq!(c.reserve(5000), Duration::from_secs(4));
        c.set_rate(2000.0);
        assert_eq!(c.rate(), 2000.0);
        assert_eq!(c.tokens(), 2000.0);
        assert_eq!(c.reserve(1000), Duration::ZERO);
        // 改速为 0 → 不限。
        c.set_rate(0.0);
        assert_eq!(c.reserve(999_999), Duration::ZERO);
    }

    #[test]
    fn negative_and_non_finite_rates_are_unlimited() {
        for rate in [-5.0, f64::NAN, f64::INFINITY] {
            let mut c = BucketCore::new(rate);
            assert_eq!(c.rate(), 0.0, "rate={rate}");
            assert_eq!(c.reserve(123), Duration::ZERO);
        }
    }

    // ---------- 异步外壳（tokio 暂停时钟自动快进） ----------

    #[tokio::test(start_paused = true)]
    async fn async_consume_waits_for_refill() {
        let b = TokenBucket::new(1000.0);
        let start = tokio::time::Instant::now();
        b.consume(1500).await; // 1000 现币 + 500 欠账 → 0.5s
        assert!(start.elapsed() >= Duration::from_millis(500));
    }

    #[tokio::test(start_paused = true)]
    async fn large_async_consume_waits_once() {
        // 回归测试：4MiB@512KiB/s 应约 7s 而不是 ~33s（预约制修复）。
        let b = TokenBucket::new(512.0 * 1024.0);
        let start = tokio::time::Instant::now();
        b.consume(4 * 1024 * 1024).await;
        let elapsed = start.elapsed().as_secs_f64();
        assert!(
            (6.9..=7.3).contains(&elapsed),
            "4MiB@512KiB/s 等待 {elapsed}s，应约 7s"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn idle_time_between_consumes_refills_tokens() {
        // 空闲时间也要补令牌（旧实现只在同一次 consume 的睡眠里补）。
        let b = TokenBucket::new(1000.0);
        b.consume(1000).await; // 清空
        tokio::time::sleep(Duration::from_millis(500)).await;
        let start = tokio::time::Instant::now();
        b.consume(500).await; // 空闲补的 500 令牌刚好覆盖
        assert!(start.elapsed() < Duration::from_millis(50));
    }

    #[tokio::test(start_paused = true)]
    async fn halt_interrupts_wait() {
        let halt = Arc::new(AtomicBool::new(false));
        let b = TokenBucket::with_halt(1000.0, halt.clone());
        let start = tokio::time::Instant::now();
        let waiter = tokio::spawn({
            let b = b.clone();
            async move { b.consume(100_000).await } // 欠账 ~99s
        });
        tokio::time::sleep(Duration::from_millis(150)).await;
        halt.store(true, Ordering::Relaxed);
        waiter.await.unwrap();
        // 切片睡眠让等待在 ~200ms 内退出，而不是睡满 99s。
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn halt_then_resume_refunds_reservation() {
        // 暂停打断等待后，已预约的欠账要退还：恢复后首块按原等待量重算，
        // 而不是被"已经放弃的预约"多拖一份（旧实现 4MiB@512KiB/s 会多等 ~7s）。
        let halt = Arc::new(AtomicBool::new(false));
        let b = TokenBucket::with_halt(1000.0, halt.clone());
        let waiter = tokio::spawn({
            let b = b.clone();
            async move { b.consume(3000).await } // 欠 2000 → 等 2s
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        halt.store(true, Ordering::Relaxed);
        waiter.await.unwrap();
        // 恢复后重新预约 3000：应为~2s（退款后余额回到 1s 突发）。
        halt.store(false, Ordering::Relaxed);
        let start = tokio::time::Instant::now();
        b.consume(3000).await;
        let elapsed = start.elapsed().as_secs_f64();
        assert!(
            (1.5..=2.5).contains(&elapsed),
            "恢复后等待 {elapsed}s，应约 2s（不退款会到 ~4.5s）"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_async_reservations_do_not_exceed_rate() {
        // 两笔 2000B 并发预约：1s 突发 + 3s 补充 = 3s 才能全部放行。
        let b = TokenBucket::new(1000.0);
        let start = tokio::time::Instant::now();
        let first = {
            let b = b.clone();
            tokio::spawn(async move { b.consume(2000).await })
        };
        tokio::time::sleep(Duration::from_millis(1)).await; // 让第一笔先预约
        let second = {
            let b = b.clone();
            tokio::spawn(async move { b.consume(2000).await })
        };
        first.await.unwrap();
        second.await.unwrap();
        let elapsed = start.elapsed().as_secs_f64();
        assert!(
            (2.9..=4.0).contains(&elapsed),
            "两笔 2000B@1000B/s 共需 ≥3s，实际 {elapsed}s"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn clones_share_one_bucket() {
        let a = TokenBucket::new(1000.0);
        let b = a.clone();
        a.consume(1000).await; // 清空共享桶
        let start = tokio::time::Instant::now();
        b.consume(500).await; // 必须等 refill
        assert!(start.elapsed() >= Duration::from_millis(400));
        // 改速全局生效。
        a.set_rate(0.0);
        assert_eq!(b.rate(), 0.0);
    }
}
