//! db —— SQLite 连接与行级 IO（薄边缘层）。
//!
//! 设计意图（借 stanzhai database/store.rs 的设计，自研实现）：
//! - WAL + synchronous=NORMAL + busy_timeout 30s：写不阻塞读，崩溃最多
//!   丢最近一次事务（进度快照可重报，任务行由单写线程保证顺序）。
//! - 三表一库：download_task / completed_task / history（stanzhai 分三个
//!   db 文件，我们合并简化——跨表查重/移表一个事务即可，无跨库一致性问题）。
//! - data 列存 JSON（serde），行列（task_id/hash_id/title/time）冗余出来
//!   供索引查重与列表排序，免解析 JSON。
//! - 本模块只做 IO；记录装配/状态机在 record/recovery 纯函数模块。

use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection};

use crate::record::{HistoryEntry, TaskRecord};

/// 写锁等待上限（与 stanzhai 一致：30s）。
pub const BUSY_TIMEOUT_MS: u64 = 30_000;

/// schema 版本（PRAGMA user_version）。
pub const SCHEMA_VERSION: i64 = 1;

/// history 表容量上限（只保留最近 100 条解析历史）。
pub const HISTORY_CAP: i64 = 100;

/// 任务表选择（SQL 表名只来自这两个常量，无注入面）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Table {
    /// 未完成（含排队/下载/暂停/失败）。
    Download,
    /// 已完成。
    Completed,
}

impl Table {
    /// 表名。
    pub fn name(self) -> &'static str {
        match self {
            Table::Download => "download_task",
            Table::Completed => "completed_task",
        }
    }

    /// 时间列名（列表排序用）。
    pub fn time_column(self) -> &'static str {
        match self {
            Table::Download => "created_time",
            Table::Completed => "completed_time",
        }
    }
}

/// 建表 DDL（幂等；IF NOT EXISTS 保证重复 open 安全）。
pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS download_task (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id      TEXT NOT NULL UNIQUE,
    hash_id      TEXT NOT NULL,
    title        TEXT NOT NULL DEFAULT '',
    created_time INTEGER NOT NULL,
    data         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_download_task_hash ON download_task (hash_id);
CREATE INDEX IF NOT EXISTS idx_download_task_created ON download_task (created_time);

CREATE TABLE IF NOT EXISTS completed_task (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id        TEXT NOT NULL UNIQUE,
    hash_id        TEXT NOT NULL,
    title          TEXT NOT NULL DEFAULT '',
    completed_time INTEGER NOT NULL,
    data           TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_completed_task_hash ON completed_task (hash_id);
CREATE INDEX IF NOT EXISTS idx_completed_task_completed ON completed_task (completed_time);

CREATE TABLE IF NOT EXISTS history (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    history_id   TEXT NOT NULL UNIQUE,
    title        TEXT NOT NULL DEFAULT '',
    url          TEXT NOT NULL DEFAULT '',
    kind         TEXT NOT NULL DEFAULT '',
    created_time INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_history_created ON history (created_time);
"#;

/// 打开连接并设置 WAL/NORMAL/busy_timeout。
///
/// journal_mode 切换需要短暂排他锁：已是 WAL 则跳过（多读连接并发 open
/// 时避免互相抢锁）；synchronous/busy_timeout 是连接级 pragma，每次都要设。
pub fn open_connection(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        conn.pragma_update(None, "journal_mode", "WAL")?;
    }
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    Ok(conn)
}

/// 确保 schema 存在并 stamp 版本。
pub fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

/// 插入任务行（严格 INSERT：task_id 冲突报错，查重是 hash_id 的职责）。
pub fn insert_task(conn: &Connection, table: Table, record: &TaskRecord) -> rusqlite::Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO {} (task_id, hash_id, title, {}, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            table.name(),
            table.time_column()
        ),
        params![
            record.task_id,
            record.hash_id,
            record.title,
            record.time,
            record.data
        ],
    )?;
    Ok(())
}

/// 更新 data 列（进度快照落盘路径）。返回受影响行数（0 = 行不存在）。
pub fn update_data(conn: &Connection, task_id: &str, data: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE download_task SET data = ?1 WHERE task_id = ?2",
        params![data, task_id],
    )
}

/// 整行替换 download_task 中的已有任务（换画质/重置进度/更新元数据用）。
pub fn replace_download_task(conn: &Connection, record: &TaskRecord) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO download_task (task_id, hash_id, title, created_time, data)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            record.task_id,
            record.hash_id,
            record.title,
            record.time,
            record.data
        ],
    )?;
    Ok(())
}

/// 删除任务行。
pub fn delete_task(conn: &Connection, table: Table, task_id: &str) -> rusqlite::Result<usize> {
    conn.execute(
        &format!("DELETE FROM {} WHERE task_id = ?1", table.name()),
        params![task_id],
    )
}

/// 移表（单事务：DELETE + INSERT，中途崩溃不丢任务）。
pub fn move_task(
    conn: &Connection,
    from: Table,
    to: Table,
    record: &TaskRecord,
) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        &format!("DELETE FROM {} WHERE task_id = ?1", from.name()),
        params![record.task_id],
    )?;
    tx.execute(
        &format!(
            "INSERT OR REPLACE INTO {} (task_id, hash_id, title, {}, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            to.name(),
            to.time_column()
        ),
        params![record.task_id, record.hash_id, record.title, record.time, record.data],
    )?;
    tx.commit()
}

/// 点查 data JSON（UNIQUE 索引，无全表扫描）。
pub fn read_task_json(
    conn: &Connection,
    table: Table,
    task_id: &str,
) -> rusqlite::Result<Option<String>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT data FROM {} WHERE task_id = ?1",
        table.name()
    ))?;
    let mut rows = stmt.query(params![task_id])?;
    match rows.next()? {
        Some(row) => Ok(Some(row.get(0)?)),
        None => Ok(None),
    }
}

/// 列表读 data JSON（时间倒序；limit=None 全量，启动恢复用）。
pub fn read_all_data(
    conn: &Connection,
    table: Table,
    limit: Option<usize>,
) -> rusqlite::Result<Vec<String>> {
    let sql = match limit {
        None => format!(
            "SELECT data FROM {} ORDER BY {} DESC, id DESC",
            table.name(),
            table.time_column()
        ),
        Some(_) => format!(
            "SELECT data FROM {} ORDER BY {} DESC, id DESC LIMIT ?1",
            table.name(),
            table.time_column()
        ),
    };
    let mut stmt = conn.prepare(&sql)?;
    // 同一个闭包变量喂两个分支（两个独立闭包字面量类型不同，match 臂会打架）。
    let mapper = |r: &rusqlite::Row<'_>| r.get::<_, String>(0);
    let rows = match limit {
        None => stmt.query_map([], mapper)?,
        Some(n) => stmt.query_map(params![n as i64], mapper)?,
    };
    rows.collect()
}

/// 行计数。
pub fn count_tasks(conn: &Connection, table: Table) -> rusqlite::Result<i64> {
    conn.query_row(&format!("SELECT COUNT(*) FROM {}", table.name()), [], |r| {
        r.get(0)
    })
}

/// 跨两表查重（一次往返；命中任一表即重复）。
pub fn exists_hash(conn: &Connection, hash: &str) -> rusqlite::Result<bool> {
    let hit: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM completed_task WHERE hash_id = ?1)
             OR EXISTS(SELECT 1 FROM download_task WHERE hash_id = ?1)",
        params![hash],
        |r| r.get(0),
    )?;
    Ok(hit != 0)
}

/// 按 hash 找任务 id（查重提示用：告诉用户与哪条任务重复）。
/// 返回 (task_id, 是否已完成)。
pub fn task_ids_by_hash(conn: &Connection, hash: &str) -> rusqlite::Result<Vec<(String, bool)>> {
    let mut out = Vec::new();
    for (table, completed) in [(Table::Download, false), (Table::Completed, true)] {
        let mut stmt = conn.prepare(&format!(
            "SELECT task_id FROM {} WHERE hash_id = ?1 ORDER BY id",
            table.name()
        ))?;
        let rows = stmt.query_map(params![hash], |r| r.get::<_, String>(0))?;
        for id in rows {
            out.push((id?, completed));
        }
    }
    Ok(out)
}

/// 恢复用：download_task 全量 (task_id, data)。
pub fn download_rows(conn: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT task_id, data FROM download_task ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

/// 写历史（INSERT OR REPLACE：同 id 重新解析刷新时间）并裁剪到容量上限。
pub fn insert_history(conn: &Connection, entry: &HistoryEntry) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO history (history_id, title, url, kind, created_time)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            entry.history_id,
            entry.title,
            entry.url,
            entry.kind,
            entry.created_time
        ],
    )?;
    // 只保留最近 HISTORY_CAP 条（时间倒序，同时间按 id 倒序稳定裁剪）。
    tx.execute(
        "DELETE FROM history WHERE id NOT IN (
             SELECT id FROM history ORDER BY created_time DESC, id DESC LIMIT ?1
         )",
        params![HISTORY_CAP],
    )?;
    tx.commit()
}

/// 读历史（时间倒序；limit=None 全量）。
pub fn read_history(
    conn: &Connection,
    limit: Option<usize>,
) -> rusqlite::Result<Vec<HistoryEntry>> {
    let sql = match limit {
        None => "SELECT history_id, title, url, kind, created_time FROM history ORDER BY created_time DESC, id DESC".to_string(),
        Some(_) => "SELECT history_id, title, url, kind, created_time FROM history ORDER BY created_time DESC, id DESC LIMIT ?1".to_string(),
    };
    let mut stmt = conn.prepare(&sql)?;
    let mapper = |r: &rusqlite::Row<'_>| {
        Ok(HistoryEntry {
            history_id: r.get(0)?,
            title: r.get(1)?,
            url: r.get(2)?,
            kind: r.get(3)?,
            created_time: r.get(4)?,
        })
    };
    let rows = match limit {
        None => stmt.query_map([], mapper)?,
        Some(n) => stmt.query_map(params![n as i64], mapper)?,
    };
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::StoredTask;
    use contract::{MediaKind, TaskIdentity};
    use tempfile::TempDir;

    fn identity(cid: u64) -> TaskIdentity {
        TaskIdentity {
            kind: MediaKind::Video,
            bvid: Some("BV1xx411c7mD".into()),
            aid: Some(170001),
            cid,
            ep_id: None,
            season_id: None,
            qn: 80,
            codecid: 7,
            audio_id: 30280,
        }
    }

    fn record(task_id: &str, cid: u64, time: i64) -> TaskRecord {
        let t = StoredTask::new(task_id, identity(cid), format!("标题{cid}"), time);
        TaskRecord::from_task(&t, false).unwrap()
    }

    fn temp_db() -> (TempDir, Connection) {
        let dir = TempDir::new().unwrap();
        let conn = open_connection(&dir.path().join("task.db")).unwrap();
        ensure_schema(&conn).unwrap();
        (dir, conn)
    }

    /// schema：三表 + 索引齐全，WAL/NORMAL/版本正确，重复 open 幂等。
    #[test]
    fn schema_created_and_idempotent() {
        let (dir, conn) = temp_db();
        let names: Vec<String> = {
            let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type IN ('table','index') AND name NOT LIKE 'sqlite_%'").unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        for expected in [
            "download_task",
            "completed_task",
            "history",
            "idx_download_task_hash",
            "idx_completed_task_hash",
            "idx_history_created",
        ] {
            assert!(names.iter().any(|n| n == expected), "缺少 {expected}");
        }
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
        let sync: i64 = conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sync, 1, "synchronous 应为 NORMAL(1)");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        // 幂等：同一文件再开一次不报错、数据仍在。
        insert_task(&conn, Table::Download, &record("t1", 1, 100)).unwrap();
        let conn2 = open_connection(&dir.path().join("task.db")).unwrap();
        ensure_schema(&conn2).unwrap();
        assert_eq!(count_tasks(&conn2, Table::Download).unwrap(), 1);
    }

    /// task_id UNIQUE：重复插入报错（查重交给 hash_id，不静默覆盖）。
    #[test]
    fn duplicate_task_id_rejected() {
        let (_dir, conn) = temp_db();
        insert_task(&conn, Table::Download, &record("t1", 1, 100)).unwrap();
        assert!(insert_task(&conn, Table::Download, &record("t1", 2, 200)).is_err());
    }

    /// 跨表查重：下载表/完成表命中都算重复；移表后仍可查到。
    #[test]
    fn duplicate_check_spans_both_tables() {
        let (_dir, conn) = temp_db();
        let r = record("t1", 1, 100);
        assert!(!exists_hash(&conn, &r.hash_id).unwrap());
        insert_task(&conn, Table::Download, &r).unwrap();
        assert!(exists_hash(&conn, &r.hash_id).unwrap());
        move_task(&conn, Table::Download, Table::Completed, &r).unwrap();
        assert!(exists_hash(&conn, &r.hash_id).unwrap());
        assert_eq!(count_tasks(&conn, Table::Download).unwrap(), 0);
        assert_eq!(count_tasks(&conn, Table::Completed).unwrap(), 1);
        let hits = task_ids_by_hash(&conn, &r.hash_id).unwrap();
        assert_eq!(hits, vec![("t1".to_string(), true)]);
        // 不同内容不互撞。
        assert!(!exists_hash(&conn, &record("t2", 2, 100).hash_id).unwrap());
    }

    /// 移表是单事务：目标行数据完整，源行消失。
    #[test]
    fn move_task_atomic_and_data_intact() {
        let (_dir, conn) = temp_db();
        let mut t = StoredTask::new("t1", identity(1), "标题", 100);
        t.snapshot.downloaded_bytes = 777;
        t.completed_time = Some(200);
        let r = TaskRecord::from_task(&t, true).unwrap();
        insert_task(
            &conn,
            Table::Download,
            &TaskRecord::from_task(&t, false).unwrap(),
        )
        .unwrap();
        move_task(&conn, Table::Download, Table::Completed, &r).unwrap();
        let json = read_task_json(&conn, Table::Completed, "t1")
            .unwrap()
            .unwrap();
        let back = StoredTask::from_json(&json).unwrap();
        assert_eq!(back.snapshot.downloaded_bytes, 777);
        assert_eq!(back.completed_time, Some(200));
        assert!(read_task_json(&conn, Table::Download, "t1")
            .unwrap()
            .is_none());
    }

    /// 列表按时间倒序 + limit；损坏行由上层跳过（db 层原样返回）。
    #[test]
    fn list_orders_by_time_desc_with_limit() {
        let (_dir, conn) = temp_db();
        insert_task(&conn, Table::Download, &record("old", 1, 100)).unwrap();
        insert_task(&conn, Table::Download, &record("new", 2, 300)).unwrap();
        insert_task(&conn, Table::Download, &record("mid", 3, 200)).unwrap();
        let all = read_all_data(&conn, Table::Download, None).unwrap();
        assert_eq!(all.len(), 3);
        let first = StoredTask::from_json(&all[0]).unwrap();
        assert_eq!(first.task_id(), "new");
        let two = read_all_data(&conn, Table::Download, Some(2)).unwrap();
        assert_eq!(two.len(), 2);
    }

    /// history：同 id 覆盖刷新，容量裁剪到 100 条最新。
    #[test]
    fn history_upsert_and_cap() {
        let (_dir, conn) = temp_db();
        for i in 0..150 {
            insert_history(
                &conn,
                &HistoryEntry {
                    history_id: format!("h{i}"),
                    title: format!("t{i}"),
                    url: format!("https://example.invalid/{i}"),
                    kind: "video".into(),
                    created_time: i,
                },
            )
            .unwrap();
        }
        let all = read_history(&conn, None).unwrap();
        assert_eq!(all.len(), HISTORY_CAP as usize);
        assert_eq!(all[0].history_id, "h149", "最新在前");
        assert_eq!(all.last().unwrap().history_id, "h50", "最旧被裁剪");
        // 同 id 重插：覆盖不增行。
        insert_history(
            &conn,
            &HistoryEntry {
                history_id: "h149".into(),
                title: "新标题".into(),
                url: "u".into(),
                kind: "video".into(),
                created_time: 999,
            },
        )
        .unwrap();
        let all = read_history(&conn, None).unwrap();
        assert_eq!(all.len(), HISTORY_CAP as usize);
        assert_eq!(all[0].title, "新标题");
        assert_eq!(read_history(&conn, Some(3)).unwrap().len(), 3);
    }

    /// WAL 并发读：写连接持有时，独立读连接可正常查询。
    #[test]
    fn wal_allows_concurrent_reader() {
        let (dir, writer) = temp_db();
        insert_task(&writer, Table::Download, &record("t1", 1, 100)).unwrap();
        let reader = open_connection(&dir.path().join("task.db")).unwrap();
        assert_eq!(count_tasks(&reader, Table::Download).unwrap(), 1);
        // 写连接再写，读连接立即可见（WAL 读已提交快照）。
        insert_task(&writer, Table::Download, &record("t2", 2, 200)).unwrap();
        assert_eq!(count_tasks(&reader, Table::Download).unwrap(), 2);
    }
}
