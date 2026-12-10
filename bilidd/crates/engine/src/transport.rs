//! Range 传输抽象：真实现（reqwest）+ 可注入的离线假实现。
//!
//! 设计意图：
//! - **核心循环只面向 trait**：下载状态机（分块/重试/flush/commit）全部
//!   可离线测试；真实网络只在 `HttpTransport` 这一薄边缘（学 net/protocol
//!   的"纯核心 + IO 边缘"范式）。
//! - 返回**整块响应体**而非流：4MiB 定长块，单次最多缓冲 4MiB；非 206
//!   响应**不读 body**（服务器给整文件时可能 GB 级，读到内存再丢弃是事故）。
//! - 错误映射委托 net：传输抖动 → RetryBlock；builder/redirect → Fatal
//!   （URL 非法/重定向循环重试无意义）；HTTP 状态 → contract 三分类表。
//! - 媒体请求固定 `Accept-Encoding: identity`（yt-dlp http.py:43，Unlicense）：
//!   压缩会让 Content-Length/Content-Range 与实际落盘字节对不上。

use std::future::Future;
use std::pin::Pin;

use contract::{Error, Result};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, RANGE};

use crate::classify::ContentRange;

/// 一次块内 Range 请求（闭区间，`bytes=start-end`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeRequest {
    /// 媒体 URL（含 CDN 鉴权 query）。
    pub url: String,
    /// 起始字节（含）。
    pub start: u64,
    /// 结束字节（含）。
    pub end: u64,
}

impl RangeRequest {
    /// 构造请求。
    pub fn new(url: impl Into<String>, start: u64, end: u64) -> Self {
        Self {
            url: url.into(),
            start,
            end,
        }
    }

    /// 期望字节数（闭区间长度）。
    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start) + 1
    }

    /// 闭区间至少含 1 字节，恒非空。
    pub fn is_empty(&self) -> bool {
        false
    }
}

/// Range 响应的**元数据 + 可选响应体**。
///
/// 只有 206 会填充 `body`；200/416 等只保留头（body 为空），由
/// `classify` 判定后丢弃或按容差处理。
#[derive(Debug, Clone)]
pub struct RangeResponse {
    /// HTTP 状态码。
    pub status: u16,
    /// 解析后的 Content-Range（畸形/缺失为 None）。
    pub content_range: Option<ContentRange>,
    /// Content-Length 原值（416 容差的兜底来源）。
    pub content_length: Option<u64>,
    /// 响应体（仅 206 填充）。
    pub body: Vec<u8>,
}

/// 装箱的 Send future（trait object 安全，避免引入 futures crate）。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Range 传输抽象：下载核心唯一需要的外部能力。
pub trait RangeTransport: Send + Sync {
    /// 发起一次块内 Range 请求。
    fn fetch_range<'a>(&'a self, req: &'a RangeRequest) -> BoxFuture<'a, Result<RangeResponse>>;
}

/// 真实 HTTP 传输（reqwest）。
///
/// 通常从 net 层共享 Client 构造（`from_net`），以复用连接池、UA/Referer、
/// cookie jar 与代理配置。
#[derive(Clone)]
pub struct HttpTransport {
    client: reqwest::Client,
}

impl HttpTransport {
    /// 用既有 reqwest Client 构造（测试可指向本地 mock 服务器）。
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }

    /// 从 net 共享 HttpClient 构造：clone 内部 Client（共享连接池与默认头）。
    pub fn from_net(http: &net::HttpClient) -> Self {
        Self {
            client: http.inner().clone(),
        }
    }

    /// 内部 Client 只读访问。
    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }
}

impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransport").finish_non_exhaustive()
    }
}

fn header_u64(
    headers: &reqwest::header::HeaderMap,
    name: reqwest::header::HeaderName,
) -> Option<u64> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

impl RangeTransport for HttpTransport {
    fn fetch_range<'a>(&'a self, req: &'a RangeRequest) -> BoxFuture<'a, Result<RangeResponse>> {
        Box::pin(async move {
            let resp = self
                .client
                .get(&req.url)
                .header(RANGE, format!("bytes={}-{}", req.start, req.end))
                .header(ACCEPT_ENCODING, "identity")
                .send()
                .await
                .map_err(|e| net::from_transport(&e))?;

            let status = resp.status().as_u16();
            let content_length = header_u64(resp.headers(), CONTENT_LENGTH);
            let content_range = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(ContentRange::parse);

            if status == 206 {
                let body = resp
                    .bytes()
                    .await
                    .map_err(|e| net::from_transport(&e))?
                    .to_vec();
                Ok(RangeResponse {
                    status,
                    content_range,
                    content_length,
                    body,
                })
            } else if status == 416 || (200..=299).contains(&status) {
                // 非 206 不读 body：D8④ 要求整轮丢弃，读 GB 级整文件是自找事故。
                Ok(RangeResponse {
                    status,
                    content_range,
                    content_length,
                    body: Vec::new(),
                })
            } else {
                Err(Error::from_http_status(status))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_len_is_closed_range_length() {
        assert_eq!(RangeRequest::new("u", 0, 0).len(), 1);
        assert_eq!(RangeRequest::new("u", 100, 4194303).len(), 4194204);
        // 防御：end<start 不 panic。
        assert_eq!(RangeRequest::new("u", 10, 1).len(), 1);
    }
}
