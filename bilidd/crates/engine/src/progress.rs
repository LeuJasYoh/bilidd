//! 进度上报：单调 seq 的 ProgressSnapshot + store 适配器。
//!
//! 设计意图（contract::ProgressSnapshot / store latest-wins）：
//! - **seq 单调**：同一任务的快照序号必须只增不减，store 靠它丢弃乱序旧快照；
//!   跨"暂停→恢复"多次调用 `download` 时，由 Engine 内的任务级计数器继续
//!   递增（进程重启后从 store 快照的 seq 接续，由调用方经 `seq_start` 注入）。
//! - **offset 表即进度**：chunk_offsets 是断点续传的唯一真值，进度数字只是
//!   它的派生（clamp 后求和），两者绝不各算各的。
//! - 引擎不 println：sink 由界面层实现；store 适配器是 `StoreSink`。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use contract::{ProgressSink, ProgressSnapshot, TaskStatus};

use crate::chunk::ChunkPlan;
use crate::offset::OffsetTable;

/// 空实现（无界面/测试时避免 Option 分支）。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopSink;

impl ProgressSink for NoopSink {
    fn on_progress(&self, _snapshot: &ProgressSnapshot) {}
}

/// 多文件分块规划集合（角色 → ChunkPlan）。
///
/// 进度总量与 clamp 口径都从这里取：video/audio 各自规划互不干扰。
#[derive(Debug, Clone, Default)]
pub struct PlanSet {
    plans: BTreeMap<String, ChunkPlan>,
}

impl PlanSet {
    /// 空集合。
    pub fn new() -> Self {
        Self::default()
    }

    /// 插入（同角色覆盖，返回旧值）。
    pub fn insert(&mut self, role: impl Into<String>, plan: ChunkPlan) -> Option<ChunkPlan> {
        self.plans.insert(role.into(), plan)
    }

    /// 查询。
    pub fn get(&self, role: &str) -> Option<&ChunkPlan> {
        self.plans.get(role)
    }

    /// 是否有该角色。
    pub fn contains(&self, role: &str) -> bool {
        self.plans.contains_key(role)
    }

    /// 角色数。
    pub fn len(&self) -> usize {
        self.plans.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.plans.is_empty()
    }

    /// 某块容量；未知角色/越界 → 0（未知键不计入进度）。
    pub fn capacity_of(&self, role: &str, index: usize) -> u64 {
        self.plans.get(role).map(|p| p.capacity(index)).unwrap_or(0)
    }

    /// 全部文件总字节。
    pub fn total_bytes(&self) -> u64 {
        self.plans.values().map(|p| p.size).sum()
    }

    /// 已确认落盘总字节（offset 表按各块容量 clamp 后求和）。
    pub fn downloaded(&self, offsets: &OffsetTable) -> u64 {
        offsets.total_clamped(|role, index| self.capacity_of(role, index))
    }

    /// 是否全部块都已完成。
    pub fn is_complete(&self, offsets: &OffsetTable) -> bool {
        self.downloaded(offsets) == self.total_bytes()
    }
}

/// 进度上报器：每次 emit 递增 seq 并回调 sink。
#[derive(Clone)]
pub struct Reporter {
    task_id: String,
    sink: Arc<dyn ProgressSink>,
    seq: Arc<AtomicU64>,
}

impl Reporter {
    /// 新建（seq 从 1 开始，计数器独立）。
    pub fn new(task_id: impl Into<String>, sink: Arc<dyn ProgressSink>) -> Self {
        Self::with_counter(task_id, sink, Arc::new(AtomicU64::new(0)))
    }

    /// 用外部计数器新建（Engine 为同一 task 跨轮次保持 seq 单调）。
    pub fn with_counter(
        task_id: impl Into<String>,
        sink: Arc<dyn ProgressSink>,
        seq: Arc<AtomicU64>,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            sink,
            seq,
        }
    }

    /// 发出快照（seq = 计数器自增）。返回快照便于调用方复用。
    pub fn emit(
        &self,
        status: TaskStatus,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        speed_bps: Option<f64>,
        offsets: &OffsetTable,
    ) -> ProgressSnapshot {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let snapshot = ProgressSnapshot {
            task_id: self.task_id.clone(),
            seq,
            status,
            downloaded_bytes,
            total_bytes,
            speed_bps,
            chunk_offsets: offsets.as_map().clone(),
        };
        self.sink.on_progress(&snapshot);
        snapshot
    }
}

/// store 适配器：把 ProgressSink 回调转成 TaskStore::update_snapshot。
///
/// 进度写失败不中断下载（store 把异步写错误放进共享错误槽，界面层
/// `take_errors` 取走）——进度不是正确性数据，offset 表以内存为准。
#[derive(Clone)]
pub struct StoreSink {
    store: store::TaskStore,
}

impl StoreSink {
    /// 包装 store 句柄。
    pub fn new(store: store::TaskStore) -> Self {
        Self { store }
    }
}

impl ProgressSink for StoreSink {
    fn on_progress(&self, snapshot: &ProgressSnapshot) {
        let _ = self.store.update_snapshot(snapshot.clone());
    }
}

/// 便捷构造：`Arc<dyn ProgressSink>`。
pub fn store_sink(store: store::TaskStore) -> Arc<dyn ProgressSink> {
    Arc::new(StoreSink::new(store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{chunk_key, CHUNK_SIZE};
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingSink {
        seen: Mutex<Vec<ProgressSnapshot>>,
    }

    impl ProgressSink for RecordingSink {
        fn on_progress(&self, snapshot: &ProgressSnapshot) {
            self.seen.lock().unwrap().push(snapshot.clone());
        }
    }

    fn offsets() -> OffsetTable {
        let mut t = OffsetTable::default();
        t.commit(&chunk_key("video", 0), CHUNK_SIZE);
        t.commit(&chunk_key("audio", 0), 1000);
        t
    }

    // ---------- PlanSet 口径 ----------

    #[test]
    fn plan_set_totals_and_downloaded() {
        let mut plans = PlanSet::new();
        plans.insert("video", ChunkPlan::new(10 * 1024 * 1024));
        plans.insert("audio", ChunkPlan::new(1024 * 1024));
        assert_eq!(plans.total_bytes(), 11 * 1024 * 1024);
        assert_eq!(plans.downloaded(&offsets()), CHUNK_SIZE + 1000);
        assert!(!plans.is_complete(&offsets()));
        assert_eq!(plans.capacity_of("video", 2), 2 * 1024 * 1024);
        assert_eq!(plans.capacity_of("mystery", 0), 0);
        assert_eq!(plans.len(), 2);
    }

    #[test]
    fn downloaded_clamps_dirty_offsets() {
        let mut plans = PlanSet::new();
        plans.insert("video", ChunkPlan::new(CHUNK_SIZE + 10));
        let mut dirty = OffsetTable::default();
        dirty.commit(&chunk_key("video", 0), u64::MAX);
        dirty.commit(&chunk_key("video", 1), u64::MAX);
        assert_eq!(plans.downloaded(&dirty), CHUNK_SIZE + 10);
    }

    // ---------- seq 单调 ----------

    #[test]
    fn seq_is_strictly_increasing() {
        let sink = Arc::new(RecordingSink::default());
        let reporter = Reporter::new("t1", sink.clone());
        let table = OffsetTable::default();
        for _ in 0..5 {
            reporter.emit(TaskStatus::Downloading, 0, Some(1), None, &table);
        }
        let seen = sink.seen.lock().unwrap();
        let seqs: Vec<u64> = seen.iter().map(|s| s.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
        assert!(seen.iter().all(|s| s.task_id == "t1"));
    }

    #[test]
    fn external_counter_keeps_seq_monotonic_across_reporters() {
        let counter = Arc::new(AtomicU64::new(41));
        let sink = Arc::new(RecordingSink::default());
        let table = OffsetTable::default();
        Reporter::with_counter("t1", sink.clone(), counter.clone()).emit(
            TaskStatus::Downloading,
            0,
            None,
            None,
            &table,
        );
        Reporter::with_counter("t1", sink.clone(), counter).emit(
            TaskStatus::Completed,
            1,
            Some(1),
            None,
            &table,
        );
        let seen = sink.seen.lock().unwrap();
        assert_eq!(seen[0].seq, 42);
        assert_eq!(seen[1].seq, 43);
    }

    #[test]
    fn snapshot_carries_offset_table_verbatim() {
        let sink = Arc::new(RecordingSink::default());
        let reporter = Reporter::new("t", sink.clone());
        let table = offsets();
        reporter.emit(TaskStatus::Downloading, 123, Some(456), Some(7.5), &table);
        let seen = sink.seen.lock().unwrap();
        assert_eq!(seen[0].chunk_offsets, table.as_map().clone());
        assert_eq!(seen[0].downloaded_bytes, 123);
        assert_eq!(seen[0].total_bytes, Some(456));
        assert_eq!(seen[0].speed_bps, Some(7.5));
    }

    // ---------- Noop ----------

    #[test]
    fn noop_sink_ignores() {
        let table = OffsetTable::default();
        let reporter = Reporter::new("t", Arc::new(NoopSink));
        let snap = reporter.emit(TaskStatus::Queued, 0, None, None, &table);
        assert_eq!(snap.seq, 1);
    }
}
