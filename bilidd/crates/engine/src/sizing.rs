//! 动态块大小（纯函数决策 + 会话内状态，M2 修订 D8）。
//!
//! ## 为什么需要
//!
//! 固定 4MiB 块在慢节点/低带宽下会让单个请求滞留很久（启动慢、冲销不了
//! 抖动），在快链路上又让块数偏多。yt-dlp 的做法（`downloader/common.py:181-192`,
//! Unlicense）是：**下一块大小 ≈ 上一块实测速率的 1 秒量**，并夹在上一块的
//! 0.5x~2x、上限 4MB 之间——慢时缩小、快时放大、始终朝"约 1 秒一块"收敛。
//!
//! 本实现与 M2 需求对齐：边界 [512KiB, 4MiB]，初始 4MiB；可配置关闭
//! （关闭 = 固定 4MiB，退回 M1 行为）。
//!
//! ## 关键设计：动态块只改"传输请求粒度"，不改 offset 槽网格
//!
//! offset 表以 4MiB **逻辑槽**为键（`video:3`），跨进程/跨版本续传依赖这个
//! 稳定网格。动态块大小只决定**一次 Range 请求要多少字节**：请求起点永远
//! 等于槽内已确认位置，请求终点被 `min(动态块大小, 槽剩余)` 截断，绝不跨槽。
//! 这样"请求大小可变"与"落盘记录稳定"两件事解耦，断点续传语义不受影响。

use std::time::Duration;

use crate::chunk::CHUNK_SIZE;

/// 动态块大小下界：512KiB。
///
/// 同时保证"一个 4MiB 逻辑槽最多 8 次请求"，远低于 `backoff::MAX_ROUNDS` 的
/// 20 轮硬上限——动态缩块不会把正常下载误判成"轮次耗尽"。
pub const MIN_CHUNK_SIZE: u64 = 512 * 1024;
/// 动态块大小上界：4MiB（与固定块大小一致）。
pub const MAX_CHUNK_SIZE: u64 = CHUNK_SIZE;
/// 初始块大小：4MiB（每个文件开始时重置）。
pub const INITIAL_CHUNK_SIZE: u64 = CHUNK_SIZE;

/// 动态块大小配置（构造时把边界夹到 [MIN, MAX]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkSizeConfig {
    /// 是否启用动态块大小（false = 固定 4MiB）。
    pub enabled: bool,
    /// 下界（含）。
    pub min: u64,
    /// 上界（含），同时是初始块大小。
    pub max: u64,
}

impl Default for ChunkSizeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min: MIN_CHUNK_SIZE,
            max: MAX_CHUNK_SIZE,
        }
    }
}

impl ChunkSizeConfig {
    /// 规范化构造：边界夹到 [MIN_CHUNK_SIZE, MAX_CHUNK_SIZE]，并保证 min <= max。
    pub fn new(enabled: bool, min: u64, max: u64) -> Self {
        let min = min.clamp(MIN_CHUNK_SIZE, MAX_CHUNK_SIZE);
        let max = max.clamp(MIN_CHUNK_SIZE, MAX_CHUNK_SIZE).max(min);
        Self { enabled, min, max }
    }

    /// 关闭动态（固定 4MiB，M1 行为）。
    pub fn fixed() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// 初始块大小：动态开启时取上界（默认 4MiB）；关闭时恒 4MiB。
    pub fn initial(&self) -> u64 {
        if self.enabled {
            self.max
        } else {
            INITIAL_CHUNK_SIZE
        }
    }
}

/// 由"上一块实收字节 + 传输耗时"决策下一块大小（纯函数，零 IO）。
///
/// 规则对齐 yt-dlp `best_block_size`，边界换成本项目要求：
/// - 关闭动态 → 固定 4MiB；
/// - 允许区间 = [上一块/2, 上一块*2] ∩ [min, max]（即 0.5x~2x）；
/// - 目标 = 实测速率（字节/秒）× 1s（"约 1 秒一块"），夹到允许区间；
/// - 耗时 < 1ms 视为瞬时（回环/内存传输）→ 直接取上限，避免无意义抖动。
pub fn best_block_size(last_bytes: u64, elapsed: Duration, config: &ChunkSizeConfig) -> u64 {
    if !config.enabled {
        return INITIAL_CHUNK_SIZE;
    }
    if last_bytes == 0 {
        return config.initial();
    }
    let last = last_bytes.clamp(config.min, config.max);
    let lower = (last / 2).max(config.min);
    let upper = last.saturating_mul(2).min(config.max).max(lower);
    if elapsed < Duration::from_millis(1) {
        return upper;
    }
    let rate = last_bytes as f64 / elapsed.as_secs_f64();
    rate.clamp(lower as f64, upper as f64).round() as u64
}

/// 一次下载（单个文件）内的动态块大小状态机。
#[derive(Debug, Clone)]
pub struct ChunkSizer {
    config: ChunkSizeConfig,
    current: u64,
}

impl ChunkSizer {
    /// 新会话：从初始块大小（默认 4MiB）开始。
    pub fn new(config: ChunkSizeConfig) -> Self {
        Self {
            current: config.initial(),
            config,
        }
    }

    /// 配置（只读）。
    pub fn config(&self) -> &ChunkSizeConfig {
        &self.config
    }

    /// 当前块大小（关闭动态时恒 4MiB）。
    pub fn current(&self) -> u64 {
        if self.config.enabled {
            self.current
        } else {
            INITIAL_CHUNK_SIZE
        }
    }

    /// 下一次 Range 请求长度（纯）：当前块大小与逻辑槽剩余取 min，绝不跨槽。
    /// `slot_left` 为 0 时返回 0（引擎不会在槽尾之后调用）。
    pub fn request_len(&self, slot_left: u64) -> u64 {
        self.current().min(slot_left)
    }

    /// 记录一次成功传输（实收字节 + 传输耗时），更新当前块大小并返回新值。
    pub fn observe(&mut self, received: u64, elapsed: Duration) -> u64 {
        self.current = best_block_size(received, elapsed, &self.config);
        self.current()
    }

    /// 重置到初始块大小（每个文件开始时调用）。
    pub fn reset(&mut self) {
        self.current = self.config.initial();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> ChunkSizeConfig {
        ChunkSizeConfig::default()
    }

    // ---------- 配置规范化 ----------

    #[test]
    fn default_config_is_dynamic_512k_to_4m_with_4m_initial() {
        let c = cfg();
        assert!(c.enabled);
        assert_eq!(c.min, 512 * 1024);
        assert_eq!(c.max, 4 * 1024 * 1024);
        assert_eq!(c.initial(), 4 * 1024 * 1024);
        assert_eq!(MIN_CHUNK_SIZE, 512 * 1024);
        assert_eq!(MAX_CHUNK_SIZE, 4 * 1024 * 1024);
    }

    #[test]
    fn config_bounds_are_clamped_to_spec() {
        // 越界配置不能突破 [512KiB, 4MiB]。
        let c = ChunkSizeConfig::new(true, 1, 1024 * 1024 * 1024);
        assert_eq!(c.min, MIN_CHUNK_SIZE);
        assert_eq!(c.max, MAX_CHUNK_SIZE);
        // min > max 时抬平到合法区间。
        let c = ChunkSizeConfig::new(true, 4 * 1024 * 1024, 512 * 1024);
        assert!(c.min <= c.max);
        assert_eq!(c.max, 4 * 1024 * 1024);
        // 合法区间保持。
        let c = ChunkSizeConfig::new(true, 1024 * 1024, 2 * 1024 * 1024);
        assert_eq!((c.min, c.max), (1024 * 1024, 2 * 1024 * 1024));
        assert_eq!(c.initial(), 2 * 1024 * 1024);
    }

    // ---------- best_block_size 纯决策 ----------

    #[test]
    fn disabled_is_fixed_4mib() {
        let c = ChunkSizeConfig::fixed();
        for (bytes, ms) in [(1u64, 0u64), (1 << 20, 10), (4 << 20, 8000)] {
            assert_eq!(
                best_block_size(bytes, Duration::from_millis(ms), &c),
                INITIAL_CHUNK_SIZE
            );
        }
    }

    #[test]
    fn instant_transfer_grows_to_double_capped_at_4mib() {
        // 上一块 1MiB 且瞬时完成 → 目标速率远超上界 → 取 2x（2MiB）。
        let c = cfg();
        assert_eq!(
            best_block_size(1024 * 1024, Duration::from_micros(100), &c),
            2 * 1024 * 1024
        );
        // 上一块已 3MiB → 2x 超上限 → 4MiB。
        assert_eq!(
            best_block_size(3 * 1024 * 1024, Duration::from_micros(100), &c),
            4 * 1024 * 1024
        );
    }

    #[test]
    fn slow_transfer_shrinks_toward_floor() {
        // 1MiB 用了 2s → 实际 512KiB/s → 下一块 512KiB（0.5x 下界）。
        let c = cfg();
        assert_eq!(
            best_block_size(1024 * 1024, Duration::from_secs(2), &c),
            512 * 1024
        );
        // 再慢也不低于 512KiB。
        assert_eq!(
            best_block_size(512 * 1024, Duration::from_secs(30), &c),
            MIN_CHUNK_SIZE
        );
    }

    #[test]
    fn steady_one_second_per_block_keeps_size_stable() {
        let c = cfg();
        // 1MiB/1s → 目标 1MiB/s → 保持 1MiB。
        assert_eq!(
            best_block_size(1024 * 1024, Duration::from_secs(1), &c),
            1024 * 1024
        );
        // 2MiB/2s → 1MiB/s → 也是 1MiB（目标 1 秒一块）。
        assert_eq!(
            best_block_size(2 * 1024 * 1024, Duration::from_secs(2), &c),
            1024 * 1024
        );
    }

    #[test]
    fn result_is_always_within_configured_band() {
        let c = cfg();
        for bytes in [1u64, MIN_CHUNK_SIZE, 1024 * 1024, 3 << 20, 4 << 20] {
            for ms in [0u64, 1, 10, 500, 2000, 60_000] {
                let got = best_block_size(bytes, Duration::from_millis(ms), &c);
                assert!(
                    (c.min..=c.max).contains(&got),
                    "bytes={bytes} ms={ms} got={got}"
                );
            }
        }
    }

    #[test]
    fn persistently_slow_link_converges_to_floor_geometrically() {
        let c = cfg();
        let mut sizer = ChunkSizer::new(c);
        assert_eq!(sizer.current(), 4 * 1024 * 1024);
        // 4MiB 花 8s（512KiB/s）→ 2MiB。
        assert_eq!(sizer.observe(4 << 20, Duration::from_secs(8)), 2 << 20);
        // 2MiB 花 4s → 1MiB。
        assert_eq!(sizer.observe(2 << 20, Duration::from_secs(4)), 1 << 20);
        // 1MiB 花 2s → 512KiB。
        assert_eq!(sizer.observe(1 << 20, Duration::from_secs(2)), 512 * 1024);
        // 到底后不再缩。
        assert_eq!(
            sizer.observe(512 * 1024, Duration::from_secs(1)),
            512 * 1024
        );
    }

    #[test]
    fn request_len_never_crosses_logical_slot() {
        let mut sizer = ChunkSizer::new(cfg());
        assert_eq!(sizer.request_len(4 << 20), 4 << 20);
        assert_eq!(sizer.request_len(1234), 1234);
        // 缩到 512KiB 后，槽剩余 300KiB → 只能请求 300KiB。
        sizer.observe(1 << 20, Duration::from_secs(2));
        assert_eq!(sizer.current(), 512 * 1024);
        assert_eq!(sizer.request_len(300 * 1024), 300 * 1024);
        assert_eq!(sizer.request_len(900 * 1024), 512 * 1024);
    }

    #[test]
    fn reset_restores_initial_size() {
        let mut sizer = ChunkSizer::new(cfg());
        sizer.observe(1 << 20, Duration::from_secs(2));
        assert!(sizer.current() < INITIAL_CHUNK_SIZE);
        sizer.reset();
        assert_eq!(sizer.current(), INITIAL_CHUNK_SIZE);
    }

    #[test]
    fn zero_bytes_observation_keeps_initial() {
        let mut sizer = ChunkSizer::new(cfg());
        assert_eq!(sizer.observe(0, Duration::from_secs(1)), INITIAL_CHUNK_SIZE);
    }
}
