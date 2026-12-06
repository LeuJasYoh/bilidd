//! 会话层 HTTP 注入点：trait [`SessionHttp`] + 生产实现 [`NetSessionHttp`]。
//!
//! 为什么再包一层而不是直接用 net::HttpClient：
//!
//! 1. **登录需要看原始响应头**：扫码/刷新成功的凭证在 **Set-Cookie** 里，而 net 的
//!    稳定文本 API 只给 body。本层走 net 的**门禁元数据入口**
//!    `HttpClient::get_with_meta` / `HttpClient::post_form_with_meta`，拿回
//!    status + headers + body（Set-Cookie 原文随体带回；cookie jar 仍由 net 的
//!    共享 jar 自动维护，UA/Referer/代理/超时/cookie 行为不变）。
//!    登录主链路（passport 扫码/nav/correspond）本就不需要 WBI 签名（M0 A1/A5/B2
//!    实测），因此统一用 `GetMetaOptions::unsigned()` **显式不签名**——nav 与 wbi
//!    同落在 api.bilibili.com，不签必须由调用方显式表达，不能依赖 host 门禁；
//!    限速令牌桶 + 四信号熔断门禁照旧生效（不再用 inner() 裸发绕门禁）。
//!    非 2xx 用 `raw_status()` 原样带回（刷新链要看 correspond 404 状态码）；
//!    风控信号（412/gaia/风控 code）是门禁语义，由 net 统一报 ReResolve。
//! 2. **离线可测试**：登录编排只依赖本 trait；单元测试用脚本桩注入响应，
//!    按纪律**绝不发真实 B站请求**。生产实现是唯一碰网络的边缘。
//! 3. cookie 安装/快照抽象出来，让“粘贴登录回放/校验失败回滚”可被桩观察。
//!
//! 状态码不在本层吞掉：reply 原样带 status，由编排层决定（例如 M2 的 correspond
//! 404 需要看状态码重取 path）；[`HttpReply::ensure_success`] 提供统一检查，
//! 其中 HTTP 412 按风控语义归 ReResolve（D7；契约层的默认分类没有特判 412）。

use std::future::Future;
use std::pin::Pin;

use contract::{Error, Result};
use net::{CookieEntry, GetMetaOptions, HttpClient, HttpMeta};

/// 装箱的异步 Future（trait 对象友好的 async 接口）。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 一次 HTTP 响应的会话层视图：状态码 + 文本 + 全部 Set-Cookie 原文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    /// HTTP 状态码。
    pub status: u16,
    /// 响应体文本。
    pub body: String,
    /// Set-Cookie 头原文（可能多条；空值清 cookie 也在其中）。
    pub set_cookies: Vec<String>,
}

impl HttpReply {
    /// 构造（测试桩/诊断用）。
    pub fn new(status: u16, body: impl Into<String>, set_cookies: Vec<String>) -> Self {
        Self {
            status,
            body: body.into(),
            set_cookies,
        }
    }

    /// 2xx 视为成功。
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// 非 2xx → 契约分类错误（412 显式按风控归 ReResolve）。
    pub fn ensure_success(self, context: &str) -> Result<Self> {
        if self.is_success() {
            return Ok(self);
        }
        if self.status == 412 {
            return Err(Error::re_resolve(
                412,
                format!("HTTP 412 风控拦截（{context}）"),
            ));
        }
        let mut error = Error::from_http_status(self.status);
        error.message = format!("HTTP {} ({context})", self.status);
        Err(error)
    }
}

/// 会话层 HTTP 接口（异步、trait 对象可用）。
///
/// 实现必须：请求带上 net 客户端默认头（UA/Referer）与共享 cookie jar；
/// Set-Cookie 既要进 jar（下个请求自动带），也要原样回传给调用方（凭证收割）。
pub trait SessionHttp: Send + Sync {
    /// GET（query 参数由 net 统一编码）。
    fn get<'a>(
        &'a self,
        url: &'a str,
        params: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<HttpReply>>;

    /// POST 表单（`application/x-www-form-urlencoded`；M2 刷新用）。
    fn post_form<'a>(
        &'a self,
        url: &'a str,
        form: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<HttpReply>>;

    /// 把一条凭证 cookie 装进共享 jar（粘贴登录/启动恢复用）。
    fn install_cookie(&self, cookie: &CookieEntry);

    /// 当前“显式安装过”的 cookie 快照（粘贴失败回滚用）。
    fn cookie_snapshot(&self) -> Vec<CookieEntry>;
}

/// 生产实现：包装 net::HttpClient（共享 Client/连接池/cookie jar/默认头）。
#[derive(Clone)]
pub struct NetSessionHttp {
    client: HttpClient,
}

impl NetSessionHttp {
    /// 用现成 net 客户端构造（CLI 负责建客户端并配置签名器/cookie 回放）。
    pub fn new(client: HttpClient) -> Self {
        Self { client }
    }

    /// 只读访问底层 net 客户端（WBI 密钥/探测等复用）。
    pub fn client(&self) -> &HttpClient {
        &self.client
    }
}

/// net 门禁元数据 → 会话层响应视图：状态 + 全部 Set-Cookie 原文 + body
///（reqwest 类型不外泄；两处 HTTP 调用共用这一处映射）。
fn reply_from_meta(meta: HttpMeta) -> HttpReply {
    let set_cookies = meta
        .headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect();
    HttpReply {
        status: meta.status,
        body: meta.body,
        set_cookies,
    }
}

impl SessionHttp for NetSessionHttp {
    fn get<'a>(
        &'a self,
        url: &'a str,
        params: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<HttpReply>> {
        Box::pin(async move {
            let meta = self
                .client
                .get_with_meta(url, params, GetMetaOptions::unsigned().raw_status())
                .await?;
            Ok(reply_from_meta(meta))
        })
    }

    fn post_form<'a>(
        &'a self,
        url: &'a str,
        form: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<HttpReply>> {
        Box::pin(async move {
            let meta = self
                .client
                .post_form_with_meta(url, form, GetMetaOptions::unsigned().raw_status())
                .await?;
            Ok(reply_from_meta(meta))
        })
    }

    fn install_cookie(&self, cookie: &CookieEntry) {
        self.client
            .set_cookie(&cookie.name, &cookie.value, &cookie.domain, &cookie.path);
    }

    fn cookie_snapshot(&self) -> Vec<CookieEntry> {
        self.client.cookie_snapshot()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_status_passes_through() {
        let reply = HttpReply::new(200, "{}", vec![]);
        assert!(reply.is_success());
        assert_eq!(reply.ensure_success("test").unwrap().body, "{}");
    }

    #[test]
    fn server_error_is_retry_block() {
        let err = HttpReply::new(503, "", vec![])
            .ensure_success("nav")
            .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
        assert!(err.message.contains("503"));
    }

    #[test]
    fn forbidden_is_re_resolve() {
        let err = HttpReply::new(403, "", vec![])
            .ensure_success("nav")
            .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
    }

    #[test]
    fn not_found_is_fatal() {
        let err = HttpReply::new(404, "", vec![])
            .ensure_success("correspond")
            .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
    }

    #[test]
    fn http_412_is_risk_re_resolve() {
        let err = HttpReply::new(412, "", vec![])
            .ensure_success("nav")
            .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
        assert!(err.message.contains("风控"));
    }

    #[test]
    fn reply_from_meta_keeps_status_and_set_cookies() {
        use reqwest::header::{HeaderMap, HeaderValue};
        let mut headers = HeaderMap::new();
        headers.append("set-cookie", HeaderValue::from_static("SESSDATA=a; Path=/"));
        headers.append("set-cookie", HeaderValue::from_static("bili_jct=b; Path=/"));
        let reply = reply_from_meta(HttpMeta {
            status: 404,
            headers,
            body: "nope".to_owned(),
        });
        // 状态码不被本层吞掉（刷新链要看 correspond 404）。
        assert_eq!(reply.status, 404);
        assert!(!reply.is_success());
        assert_eq!(reply.body, "nope");
        // 多条 Set-Cookie 原文全部带回（凭证收割）。
        assert_eq!(
            reply.set_cookies,
            vec![
                "SESSDATA=a; Path=/".to_owned(),
                "bili_jct=b; Path=/".to_owned()
            ]
        );
    }
}
