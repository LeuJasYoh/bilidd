//! net 层 M1/M2 真实 bug 的离线回归测试（本地 TCP mock，零真实外网/B站请求）。
//!
//! 覆盖：
//! 1. probe_client 必须带 Referer=https://www.bilibili.com/（M1 端到端踩到 CDN 403）；
//! 2. gzip 压缩的 HTML/JSON 响应必须被 reqwest 自动解压（M2 correspond 页面实测）；
//! 3. mcdn/慢节点 HEAD 404 但 Range 206：探测必须回退 Range 并读 Content-Range total；
//! 4. 单镜像 403 → 候选回退（滑动窗口探测换下一个候选）。
//!
//! 纪律：只绑 127.0.0.1，不向 B站发任何真实请求。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use net::{ClientOptions, HttpClient, NoopHealth, ProbeOutcome};

/// 捕获到的一条请求（方法/路径/原始头）。
#[derive(Debug, Clone)]
struct CapturedRequest {
    method: String,
    path: String,
    raw: String,
}

/// 极简 HTTP/1.1 mock：一次连接处理一条请求后关闭（响应带 Connection: close）。
struct MockServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<CapturedRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start(responder: impl Fn(&CapturedRequest) -> Vec<u8> + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let recorded = Arc::clone(&requests);
        let stopping = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stopping.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_nonblocking(false)
                            .expect("blocking per-connection socket");
                        let Some(raw) = read_request(&mut stream) else {
                            continue;
                        };
                        let first_line = raw.lines().next().unwrap_or_default();
                        let mut parts = first_line.split_whitespace();
                        let request = CapturedRequest {
                            method: parts.next().unwrap_or_default().to_owned(),
                            path: parts.next().unwrap_or_default().to_owned(),
                            raw,
                        };
                        let response = responder(&request);
                        recorded.lock().unwrap().push(request);
                        let _ = stream.write_all(&response);
                        let _ = stream.flush();
                    }
                    Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn requests(&self) -> Vec<CapturedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // 唤醒阻塞在 accept 的线程（nonblocking 模式下这里只是尽力而为）。
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
                if buffer.len() > 64 * 1024 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if buffer.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&buffer).into_owned())
    }
}

fn response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\n").into_bytes();
    for (name, value) in headers {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    out
}

// ---------- bug②：探测漏 Referer ----------

/// probe_client 发出的 HEAD 必须带 Referer（缺了 B站 CDN 直接 403，所有候选探测失败）。
#[tokio::test]
async fn probe_client_sends_bilibili_referer() {
    let server = MockServer::start(|_request| {
        response(
            "200 OK",
            &[("Content-Type", "video/mp4"), ("Content-Length", "4096")],
            b"",
        )
    });
    let http = HttpClient::new(ClientOptions::default()).expect("构建 HttpClient");
    let probe = http.probe_client().expect("构建探测客户端");
    let reply = probe
        .head(server.url("/v.m4s"))
        .send()
        .await
        .expect("HEAD 应拿到响应");
    assert!(reply.status().is_success());

    let requests = server.requests();
    assert_eq!(requests.len(), 1, "应恰好发出一条探测请求");
    assert_eq!(requests[0].path, "/v.m4s");
    let raw = requests[0].raw.to_ascii_lowercase();
    assert!(
        raw.contains("referer: https://www.bilibili.com/"),
        "探测请求必须带 B站 Referer；实际请求头:\n{}",
        requests[0].raw
    );
}

// ---------- bug⑤：gzip HTML 未解压 ----------

/// Python gzip（mtime=0）预压缩的 correspond 页面字节，写死避免引入新依赖。
/// 原文见下方 EXPECTED_HTML。
const GZIP_HTML: [u8; 101] = [
    31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 179, 201, 40, 201, 205, 177, 179, 73, 202, 79, 169, 180,
    179, 73, 201, 44, 83, 200, 76, 177, 85, 50, 212, 205, 75, 204, 77, 85, 178, 51, 48, 52, 50, 54,
    49, 53, 51, 183, 176, 76, 76, 74, 78, 73, 77, 67, 231, 219, 232, 3, 117, 216, 217, 20, 216, 37,
    231, 23, 21, 165, 22, 23, 228, 231, 165, 40, 20, 36, 166, 167, 218, 232, 23, 216, 217, 232, 67,
    204, 212, 7, 91, 0, 0, 70, 103, 10, 156, 103, 0, 0, 0,
];

const EXPECTED_HTML: &str = "<html><body><div id=\"1-name\">0123456789abcdef0123456789abcdef</div><p>correspond page</p></body></html>";

/// Content-Encoding: gzip 的响应必须被解压成文本（B站对浏览器 UA 压缩 HTML）。
#[tokio::test]
async fn gzip_encoded_response_is_decompressed() {
    let server = MockServer::start(|_request| {
        response(
            "200 OK",
            &[
                ("Content-Type", "text/html; charset=utf-8"),
                ("Content-Encoding", "gzip"),
                ("Content-Length", "101"),
            ],
            &GZIP_HTML,
        )
    });
    let http = HttpClient::new(ClientOptions::default()).expect("构建 HttpClient");
    let url = server.url("/correspond/1/deadbeef");
    let text = http
        .get_unsigned(&url, &[])
        .await
        .expect("gzip 响应应被自动解压");
    assert_eq!(text, EXPECTED_HTML);
    // 没解压时首字节是 gzip 魔数 0x1f，不是 '<'。
    assert!(
        text.starts_with('<'),
        "响应体应是解压后的 HTML，实际首字节: {:?}",
        text.chars().next()
    );
}

// ---------- bug⑦：mcdn HEAD 404 但 Range 206 ----------

/// HEAD 失败（404）后必须回退 Range: bytes=0-0，并从 Content-Range 读真实尺寸。
#[tokio::test]
async fn head_404_falls_back_to_range_206_and_reads_content_range_total() {
    let server = MockServer::start(|request| {
        if request.method == "HEAD" {
            response("404 Not Found", &[("Content-Length", "0")], b"")
        } else {
            response(
                "206 Partial Content",
                &[
                    ("Content-Type", "video/mp4"),
                    ("Content-Range", "bytes 0-0/12345678"),
                    ("Content-Length", "1"),
                ],
                b"x",
            )
        }
    });
    let http = HttpClient::new(ClientOptions::default()).expect("构建 HttpClient");
    let probe = http.probe_client().expect("构建探测客户端");
    let url = server.url("/v.m4s");
    let outcome = net::probe::probe_once(&probe, &url, net::probe::DEFAULT_MIN_FILE_SIZE).await;
    assert_eq!(
        outcome,
        ProbeOutcome::Size(12_345_678),
        "HEAD 404 后必须用 Range 206 的 Content-Range total 判可用"
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "HEAD + Range 各一次: {requests:?}");
    assert_eq!(requests[0].method, "HEAD");
    assert_eq!(requests[1].method, "GET");
    assert!(
        requests[1]
            .raw
            .to_ascii_lowercase()
            .contains("range: bytes=0-0"),
        "回退请求必须带 Range: bytes=0-0；实际:\n{}",
        requests[1].raw
    );
}

// ---------- bug⑧（探测层）：单镜像 403 → 候选回退 ----------

/// 第一个镜像 403（单镜像坏掉）时，探测应换下一个候选并成功。
/// 两个候选落在不同 host 字符串上（127.0.0.1 / localhost），规避"同 host 一败俱败"。
#[tokio::test]
async fn candidate_falls_back_after_first_mirror_403() {
    let dead = MockServer::start(|_request| {
        response(
            "403 Forbidden",
            &[("Content-Type", "text/html")],
            b"forbidden",
        )
    });
    let live = MockServer::start(|_request| {
        response(
            "206 Partial Content",
            &[
                ("Content-Type", "video/mp4"),
                ("Content-Range", "bytes 0-0/8192"),
                ("Content-Length", "1"),
            ],
            b"v",
        )
    });
    let live_port = live.addr.port();
    let http = HttpClient::new(ClientOptions::default()).expect("构建 HttpClient");
    let probe = http.probe_client().expect("构建探测客户端");
    let candidates = vec![
        format!("http://127.0.0.1:{}/blocked.m4s", dead.addr.port()),
        format!("http://localhost:{live_port}/ok.m4s"),
    ];
    let hit =
        net::probe::sweep(
            &candidates,
            net::probe::DEFAULT_MIN_FILE_SIZE,
            &NoopHealth,
            move |url| {
                let probe = probe.clone();
                async move {
                    net::probe::probe_once(&probe, &url, net::probe::DEFAULT_MIN_FILE_SIZE).await
                }
            },
        )
        .await
        .expect("第二候选可用时必须命中（单镜像 403 不得让整轮探测失败）");
    assert!(hit.url.contains("localhost"), "命中候选: {}", hit.url);
    assert_eq!(hit.file_size, 8192);
}
