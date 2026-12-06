//! CDN 探测接缝：FileSpec 里只有易变 URL，下载前先选一条真能下的链接。
//!
//! 生产实现走 net::probe（HEAD 优先 / Range: bytes=0-0 回退 / 滑动窗口），
//! 返回可用链接与文件尺寸（尺寸注入 FileSpec.size，engine 免二次探测）。
//! 测试注入固定探测桩，**不向B站发任何真实请求**。
//!
//! 探测全灭 = ReResolve（链接过期/死节点），由 driver 的重新取流闭环处理。

use std::future::Future;
use std::pin::Pin;

use contract::Result;
use net::{CdnConfig, HttpClient};

/// 装箱异步 Future（trait 对象安全）。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 探测选中的下载目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedUrl {
    /// 可用下载 URL（可能是镜像改写后的）。
    pub url: String,
    /// 文件字节数（> probe_min_size 才可用）。
    pub size: u64,
}

/// CDN 探测策略（生产 = net 真实探测；测试 = 固定桩）。
pub trait ProbeStrategy: Send + Sync {
    /// 从候选 URL 列表选一条可下载链接（顺序即偏好序）。
    fn choose<'a>(&'a self, urls: &'a [String]) -> BoxFuture<'a, Result<ProbedUrl>>;
}

/// 生产探测：共享客户端 + CDN 配置 + 最小尺寸。
pub struct NetProbe {
    client: HttpClient,
    cdn: CdnConfig,
    min_size: u64,
}

impl NetProbe {
    /// 组装探测策略（client 建议为 HttpClient，探测内部只取 probe_client）。
    pub fn new(client: HttpClient, cdn: CdnConfig, min_size: u64) -> Self {
        Self {
            client,
            cdn,
            min_size,
        }
    }
}

impl ProbeStrategy for NetProbe {
    fn choose<'a>(&'a self, urls: &'a [String]) -> BoxFuture<'a, Result<ProbedUrl>> {
        Box::pin(async move {
            // 走客户端内置共享健康表：跨任务/跨重取流共享节点冷却状态。
            let resolved = self
                .client
                .resolve_download_url_shared(urls, &self.cdn, self.min_size)
                .await?;
            Ok(ProbedUrl {
                url: resolved.url,
                size: resolved.file_size,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 固定探测桩：取第一条 URL，尺寸来自构造。
    struct FixedProbe {
        size: u64,
    }

    impl ProbeStrategy for FixedProbe {
        fn choose<'a>(&'a self, urls: &'a [String]) -> BoxFuture<'a, Result<ProbedUrl>> {
            Box::pin(async move {
                let url = urls
                    .first()
                    .cloned()
                    .ok_or_else(|| contract::Error::re_resolve(0, "无候选 URL"))?;
                Ok(ProbedUrl {
                    url,
                    size: self.size,
                })
            })
        }
    }

    #[tokio::test]
    async fn fixed_probe_prefers_first_candidate() {
        let probe = FixedProbe { size: 2048 };
        let urls = vec!["https://a/1".to_owned(), "https://b/2".to_owned()];
        let picked = probe.choose(&urls).await.unwrap();
        assert_eq!(picked.url, "https://a/1");
        assert_eq!(picked.size, 2048);
    }

    #[tokio::test]
    async fn empty_candidates_is_re_resolve() {
        let probe = FixedProbe { size: 2048 };
        let err = probe.choose(&[]).await.unwrap_err();
        assert!(err.is_re_resolve());
    }
}
