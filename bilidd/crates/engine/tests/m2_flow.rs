//! M2 本地 TCP mock 集成测试：真实 reqwest HttpTransport + 假 CDN。
//!
//! 只绑 127.0.0.1:0，**不发任何真实外网/B站请求**。覆盖 M2 三项：
//! - 动态块大小：服务器截短首块后，下一次 Range 请求按 0.5x~2x 自适应收窄；
//! - 固定块模式：关闭动态块后请求仍是 4MiB 逻辑槽；
//! - 持续低速：慢响应把窗口速度压到阈值下 → ReResolve（不原地重试），已 commit
//!   的进度保留；
//! - 跨进程一致性：tmp 文件短于 offsets 记录 → 截断到最后一致位置后从该位置续传。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use contract::{FileRole, FileSpec};
use engine::{
    DownloadRequest, Engine, EngineConfig, FileTarget, HttpTransport, OffsetTable, CHUNK_SIZE,
};

// ---------- mock HTTP 服务器 ----------

#[derive(Debug, Clone)]
struct ReqLog {
    /// 解析出的闭区间（无 Range 时按整文件）。
    start: u64,
    end: u64,
    raw_range: Option<String>,
}

impl ReqLog {
    fn len(&self) -> u64 {
        self.end.saturating_sub(self.start) + 1
    }
}

struct Request {
    headers: HashMap<String, String>,
}

impl Request {
    fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name).cloned()
    }

    fn range(&self) -> Option<(u64, u64)> {
        let raw = self.header("range")?;
        let rest = raw.trim().strip_prefix("bytes=")?;
        let (a, b) = rest.split_once('-')?;
        let start = a.trim().parse::<u64>().ok()?;
        let end = b.trim().parse::<u64>().ok()?;
        Some((start, end))
    }
}

enum Mode {
    /// 正常 206 分块。
    Range,
    /// 第一次响应只回请求起点的 1MiB（服务器截短范围），之后正常。
    PartialFirstMiB(AtomicUsize),
}

struct MockServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    log: Arc<Mutex<Vec<ReqLog>>>,
}

impl MockServer {
    fn start(data: Vec<u8>, mode: Mode, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));
        let mode = Arc::new(mode);
        let thread_stop = stop.clone();
        let thread_log = log.clone();
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_conn(stream, &data, &mode, &thread_log, delay);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            handle: Some(handle),
            log,
        }
    }

    fn url(&self) -> String {
        format!("http://{}/media.m4s", self.addr)
    }

    fn log(&self) -> Vec<ReqLog> {
        self.log.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // 唤醒非阻塞 accept 循环。
        let _ = TcpStream::connect(self.addr);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_conn(
    mut stream: TcpStream,
    data: &[u8],
    mode: &Mode,
    log: &Mutex<Vec<ReqLog>>,
    delay: Duration,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let Some(req) = read_request(&mut stream)? else {
        return Ok(());
    };
    let total = data.len() as u64;
    let (start, end) = req.range().unwrap_or((0, total.saturating_sub(1)));
    log.lock().unwrap().push(ReqLog {
        start,
        end,
        raw_range: req.header("range"),
    });

    if !delay.is_zero() {
        std::thread::sleep(delay);
    }

    let end = match mode {
        Mode::Range => end.min(total.saturating_sub(1)),
        Mode::PartialFirstMiB(counter) => {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                (start + 1024 * 1024 - 1).min(end).min(total - 1)
            } else {
                end.min(total - 1)
            }
        }
    };
    if total == 0 || start >= total {
        return respond_416(&mut stream, total);
    }
    let body = &data[start as usize..=end as usize];
    let head = format!(
        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\n\
         Content-Range: bytes {start}-{end}/{total}\r\nAccept-Ranges: bytes\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => return Ok(None),
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
                if buf.len() > 65536 {
                    return Ok(None);
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e),
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.split("\r\n");
    let _request_line = lines.next().unwrap_or("");
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    Ok(Some(Request { headers }))
}

fn respond_416(stream: &mut TcpStream, total: u64) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\
         Content-Range: bytes */{total}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

// ---------- 测试工具 ----------

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn spec(role: FileRole, url: String, size: Option<u64>) -> FileSpec {
    FileSpec {
        role,
        url,
        backup_urls: Vec::new(),
        size,
        deadline: None,
        qn: 80,
        codecid: 12,
        codecs: "hev1.1.6.L120".into(),
        bandwidth: None,
    }
}

fn transport() -> Arc<HttpTransport> {
    let http = net::HttpClient::new(net::ClientOptions::default()).expect("构建 net HttpClient");
    Arc::new(HttpTransport::from_net(&http))
}

fn read(path: &std::path::Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

// ---------- 测试 ----------

#[tokio::test]
async fn tcp_dynamic_chunk_adapts_after_partial_response() {
    let data = pattern(CHUNK_SIZE as usize); // 恰好一个 4MiB 逻辑槽
    let server = MockServer::start(
        data.clone(),
        Mode::PartialFirstMiB(AtomicUsize::new(0)),
        Duration::ZERO,
    );
    let engine = Engine::new(EngineConfig::for_test(), transport());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t-m2-dyn",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url(), Some(data.len() as u64)),
            path.clone(),
        )],
    );

    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(read(&path), data);
    let log = server.log();
    assert_eq!(
        log[0].raw_range.as_deref(),
        Some("bytes=0-4194303"),
        "初始块必须是 4MiB"
    );
    assert_eq!(log[1].start, 1024 * 1024, "从已确认位置继续");
    // 上一块实测 1MiB（瞬间完成）→ 下一块落在 0.5x~2x，即 [512KiB, 2MiB]。
    assert!(
        (512 * 1024..=2 * 1024 * 1024).contains(&log[1].len()),
        "动态块未按 0.5x~2x 自适应: {}",
        log[1].len()
    );
    assert!(log.len() >= 3, "动态缩块后请求次数应更多: {log:?}");
}

#[tokio::test]
async fn tcp_dynamic_disabled_keeps_fixed_slots() {
    let data = pattern(CHUNK_SIZE as usize);
    let server = MockServer::start(
        data.clone(),
        Mode::PartialFirstMiB(AtomicUsize::new(0)),
        Duration::ZERO,
    );
    let mut config = EngineConfig::for_test();
    config.dynamic_chunk_size = false;
    let engine = Engine::new(config, transport());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t-m2-fixed",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url(), Some(data.len() as u64)),
            path.clone(),
        )],
    );

    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(read(&path), data);
    let log = server.log();
    assert_eq!(log.len(), 2, "固定 4MiB：两次请求收尾");
    assert_eq!(log[0].raw_range.as_deref(), Some("bytes=0-4194303"));
    assert_eq!(log[1].raw_range.as_deref(), Some("bytes=1048576-4194303"));
}

#[tokio::test]
async fn tcp_sustained_low_speed_re_resolves_and_keeps_progress() {
    // 每个响应慢 120ms；阈值 1GiB/s（回环不可能达到）→ 首个槽后必判持续低速。
    let data = pattern(CHUNK_SIZE as usize + 16);
    let server = MockServer::start(data.clone(), Mode::Range, Duration::from_millis(120));
    let mut config = EngineConfig::for_test();
    config.low_speed_window_ms = 60;
    config.low_speed_threshold_bps = 1024.0 * 1024.0 * 1024.0;
    let engine = Engine::new(config, transport());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t-m2-slow",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url(), Some(data.len() as u64)),
            path.clone(),
        )],
    );

    let err = engine.download(&req, None).await.unwrap_err();

    assert!(err.is_re_resolve(), "持续低速必须 ReResolve: {err:?}");
    assert!(err.message.contains("低速"));
    assert_eq!(server.log().len(), 1, "绝不原地换连接重试死磕");
    assert_eq!(
        std::fs::metadata(&path).unwrap().len(),
        CHUNK_SIZE,
        "已 commit 的进度必须保留（重取流后从这里续传）"
    );
}

#[tokio::test]
async fn tcp_low_speed_disabled_completes_slow_download() {
    let data = pattern(CHUNK_SIZE as usize + 16);
    let server = MockServer::start(data.clone(), Mode::Range, Duration::from_millis(80));
    let mut config = EngineConfig::for_test();
    config.low_speed_window_ms = 0; // 显式关闭
    let engine = Engine::new(config, transport());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t-m2-off",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url(), Some(data.len() as u64)),
            path.clone(),
        )],
    );

    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(read(&path), data);
}

#[tokio::test]
async fn tcp_startup_reconciles_truncated_tmp_file_with_offsets() {
    // 崩溃现场：offset 表说两块都下完，tmp 只真实落盘 4MiB+200 字节。
    let data = pattern(CHUNK_SIZE as usize + 1000);
    let server = MockServer::start(data.clone(), Mode::Range, Duration::ZERO);
    let engine = Engine::new(EngineConfig::for_test(), transport());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    std::fs::write(&path, &data[..(CHUNK_SIZE + 200) as usize]).unwrap();
    let mut seed = OffsetTable::default();
    seed.commit("video:0", CHUNK_SIZE);
    seed.commit("video:1", 1000);
    let req = DownloadRequest::new(
        "t-m2-recover",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url(), Some(data.len() as u64)),
            path.clone(),
        )],
    )
    .with_seed(seed);

    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(read(&path), data);
    let log = server.log();
    assert_eq!(
        log[0].start,
        CHUNK_SIZE + 200,
        "offsets 超越文件尾 → 截断到最后一致位置，绝不跳过未落盘字节"
    );
    assert_eq!(report.offsets.get_clamped("video:1", 1000), 1000);
}
