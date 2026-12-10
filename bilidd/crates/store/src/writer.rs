//! writer —— 单写线程任务库（借 stanzhai tasks/manager.rs 的设计，自研实现）。
//!
//! 设计意图：
//! - **所有写操作走专用线程**（std mpsc 通道）：SQLite 写天然串行，集中到
//!   一个线程后，跨调用方的写顺序 = 通道顺序，无需共享连接锁；读用短生命
//!   周期连接（WAL 并发读，写不阻塞读）。
//! - **进度快照 latest-wins 合并**：高频快照先落 pending HashMap（同 task_id
//!   直接覆盖），flush 时只写最新一份——引擎每 1MiB 报一次，库不必每次 fsync。
//!   与 stanzhai 的差异：我们的 ProgressSnapshot 契约自带 chunk_offsets，
//!   快照整体替换即正确；空 offsets 是引擎的**有意清零**（D8③ 文件消失），
//!   绝不能"保留旧值"，否则续传会从错误位置开始。
//! - **结构性操作先 flush 待定快照**：增/删/移表前把 pending 落盘，保证
//!   UPDATE 不先于 INSERT、移表不丢最新进度。Add 特殊：先 INSERT 再 drain
//!   （同任务的早到快照必须找得到行）。
//! - 回执：结构性操作带 oneshot 回执（真实 Result 返回调用方）；异步 flush
//!   的错误进共享错误槽，take_errors 取走（内核不 println，界面层决定展示）。
//! - 关闭：drop 所有句柄 → Sender 析构 → 写线程排干剩余快照后退出；
//!   shutdown() 提供确定性的 flush + join。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use contract::{Error, ProgressSnapshot, Result, TaskIdentity, TaskStatus};
use rusqlite::Connection;

use crate::db::{self, Table};
use crate::hash_id::hash_id;
use crate::record::{HistoryEntry, StoredTask, TaskRecord};
use crate::recovery::{run_recovery, RecoveryReport};

/// 写回执等待上限（与 busy_timeout 对齐）。
const ACK_TIMEOUT: Duration = Duration::from_secs(30);

/// 写线程共享状态（句柄侧与线程侧共用；线程不持有 Sender，避免 Arc 循环
/// 导致最后一个句柄 drop 后线程仍不退出的泄漏）。
struct WriterState {
    /// 待定快照：task_id → 最新一份（latest-wins）。
    pending: Mutex<HashMap<String, ProgressSnapshot>>,
    /// flush 已排队标志（去重：高频快照只触发一次 flush 排程）。
    flush_scheduled: AtomicBool,
    /// 异步写错误槽（结构性操作走回执，不进这里）。
    errors: Mutex<Vec<Error>>,
}

/// 句柄侧共享体。
struct Shared {
    db_path: PathBuf,
    state: Arc<WriterState>,
    /// None = 已 shutdown（后续写一律 Fatal）。
    writer: Mutex<Option<mpsc::Sender<WriteOp>>>,
}

/// 写操作（通道消息）。结构性操作带回执；FlushPending/Barrier 之外全部
/// 由写线程串行执行。
enum WriteOp {
    /// 排干待定快照落盘。
    FlushPending,
    /// 新增任务（先 INSERT 再 drain，见模块注释）。
    Add {
        record: TaskRecord,
        reply: mpsc::Sender<Result<()>>,
    },
    /// 整行替换 download_task 中的任务（画质/编码变更重置进度或更新元数据）。
    Replace {
        record: TaskRecord,
        reply: mpsc::Sender<Result<()>>,
    },
    /// 删除任务行。
    Delete {
        task_id: String,
        completed: bool,
        reply: mpsc::Sender<Result<()>>,
    },
    /// 移表：download → completed（单事务）。
    Complete {
        record: TaskRecord,
        reply: mpsc::Sender<Result<()>>,
    },
    /// 移表：completed → download（重下，进度已清零）。
    Recreate {
        record: TaskRecord,
        reply: mpsc::Sender<Result<()>>,
    },
    /// 写历史（含容量裁剪）。
    History {
        entry: HistoryEntry,
        reply: mpsc::Sender<Result<()>>,
    },
    /// 屏障：此前所有 op 完成后回执（flush/shutdown 用）。
    Barrier { reply: mpsc::Sender<Result<()>> },
    /// 测试专用：停泊写线程直到 release 触发（顺序/持久性测试）。
    Park { release: mpsc::Receiver<()> },
}

/// 任务库句柄（Clone 共享同一写线程与待定快照）。
#[derive(Clone)]
pub struct TaskStore {
    shared: Arc<Shared>,
    handle: Arc<Mutex<Option<JoinHandle<()>>>>,
    recovery: RecoveryReport,
}

impl TaskStore {
    /// 打开（必要时创建）任务库：建表 → 崩溃恢复 → 启动写线程。
    ///
    /// 恢复在写线程启动前同步完成（此刻无并发），报告经 recovery_report 取。
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(io_err)?;
            }
        }
        let conn = db::open_connection(&path).map_err(sql_err)?;
        db::ensure_schema(&conn).map_err(sql_err)?;
        let recovery = run_recovery(&conn).map_err(sql_err)?;

        let (tx, rx) = mpsc::channel();
        let state = Arc::new(WriterState {
            pending: Mutex::new(HashMap::new()),
            flush_scheduled: AtomicBool::new(false),
            errors: Mutex::new(Vec::new()),
        });
        let shared = Arc::new(Shared {
            db_path: path,
            state: state.clone(),
            writer: Mutex::new(Some(tx)),
        });
        let handle = std::thread::Builder::new()
            .name("store-writer".into())
            .spawn(move || writer_loop(conn, rx, state))
            .map_err(|e| Error::fatal(0, format!("启动 store 写线程失败: {e}")))?;
        Ok(Self {
            shared,
            handle: Arc::new(Mutex::new(Some(handle))),
            recovery,
        })
    }

    /// 启动崩溃恢复报告。
    pub fn recovery_report(&self) -> &RecoveryReport {
        &self.recovery
    }

    /// 库文件路径。
    pub fn path(&self) -> &Path {
        &self.shared.db_path
    }

    // ---- 写路径 ----

    /// 新增任务（结构性操作）。task_id 已存在 → Fatal（查重是 hash_id 职责，
    /// 不静默覆盖）。
    pub fn add_task(&self, task: &StoredTask) -> Result<()> {
        let record = TaskRecord::from_task(task, false)?;
        self.send_and_wait(|reply| WriteOp::Add { record, reply })
    }

    /// 整行替换 download_task 中已有任务（先丢弃该任务的待定快照，避免旧进度覆写）。
    pub fn replace_task(&self, task: &StoredTask) -> Result<()> {
        let record = TaskRecord::from_task(task, false)?;
        self.discard_pending(&[task.task_id().to_owned()]);
        self.send_and_wait(|reply| WriteOp::Replace { record, reply })
    }

    /// 上报进度快照：latest-wins 合并进 pending，异步 flush（不阻塞引擎）。
    pub fn update_snapshot(&self, snapshot: ProgressSnapshot) -> Result<()> {
        {
            let mut pending = self.shared.state.pending.lock().unwrap();
            // latest-wins：seq 单调；乱序到达的旧快照（seq 更小）直接丢弃。
            match pending.get(&snapshot.task_id) {
                Some(existing) if existing.seq > snapshot.seq => {}
                _ => {
                    pending.insert(snapshot.task_id.clone(), snapshot);
                }
            }
        }
        self.schedule_flush()
    }

    /// 等待所有已排队写落盘（屏障回执）。
    pub fn flush(&self) -> Result<()> {
        self.send_and_wait(|reply| WriteOp::Barrier { reply })
    }

    /// 删除任务：先丢弃其待定快照（避免对已删行 UPDATE），再 flush + 删除。
    pub fn delete_task(&self, task_id: &str, completed: bool) -> Result<()> {
        self.discard_pending(&[task_id.to_owned()]);
        let task_id = task_id.to_owned();
        self.send_and_wait(|reply| WriteOp::Delete {
            task_id,
            completed,
            reply,
        })
    }

    /// 标记完成：download_task → completed_task（单事务移表）。
    ///
    /// 记录在调用方线程装配（含 pending  overlay 的最新进度），写线程只做
    /// IO；装配后丢弃该任务待定快照，移表后不再接受进度。
    pub fn complete_task(&self, task_id: &str, completed_time: i64) -> Result<()> {
        self.complete_task_with_path(task_id, completed_time, None)
    }

    /// 标记完成并持久化交付成品路径（重启后 GUI 仍可直接「打开文件」）。
    pub fn complete_task_with_path(
        &self,
        task_id: &str,
        completed_time: i64,
        output_path: Option<PathBuf>,
    ) -> Result<()> {
        let mut task = self
            .get_task(task_id)?
            .ok_or_else(|| Error::fatal(0, format!("任务不存在: {task_id}")))?;
        task.snapshot.status = TaskStatus::Completed;
        task.snapshot.speed_bps = None;
        task.completed_time = Some(completed_time);
        if output_path.is_some() {
            task.output_path = output_path;
        }
        let record = TaskRecord::from_task(&task, true)?;
        self.discard_pending(&[task_id.to_owned()]);
        self.send_and_wait(|reply| WriteOp::Complete { record, reply })
    }

    /// 重新下载：completed_task → download_task，进度清零、状态 Queued。
    pub fn recreate_task(&self, task_id: &str) -> Result<()> {
        let conn = self.reader()?;
        let json = db::read_task_json(&conn, Table::Completed, task_id)
            .map_err(sql_err)?
            .ok_or_else(|| Error::fatal(0, format!("已完成任务不存在: {task_id}")))?;
        let mut task = StoredTask::from_json(&json)?;
        task.snapshot.status = TaskStatus::Queued;
        // **必须清零 seq**：新下载的 engine 从 1 重新计数，若沿用旧任务的
        // 大 seq，apply_snapshot 的乱序守卫会把所有新快照当成"旧快照"丢弃
        // （端到端杀进程续传实测踩到：进度全丢、任务停在 Queued）。
        task.snapshot.seq = 0;
        task.snapshot.downloaded_bytes = 0;
        task.snapshot.total_bytes = None;
        task.snapshot.speed_bps = None;
        task.snapshot.chunk_offsets.clear();
        task.completed_time = None;
        task.output_path = None;
        task.created_time = now_timestamp();
        let record = TaskRecord::from_task(&task, false)?;
        self.discard_pending(&[task_id.to_owned()]);
        self.send_and_wait(|reply| WriteOp::Recreate { record, reply })
    }

    /// 以新的任务元数据重下已完成任务（换画质/新输出目录/新命名模板时用）。
    pub fn recreate_task_with(&self, task: &StoredTask) -> Result<()> {
        let mut fresh = task.clone();
        fresh.snapshot.status = TaskStatus::Queued;
        fresh.snapshot.seq = 0;
        fresh.snapshot.downloaded_bytes = 0;
        fresh.snapshot.total_bytes = None;
        fresh.snapshot.speed_bps = None;
        fresh.snapshot.chunk_offsets.clear();
        fresh.completed_time = None;
        fresh.output_path = None;
        let record = TaskRecord::from_task(&fresh, false)?;
        self.discard_pending(&[fresh.task_id().to_owned()]);
        self.send_and_wait(|reply| WriteOp::Recreate { record, reply })
    }

    /// 写解析历史（同 history_id 覆盖刷新；容量裁剪在写线程事务内）。
    pub fn add_history(&self, entry: HistoryEntry) -> Result<()> {
        self.send_and_wait(|reply| WriteOp::History { entry, reply })
    }

    // ---- 读路径（短生命周期连接，WAL 并发读） ----

    /// 点查任务：先查 download 表（叠加 pending 最新快照，续传种子读到的
    /// offsets 必须最新），再查 completed 表。损坏行 → Fatal。
    pub fn get_task(&self, task_id: &str) -> Result<Option<StoredTask>> {
        let pending = self
            .shared
            .state
            .pending
            .lock()
            .unwrap()
            .get(task_id)
            .cloned();
        let conn = self.reader()?;
        if let Some(json) = db::read_task_json(&conn, Table::Download, task_id).map_err(sql_err)? {
            let mut task = StoredTask::from_json(&json)?;
            if let Some(snapshot) = pending {
                task.snapshot = snapshot;
            }
            return Ok(Some(task));
        }
        if let Some(json) = db::read_task_json(&conn, Table::Completed, task_id).map_err(sql_err)? {
            return Ok(Some(StoredTask::from_json(&json)?));
        }
        Ok(None)
    }

    /// 列表读（时间倒序；limit=None 全量）。损坏行跳过（读容错，与
    /// stanzhai 一致；损坏证据由 recovery_report/点查暴露）。
    pub fn list_tasks(&self, completed: bool, limit: Option<usize>) -> Result<Vec<StoredTask>> {
        let table = if completed {
            Table::Completed
        } else {
            Table::Download
        };
        let conn = self.reader()?;
        let rows = db::read_all_data(&conn, table, limit).map_err(sql_err)?;
        Ok(rows
            .iter()
            .filter_map(|j| StoredTask::from_json(j).ok())
            .collect())
    }

    /// 行计数。
    pub fn count_tasks(&self, completed: bool) -> Result<i64> {
        let table = if completed {
            Table::Completed
        } else {
            Table::Download
        };
        let conn = self.reader()?;
        db::count_tasks(&conn, table).map_err(sql_err)
    }

    /// 内容查重（D11）：身份 → hash_id → 跨两表查。
    pub fn is_duplicate(&self, identity: &TaskIdentity) -> Result<bool> {
        self.has_hash(&hash_id(identity))
    }

    /// 按 hash 查重。
    pub fn has_hash(&self, hash: &str) -> Result<bool> {
        let conn = self.reader()?;
        db::exists_hash(&conn, hash).map_err(sql_err)
    }

    /// 按身份找重复任务 id（提示用）：(task_id, 是否已完成)。
    pub fn duplicate_ids(&self, identity: &TaskIdentity) -> Result<Vec<(String, bool)>> {
        let conn = self.reader()?;
        db::task_ids_by_hash(&conn, &hash_id(identity)).map_err(sql_err)
    }

    /// 读解析历史（时间倒序）。
    pub fn list_history(&self, limit: Option<usize>) -> Result<Vec<HistoryEntry>> {
        let conn = self.reader()?;
        db::read_history(&conn, limit).map_err(sql_err)
    }

    // ---- 运维 ----

    /// 取走异步写错误槽（界面层展示/记日志）。
    pub fn take_errors(&self) -> Vec<Error> {
        std::mem::take(&mut *self.shared.state.errors.lock().unwrap())
    }

    /// 确定性关闭：flush 全部已排队写 → 关闭通道 → join 写线程。
    /// 任一 Clone 句柄调用即对全体生效；之后的写返回 Fatal。
    pub fn shutdown(&self) -> Result<()> {
        let flushed = self.flush();
        // 丢弃 Sender：写线程 for 循环结束，排干剩余 pending 后退出。
        *self.shared.writer.lock().unwrap() = None;
        if let Some(handle) = self.handle.lock().unwrap().take() {
            let _ = handle.join();
        }
        flushed
    }

    /// 测试专用：停泊写线程直到 release 触发（构造写顺序场景）。
    #[doc(hidden)]
    pub fn park_writer(&self, release: mpsc::Receiver<()>) -> Result<()> {
        self.send(WriteOp::Park { release })
    }

    // ---- 内部 ----

    fn reader(&self) -> Result<Connection> {
        db::open_connection(&self.shared.db_path).map_err(sql_err)
    }

    fn send(&self, op: WriteOp) -> Result<()> {
        let guard = self.shared.writer.lock().unwrap();
        match guard.as_ref() {
            Some(tx) => tx.send(op).map_err(|_| closed_err()),
            None => Err(closed_err()),
        }
    }

    fn send_and_wait(&self, make: impl FnOnce(mpsc::Sender<Result<()>>) -> WriteOp) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.send(make(tx))?;
        match rx.recv_timeout(ACK_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(Error::fatal(0, "等待 store 写入回执超时（30s）")),
        }
    }

    fn schedule_flush(&self) -> Result<()> {
        // swap(true) 返回旧值：已有 flush 排队则不再重复排程。
        if !self
            .shared
            .state
            .flush_scheduled
            .swap(true, Ordering::SeqCst)
        {
            self.send(WriteOp::FlushPending)?;
        }
        Ok(())
    }

    fn discard_pending(&self, task_ids: &[String]) {
        let mut pending = self.shared.state.pending.lock().unwrap();
        for id in task_ids {
            pending.remove(id);
        }
    }
}

/// 写线程主循环：通道顺序即写顺序。
fn writer_loop(mut conn: Connection, rx: mpsc::Receiver<WriteOp>, state: Arc<WriterState>) {
    for op in rx {
        match op {
            WriteOp::FlushPending => drain_and_write(&mut conn, &state),
            WriteOp::Add { record, reply } => {
                // 先 INSERT 再 drain：同任务的早到快照必须找得到行
                // （UPDATE 不先于 INSERT 的不变量）。
                let result = db::insert_task(&conn, Table::Download, &record).map_err(sql_err);
                drain_and_write(&mut conn, &state);
                let _ = reply.send(result);
            }
            WriteOp::Replace { record, reply } => {
                drain_and_write(&mut conn, &state);
                let result = db::replace_download_task(&conn, &record).map_err(sql_err);
                let _ = reply.send(result);
            }
            WriteOp::Delete {
                task_id,
                completed,
                reply,
            } => {
                // 结构性操作先 flush 待定快照（其余任务的 UPDATE 先落盘）。
                drain_and_write(&mut conn, &state);
                let table = if completed {
                    Table::Completed
                } else {
                    Table::Download
                };
                let result = db::delete_task(&conn, table, &task_id)
                    .map(|_| ())
                    .map_err(sql_err);
                let _ = reply.send(result);
            }
            WriteOp::Complete { record, reply } => {
                drain_and_write(&mut conn, &state);
                let result = db::move_task(&conn, Table::Download, Table::Completed, &record)
                    .map_err(sql_err);
                let _ = reply.send(result);
            }
            WriteOp::Recreate { record, reply } => {
                drain_and_write(&mut conn, &state);
                let result = db::move_task(&conn, Table::Completed, Table::Download, &record)
                    .map_err(sql_err);
                let _ = reply.send(result);
            }
            WriteOp::History { entry, reply } => {
                let result = db::insert_history(&conn, &entry).map_err(sql_err);
                let _ = reply.send(result);
            }
            WriteOp::Barrier { reply } => {
                drain_and_write(&mut conn, &state);
                let _ = reply.send(Ok(()));
            }
            WriteOp::Park { release } => {
                let _ = release.recv();
            }
        }
    }
    // 通道关闭（所有句柄 drop / shutdown）：排干剩余快照，尽力落盘。
    drain_and_write(&mut conn, &state);
}

/// 排干待定快照并落盘（单事务批量 UPDATE，减少 WAL NORMAL 下的 fsync）。
fn drain_and_write(conn: &mut Connection, state: &WriterState) {
    let drained: Vec<(String, ProgressSnapshot)> = {
        let mut pending = state.pending.lock().unwrap();
        state.flush_scheduled.store(false, Ordering::SeqCst);
        pending.drain().collect()
    };
    if drained.is_empty() {
        return;
    }
    let tx = match conn.unchecked_transaction() {
        Ok(tx) => tx,
        Err(e) => {
            state.errors.lock().unwrap().push(sql_err(e));
            return;
        }
    };
    for (task_id, snapshot) in drained {
        if let Err(e) = apply_snapshot(&tx, &task_id, &snapshot) {
            // 单任务失败不拖累其余任务（错误进槽，界面层取走）。
            state.errors.lock().unwrap().push(e);
        }
    }
    if let Err(e) = tx.commit() {
        state.errors.lock().unwrap().push(sql_err(e));
    }
}

/// 把一份快照合并进任务行：读 data → 整体替换 snapshot → UPDATE。
///
/// latest-wins：快照是权威全量（含 chunk_offsets），空表 = 引擎有意清零，
/// 不做"保留旧 offsets"的合并（见模块注释）。行不存在 → 跳过（任务已删）。
fn apply_snapshot(conn: &Connection, task_id: &str, snapshot: &ProgressSnapshot) -> Result<()> {
    let Some(json) = db::read_task_json(conn, Table::Download, task_id).map_err(sql_err)? else {
        return Ok(());
    };
    let mut task = StoredTask::from_json(&json)?;
    // DB 里已有更新快照（seq 更大）时拒绝回退：pending 合并挡不住跨 flush
    // 边界的乱序，落盘前必须再校验一次。
    if task.snapshot.seq > snapshot.seq {
        return Ok(());
    }
    task.snapshot = snapshot.clone();
    let data = task.to_json()?;
    db::update_data(conn, task_id, &data).map_err(sql_err)?;
    Ok(())
}

fn now_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn sql_err(e: rusqlite::Error) -> Error {
    Error::fatal(0, format!("SQLite 错误: {e}"))
}

fn io_err(e: std::io::Error) -> Error {
    Error::fatal(0, format!("IO 错误: {e}"))
}

fn closed_err() -> Error {
    Error::fatal(0, "store 写线程已关闭")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::tests_support::identity;
    use tempfile::TempDir;

    fn temp_store() -> (TempDir, TaskStore) {
        let dir = TempDir::new().unwrap();
        let store = TaskStore::open(dir.path().join("task.db")).unwrap();
        (dir, store)
    }

    fn snapshot(task_id: &str, bytes: u64, status: TaskStatus) -> ProgressSnapshot {
        // 单调计数器：真实引擎的 seq 与下载字节数无关（重置事件也要递增）。
        static NEXT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let seq = NEXT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ProgressSnapshot {
            task_id: task_id.into(),
            seq,
            status,
            downloaded_bytes: bytes,
            total_bytes: Some(1_000_000),
            speed_bps: Some(1024.0),
            chunk_offsets: Default::default(),
        }
    }

    fn stored(task_id: &str, cid: u64) -> StoredTask {
        StoredTask::new(task_id, identity(cid), format!("标题{cid}"), 1000)
    }

    /// latest-wins：N 份快照只合并成最新一份落盘。
    #[test]
    fn latest_wins_coalescing() {
        let (_dir, store) = temp_store();
        store.add_task(&stored("t1", 1)).unwrap();
        for bytes in 1..=50 {
            store
                .update_snapshot(snapshot("t1", bytes * 100, TaskStatus::Downloading))
                .unwrap();
        }
        // 内部检查：pending 只剩一份（合并发生在 flush 前）。
        assert_eq!(store.shared.state.pending.lock().unwrap().len(), 1);
        store.flush().unwrap();
        // 读路径叠加 pending 与 DB 落盘都必须是最新值。
        assert_eq!(
            store
                .get_task("t1")
                .unwrap()
                .unwrap()
                .snapshot
                .downloaded_bytes,
            5000
        );
        let conn = store.reader().unwrap();
        let json = db::read_task_json(&conn, Table::Download, "t1")
            .unwrap()
            .unwrap();
        assert_eq!(
            StoredTask::from_json(&json)
                .unwrap()
                .snapshot
                .downloaded_bytes,
            5000
        );
        assert!(store.take_errors().is_empty());
    }

    /// 快照整体替换是权威语义：空 offsets = 有意清零（D8③），不保留旧值。
    #[test]
    fn empty_offsets_are_authoritative_reset() {
        let (_dir, store) = temp_store();
        store.add_task(&stored("t1", 1)).unwrap();
        let mut s = snapshot("t1", 4096, TaskStatus::Downloading);
        s.chunk_offsets.insert("video:0".into(), 4096);
        store.update_snapshot(s).unwrap();
        store.flush().unwrap();
        // 引擎发现文件消失 → 清零 offsets 重下。
        store
            .update_snapshot(snapshot("t1", 0, TaskStatus::Downloading))
            .unwrap();
        store.flush().unwrap();
        let t = store.get_task("t1").unwrap().unwrap();
        assert!(t.snapshot.chunk_offsets.is_empty(), "有意清零必须被尊重");
        assert_eq!(t.snapshot.downloaded_bytes, 0);
    }

    /// 写顺序回归：Add 停泊期间到达的快照，INSERT 后必须落盘（不丢更新）。
    #[test]
    fn snapshot_before_insert_not_lost() {
        let (_dir, store) = temp_store();
        let (release_tx, release_rx) = mpsc::channel();
        store.park_writer(release_rx).unwrap();
        // Add 在写线程停泊时排队；快照随后进入 pending。
        let adder = {
            let store = store.clone();
            std::thread::spawn(move || store.add_task(&stored("t1", 1)))
        };
        std::thread::sleep(Duration::from_millis(50));
        store
            .update_snapshot(snapshot("t1", 500, TaskStatus::Downloading))
            .unwrap();
        release_tx.send(()).unwrap();
        adder.join().unwrap().unwrap();
        store.flush().unwrap();
        assert_eq!(
            store
                .get_task("t1")
                .unwrap()
                .unwrap()
                .snapshot
                .downloaded_bytes,
            500
        );
        let conn = store.reader().unwrap();
        let json = db::read_task_json(&conn, Table::Download, "t1")
            .unwrap()
            .unwrap();
        assert_eq!(
            StoredTask::from_json(&json)
                .unwrap()
                .snapshot
                .downloaded_bytes,
            500
        );
    }

    /// 结构性操作顺序：complete 携带最新快照移表，download 表清空。
    #[test]
    fn complete_carries_latest_snapshot() {
        let (_dir, store) = temp_store();
        store.add_task(&stored("t1", 1)).unwrap();
        let (release_tx, release_rx) = mpsc::channel();
        store.park_writer(release_rx).unwrap();
        store
            .update_snapshot(snapshot("t1", 999, TaskStatus::Downloading))
            .unwrap();
        let completer = {
            let store = store.clone();
            std::thread::spawn(move || store.complete_task("t1", 2000))
        };
        std::thread::sleep(Duration::from_millis(50));
        release_tx.send(()).unwrap();
        completer.join().unwrap().unwrap();
        store.flush().unwrap();
        assert_eq!(store.count_tasks(false).unwrap(), 0);
        assert_eq!(store.count_tasks(true).unwrap(), 1);
        let t = store.get_task("t1").unwrap().unwrap();
        assert_eq!(t.status(), TaskStatus::Completed);
        assert_eq!(t.snapshot.downloaded_bytes, 999, "移表必须带上最新进度");
        assert_eq!(t.completed_time, Some(2000));
    }

    /// 删除丢弃待定快照：不对已删行 UPDATE，无错误残留。
    #[test]
    fn delete_discards_pending_snapshots() {
        let (_dir, store) = temp_store();
        store.add_task(&stored("t1", 1)).unwrap();
        let (release_tx, release_rx) = mpsc::channel();
        store.park_writer(release_rx).unwrap();
        store
            .update_snapshot(snapshot("t1", 123, TaskStatus::Downloading))
            .unwrap();
        let deleter = {
            let store = store.clone();
            std::thread::spawn(move || store.delete_task("t1", false))
        };
        std::thread::sleep(Duration::from_millis(50));
        release_tx.send(()).unwrap();
        deleter.join().unwrap().unwrap();
        store.flush().unwrap();
        assert!(store.get_task("t1").unwrap().is_none());
        assert!(store.take_errors().is_empty());
    }

    /// shutdown 持久性：关闭后数据可重开读取；再写 → Fatal。
    #[test]
    fn shutdown_is_durable_and_closes() {
        let (dir, store) = temp_store();
        store.add_task(&stored("t1", 1)).unwrap();
        store
            .update_snapshot(snapshot("t1", 777, TaskStatus::Downloading))
            .unwrap();
        store.shutdown().unwrap();
        assert!(store.add_task(&stored("t2", 2)).is_err());
        assert!(store
            .update_snapshot(snapshot("t1", 1, TaskStatus::Downloading))
            .is_err());
        let reopened = TaskStore::open(dir.path().join("task.db")).unwrap();
        assert_eq!(
            reopened
                .get_task("t1")
                .unwrap()
                .unwrap()
                .snapshot
                .downloaded_bytes,
            777
        );
        reopened.shutdown().unwrap();
    }

    /// 查重：同内容不同画质算重复；完成移表后仍可查到；不同内容不撞。
    #[test]
    fn duplicate_detection_across_tables() {
        let (_dir, store) = temp_store();
        store.add_task(&stored("t1", 1)).unwrap();
        let mut same_content = identity(1);
        same_content.qn = 120;
        assert!(store.is_duplicate(&same_content).unwrap());
        assert!(!store.is_duplicate(&identity(2)).unwrap());
        store.complete_task("t1", 2000).unwrap();
        assert!(
            store.is_duplicate(&same_content).unwrap(),
            "完成表也参与查重"
        );
        assert_eq!(
            store.duplicate_ids(&same_content).unwrap(),
            vec![("t1".to_string(), true)]
        );
    }

    /// 重下必须重置 seq：否则 store 的乱序守卫会丢弃新下载的全部快照。
    #[test]
    fn recreate_resets_seq() {
        let (_dir, store) = temp_store();
        let mut t = stored("t1", 1);
        t.snapshot.seq = 500;
        t.snapshot.downloaded_bytes = 100;
        store.add_task(&t).unwrap();
        store.complete_task("t1", 2000).unwrap();
        store.recreate_task("t1").unwrap();
        let back = store.get_task("t1").unwrap().unwrap();
        assert_eq!(back.snapshot.seq, 0, "重下必须把 seq 归零");
        // 新下载的新快照（seq=1）不能被守卫丢弃。
        store
            .update_snapshot(snapshot("t1", 4096, TaskStatus::Downloading))
            .unwrap();
        store.flush().unwrap();
        assert_eq!(
            store
                .get_task("t1")
                .unwrap()
                .unwrap()
                .snapshot
                .downloaded_bytes,
            4096
        );
    }

    /// 重下：completed → download，进度清零、状态 Queued。
    #[test]
    fn recreate_resets_progress() {
        let (_dir, store) = temp_store();
        let mut t = stored("t1", 1);
        t.snapshot.downloaded_bytes = 100;
        t.snapshot.chunk_offsets.insert("video:0".into(), 100);
        store.add_task(&t).unwrap();
        store.complete_task("t1", 2000).unwrap();
        store.recreate_task("t1").unwrap();
        assert_eq!(store.count_tasks(true).unwrap(), 0);
        let back = store.get_task("t1").unwrap().unwrap();
        assert_eq!(back.status(), TaskStatus::Queued);
        assert_eq!(back.snapshot.downloaded_bytes, 0);
        assert!(back.snapshot.chunk_offsets.is_empty());
        assert_eq!(back.completed_time, None);
        assert!(store.recreate_task("missing").is_err());
    }

    /// 历史走写线程：容量裁剪生效。
    #[test]
    fn history_capped_via_writer() {
        let (_dir, store) = temp_store();
        for i in 0..120 {
            store
                .add_history(HistoryEntry {
                    history_id: format!("h{i}"),
                    title: format!("t{i}"),
                    url: "u".into(),
                    kind: "video".into(),
                    created_time: i,
                })
                .unwrap();
        }
        let all = store.list_history(None).unwrap();
        assert_eq!(all.len(), db::HISTORY_CAP as usize);
        assert_eq!(all[0].history_id, "h119");
    }

    /// 损坏行的快照写失败进错误槽，不拖累其他任务。
    #[test]
    fn async_errors_surface_without_blocking_others() {
        let (dir, store) = temp_store();
        store.add_task(&stored("good", 1)).unwrap();
        store.shutdown().unwrap();
        // 绕过写线程直接损坏一行（模拟磁盘坏数据）。
        let conn = db::open_connection(&dir.path().join("task.db")).unwrap();
        conn.execute(
            "UPDATE download_task SET data = '{bad' WHERE task_id = 'good'",
            [],
        )
        .unwrap();
        drop(conn);
        let store = TaskStore::open(dir.path().join("task.db")).unwrap();
        assert_eq!(store.recovery_report().corrupted, vec!["good".to_string()]);
        store.add_task(&stored("ok", 2)).unwrap();
        store
            .update_snapshot(snapshot("good", 1, TaskStatus::Downloading))
            .unwrap();
        store
            .update_snapshot(snapshot("ok", 42, TaskStatus::Downloading))
            .unwrap();
        store.flush().unwrap();
        let errors = store.take_errors();
        assert_eq!(errors.len(), 1, "只有损坏行报错");
        assert_eq!(
            store
                .get_task("ok")
                .unwrap()
                .unwrap()
                .snapshot
                .downloaded_bytes,
            42
        );
    }

    /// Clone 句柄共享写线程与数据；任一 shutdown 全体关闭。
    #[test]
    fn clones_share_one_writer() {
        let (_dir, store) = temp_store();
        let clone = store.clone();
        clone.add_task(&stored("t1", 1)).unwrap();
        assert_eq!(store.count_tasks(false).unwrap(), 1);
        clone.shutdown().unwrap();
        assert!(store.add_task(&stored("t2", 2)).is_err());
    }

    /// 重复 task_id 新增 → Fatal；不存在任务的 complete → Fatal。
    #[test]
    fn structural_errors_are_fatal() {
        let (_dir, store) = temp_store();
        store.add_task(&stored("t1", 1)).unwrap();
        let e = store.add_task(&stored("t1", 2)).unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::Fatal);
        assert!(store.complete_task("missing", 1).is_err());
        assert!(
            store.delete_task("missing", false).is_ok(),
            "删除不存在行是幂等 no-op"
        );
    }

    /// 乱序旧快照（seq 更小）被丢弃：pending 与 DB 两层都守，不回退进度。
    #[test]
    fn out_of_order_snapshots_ignored() {
        let (_dir, store) = temp_store();
        store.add_task(&stored("t1", 1)).unwrap();
        let mut newer = snapshot("t1", 1000, TaskStatus::Downloading);
        newer.seq = 10;
        store.update_snapshot(newer).unwrap();
        store.flush().unwrap();
        let mut older = snapshot("t1", 500, TaskStatus::Downloading);
        older.seq = 5; // 旧快照迟到
        store.update_snapshot(older).unwrap();
        store.flush().unwrap();
        assert_eq!(
            store
                .get_task("t1")
                .unwrap()
                .unwrap()
                .snapshot
                .downloaded_bytes,
            1000
        );
    }

    /// 列表容错：损坏行跳过，好行照常返回。
    #[test]
    fn list_skips_corrupted_rows() {
        let (dir, store) = temp_store();
        store.add_task(&stored("good", 1)).unwrap();
        store.shutdown().unwrap();
        let conn = db::open_connection(&dir.path().join("task.db")).unwrap();
        conn.execute(
            "INSERT INTO download_task (task_id, hash_id, title, created_time, data) VALUES ('bad','h','坏',1,'{bad')",
            [],
        ).unwrap();
        drop(conn);
        let store = TaskStore::open(dir.path().join("task.db")).unwrap();
        let list = store.list_tasks(false, None).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].task_id(), "good");
    }
}
