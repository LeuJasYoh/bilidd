//! 两级退避（纯函数）：块级 1/2/4/8s，任务级 30→300s。
//!
//! 设计意图（D8 + yt-dlp 修订）：
//! - **有进展的轮次免费**：一轮只要 commit 了新字节，就不消耗重试配额、
//!   不退避——传输在推进时惩罚它毫无道理（借 yt-dlp/stanzhai 共同设计）；
//! - **MAX_ROUNDS 防永远下不完**：即使每轮都有进展，轮次也有硬上限，
//!   耗尽升级到任务级（借 stanzhai max_rounds = max_retries*4 设计）；
//! - 任务级配额在进度变化时重置（网络恢复后不该被旧失败次数判死刑）；
//! - base 可配仅为测试快进；生产默认 1s/30s 钉死在 EngineConfig::default。

use std::time::Duration;

/// 块级最大计费尝试数（1/2/4/8s 共 4 次退避 + 首次 = 5）。
pub const MAX_CHUNK_ATTEMPTS: u32 = 5;
/// 单块轮次硬上限（含免费轮）：防"每轮 1 字节"式永远下不完。
pub const MAX_ROUNDS: u32 = MAX_CHUNK_ATTEMPTS * 4;
/// 任务级最大重试数（30/60/120/240/300s）。
pub const MAX_TASK_RETRIES: u32 = 5;

/// 块级退避：base * 2^attempt，封顶 base*8（默认 1/2/4/8/8…s）。
pub fn block_backoff(attempt: u32, base: Duration) -> Duration {
    let shift = attempt.min(3);
    base * 2u32.pow(shift)
}

/// 任务级退避：base * 2^retry，封顶 base*10（默认 30/60/120/240/300…s）。
pub fn task_backoff(retry: u32, base: Duration) -> Duration {
    let doubled = base.saturating_mul(2u32.saturating_pow(retry.min(16)));
    doubled.min(base * 10)
}

/// 有进展的轮次免费（纯判定）：本轮 commit 字节 > 0 即免费。
pub fn round_is_free(progress_bytes: u64) -> bool {
    progress_bytes > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    // ---------- 块级 1/2/4/8 ----------

    #[test]
    fn block_backoff_doubles_and_caps() {
        let expect = [1, 2, 4, 8, 8, 8, 8];
        for (attempt, secs) in expect.iter().enumerate() {
            assert_eq!(
                block_backoff(attempt as u32, S),
                Duration::from_secs(*secs),
                "attempt {attempt}"
            );
        }
    }

    #[test]
    fn block_backoff_small_base_for_tests() {
        let base = Duration::from_millis(5);
        assert_eq!(block_backoff(0, base), Duration::from_millis(5));
        assert_eq!(block_backoff(3, base), Duration::from_millis(40));
        assert_eq!(block_backoff(9, base), Duration::from_millis(40));
    }

    // ---------- 任务级 30→300 ----------

    #[test]
    fn task_backoff_30_to_300() {
        let base = Duration::from_secs(30);
        let expect = [30, 60, 120, 240, 300, 300, 300];
        for (retry, secs) in expect.iter().enumerate() {
            assert_eq!(
                task_backoff(retry as u32, base),
                Duration::from_secs(*secs),
                "retry {retry}"
            );
        }
    }

    #[test]
    fn task_backoff_no_overflow_on_huge_retry() {
        // u32::MAX 次重试不得 panic/溢出（封顶 300s）。
        assert_eq!(
            task_backoff(u32::MAX, Duration::from_secs(30)),
            Duration::from_secs(300)
        );
    }

    // ---------- 免费轮判定 ----------

    #[test]
    fn progress_rounds_are_free() {
        assert!(round_is_free(1));
        assert!(round_is_free(1024 * 1024));
        assert!(!round_is_free(0));
    }

    #[test]
    fn constants_match_design() {
        // D8：5 次计费尝试、20 轮硬上限、5 次任务重试。
        assert_eq!(MAX_CHUNK_ATTEMPTS, 5);
        assert_eq!(MAX_ROUNDS, 20);
        assert_eq!(MAX_TASK_RETRIES, 5);
    }
}
