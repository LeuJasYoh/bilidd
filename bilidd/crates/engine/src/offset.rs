//! offset 表（纯数据 + 纯函数）：BTreeMap<String, u64>，键 "video:第N块"。
//!
//! 设计意图（D8）：
//! - 记录值 = **已确认落盘**字节（只在 flush 成功后 commit，不变量①）；
//! - 读取一律 clamp 到块容量（不变量②），脏数据/旧版本超大值不会让
//!   Range 请求越过块边界；
//! - 目标文件消失 → 清零该文件全部 offset（不变量③），快照整体上报，
//!   store 的"空表=有意清零"语义与之配套；
//! - 文件实际长度短于记录值（用户截断/磁盘异常）→ 按文件长度再 clamp，
//!   记录值永不超真实落盘。
//!
//! 表经 ProgressSnapshot.chunk_offsets 上报 store 持久化（engine 不直接写库）。

use std::collections::BTreeMap;

use contract::ProgressSnapshot;
use serde::{Deserialize, Serialize};

use crate::chunk::{parse_key, ChunkPlan};

/// 块索引 → 已确认字节。serde transparent：与快照 BTreeMap 形状完全一致。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OffsetTable(BTreeMap<String, u64>);

impl OffsetTable {
    /// 从快照 map 构造（续传种子）。
    pub fn from_map(map: BTreeMap<String, u64>) -> Self {
        Self(map)
    }

    /// 从 store 持久化的进度快照恢复（续传入口）。
    pub fn from_snapshot(snapshot: &ProgressSnapshot) -> Self {
        Self(snapshot.chunk_offsets.clone())
    }

    /// 内部 map 只读视图。
    pub fn as_map(&self) -> &BTreeMap<String, u64> {
        &self.0
    }

    /// 消费为 map（装配 ProgressSnapshot 用）。
    pub fn into_map(self) -> BTreeMap<String, u64> {
        self.0
    }

    /// 表内键数。
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// 是否空表。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 读取 offset（不变量②）：clamp 到 [0, capacity]。缺失键 → 0。
    pub fn get_clamped(&self, key: &str, capacity: u64) -> u64 {
        self.0.get(key).copied().unwrap_or(0).min(capacity)
    }

    /// commit 新确认值（不变量①：调用方必须先 flush 成功）。
    pub fn commit(&mut self, key: &str, written: u64) {
        self.0.insert(key.to_owned(), written);
    }

    /// 清零某角色（文件）的全部 offset（不变量③）。返回是否真的清掉了东西。
    pub fn clear_role(&mut self, role: &str) -> bool {
        let before = self.0.len();
        self.0
            .retain(|k, _| parse_key(k).map(|(r, _)| r != role).unwrap_or(true));
        self.0.len() != before
    }

    /// 已确认总字节：每键按所属块容量 clamp 后求和（进度上报口径）。
    /// capacity_of(role, index) 给出块容量；未知规划回退 CHUNK_SIZE。
    pub fn total_clamped(&self, capacity_of: impl Fn(&str, usize) -> u64) -> u64 {
        self.0
            .iter()
            .filter_map(|(k, v)| parse_key(k).map(|(r, i)| (r, i, *v)))
            .map(|(r, i, v)| v.min(capacity_of(&r, i)))
            .sum()
    }

    /// 某角色已确认字节（按块容量 clamp 后求和；角色进度/任务级"有进展"判定用）。
    pub fn downloaded_role(&self, role: &str, plan: &ChunkPlan) -> u64 {
        self.0
            .iter()
            .filter_map(|(k, v)| {
                parse_key(k)
                    .filter(|(r, _)| r == role)
                    .map(|(_, i)| (*v).min(plan.capacity(i)))
            })
            .sum()
    }

    /// 把某角色全部块标记为完成（416 容差判"已完整下载"时用）。
    /// 只写容量 > 0 的块；空文件不产生键。
    pub fn mark_role_complete(&mut self, role: &str, plan: &ChunkPlan) {
        for index in 0..plan.count {
            let capacity = plan.capacity(index);
            if capacity > 0 {
                self.commit(&crate::chunk::chunk_key(role, index), capacity);
            }
        }
    }

    /// 按真实文件长度修正某角色的 offset（防御：记录值永不超真实落盘）。
    /// 文件长度不足块起点 → 该块丢弃；不足块内记录值 → clamp 到文件尾；
    /// 规划外残留键丢弃。返回 (丢弃块数, 截断块数)，供启动一致性报告使用。
    pub fn reconcile_role_len(
        &mut self,
        role: &str,
        file_len: u64,
        plan: &ChunkPlan,
    ) -> (usize, usize) {
        let mut dropped = 0usize;
        let mut clamped = 0usize;
        let keys: Vec<String> = self
            .0
            .keys()
            .filter(|k| parse_key(k).map(|(r, _)| r == role).unwrap_or(false))
            .cloned()
            .collect();
        for key in keys {
            let Some((_, idx)) = parse_key(&key) else {
                continue;
            };
            let Some((start, _)) = plan.range(idx) else {
                // 规划外的块键（旧版本残留）：直接丢弃。
                self.0.remove(&key);
                dropped += 1;
                continue;
            };
            let capacity = plan.capacity(idx);
            let allowed = file_len.saturating_sub(start).min(capacity);
            let old = self.0.get(&key).copied().unwrap_or(0);
            if old > allowed {
                if allowed == 0 {
                    self.0.remove(&key);
                    dropped += 1;
                } else {
                    self.0.insert(key, allowed);
                    clamped += 1;
                }
            }
        }
        (dropped, clamped)
    }

    /// `reconcile_role_len` 的布尔口径（M1 兼容）：返回是否有修改。
    pub fn reconcile_file_len(&mut self, role: &str, file_len: u64, plan: &ChunkPlan) -> bool {
        let (dropped, clamped) = self.reconcile_role_len(role, file_len, plan);
        dropped + clamped > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{chunk_key, CHUNK_SIZE};

    fn table() -> OffsetTable {
        let mut t = OffsetTable::default();
        t.commit("video:0", CHUNK_SIZE);
        t.commit("video:1", 1024);
        t.commit("audio:0", 512);
        t
    }

    // ---------- clamp 读取（不变量②） ----------

    #[test]
    fn read_clamps_to_capacity() {
        let mut t = OffsetTable::default();
        t.commit("video:0", u64::MAX); // 脏数据
        assert_eq!(t.get_clamped("video:0", CHUNK_SIZE), CHUNK_SIZE);
        assert_eq!(t.get_clamped("video:9", CHUNK_SIZE), 0); // 缺失键
        assert_eq!(t.get_clamped("video:0", 100), 100);
    }

    #[test]
    fn commit_replaces_value() {
        let mut t = OffsetTable::default();
        t.commit("video:0", 10);
        t.commit("video:0", 20);
        assert_eq!(t.get_clamped("video:0", 100), 20);
        assert_eq!(t.len(), 1);
    }

    // ---------- 清零（不变量③） ----------

    #[test]
    fn clear_role_only_touches_that_file() {
        let mut t = table();
        assert!(t.clear_role("video"));
        assert!(t.as_map().keys().all(|k| k.starts_with("audio:")));
        assert_eq!(t.len(), 1);
        // 再清一次：没有东西可清 → false。
        assert!(!t.clear_role("video"));
        assert!(t.clear_role("audio"));
        assert!(t.is_empty());
    }

    #[test]
    fn clear_role_ignores_malformed_keys() {
        let mut t = OffsetTable::default();
        t.commit("garbage", 5);
        t.commit("video:0", 5);
        assert!(t.clear_role("video"));
        // 非法键不属于任何角色，保留（不崩溃）。
        assert_eq!(t.get_clamped("garbage", 100), 5);
    }

    // ---------- 总量口径 ----------

    #[test]
    fn total_clamped_sums_per_chunk_capacity() {
        let t = table();
        let plan = ChunkPlan::new(10 * 1024 * 1024);
        let total = t.total_clamped(|role, idx| {
            if role == "video" {
                plan.capacity(idx)
            } else {
                CHUNK_SIZE
            }
        });
        assert_eq!(total, CHUNK_SIZE + 1024 + 512);
    }

    #[test]
    fn total_clamps_dirty_values() {
        let mut t = OffsetTable::default();
        t.commit("video:0", u64::MAX);
        t.commit("video:1", u64::MAX);
        let plan = ChunkPlan::new(10 * 1024 * 1024);
        // 两块都被 clamp 到各自容量（4MiB + 4MiB），不会溢出。
        assert_eq!(t.total_clamped(|_, i| plan.capacity(i)), 2 * CHUNK_SIZE);
    }

    // ---------- 文件长度修正 ----------

    #[test]
    fn reconcile_clamps_to_real_file_len() {
        let mut t = table();
        let plan = ChunkPlan::new(10 * 1024 * 1024);
        // 文件只有 4MiB+100：video:1 记录 1024 → clamp 到 100；audio 不动。
        assert!(t.reconcile_file_len("video", CHUNK_SIZE + 100, &plan));
        assert_eq!(t.get_clamped("video:0", CHUNK_SIZE), CHUNK_SIZE);
        assert_eq!(t.get_clamped("video:1", CHUNK_SIZE), 100);
        assert_eq!(t.get_clamped("audio:0", CHUNK_SIZE), 512);
        // 幂等：再跑一次无修改。
        assert!(!t.reconcile_file_len("video", CHUNK_SIZE + 100, &plan));
    }

    #[test]
    fn reconcile_zeroes_blocks_beyond_file_end() {
        let mut t = table();
        let plan = ChunkPlan::new(10 * 1024 * 1024);
        // 文件只剩 1MiB：video:0 clamp 到 1MiB，video:1 整块清零。
        assert!(t.reconcile_file_len("video", 1024 * 1024, &plan));
        assert_eq!(t.get_clamped("video:0", CHUNK_SIZE), 1024 * 1024);
        assert!(!t.as_map().contains_key("video:1"));
    }

    #[test]
    fn reconcile_drops_out_of_plan_keys() {
        let mut t = OffsetTable::default();
        t.commit("video:99", 5); // 规划外残留
        let plan = ChunkPlan::new(CHUNK_SIZE);
        assert!(t.reconcile_file_len("video", CHUNK_SIZE, &plan));
        assert!(t.is_empty());
    }

    // ---------- 角色进度 / 完成标记 ----------

    #[test]
    fn downloaded_role_counts_only_that_role() {
        let t = table();
        let plan = ChunkPlan::new(10 * 1024 * 1024);
        assert_eq!(t.downloaded_role("video", &plan), CHUNK_SIZE + 1024);
        assert_eq!(t.downloaded_role("audio", &plan), 512);
        assert_eq!(t.downloaded_role("mystery", &plan), 0);
    }

    #[test]
    fn mark_role_complete_fills_capacities() {
        let mut t = OffsetTable::default();
        let plan = ChunkPlan::new(10 * 1024 * 1024);
        t.mark_role_complete("video", &plan);
        assert_eq!(t.downloaded_role("video", &plan), plan.size);
        assert!(t.as_map().keys().all(|k| k.starts_with("video:")));
        // 空文件不产生键。
        t.mark_role_complete("audio", &ChunkPlan::new(0));
        assert!(t.as_map().keys().all(|k| !k.starts_with("audio:")));
    }

    // ---------- 快照互转 ----------

    #[test]
    fn from_snapshot_roundtrip() {
        let table = table();
        let snapshot = ProgressSnapshot {
            task_id: "t".into(),
            seq: 7,
            status: contract::TaskStatus::Downloading,
            downloaded_bytes: 1,
            total_bytes: Some(2),
            speed_bps: None,
            chunk_offsets: table.as_map().clone(),
        };
        assert_eq!(OffsetTable::from_snapshot(&snapshot), table);
    }

    // ---------- serde 形状 ----------

    #[test]
    fn serde_transparent_matches_snapshot_map() {
        let t = table();
        let json = serde_json::to_value(&t).unwrap();
        assert_eq!(json["video:0"], CHUNK_SIZE);
        let back: OffsetTable = serde_json::from_value(json).unwrap();
        assert_eq!(back, t);
        // 与快照字段直接互转。
        let map: BTreeMap<String, u64> =
            serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        assert_eq!(OffsetTable::from_map(map.clone()).into_map(), map);
    }

    #[test]
    fn key_format_matches_store_fixture() {
        // store 测试夹具用 "video:0" 形状——键格式必须一致。
        assert_eq!(chunk_key("video", 0), "video:0");
    }
}
