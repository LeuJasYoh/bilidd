//! store 集成测试：跨模块全生命周期（临时目录 SQLite，零网络）。
//!
//! 覆盖：任务生命周期（增→进度→完成→查重→重下→删）、崩溃恢复重开、
//! config 与任务库同目录共存。全部离线。

use contract::{MediaKind, ProgressSnapshot, TaskIdentity, TaskStatus};
use store::{ConfigStore, HistoryEntry, StoredTask, TaskStore};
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

fn downloading(task_id: &str, bytes: u64, offsets: &[(&str, u64)]) -> ProgressSnapshot {
    static NEXT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = NEXT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    ProgressSnapshot {
        task_id: task_id.into(),
        seq,
        status: TaskStatus::Downloading,
        downloaded_bytes: bytes,
        total_bytes: Some(10_000_000),
        speed_bps: Some(2048.0),
        chunk_offsets: offsets.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
    }
}

/// 全生命周期：增 → 进度 → 完成 → 查重 → 重下 → 删 → 历史。
#[test]
fn full_task_lifecycle() {
    let dir = TempDir::new().unwrap();
    let store = TaskStore::open(dir.path().join("task.db")).unwrap();

    // 增：两个不同分P。
    store
        .add_task(&StoredTask::new("t1", identity(101), "P1 标题", 1000))
        .unwrap();
    store
        .add_task(&StoredTask::new("t2", identity(102), "P2 标题", 1001))
        .unwrap();
    assert_eq!(store.count_tasks(false).unwrap(), 2);

    // 进度：高频快照 latest-wins。
    for i in 1..=20 {
        store
            .update_snapshot(downloading("t1", i * 1000, &[("video:0", i * 500)]))
            .unwrap();
    }
    store.flush().unwrap();
    let t1 = store.get_task("t1").unwrap().unwrap();
    assert_eq!(t1.snapshot.downloaded_bytes, 20_000);
    assert_eq!(t1.snapshot.chunk_offsets.get("video:0"), Some(&10_000));

    // 完成：移表 + 查重跨表。
    store.complete_task("t1", 2000).unwrap();
    assert_eq!(store.count_tasks(false).unwrap(), 1);
    assert_eq!(store.count_tasks(true).unwrap(), 1);
    let mut same_content_other_quality = identity(101);
    same_content_other_quality.qn = 120;
    same_content_other_quality.codecid = 13;
    assert!(store.is_duplicate(&same_content_other_quality).unwrap());
    assert!(!store.is_duplicate(&identity(999)).unwrap());

    // 重下：进度清零回下载表。
    store.recreate_task("t1").unwrap();
    let back = store.get_task("t1").unwrap().unwrap();
    assert_eq!(back.status(), TaskStatus::Queued);
    assert_eq!(back.snapshot.downloaded_bytes, 0);
    assert!(back.snapshot.chunk_offsets.is_empty());
    assert_eq!(store.count_tasks(true).unwrap(), 0);

    // 删：幂等。
    store.delete_task("t1", false).unwrap();
    store.delete_task("t1", false).unwrap();
    assert!(store.get_task("t1").unwrap().is_none());

    // 历史。
    store
        .add_history(HistoryEntry {
            history_id: "h1".into(),
            title: "P2 标题".into(),
            url: "https://www.bilibili.com/video/BV1xx411c7mD".into(),
            kind: "video".into(),
            created_time: 1001,
        })
        .unwrap();
    assert_eq!(store.list_history(None).unwrap().len(), 1);

    store.shutdown().unwrap();
    assert!(store.take_errors().is_empty());
}

/// 崩溃恢复：下载中任务被杀 → 重开归位 Queued，offsets 保留可续传；
/// 暂停任务保持用户意图；完成/失败态不变。
#[test]
fn crash_recovery_on_reopen() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("task.db");
    {
        let store = TaskStore::open(&db_path).unwrap();
        let mut active = StoredTask::new("active", identity(1), "下载中", 100);
        active.snapshot = downloading(
            "active",
            4_194_304,
            &[("video:0", 2_097_152), ("audio:0", 1_048_576)],
        );
        store.add_task(&active).unwrap();

        let mut paused = StoredTask::new("paused", identity(2), "暂停", 100);
        paused.snapshot.status = TaskStatus::Paused;
        paused.snapshot.downloaded_bytes = 500;
        store.add_task(&paused).unwrap();

        let mut merging = StoredTask::new("merging", identity(3), "合并中", 100);
        merging.snapshot.status = TaskStatus::Merging;
        store.add_task(&merging).unwrap();

        store
            .add_task(&StoredTask::new("queued", identity(4), "排队", 100))
            .unwrap();
        store.flush().unwrap();
        store.shutdown().unwrap();
    }
    // 重开（模拟重启）：恢复报告 + 状态归位。
    let store = TaskStore::open(&db_path).unwrap();
    let report = store.recovery_report();
    let mut resumed = report.resumed.clone();
    resumed.sort();
    assert_eq!(resumed, vec!["active".to_string(), "merging".to_string()]);
    assert!(report.corrupted.is_empty());

    let active = store.get_task("active").unwrap().unwrap();
    assert_eq!(active.status(), TaskStatus::Queued);
    assert_eq!(
        active.snapshot.downloaded_bytes, 4_194_304,
        "已确认字节保留"
    );
    assert_eq!(active.snapshot.chunk_offsets.len(), 2, "断点 offsets 保留");
    assert_eq!(active.snapshot.speed_bps, None, "旧瞬时速度清零");
    assert_eq!(
        store.get_task("paused").unwrap().unwrap().status(),
        TaskStatus::Paused
    );
    assert_eq!(
        store.get_task("queued").unwrap().unwrap().status(),
        TaskStatus::Queued
    );

    // 恢复幂等：再重开无动作。
    store.shutdown().unwrap();
    let again = TaskStore::open(&db_path).unwrap();
    assert!(again.recovery_report().resumed.is_empty());
    again.shutdown().unwrap();
}

/// config 与任务库同目录共存；共享句柄防覆盖；重启后配置仍在。
#[test]
fn config_coexists_and_persists() {
    let dir = TempDir::new().unwrap();
    let store = TaskStore::open(dir.path().join("task.db")).unwrap();
    store
        .add_task(&StoredTask::new("t1", identity(1), "标题", 100))
        .unwrap();

    let cfg_a = ConfigStore::open(dir.path().join("config.json")).unwrap();
    let cfg_b = ConfigStore::open(dir.path().join("config.json")).unwrap();
    cfg_a.set("download_path", serde_json::json!("D:/downloads"));
    cfg_b.set("download_parallel", serde_json::json!(3));
    cfg_a.save().unwrap();

    // 任务库不受 config 影响；config 落盘完整。
    assert_eq!(store.count_tasks(false).unwrap(), 1);
    let on_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(on_disk["download_path"], serde_json::json!("D:/downloads"));
    assert_eq!(on_disk["download_parallel"], serde_json::json!(3));

    store.shutdown().unwrap();
    // 重启：两边都恢复。
    let store2 = TaskStore::open(dir.path().join("task.db")).unwrap();
    assert_eq!(store2.count_tasks(false).unwrap(), 1);
    let cfg_c = ConfigStore::open(dir.path().join("config.json")).unwrap();
    assert_eq!(cfg_c.get("download_parallel"), Some(serde_json::json!(3)));
    store2.shutdown().unwrap();
}

/// 多句柄并发写同一库：单写线程保证顺序，无 SQLITE_BUSY 错误。
#[test]
fn concurrent_handles_one_writer() {
    let dir = TempDir::new().unwrap();
    let store = TaskStore::open(dir.path().join("task.db")).unwrap();
    let mut threads = Vec::new();
    for t in 0..4 {
        let store = store.clone();
        threads.push(std::thread::spawn(move || {
            for i in 0..10 {
                let id = format!("t{t}-{i}");
                store
                    .add_task(&StoredTask::new(
                        &id,
                        identity(1000 + t * 100 + i),
                        &id,
                        100,
                    ))
                    .unwrap();
                store
                    .update_snapshot(downloading(&id, i * 100, &[]))
                    .unwrap();
            }
        }));
    }
    for t in threads {
        t.join().unwrap();
    }
    store.flush().unwrap();
    assert_eq!(store.count_tasks(false).unwrap(), 40);
    assert!(store.take_errors().is_empty(), "单写线程下不应有写冲突");
    store.shutdown().unwrap();
}
