//! 跨进程恢复硬化：tmp 文件与 offset 表一致性校验（纯逻辑，M2 修订 D8③）。
//!
//! ## 崩溃场景
//!
//! offset 只在 flush 成功后 commit（不变量①），但存储侧仍可能出现：
//! - 目标文件被用户/清理工具删除 → 清零 offset（不变量③，原有语义保留）；
//! - commit 之后文件被截断（磁盘回滚/手工截断/写盘缓冲丢失）→ 记录值**超前**
//!   真实落盘，必须截断到最后一致位置，否则 Range 会跳过没落盘的数据；
//! - offset 表里有旧版本/脏规划残留的块键 → 丢弃。
//!
//! ## 为什么用"逐块"而不是"长度 < offsets 和"
//!
//! offset 表是 per-block 的，真正约束是"每条记录 start+value <= 文件长度"。
//! 逐块判断比简单求和更强也更精确：稀疏状态（多个块都有记录但中间缺）下，
//! 求和可能小于文件长度却依然存在越界记录。`implied_end`/`length_is_short`
//! 提供了"长度 < offsets 蕴含末尾"的显式判定，供诊断与测试使用。
//!
//! ## 访问错误 ≠ 文件消失
//!
//! 探测文件时只有 `NotFound` 才是"消失"；`EACCES/EINVAL` 等访问错误必须走
//! 重试后 Fatal，**绝不能**当成文件消失去清零 offset（那是真丢进度）。

use std::io;

use crate::chunk::{parse_key, ChunkPlan};
use crate::offset::OffsetTable;

/// 目标文件启动探测结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileProbe {
    /// 文件不存在（被删除/首次下载）。
    Missing,
    /// 文件存在，长度为 len 字节。
    Len(u64),
}

/// metadata 结果的纯判定：访问错误**绝不**判成 Missing。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// 文件不存在。
    Missing,
    /// 文件存在，长度已知。
    Len(u64),
    /// 访问错误（权限/占用等），必须按 IO 错误处理而不是清进度。
    Error,
}

/// 把 `metadata` 的结果分类成路径状态（纯函数，便于离线穷举）。
pub fn classify_metadata(result: &io::Result<u64>) -> ProbeOutcome {
    match result {
        Ok(len) => ProbeOutcome::Len(*len),
        Err(err) if err.kind() == io::ErrorKind::NotFound => ProbeOutcome::Missing,
        Err(_) => ProbeOutcome::Error,
    }
}

/// 一致性校正报告。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReconcileReport {
    /// 目标文件不存在（不变量③触发）。
    pub file_missing: bool,
    /// 是否真的清掉了该文件全部 offset。
    pub cleared: bool,
    /// 丢弃的块记录数（整块在文件尾之后/规划外）。
    pub dropped: usize,
    /// 截断的块记录数（块内记录值超过文件尾）。
    pub clamped: usize,
}

impl ReconcileReport {
    /// 是否发生了任何修正。
    pub fn changed(&self) -> bool {
        self.cleared || self.dropped > 0 || self.clamped > 0
    }

    /// 是否一致（无需修正）。
    pub fn consistent(&self) -> bool {
        !self.changed()
    }
}

/// offsets 表对某角色蕴含的"已写到哪"：max(start + min(value, 块容量))。
///
/// 规划外键/非法键忽略（它们由校正过程丢弃）。
pub fn implied_end(offsets: &OffsetTable, role: &str, plan: &ChunkPlan) -> u64 {
    offsets
        .as_map()
        .iter()
        .filter_map(|(key, value)| {
            let (r, index) = parse_key(key)?;
            if r != role {
                return None;
            }
            let (start, _) = plan.range(index)?;
            Some(start + (*value).min(plan.capacity(index)))
        })
        .max()
        .unwrap_or(0)
}

/// 文件长度是否短于 offsets 蕴含的已写末尾。
///
/// 这就是"长度 < offsets 和"的逐块精确版（见模块文档）；`reconcile_with_file`
/// 会据此把越界记录截断到最后一致位置。
pub fn length_is_short(file_len: u64, offsets: &OffsetTable, role: &str, plan: &ChunkPlan) -> bool {
    file_len < implied_end(offsets, role, plan)
}

/// 启动时用真实文件长度校正 offsets（纯逻辑，不碰文件系统）。
///
/// - `Missing` → 清零该角色全部 offset（不变量③）；
/// - `Len(len)` → 逐块 clamp/丢弃到"最后一致位置"（len 会被 plan.size 夹住，
///   超长文件由调用方先截断；这里只负责记录值永不超真实落盘）。
pub fn reconcile_with_file(
    offsets: &mut OffsetTable,
    role: &str,
    plan: &ChunkPlan,
    probe: FileProbe,
) -> ReconcileReport {
    match probe {
        FileProbe::Missing => ReconcileReport {
            file_missing: true,
            cleared: offsets.clear_role(role),
            ..ReconcileReport::default()
        },
        FileProbe::Len(len) => {
            let len = len.min(plan.size);
            let (dropped, clamped) = offsets.reconcile_role_len(role, len, plan);
            ReconcileReport {
                file_missing: false,
                cleared: false,
                dropped,
                clamped,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{chunk_key, CHUNK_SIZE};

    const MIB: u64 = 1024 * 1024;

    fn plan() -> ChunkPlan {
        ChunkPlan::new(10 * MIB) // 3 个槽：4+4+2
    }

    fn table() -> OffsetTable {
        let mut t = OffsetTable::default();
        t.commit(&chunk_key("video", 0), CHUNK_SIZE);
        t.commit(&chunk_key("video", 1), 1 * MIB);
        t.commit(&chunk_key("audio", 0), 1234);
        t
    }

    // ---------- metadata 分类：访问错误 ≠ 文件消失 ----------

    #[test]
    fn classify_metadata_distinguishes_missing_from_access_error() {
        assert_eq!(
            classify_metadata(&Ok(7)),
            ProbeOutcome::Len(7),
            "存在 → Len"
        );
        assert_eq!(
            classify_metadata(&Err(io::Error::new(io::ErrorKind::NotFound, "消失"))),
            ProbeOutcome::Missing,
            "NotFound 才是文件消失"
        );
        for kind in [
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::InvalidInput,
            io::ErrorKind::Other,
        ] {
            assert_eq!(
                classify_metadata(&Err(io::Error::new(kind, "x"))),
                ProbeOutcome::Error,
                "{kind:?} 不能被判成 Missing（否则误清进度）"
            );
        }
    }

    // ---------- 蕴含末尾 / 长度判定 ----------

    #[test]
    fn implied_end_is_max_recorded_position() {
        let t = table();
        assert_eq!(implied_end(&t, "video", &plan()), CHUNK_SIZE + MIB);
        assert_eq!(implied_end(&t, "audio", &plan()), 1234);
        assert_eq!(implied_end(&t, "mystery", &plan()), 0);
    }

    #[test]
    fn length_is_short_uses_recorded_end_not_sum() {
        let t = table();
        let p = plan();
        assert!(!length_is_short(CHUNK_SIZE + MIB, &t, "video", &p));
        assert!(length_is_short(CHUNK_SIZE + MIB - 1, &t, "video", &p));
        // 稀疏场景：块 0=4MiB、块 2=1字节 → 蕴含末尾 8MiB+1，与"和"无关。
        let mut sparse = OffsetTable::default();
        sparse.commit(&chunk_key("video", 0), CHUNK_SIZE);
        sparse.commit(&chunk_key("video", 2), 1);
        assert!(length_is_short(5 * MIB, &sparse, "video", &p));
    }

    // ---------- 校正 ----------

    #[test]
    fn missing_file_clears_only_that_role() {
        let mut t = table();
        let report = reconcile_with_file(&mut t, "video", &plan(), FileProbe::Missing);
        assert!(report.file_missing && report.cleared && report.changed());
        assert_eq!(implied_end(&t, "video", &plan()), 0);
        assert_eq!(implied_end(&t, "audio", &plan()), 1234, "别的文件不动");
        // offset 已是空表 → 幂等（cleared=false，也无需修正）。
        let report = reconcile_with_file(&mut t, "video", &plan(), FileProbe::Missing);
        assert!(!report.cleared);
        assert!(!report.changed());
    }

    #[test]
    fn consistent_file_needs_no_change() {
        let mut t = table();
        let report =
            reconcile_with_file(&mut t, "video", &plan(), FileProbe::Len(CHUNK_SIZE + MIB));
        assert!(report.consistent());
        assert_eq!(implied_end(&t, "video", &plan()), CHUNK_SIZE + MIB);
    }

    #[test]
    fn truncated_file_clamps_to_last_consistent_position() {
        // 记录说下到 4MiB+1MiB，真实文件只有 4MiB+200KiB → 截断到 200KiB。
        let mut t = table();
        let len = CHUNK_SIZE + 200 * 1024;
        let report = reconcile_with_file(&mut t, "video", &plan(), FileProbe::Len(len));
        assert_eq!(report.clamped, 1);
        assert_eq!(report.dropped, 0);
        assert_eq!(implied_end(&t, "video", &plan()), len);
        assert_eq!(t.get_clamped("audio:0", 4096), 1234, "别的文件不动");
    }

    #[test]
    fn file_ending_on_slot_boundary_drops_later_blocks() {
        // 文件只有 4MiB（恰好第一槽）：第二槽的记录整块丢弃。
        let mut t = table();
        let report = reconcile_with_file(&mut t, "video", &plan(), FileProbe::Len(CHUNK_SIZE));
        assert_eq!(report.dropped, 1);
        assert_eq!(report.clamped, 0);
        assert_eq!(implied_end(&t, "video", &plan()), CHUNK_SIZE);
    }

    #[test]
    fn empty_file_drops_all_records() {
        let mut t = table();
        let report = reconcile_with_file(&mut t, "video", &plan(), FileProbe::Len(0));
        assert_eq!(report.dropped, 2, "块 0/1 都越界");
        assert_eq!(implied_end(&t, "video", &plan()), 0);
    }

    #[test]
    fn out_of_plan_keys_are_dropped() {
        let mut t = OffsetTable::default();
        t.commit("video:99", 5);
        let report = reconcile_with_file(&mut t, "video", &plan(), FileProbe::Len(10 * MIB));
        assert_eq!(report.dropped, 1);
        assert!(t.is_empty());
    }

    #[test]
    fn longer_than_plan_file_is_capped_by_plan_size() {
        // 超长文件由调用方截断；这里再夹一次，记录值绝不超出 plan.size。
        let mut t = OffsetTable::default();
        t.commit(&chunk_key("video", 2), 2 * MIB); // 第三槽容量 2MiB
        let report = reconcile_with_file(&mut t, "video", &plan(), FileProbe::Len(100 * MIB));
        assert!(report.consistent());
        assert_eq!(implied_end(&t, "video", &plan()), 10 * MIB);
    }
}
