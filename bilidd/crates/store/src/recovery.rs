//! recovery —— 启动崩溃恢复状态机。
//!
//! 设计意图：进程被杀/崩溃后，库里残留"活跃态"任务（解析中/下载中/合并中）。
//! 重启时把它们归位到**可恢复**状态，而不是假装还在跑或直接丢弃：
//! - Downloading → Queued：chunk_offsets 已随快照落盘，engine 重新取流后
//!   从断点续传（D8：offset 只在 flush 成功后 commit，崩溃最多丢 1MiB）；
//! - Parsing → Queued：解析无持久中间态，重解析即可（D1：URL 本来就每次新鲜取）；
//! - Merging → Queued：mux 的 output_ 残留恢复（D10）保证重合并不重下；
//! - Paused 保持 Paused：暂停是用户意图，崩溃不能擅自恢复下载；
//! - Queued/Completed/Failed 不变。
//!
//! data 损坏的行无法安全改写：原样保留并上报 corrupted，由上层（CLI）决定
//! 标记失败或删除——这就是"running → 可恢复/failed"的 failed 分支入口。
//!
//! recover_status 是纯函数（离线可测）；run_recovery 在写线程启动前于
//! 写连接上同步执行（此刻无并发），单事务提交，恢复本身也崩溃安全。

use contract::TaskStatus;
use rusqlite::Connection;

use crate::db;
use crate::record::StoredTask;

/// 崩溃恢复状态映射（纯函数）：活跃态 → Queued（可恢复），其余不变。
pub fn recover_status(status: TaskStatus) -> TaskStatus {
    match status {
        TaskStatus::Parsing | TaskStatus::Downloading | TaskStatus::Merging => TaskStatus::Queued,
        other => other,
    }
}

/// 启动恢复报告。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecoveryReport {
    /// 活跃态 → Queued 的任务 id（可恢复，engine 可重新调度）。
    pub resumed: Vec<String>,
    /// data 损坏的任务 id（行保留原样，上层决定标记失败/删除）。
    pub corrupted: Vec<String>,
}

/// 在写连接上执行恢复（单事务；写线程启动前调用，无并发）。
pub(crate) fn run_recovery(conn: &Connection) -> rusqlite::Result<RecoveryReport> {
    let rows = db::download_rows(conn)?;
    let mut report = RecoveryReport::default();
    let tx = conn.unchecked_transaction()?;
    for (task_id, data) in rows {
        let Ok(mut task) = StoredTask::from_json(&data) else {
            // 损坏行不碰：保留证据，上报上层。
            report.corrupted.push(task_id);
            continue;
        };
        let recovered = recover_status(task.snapshot.status);
        if recovered != task.snapshot.status {
            task.snapshot.status = recovered;
            // 瞬时速度是崩溃前的旧值，重启后无意义，清零。
            task.snapshot.speed_bps = None;
            let json = task
                .to_json()
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            db::update_data(&tx, &task_id, &json)?;
            report.resumed.push(task_id);
        }
    }
    tx.commit()?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 纯函数状态机：三个活跃态可恢复，其余原样。
    #[test]
    fn status_mapping() {
        use TaskStatus::*;
        assert_eq!(recover_status(Parsing), Queued);
        assert_eq!(recover_status(Downloading), Queued);
        assert_eq!(recover_status(Merging), Queued);
        assert_eq!(recover_status(Queued), Queued);
        assert_eq!(recover_status(Paused), Paused, "用户暂停意图必须保留");
        assert_eq!(recover_status(Completed), Completed);
        assert_eq!(recover_status(Failed), Failed);
    }

    /// 恢复幂等：第二次运行不再产生 resumed。
    #[test]
    fn recovery_is_idempotent() {
        let dir = tempfile::TempDir::new().unwrap();
        let conn = db::open_connection(&dir.path().join("t.db")).unwrap();
        db::ensure_schema(&conn).unwrap();
        let mut t = StoredTask::new("t1", crate::record::tests_support::identity(1), "标题", 100);
        t.snapshot.status = TaskStatus::Downloading;
        t.snapshot.speed_bps = Some(12345.0);
        t.snapshot.chunk_offsets.insert("video:0".into(), 4096);
        let r = crate::record::TaskRecord::from_task(&t, false).unwrap();
        db::insert_task(&conn, db::Table::Download, &r).unwrap();

        let report = run_recovery(&conn).unwrap();
        assert_eq!(report.resumed, vec!["t1".to_string()]);
        assert!(report.corrupted.is_empty());
        let json = db::read_task_json(&conn, db::Table::Download, "t1")
            .unwrap()
            .unwrap();
        let back = StoredTask::from_json(&json).unwrap();
        assert_eq!(back.status(), TaskStatus::Queued);
        assert_eq!(back.snapshot.speed_bps, None, "旧速度应清零");
        assert_eq!(
            back.snapshot.chunk_offsets.get("video:0"),
            Some(&4096),
            "断点 offsets 必须保留"
        );

        let again = run_recovery(&conn).unwrap();
        assert!(again.resumed.is_empty(), "幂等：二次恢复无动作");
    }

    /// 损坏行上报 corrupted 且原样保留；好行不受影响。
    #[test]
    fn corrupted_rows_reported_not_destroyed() {
        let dir = tempfile::TempDir::new().unwrap();
        let conn = db::open_connection(&dir.path().join("t.db")).unwrap();
        db::ensure_schema(&conn).unwrap();
        let good = crate::record::TaskRecord::from_task(
            &StoredTask::new(
                "good",
                crate::record::tests_support::identity(1),
                "好行",
                100,
            ),
            false,
        )
        .unwrap();
        db::insert_task(&conn, db::Table::Download, &good).unwrap();
        conn.execute(
            "INSERT INTO download_task (task_id, hash_id, title, created_time, data) VALUES ('bad', 'h', '坏行', 1, '{corrupt')",
            [],
        ).unwrap();
        let report = run_recovery(&conn).unwrap();
        assert_eq!(report.corrupted, vec!["bad".to_string()]);
        assert!(report.resumed.is_empty());
        // 坏行原样保留（证据不销毁）。
        let raw = db::read_task_json(&conn, db::Table::Download, "bad")
            .unwrap()
            .unwrap();
        assert_eq!(raw, "{corrupt");
    }
}
