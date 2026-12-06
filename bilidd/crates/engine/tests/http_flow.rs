//! 本地 HTTP mock 服务器集成测试：真实 reqwest HttpTransport + 假 CDN。
//!
//! 纪律：只绑 127.0.0.1:0，不发任何真实外网/B站请求。覆盖：
//! - 206 分块下载（Range/Content-Range/Accept-Encoding: identity 断言）；
//! - 续传（只请求剩余区间）；
//! - 非 206（服务器无视 Range）整轮丢弃、不写盘；
//! - 416 ±100B 容差判已完成；
//! - 5xx 块级退避重试、403 → ReResolve 不重试；
//! - 响应体截断 → RetryBlock 重试；
//! - FileSpec::size 缺失时 Range bytes=0-0 探测；
//! - 暂停/恢复 API。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use contract::{ErrorKind, FileRole, FileSpec};
use engine::{DownloadRequest, Engine, EngineConfig, FileTarget, HttpTransport, CHUNK_SIZE};

// ---------- mock HTTP 服务器 ----------

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReqLog {
    range: Option<String>,
    accept_encoding: Option<String>,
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
        let end = if b.trim().is_empty() {
            u64::MAX
        } else {
            b.trim().parse::<u64>().ok()?
        };
        Some((start, end))
    }
}

enum Mode {
    /// 正常 206 分块。
    Range,
    /// 无视 Range 直接 200 整文件（D8④ 场景）。
    FullFile,
    /// 前 N 个请求 500，之后正常 206。
    FailThenOk(AtomicUsize),
    /// 前 N 个请求只写半截响应体就断开（截断）。
    TruncateThenOk(AtomicUsize),
    /// 固定状态码。
    AlwaysStatus(u16),
    /// 固定 416 + Content-Range: bytes */total。
    Always416(u64),
}

struct MockServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    log: Arc<Mutex<Vec<ReqLog>>>,
}

impl MockServer {
    fn start(data: Vec<u8>, mode: Mode) -> Self {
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
                        let _ = handle_conn(stream, &data, &mode, &thread_log);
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

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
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
) -> std::io::Result<()> {
    // Windows 上 accept 可能继承非阻塞；显式改回阻塞 + 读超时。
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let Some(req) = read_request(&mut stream)? else {
        return Ok(());
    };
    log.lock().unwrap().push(ReqLog {
        range: req.header("range"),
        accept_encoding: req.header("accept-encoding"),
    });

    match mode {
        Mode::Range => respond_range(&mut stream, data, &req),
        Mode::FullFile => respond_full(&mut stream, data),
        Mode::FailThenOk(left) => {
            if left.load(Ordering::SeqCst) > 0 {
                left.fetch_sub(1, Ordering::SeqCst);
                respond_status(&mut stream, 500)
            } else {
                respond_range(&mut stream, data, &req)
            }
        }
        Mode::TruncateThenOk(left) => {
            if left.load(Ordering::SeqCst) > 0 {
                left.fetch_sub(1, Ordering::SeqCst);
                respond_truncated(&mut stream, data)
            } else {
                respond_range(&mut stream, data, &req)
            }
        }
        Mode::AlwaysStatus(code) => respond_status(&mut stream, *code),
        Mode::Always416(total) => respond_416(&mut stream, *total),
    }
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
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let _method = parts.next();
    let _path = parts.next();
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

fn write_headers(
    stream: &mut TcpStream,
    status_line: &str,
    extra: &str,
    len: usize,
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status_line}\r\nContent-Length: {len}\r\n{extra}Connection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes())
}

fn respond_range(stream: &mut TcpStream, data: &[u8], req: &Request) -> std::io::Result<()> {
    let total = data.len() as u64;
    let (start, end) = req.range().unwrap_or((0, total.saturating_sub(1)));
    if total == 0 || start >= total {
        return respond_416(stream, total);
    }
    let end = end.min(total - 1);
    let body = &data[start as usize..=end as usize];
    write_headers(
        stream,
        "206 Partial Content",
        &format!("Content-Range: bytes {start}-{end}/{total}\r\nAccept-Ranges: bytes\r\n"),
        body.len(),
    )?;
    stream.write_all(body)?;
    stream.flush()
}

fn respond_full(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    write_headers(stream, "200 OK", "", data.len())?;
    stream.write_all(data)?;
    stream.flush()
}

fn respond_status(stream: &mut TcpStream, code: u16) -> std::io::Result<()> {
    write_headers(stream, &format!("{code} Mock Error"), "", 0)?;
    stream.flush()
}

fn respond_416(stream: &mut TcpStream, total: u64) -> std::io::Result<()> {
    write_headers(
        stream,
        "416 Range Not Satisfiable",
        &format!("Content-Range: bytes */{total}\r\n"),
        0,
    )?;
    stream.flush()
}

fn respond_truncated(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    // 声明整块长度，只写一半就关闭 → reqwest 读 body 时得到传输错误。
    write_headers(
        stream,
        "206 Partial Content",
        &format!(
            "Content-Range: bytes 0-{}/{}\r\n",
            data.len() - 1,
            data.len()
        ),
        data.len(),
    )?;
    let half = data.len() / 2;
    stream.write_all(&data[..half])?;
    stream.flush()?;
    Ok(())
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
        qn: if role == FileRole::Video { 80 } else { 30280 },
        codecid: if role == FileRole::Video { 12 } else { 0 },
        codecs: if role == FileRole::Video {
            "hev1.1.6.L120".into()
        } else {
            "mp4a.40.2".into()
        },
        bandwidth: None,
    }
}

fn transport() -> Arc<HttpTransport> {
    let http = net::HttpClient::new(net::ClientOptions::default()).expect("构建 net HttpClient");
    Arc::new(HttpTransport::from_net(&http))
}

fn engine() -> Engine {
    Engine::new(EngineConfig::for_test(), transport())
}

fn read(path: &std::path::Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

// ---------- 测试 ----------

#[tokio::test]
async fn http_full_download_two_chunks_with_identity_encoding() {
    let data = pattern(CHUNK_SIZE as usize + 1234);
    let server = MockServer::start(data.clone(), Mode::Range);
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t1",
        vec![FileTarget::new(
            spec(
                FileRole::Video,
                server.url("/video.m4s"),
                Some(data.len() as u64),
            ),
            path.clone(),
        )],
    );

    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(read(&path), data);
    assert_eq!(
        report.offsets.get_clamped("video:0", CHUNK_SIZE),
        CHUNK_SIZE
    );
    assert_eq!(report.offsets.get_clamped("video:1", 1234), 1234);

    let log = server.log();
    assert_eq!(log.len(), 2, "两个 4MiB 块 → 两次 Range 请求");
    assert_eq!(log[0].range.as_deref(), Some("bytes=0-4194303"));
    assert_eq!(log[1].range.as_deref(), Some("bytes=4194304-4195537"));
    // 媒体请求必须 identity：压缩会让长度校验失真（yt-dlp http.py:43）。
    assert!(log
        .iter()
        .all(|l| l.accept_encoding.as_deref() == Some("identity")));
}

#[tokio::test]
async fn http_resume_requests_only_remaining_range() {
    let data = pattern(CHUNK_SIZE as usize + 500);
    let server = MockServer::start(data.clone(), Mode::Range);
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let done = 1024 * 1024u64;
    std::fs::write(&path, &data[..done as usize]).unwrap();
    let mut seed = engine::OffsetTable::default();
    seed.commit("video:0", done);

    let req = DownloadRequest::new(
        "t2",
        vec![FileTarget::new(
            spec(
                FileRole::Video,
                server.url("/video.m4s"),
                Some(data.len() as u64),
            ),
            path.clone(),
        )],
    )
    .with_seed(seed);
    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(read(&path), data);
    let log = server.log();
    assert_eq!(log[0].range.as_deref(), Some("bytes=1048576-4194303"));
    assert!(log.iter().all(|l| {
        let r = l.range.as_deref().unwrap_or("");
        let start: u64 = r
            .trim_start_matches("bytes=")
            .split('-')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        start >= done
    }));
}

#[tokio::test]
async fn http_non_206_discards_round_without_writing() {
    let data = pattern(1024);
    let server = MockServer::start(data, Mode::FullFile);
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t3",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url("/v"), Some(1024)),
            path.clone(),
        )],
    );

    let err = engine.download(&req, None).await.unwrap_err();

    assert_eq!(err.kind, ErrorKind::ReResolve);
    assert_eq!(
        std::fs::metadata(&path).unwrap().len(),
        0,
        "非 206 整轮丢弃，绝不写盘（D8④）"
    );
    assert_eq!(server.log().len(), 1, "同 URL 重试无意义，立即上抛");
}

#[tokio::test]
async fn http_four_one_six_tolerance_marks_complete() {
    let data = pattern(2048);
    let server = MockServer::start(data.clone(), Mode::Always416(2048));
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    std::fs::write(&path, &data).unwrap();
    let req = DownloadRequest::new(
        "t4",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url("/v"), Some(2048)),
            path.clone(),
        )],
    );

    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(report.offsets.get_clamped("video:0", 2048), 2048);
    assert_eq!(read(&path), data);
}

#[tokio::test]
async fn http_5xx_is_retried_then_succeeds() {
    let data = pattern(1024);
    let server = MockServer::start(data.clone(), Mode::FailThenOk(AtomicUsize::new(2)));
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t5",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url("/v"), Some(1024)),
            path.clone(),
        )],
    );

    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(read(&path), data);
    assert_eq!(server.log().len(), 3, "2 次 500 + 1 次成功");
}

#[tokio::test]
async fn http_403_is_re_resolve_and_never_retried() {
    let server = MockServer::start(pattern(1024), Mode::AlwaysStatus(403));
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t6",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url("/expired"), Some(1024)),
            path.clone(),
        )],
    );

    let err = engine.download(&req, None).await.unwrap_err();

    assert_eq!(
        err.kind,
        ErrorKind::ReResolve,
        "403 = URL 过期/风控，交 resolver 重取"
    );
    assert_eq!(server.log().len(), 1, "绝不重试死链接");
}

#[tokio::test]
async fn http_truncated_body_is_retried() {
    let data = pattern(1024);
    let server = MockServer::start(data.clone(), Mode::TruncateThenOk(AtomicUsize::new(1)));
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t7",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url("/v"), Some(1024)),
            path.clone(),
        )],
    );

    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(read(&path), data);
    assert!(server.log().len() >= 2);
}

#[tokio::test]
async fn http_probes_size_when_spec_size_missing() {
    let data = pattern(4096);
    let server = MockServer::start(data.clone(), Mode::Range);
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t8",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url("/v"), None),
            path.clone(),
        )],
    );

    let report = engine.download(&req, None).await.unwrap();

    assert!(report.completed);
    assert_eq!(report.total_bytes, 4096);
    assert_eq!(read(&path), data);
    let log = server.log();
    assert_eq!(log[0].range.as_deref(), Some("bytes=0-0"), "先探测大小");
}

#[tokio::test]
async fn http_pause_before_start_then_resume_completes() {
    let data = pattern(2048);
    let server = MockServer::start(data.clone(), Mode::Range);
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t9",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url("/v"), Some(2048)),
            path.clone(),
        )],
    );

    assert!(engine.pause());
    let err = engine.download(&req, None).await.unwrap_err();
    assert!(engine::is_paused(&err), "暂停语义错误: {err:?}");
    assert_eq!(server.log().len(), 0, "暂停期间不发请求");

    assert!(engine.resume());
    let report = engine.download(&req, None).await.unwrap();
    assert!(report.completed);
    assert_eq!(read(&path), data);
}

#[tokio::test]
async fn http_cancel_before_start_aborts() {
    let server = MockServer::start(pattern(2048), Mode::Range);
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("video.m4s");
    let req = DownloadRequest::new(
        "t10",
        vec![FileTarget::new(
            spec(FileRole::Video, server.url("/v"), Some(2048)),
            path.clone(),
        )],
    );

    assert!(engine.cancel());
    let err = engine.download(&req, None).await.unwrap_err();
    assert!(engine::is_cancelled(&err));
    assert_eq!(server.log().len(), 0);
}
