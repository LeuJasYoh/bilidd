//! store 集成测试：进度快照（含 chunk_offsets）经 StoreSink 持久化，并能续传。
//!
//! 证明 D8 的 offset 表链路闭环：engine 内存 offset 表 → ProgressSnapshot
//! (seq 单调) → TaskStore latest-wins 持久化 → 下一轮 with_seed_snapshot 续传。
//! 传输用脚本化假实现，不访问任何网络。

use std::sync::{Arc, Mutex};

use contract::{FileRole, FileSpec, MediaKind, ProgressSnapshot, TaskIdentity, TaskStatus};
use engine::{
    store_sink, DownloadRequest, Engine, EngineConfig, FileTarget, OffsetTable, RangeRequest,
    RangeResponse, RangeTransport,
};
use store::{StoredTask, TaskStore};

/// 脚本化传输：按请求返回 206 分片，并记录请求区间。
struct ScriptedTransport {
    data: Vec<u8>,
    requests: Arc<Mutex<Vec<(u64, u64)>>>,
}

impl RangeTransport for ScriptedTransport {
    fn fetch_range<'a>(
        &'a self,
        req: &'a RangeRequest,
    ) -> engine::transport::BoxFuture<'a, contract::Result<RangeResponse>> {
        let data = self.data.clone();
        let requests = self.requests.clone();
        let req = req.clone();
        Box::pin(async move {
            requests.lock().unwrap().push((req.start, req.end));
            let total = data.len() as u64;
            let end = req.end.min(total - 1);
            let body = data[req.start as usize..=end as usize].to_vec();
            Ok(RangeResponse {
                status: 206,
                content_range: Some(engine::ContentRange {
                    start: Some(req.start),
                    end: Some(end),
                    total: Some(total),
                }),
                content_length: Some(body.len() as u64),
                body,
            })
        })
    }
}

fn identity() -> TaskIdentity {
    TaskIdentity {
        kind: MediaKind::Video,
        bvid: Some("BV1xx411c7mD".into()),
        aid: Some(170001),
        cid: 62131,
        ep_id: None,
        season_id: None,
        qn: 80,
        codecid: 12,
        audio_id: 30280,
    }
}

fn video_spec(url: &str, size: u64) -> FileSpec {
    FileSpec {
        role: FileRole::Video,
        url: url.to_owned(),
        backup_urls: Vec::new(),
        size: Some(size),
        deadline: None,
        qn: 80,
        codecid: 12,
        codecs: "hev1.1.6.L120".into(),
        bandwidth: None,
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

const MIB: u64 = 1024 * 1024;

#[tokio::test]
async fn offsets_persist_to_store_and_resume_from_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let store = TaskStore::open(dir.path().join("tasks.db")).unwrap();

    // Step 1：建任务并预置"上次运行下到 1MiB"的快照（模拟进程被杀）。
    let data = pattern(4 * MIB as usize + 321);
    let media_path = dir.path().join("video.m4s");
    std::fs::write(&media_path, &data[..MIB as usize]).unwrap();

    let mut task = StoredTask::new("task-store", identity(), "测试视频", 1000);
    task.snapshot.status = TaskStatus::Downloading;
    task.snapshot.seq = 7;
    task.snapshot.downloaded_bytes = MIB;
    task.snapshot.total_bytes = Some(data.len() as u64);
    task.snapshot.chunk_offsets.insert("video:0".into(), MIB);
    store.add_task(&task).unwrap();
    store.flush().unwrap();

    let stored = store.get_task("task-store").unwrap().unwrap();
    assert_eq!(stored.snapshot.chunk_offsets.get("video:0"), Some(&MIB));

    // Step 2：引擎带种子续传，进度经 store_sink 回写 store。
    let requests = Arc::new(Mutex::new(Vec::<(u64, u64)>::new()));
    let transport = Arc::new(ScriptedTransport {
        data: data.clone(),
        requests: requests.clone(),
    });
    let engine = Engine::new(EngineConfig::for_test(), transport);
    let req = DownloadRequest::new(
        "task-store",
        vec![FileTarget::new(
            video_spec("http://mock.invalid/video.m4s", data.len() as u64),
            media_path.clone(),
        )],
    )
    .with_seed_snapshot(&stored.snapshot);

    let report = engine
        .download(&req, Some(store_sink(store.clone())))
        .await
        .unwrap();
    assert!(report.completed);
    assert_eq!(std::fs::read(&media_path).unwrap(), data);
    // seq 从持久化快照的 7 之后继续，仍单调。
    assert!(report.snapshot.seq > 7);

    // Step 3：flush 后从 store 读回，offset 表/状态/进度一致。
    store.flush().unwrap();
    let after = store.get_task("task-store").unwrap().unwrap();
    assert_eq!(after.snapshot.status, TaskStatus::Completed);
    assert_eq!(after.snapshot.downloaded_bytes, data.len() as u64);
    assert_eq!(
        after.snapshot.chunk_offsets,
        report.offsets.as_map().clone(),
        "store 持久化的 offset 表必须与引擎最终表一致"
    );
    assert_eq!(after.snapshot.seq, report.snapshot.seq);
    assert_eq!(after.snapshot.total_bytes, Some(data.len() as u64));

    // Step 4：续传种子确实生效——首个请求从 1MiB 开始，绝不重下前缀。
    let got = requests.lock().unwrap().clone();
    assert_eq!(got.first().unwrap().0, MIB);

    store.shutdown().unwrap();
}

#[tokio::test]
async fn offset_table_roundtrips_through_snapshot_json() {
    // 纯逻辑补充：OffsetTable ↔ ProgressSnapshot ↔ JSON 不丢信息。
    let mut table = OffsetTable::default();
    table.commit("video:0", MIB);
    table.commit("audio:0", 1234);
    let snapshot = ProgressSnapshot {
        task_id: "t".into(),
        seq: 3,
        status: TaskStatus::Downloading,
        downloaded_bytes: MIB + 1234,
        total_bytes: Some(9 * MIB),
        speed_bps: Some(1.5),
        chunk_offsets: table.as_map().clone(),
    };
    let json = serde_json::to_string(&snapshot).unwrap();
    let back: ProgressSnapshot = serde_json::from_str(&json).unwrap();
    assert_eq!(OffsetTable::from_snapshot(&back), table);
}
