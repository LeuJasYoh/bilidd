//! 分块方案（纯函数，零 IO）：4MiB 定长**逻辑槽** + 块内 Range 规划。
//!
//! 设计意图（设计草案 D8）：
//! - 定长槽让 offset 表键稳定（"video:第N块"），断点续传与块容量 clamp
//!   都只依赖 (size, index)，不依赖任何运行时状态；
//! - chunk_count = ceil(size / 4MiB)，最后一块容量 = size - start（可短）；
//! - "索引×文件大小"交叉校验（借 yt-dlp fragment.py:195-205，Unlicense）：
//!   (count-1)*CHUNK < size <= count*CHUNK，规划自洽才允许下载。
//!
//! M2 说明：这里定义的是 **offset 槽网格**，不是每次 HTTP 请求的长度。动态块
//! 大小（sizing.rs）只改变单次 Range 请求的字节数，请求终点被 `min(动态块,
//! 槽剩余)` 截断——槽网格保持稳定，跨进程续传的键语义因此不变。

use contract::FileRole;

/// 逻辑槽大小：4MiB（offset 表键网格的最小单位；跨进程续传稳定不变）。
///
/// M2 动态块大小只调整单次传输请求长度（sizing.rs），不改这个网格；
/// 该常量同时是动态块大小的上界（`sizing::MAX_CHUNK_SIZE`）。
pub const CHUNK_SIZE: u64 = 4 * 1024 * 1024;
/// 确认落盘粒度：每累计 1MiB flush 后才 commit offset（D8①，崩溃最多丢 1MiB）。
pub const FLUSH_INTERVAL: u64 = 1024 * 1024;

/// 角色 → offset 键前缀（与 store 测试夹具 "video:0" 形状一致）。
pub fn role_str(role: FileRole) -> &'static str {
    match role {
        FileRole::Video => "video",
        FileRole::Audio => "audio",
    }
}

/// offset 表键："video:0" / "audio:3"（角色:块索引，0 基）。
pub fn chunk_key(role: &str, index: usize) -> String {
    format!("{role}:{index}")
}

/// 解析 offset 键 → (角色, 块索引)；非法键返回 None（调用方跳过，不崩溃）。
pub fn parse_key(key: &str) -> Option<(String, usize)> {
    let (role, idx) = key.split_once(':')?;
    if role.is_empty() {
        return None;
    }
    let idx = idx.parse::<usize>().ok()?;
    Some((role.to_owned(), idx))
}

/// 块数：ceil(size / CHUNK_SIZE)；size=0 → 0 块（空文件直接完成）。
pub fn chunk_count(size: u64) -> usize {
    size.div_ceil(CHUNK_SIZE) as usize
}

/// 一个文件的分块规划（纯数据，可克隆共享）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkPlan {
    /// 文件总字节。
    pub size: u64,
    /// 块数。
    pub count: usize,
}

impl ChunkPlan {
    /// 由文件大小规划。
    pub fn new(size: u64) -> Self {
        Self {
            size,
            count: chunk_count(size),
        }
    }

    /// 第 index 块的 Range 闭区间 (start, end_inclusive)；越界 None。
    /// 块内续传请求即 bytes=(start+written)..end（D8 块内 Range）。
    pub fn range(&self, index: usize) -> Option<(u64, u64)> {
        if index >= self.count {
            return None;
        }
        let start = index as u64 * CHUNK_SIZE;
        let end = (start + CHUNK_SIZE).min(self.size) - 1;
        Some((start, end))
    }

    /// 第 index 块容量（最后一块可短于 4MiB）；越界 0。
    pub fn capacity(&self, index: usize) -> u64 {
        match self.range(index) {
            Some((s, e)) => e - s + 1,
            None => 0,
        }
    }

    /// 交叉校验（借 yt-dlp fragment.py 设计）：块数×块大小必须罩住且不多余。
    pub fn cross_check(&self) -> bool {
        if self.size == 0 {
            return self.count == 0;
        }
        self.count == chunk_count(self.size)
            && (self.count as u64 - 1) * CHUNK_SIZE < self.size
            && self.size <= self.count as u64 * CHUNK_SIZE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------- 块数与 Range 规划 ----------

    #[test]
    fn count_is_ceil() {
        assert_eq!(chunk_count(0), 0);
        assert_eq!(chunk_count(1), 1);
        assert_eq!(chunk_count(CHUNK_SIZE), 1);
        assert_eq!(chunk_count(CHUNK_SIZE + 1), 2);
        assert_eq!(chunk_count(10 * 1024 * 1024), 3); // 10MiB → 4+4+2
        assert_eq!(chunk_count(8 * 1024 * 1024), 2);
    }

    #[test]
    fn ranges_first_middle_last() {
        let plan = ChunkPlan::new(10 * 1024 * 1024);
        assert_eq!(plan.range(0), Some((0, CHUNK_SIZE - 1)));
        assert_eq!(plan.range(1), Some((CHUNK_SIZE, 2 * CHUNK_SIZE - 1)));
        // 最后一块闭区间止于 size-1（容量 2MiB）。
        assert_eq!(plan.range(2), Some((2 * CHUNK_SIZE, 10 * 1024 * 1024 - 1)));
        assert_eq!(plan.capacity(2), 2 * 1024 * 1024);
        assert_eq!(plan.range(3), None);
        assert_eq!(plan.capacity(3), 0);
    }

    #[test]
    fn exact_multiple_has_no_short_tail() {
        let plan = ChunkPlan::new(2 * CHUNK_SIZE);
        assert_eq!(plan.count, 2);
        assert_eq!(plan.capacity(0), CHUNK_SIZE);
        assert_eq!(plan.capacity(1), CHUNK_SIZE);
    }

    #[test]
    fn single_byte_and_empty_files() {
        let one = ChunkPlan::new(1);
        assert_eq!(one.range(0), Some((0, 0)));
        assert_eq!(one.capacity(0), 1);
        let empty = ChunkPlan::new(0);
        assert_eq!(empty.count, 0);
        assert_eq!(empty.range(0), None);
        assert!(empty.cross_check());
    }

    // ---------- 交叉校验 ----------

    #[test]
    fn cross_check_accepts_consistent_plans() {
        for size in [
            0,
            1,
            CHUNK_SIZE - 1,
            CHUNK_SIZE,
            CHUNK_SIZE + 1,
            123_456_789,
        ] {
            assert!(ChunkPlan::new(size).cross_check(), "size {size}");
        }
    }

    #[test]
    fn cross_check_rejects_tampered_plans() {
        // 块数与 size 不自洽（多一块/少一块）都必须被拒绝。
        let mut p = ChunkPlan::new(10 * 1024 * 1024);
        p.count += 1;
        assert!(!p.cross_check());
        let mut q = ChunkPlan::new(10 * 1024 * 1024);
        q.count -= 1;
        assert!(!q.cross_check());
        let mut r = ChunkPlan::new(0);
        r.count = 1;
        assert!(!r.cross_check());
    }

    // ---------- 键格式 ----------

    #[test]
    fn key_format_and_parse_roundtrip() {
        assert_eq!(chunk_key("video", 0), "video:0");
        assert_eq!(chunk_key("audio", 12), "audio:12");
        assert_eq!(parse_key("video:3"), Some(("video".into(), 3)));
        assert_eq!(role_str(FileRole::Video), "video");
        assert_eq!(role_str(FileRole::Audio), "audio");
    }

    #[test]
    fn malformed_keys_are_none() {
        for bad in ["video", ":3", "video:", "video:x", "video:-1", ""] {
            assert_eq!(parse_key(bad), None, "key {bad}");
        }
    }
}
