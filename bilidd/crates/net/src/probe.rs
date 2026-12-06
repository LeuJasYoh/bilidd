//! CDN 探测 —— HEAD 优先、405/无尺寸回退 Range: bytes=0-0；滑动窗口并发 4。
//!
//! 设计来源（许可证纪律）：stanzhai-bilidown network/probe.rs（GPL-3.0）
//! **只借设计不抄代码**：
//! - 每候选至多两次请求（HEAD → Range），不做候选级重试——候选可互换，
//!   时间属于下一个未试节点；真正的瞬时故障是任务级重试的事；
//! - 同 host 一败俱败：一个节点失败适用于它上面所有链接，跳过不发请求；
//! - 本地连接池排队（inconclusive）不是节点的错：不计健康失败，
//!   全扫失败后只给 inconclusive 一轮补试；
//! - 不设墙钟预算：任何时间截断都会把"候选未试完"与"节点全坏"混为一谈。
//!
//! IO 留在边缘：sweep 编排对探测闭包泛型，离线用脚本化结果即可全覆盖测试；
//! probe_once/resolve_download_url 才是真实 HTTP 路径（单元测试不触网）。

use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use contract::{Error, Result};
use reqwest::header::{HeaderMap, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use reqwest::{Client, Method};
use tokio::task::JoinSet;

use crate::cdn::{host_of, CdnConfig, HostHealth};

/// 同时在飞的探测数（滑动窗口，借 stanzhai PROBE_CONCURRENCY 设计）。
pub const PROBE_CONCURRENCY: usize = 4;
/// 单探测硬超时：一个坏节点不得吃掉整轮——下一个候选比重试更便宜。
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// 可用下载的最小字节数（小于它视为错误页/空壳）。
pub const DEFAULT_MIN_FILE_SIZE: u64 = 1024;

/// 探测选中的下载目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedUrl {
    pub url: String,
    pub file_size: u64,
}

/// 从响应头提取文件尺寸（纯函数，离线可测）：
/// - content-type 为空或含 text/json → 0（伪装成 200 的错误页）；
/// - Content-Range 的 total 优先（Range GET 的 Content-Length 只是块长）；
/// - 否则 Content-Length；解析失败 → 0。
pub fn extract_file_size(headers: &HeaderMap) -> u64 {
    let ct = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ct.is_empty() || ct.contains("text") || ct.contains("json") {
        return 0;
    }
    if let Some(range) = headers.get(CONTENT_RANGE).and_then(|v| v.to_str().ok()) {
        // "bytes 0-0/12345" → total；"bytes 0-0/*" → 未知，落到 Content-Length。
        if let Some(total) = range
            .rsplit('/')
            .next()
            .map(str::trim)
            .and_then(|t| t.parse::<u64>().ok())
        {
            return total;
        }
    }
    headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|l| l.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// 单候选探测结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// 拿到尺寸（是否可用由 sweep 按 min_size 判定）。
    Size(u64),
    /// 本地传输抖动（连接池排队等），不是节点的错：不计健康失败，补试一轮。
    Inconclusive,
    /// 节点级失败（非 2xx/超时/连接错误）。
    Failed,
}

/// 传输错误归类：请求池排队是自身负载问题，不是节点证据（借 stanzhai 设计）。
fn transport_outcome(err: &reqwest::Error) -> ProbeOutcome {
    if err.is_request() && err.to_string().to_lowercase().contains("pool") {
        ProbeOutcome::Inconclusive
    } else {
        ProbeOutcome::Failed
    }
}

/// 单候选探测（真实 HTTP，边缘 IO）：HEAD 优先；405 或尺寸不可用回退
/// Range: bytes=0-0 GET。每候选至多两次请求，无候选级重试。
pub async fn probe_once(client: &Client, url: &str, min_size: u64) -> ProbeOutcome {
    match client.head(url).send().await {
        Ok(resp) if resp.status().is_success() => {
            let size = extract_file_size(resp.headers());
            if size > min_size {
                ProbeOutcome::Size(size)
            } else {
                // HEAD 无尺寸/错误页形状 → Range GET 再试一次（total 在 Content-Range 里）。
                range_attempt(client, url).await
            }
        }
        // 405、其它非 2xx（403/412/5xx）、以及传输错误：B站 PCDN/mcdn 节点常拒绝
        // HEAD 却允许 Range GET（端到端实测：mcdn HEAD 失败、Range 206），
        // 一律回退一次 Range 再判失败——探测多一次请求远比放弃节点便宜。
        Ok(_) | Err(_) => range_attempt(client, url).await,
    }
}

async fn range_attempt(client: &Client, url: &str) -> ProbeOutcome {
    let resp = match client
        .request(Method::GET, url)
        .header(RANGE, "bytes=0-0")
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return transport_outcome(&e),
    };
    if !resp.status().is_success() {
        return ProbeOutcome::Failed;
    }
    ProbeOutcome::Size(extract_file_size(resp.headers()))
}

/// 滑动窗口扫描（对探测闭包泛型——离线测试接缝）：
/// 每完成一个就派发下一个；窗口按列表序派发（偏好序主导），先成功者胜出；
/// 胜出即返回（JoinSet drop 自动中止其余在飞探测）。
/// 返回 (命中, inconclusive 清单)。
async fn sweep_pass<F, Fut>(
    candidates: &[String],
    min_size: u64,
    health: &dyn HostHealth,
    probe: F,
) -> (Option<ResolvedUrl>, Vec<String>)
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = ProbeOutcome> + Send + 'static,
{
    let mut index = 0;
    let mut pending: JoinSet<(String, ProbeOutcome)> = JoinSet::new();
    let mut failed_hosts: HashSet<String> = HashSet::new();
    let mut inconclusive: Vec<String> = Vec::new();

    loop {
        while pending.len() < PROBE_CONCURRENCY && index < candidates.len() {
            let url = candidates[index].clone();
            index += 1;
            // 同 host 一败俱败：跳过不发请求。
            if failed_hosts.contains(&host_of(&url)) {
                continue;
            }
            let fut = probe(url.clone());
            pending.spawn(async move { (url, fut.await) });
        }
        let Some(joined) = pending.join_next().await else {
            break;
        };
        let Ok((url, outcome)) = joined else {
            continue; // 任务 panic 等异常：跳过该候选
        };
        let host = host_of(&url);
        match outcome {
            ProbeOutcome::Size(size) if size > min_size => {
                health.report_success(&host);
                return (
                    Some(ResolvedUrl {
                        url,
                        file_size: size,
                    }),
                    inconclusive,
                );
            }
            ProbeOutcome::Inconclusive => inconclusive.push(url),
            _ => {
                failed_hosts.insert(host.clone());
                health.report_failure(&host);
            }
        }
    }
    (None, inconclusive)
}

/// 完整扫描 + 一轮补试：只有 inconclusive（本地抖动）值得补试，
/// 确定性失败绝不重探。补试仍 inconclusive 则放弃（至多一轮，无循环）。
pub async fn sweep<F, Fut>(
    candidates: &[String],
    min_size: u64,
    health: &dyn HostHealth,
    probe: F,
) -> Option<ResolvedUrl>
where
    F: Fn(String) -> Fut + Clone,
    Fut: Future<Output = ProbeOutcome> + Send + 'static,
{
    let (hit, inconclusive) = sweep_pass(candidates, min_size, health, probe.clone()).await;
    if hit.is_some() {
        return hit;
    }
    if inconclusive.is_empty() {
        return None;
    }
    sweep_pass(&inconclusive, min_size, health, probe).await.0
}

/// playurl 链接列表 → 一个可下载 URL（真实 HTTP 入口，engine/resolver 消费）。
/// client 应来自 HttpClient::probe_client（紧超时、零 cookie、无签名）。
///
/// 全失败 → ReResolve：探测全灭通常意味着链接过期/死节点（D1：URL 是易变部分），
/// 回 resolver 重取 playurl 比原地重试死链接合理；本地断网场景由任务级退避兜底。
pub async fn resolve_download_url(
    client: &Client,
    urls: &[String],
    config: &CdnConfig,
    min_size: u64,
    health: &dyn HostHealth,
) -> Result<ResolvedUrl> {
    let candidates = config.candidate_urls_with_health(urls, health);
    if candidates.is_empty() {
        return Err(Error::re_resolve(0, "无可用 CDN 候选（链接列表为空）"));
    }
    let c = client.clone();
    let hit = sweep(&candidates, min_size, health, move |url| {
        let c = c.clone();
        async move { probe_once(&c, &url, min_size).await }
    })
    .await;
    match hit {
        Some(r) => Ok(r),
        None => {
            let hosts = candidates
                .iter()
                .map(|u| host_of(u))
                .collect::<HashSet<_>>()
                .len();
            Err(Error::re_resolve(
                0,
                format!(
                    "无法获取有效的下载链接（{} 个候选覆盖 {} 个 CDN 节点，均已探测失败）",
                    candidates.len(),
                    hosts
                ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdn::NoopHealth;
    use reqwest::header::{HeaderName, HeaderValue};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    // ---------- extract_file_size（纯函数参考向量） ----------

    #[test]
    fn content_range_total_wins_over_length() {
        let h = headers(&[
            ("content-type", "video/mp4"),
            ("content-range", "bytes 0-0/12345"),
            ("content-length", "1"),
        ]);
        assert_eq!(extract_file_size(&h), 12345);
    }

    #[test]
    fn content_length_fallback() {
        let h = headers(&[
            ("content-type", "application/octet-stream"),
            ("content-length", "999"),
        ]);
        assert_eq!(extract_file_size(&h), 999);
    }

    #[test]
    fn text_json_and_empty_type_are_error_pages() {
        for ct in [
            "text/html",
            "text/plain; charset=utf-8",
            "application/json",
            "TEXT/HTML",
            "",
        ] {
            let h = headers(&[("content-type", ct), ("content-length", "500")]);
            assert_eq!(extract_file_size(&h), 0, "ct={ct}");
        }
        // 缺 content-type 头同样视为不可用。
        assert_eq!(extract_file_size(&headers(&[("content-length", "500")])), 0);
    }

    #[test]
    fn unknown_total_star_falls_back_to_length() {
        let h = headers(&[
            ("content-type", "video/mp4"),
            ("content-range", "bytes 0-0/*"),
            ("content-length", "77"),
        ]);
        assert_eq!(extract_file_size(&h), 77);
    }

    #[test]
    fn malformed_values_are_zero() {
        assert_eq!(extract_file_size(&HeaderMap::new()), 0);
        let h = headers(&[("content-type", "video/mp4"), ("content-length", "abc")]);
        assert_eq!(extract_file_size(&h), 0);
        let h2 = headers(&[("content-type", "video/mp4"), ("content-range", "garbage")]);
        assert_eq!(extract_file_size(&h2), 0);
    }

    #[test]
    fn content_range_whitespace_trimmed() {
        let h = headers(&[
            ("content-type", "video/mp4"),
            ("content-range", "bytes 0-0/ 12345 "),
        ]);
        assert_eq!(extract_file_size(&h), 12345);
    }

    // ---------- sweep 编排（脚本化探测闭包，零网络） ----------

    /// 脚本化探测：URL → 固定结果；未脚本化 → Failed。记录调用序列。
    fn scripted(
        map: &[(&str, ProbeOutcome)],
    ) -> (
        impl Fn(String) -> std::future::Ready<ProbeOutcome> + Clone,
        Arc<Mutex<Vec<String>>>,
    ) {
        let m: HashMap<String, ProbeOutcome> =
            map.iter().map(|(u, o)| ((*u).to_owned(), *o)).collect();
        let m = Arc::new(m);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let c = calls.clone();
        let f = move |url: String| {
            c.lock().unwrap().push(url.clone());
            std::future::ready(m.get(&url).copied().unwrap_or(ProbeOutcome::Failed))
        };
        (f, calls)
    }

    #[derive(Default)]
    struct RecordingHealth {
        failures: Mutex<Vec<String>>,
        successes: Mutex<Vec<String>>,
    }

    impl HostHealth for RecordingHealth {
        fn report_success(&self, host: &str) {
            self.successes.lock().unwrap().push(host.to_owned());
        }
        fn report_failure(&self, host: &str) {
            self.failures.lock().unwrap().push(host.to_owned());
        }
        fn is_cooling(&self, _host: &str) -> bool {
            false
        }
    }

    fn u(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).to_owned()).collect()
    }

    #[tokio::test]
    async fn empty_candidates_yield_none() {
        assert!(sweep(&[], 1024, &NoopHealth, |_| std::future::ready(
            ProbeOutcome::Failed
        ))
        .await
        .is_none());
    }

    #[tokio::test]
    async fn hit_reports_success_and_returns_size() {
        let candidates = u(&["https://a.example.com/v.m4s", "https://b.example.com/v.m4s"]);
        let (probe, _calls) = scripted(&[
            ("https://a.example.com/v.m4s", ProbeOutcome::Size(4096)),
            ("https://b.example.com/v.m4s", ProbeOutcome::Size(8192)),
        ]);
        let health = RecordingHealth::default();
        let hit = sweep(&candidates, 1024, &health, probe).await.unwrap();
        assert!(candidates.contains(&hit.url));
        assert!(hit.file_size > 1024);
        assert_eq!(health.successes.lock().unwrap().len(), 1);
        assert!(health.failures.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn small_size_is_rejected() {
        let candidates = u(&["https://a.example.com/v.m4s"]);
        let (probe, _) = scripted(&[("https://a.example.com/v.m4s", ProbeOutcome::Size(512))]);
        let health = RecordingHealth::default();
        assert!(sweep(&candidates, 1024, &health, probe).await.is_none());
        assert_eq!(
            health.failures.lock().unwrap().as_slice(),
            ["a.example.com"]
        );
    }

    #[tokio::test]
    async fn failed_host_skips_same_host_candidates() {
        // 窗口=4：dead/1..4 先派满在飞；dead/1 失败后，dead/5 才被跳过。
        // 在飞中的同 host 候选无法撤回（真实 HTTP 同样如此），但后续派发必须跳过。
        let candidates = u(&[
            "https://dead.example.com/1.m4s",
            "https://dead.example.com/2.m4s",
            "https://dead.example.com/3.m4s",
            "https://dead.example.com/4.m4s",
            "https://dead.example.com/5.m4s",
            "https://ok.example.com/6.m4s",
        ]);
        let (probe, calls) =
            scripted(&[("https://ok.example.com/6.m4s", ProbeOutcome::Size(4096))]);
        let health = RecordingHealth::default();
        let hit = sweep(&candidates, 1024, &health, probe).await.unwrap();
        assert_eq!(hit.url, "https://ok.example.com/6.m4s");
        let calls = calls.lock().unwrap();
        // dead/5 在 dead  host 失败后派发 → 跳过不发请求。
        assert!(!calls.contains(&"https://dead.example.com/5.m4s".to_owned()));
        // 健康失败只按 dead host 记（在飞的 4 个各记一次，绝不记 ok）。
        let failures = health.failures.lock().unwrap();
        assert!(!failures.is_empty());
        assert!(failures.iter().all(|h| h == "dead.example.com"));
    }

    #[tokio::test]
    async fn inconclusive_gets_one_makeup_round() {
        let candidates = u(&["https://flaky.example.com/v.m4s"]);
        // 第一次 Inconclusive（本地抖动），补试第二次 Size。
        let counts = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
        let c = counts.clone();
        let probe = move |url: String| {
            let n = {
                let mut m = c.lock().unwrap();
                let e = m.entry(url).or_insert(0);
                *e += 1;
                *e
            };
            std::future::ready(if n == 1 {
                ProbeOutcome::Inconclusive
            } else {
                ProbeOutcome::Size(4096)
            })
        };
        let health = RecordingHealth::default();
        let hit = sweep(&candidates, 1024, &health, probe).await.unwrap();
        assert_eq!(hit.file_size, 4096);
        // inconclusive 不计节点失败。
        assert!(health.failures.lock().unwrap().is_empty());
        assert_eq!(counts.lock().unwrap()["https://flaky.example.com/v.m4s"], 2);
    }

    #[tokio::test]
    async fn inconclusive_makeup_is_at_most_once() {
        let candidates = u(&["https://pool.example.com/v.m4s"]);
        let (probe, calls) =
            scripted(&[("https://pool.example.com/v.m4s", ProbeOutcome::Inconclusive)]);
        assert!(sweep(&candidates, 1024, &NoopHealth, probe).await.is_none());
        // 主扫一次 + 补试一次 = 2，绝不无限循环。
        assert_eq!(calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn all_failed_yields_none() {
        let candidates = u(&["https://a.example.com/v.m4s", "https://b.example.com/v.m4s"]);
        let (probe, _) = scripted(&[]);
        let health = RecordingHealth::default();
        assert!(sweep(&candidates, 1024, &health, probe).await.is_none());
        assert_eq!(health.failures.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn window_skips_failed_hosts_across_many_candidates() {
        // 8 个候选同 host 全 Failed + 1 个健康 host：
        // 首窗派 4 个 dead，失败后 dead/4..7 全跳过，只补派 ok → 共 5 次请求。
        let mut candidates: Vec<String> = (0..8)
            .map(|i| format!("https://dead.example.com/{i}.m4s"))
            .collect();
        candidates.push("https://ok.example.com/v.m4s".to_owned());
        let (probe, calls) =
            scripted(&[("https://ok.example.com/v.m4s", ProbeOutcome::Size(2048))]);
        let hit = sweep(&candidates, 1024, &NoopHealth, probe).await.unwrap();
        assert_eq!(hit.url, "https://ok.example.com/v.m4s");
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 5);
        for i in 4..8 {
            assert!(!calls.contains(&format!("https://dead.example.com/{i}.m4s")));
        }
    }

    // ---------- resolve_download_url 候选接入（空列表离线分支） ----------

    #[tokio::test]
    async fn empty_url_list_is_re_resolve() {
        let client = Client::new();
        let e = resolve_download_url(&client, &[], &CdnConfig::default(), 1024, &NoopHealth)
            .await
            .unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::ReResolve);
    }
}
