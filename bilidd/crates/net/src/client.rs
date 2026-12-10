//! 共享 HTTP 客户端 —— 一个 reqwest Client（rustls TLS）+ 一个 cookie jar，Clone 共享全部。
//!
//! 设计来源（许可证纪律）：
//! - stanzhai-bilidown network/lib.rs（GPL-3.0）：**只借设计不抄代码**——共享 jar、
//!   宽连接超时/紧读超时、探测客户端与 cookie jar 隔离（CDN 鉴权在 query 参数里，
//!   探测不应污染共享 jar）；
//! - yt-dlp downloader/http.py:43（Unlicense 公有领域）：媒体下载请求
//!   Accept-Encoding: identity——防 CDN 压缩导致 Content-Length 与实际落盘字节不一致。
//!
//! 签名钩子：contract::RequestSigner 是同步 trait（返回需追加的参数），
//! **host 门禁在本层**——只有 host 命中 signed_hosts（默认 api.bilibili.com）
//! 的请求才调用签名器（设计草案 D2：签名策略是显式表，不是隐式行为；
//! stanzhai 只看 host 不看 path 的矛盾此处以显式门禁 + 可配表规避）。
//! WBI 实现见 crate::wbi；密钥未就绪时签名器返回空（fail-open，请求照发）。
//!
//! ## M2：API 限速 + 风控熔断门禁
//!
//! 所有 API 请求（[`HttpClient::get`] / `get_json` / `get_unsigned` / `post*`）
//! 在 send 前过 `api_preflight`：熔断打开 → 立即 ReResolve 快速失败（"风控熔断中，
//! 冷却 Xs"，不耗令牌）；否则先等限速令牌（[`crate::token_bucket`]）。
//! 收到响应后按四信号（HTTP 状态/根 code/v_voucher/gaia 头）记账
//! （[`crate::breaker`]）：命中风控 → 打开冷却；普通成功 → 半开关闭/清零。
//! **媒体/CDN 请求（[`HttpClient::media_builder`] / `range_builder`）不走限速与熔断**。
//! 门禁只对 `api_hosts`（默认 [`DEFAULT_API_HOSTS`]）生效，表可配（D2 显式表纪律）。

use std::sync::{Arc, RwLock};
use std::time::Duration;

use contract::{Error, RequestSigner, Result};
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT_ENCODING, RANGE, REFERER, USER_AGENT};
use reqwest::{Client, Proxy, RequestBuilder, Url};
use serde::{Deserialize, Serialize};

use crate::classify;

/// 默认 UA：完整桌面 Edge 串（与 protocol 测试向量的 UA 一致；可配置）。
pub const DEFAULT_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/147.0.0.0 Safari/537.36 Edg/147.0.0.0";
/// 默认 Referer：B站主站（番剧取流强制要求，设计草案 M1 双通道）。
pub const DEFAULT_REFERER: &str = "https://www.bilibili.com/";
/// 连接超时：TLS 握手计入其中，弱链路需要宽限（借 stanzhai/Python 客户端设计）。
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 读超时：卡死的响应快速失败；大响应按每次读窗口计，仍可完成。
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// 默认签名门禁：只对 api.bilibili.com 签 WBI（任务钉死；可配扩展）。
pub const DEFAULT_SIGNED_HOSTS: [&str; 1] = ["api.bilibili.com"];
/// 默认 API host 门禁：限速器 + 风控熔断只作用于这些 host；
/// 媒体/CDN（*.bilivideo.com / *.hdslb.com 等）绝不被 API 限速拖慢。
/// 显式表而非"猜测域名"——新增 API 域时加表即可（D2 纪律）。
pub const DEFAULT_API_HOSTS: [&str; 3] = [
    "api.bilibili.com",
    "api.bilibili.tv",
    "passport.bilibili.com",
];

/// 一条可持久化回放 cookie（session crate 负责存取，net 只提供快照/回放）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookieEntry {
    pub name: String,
    pub value: String,
    /// 域 cookie 形如 ".bilibili.com"（匹配全部子域）。
    pub domain: String,
    pub path: String,
}

impl CookieEntry {
    pub fn new(name: &str, value: &str, domain: &str, path: &str) -> Self {
        Self {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: domain.to_owned(),
            path: path.to_owned(),
        }
    }
}

/// 代理模式（设计草案三模式）。Wave1 完成配置接线；
/// 代理健康/自动切换策略属 M2。默认 None = 国内直连（D7 风控缓解）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ProxyMode {
    /// 不用代理，且忽略环境变量代理。
    #[default]
    None,
    /// 跟随系统与环境变量代理设置：先看 HTTP(S)_PROXY/ALL_PROXY/NO_PROXY，
    /// 未设置时读 Windows 系统代理（reqwest auto 探测；net 已启用 system-proxy 特性）。
    System,
    /// 手动代理：完整 URL，如 http://user:pass@127.0.0.1:7890。
    /// 支持 http/https/socks4/socks4a/socks5/socks5h（socks 需 reqwest socks 特性，已启用）。
    Manual(String),
}

/// HttpClient 构造选项。
#[derive(Default)]
pub struct ClientOptions {
    /// None → DEFAULT_UA。
    pub user_agent: Option<String>,
    /// None → DEFAULT_REFERER。
    pub referer: Option<String>,
    pub proxy: ProxyMode,
    /// 签名钩子（WBI 见 crate::wbi::WbiSigner）。None = 不签名。
    pub signer: Option<Arc<dyn RequestSigner>>,
    /// 签名 host 门禁表。None → DEFAULT_SIGNED_HOSTS（仅 api.bilibili.com）。
    pub signed_hosts: Option<Vec<String>>,
    /// API host 门禁表（限速 + 熔断范围）。None → DEFAULT_API_HOSTS。
    pub api_hosts: Option<Vec<String>>,
    /// API 限速器注入（None → 默认保守令牌桶：1 req/s + 突发 2）。
    /// 注入 [`crate::guard::NoopRateLimiter`] 可关闭限速（测试/内网）。
    pub rate_limiter: Option<Arc<dyn crate::guard::RateLimiter>>,
    /// 风控熔断器注入（None → 默认四信号熔断器：冷却 60s）。
    /// 注入 [`crate::guard::NoopBreaker`] 可关闭熔断（测试/内网）。
    pub breaker: Option<Arc<dyn crate::guard::CircuitBreaker>>,
    /// CDN host 健康表注入（None → 默认连败 2 次冷却 180s）；Clone 共享。
    pub health: Option<Arc<dyn crate::cdn::HostHealth>>,
    /// 上次运行持久化的 cookie 回放（session crate 供给）。
    pub cookies: Vec<CookieEntry>,
}

impl Clone for ClientOptions {
    fn clone(&self) -> Self {
        Self {
            user_agent: self.user_agent.clone(),
            referer: self.referer.clone(),
            proxy: self.proxy.clone(),
            signer: self.signer.clone(),
            signed_hosts: self.signed_hosts.clone(),
            api_hosts: self.api_hosts.clone(),
            rate_limiter: self.rate_limiter.clone(),
            breaker: self.breaker.clone(),
            health: self.health.clone(),
            cookies: self.cookies.clone(),
        }
    }
}

/// 一次 GET/POST 的响应元数据：状态码 + 响应头 + 响应体文本。
///
/// 会话层（登录凭证收割）需要**原始响应头**（多条 Set-Cookie），而
/// [HttpClient::get] 只回文本；[HttpClient::get_with_meta] /
/// [HttpClient::post_form_with_meta] 是它的门禁等价入口（限速 + 熔断 +
/// 风控信号记账一条不少，可显式不签名、可覆盖 Referer）。
/// 非 2xx 默认按 [crate::classify] 报错（与 get 语义一致）；需要自行看
/// 状态码的调用方用 [GetMetaOptions::raw_status] 原样取回（风控信号仍会报
/// ReResolve —— 那属于门禁，不是状态码分类）。
#[derive(Debug, Clone)]
pub struct HttpMeta {
    /// HTTP 状态码（raw_status 下非 2xx 也原样给出）。
    pub status: u16,
    /// 响应头（Set-Cookie 原文在此）。
    pub headers: HeaderMap,
    /// 响应体文本。
    pub body: String,
}

impl HttpMeta {
    /// 2xx 视为成功。
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// [HttpClient::get_with_meta] / [HttpClient::post_form_with_meta] 的请求选项。
///
/// 默认（[Self::signed]）= 走签名门禁 + 非 2xx 报错，与 HttpClient::get 等价。
/// 两个 D2 特例用 builder 方法显式表达，调用方**不再需要碰 inner()**：
/// - [Self::unsigned]：显式不签名。pgc/review/登录链与 wbi 同在
///   api.bilibili.com，不能靠 host 门禁区分，必须由调用方选择；
/// - [Self::raw_status]：非风控的非 2xx 原样返回（会话层要看 404 等状态码自行决策）；
/// - [Self::with_referer]：覆盖构造期默认 Referer（番剧取流实测必须）。
#[derive(Debug, Clone, Copy)]
pub struct GetMetaOptions<'a> {
    signed: bool,
    referer: Option<&'a str>,
    raw_status: bool,
}

impl<'a> GetMetaOptions<'a> {
    /// 签名 + 非 2xx 报错（与 HttpClient::get 语义一致）。
    pub const fn signed() -> Self {
        Self {
            signed: true,
            referer: None,
            raw_status: false,
        }
    }

    /// 显式不签名（pgc/review/登录链）；其余门禁（限速/熔断/风控记账）照旧。
    pub const fn unsigned() -> Self {
        Self {
            signed: false,
            referer: None,
            raw_status: false,
        }
    }

    /// 覆盖默认 Referer（只影响本请求）。
    pub const fn with_referer(mut self, referer: &'a str) -> Self {
        self.referer = Some(referer);
        self
    }

    /// 非风控的非 2xx 原样返回（会话层自己看状态码）；2xx 语义不变。
    pub const fn raw_status(mut self) -> Self {
        self.raw_status = true;
        self
    }
}

impl Default for GetMetaOptions<'_> {
    fn default() -> Self {
        Self::signed()
    }
}

/// 共享异步 HTTP 客户端。Clone 共享同一 Client 连接池与同一 cookie jar。
#[derive(Clone)]
pub struct HttpClient {
    client: Client,
    /// 不跟随重定向的客户端（短链 HEAD 取 Location 用；resolver 接缝）。
    no_redirect: Client,
    jar: Arc<Jar>,
    /// 可持久化 cookie 集（Set-Cookie 收割的响应 cookie 不在此列，只进 jar）。
    cookies: Arc<RwLock<Vec<CookieEntry>>>,
    signer: Option<Arc<dyn RequestSigner>>,
    signed_hosts: Arc<Vec<String>>,
    /// API host 门禁（限速 + 熔断范围）。
    api_hosts: Arc<Vec<String>>,
    /// API 限速器（Arc 共享；默认保守令牌桶）。
    rate_limiter: Arc<dyn crate::guard::RateLimiter>,
    /// 风控熔断器（Arc 共享；默认四信号熔断器）。
    breaker: Arc<dyn crate::guard::CircuitBreaker>,
    /// CDN host 健康表（Arc 共享；默认连败 2 次冷却 180s）。
    health: Arc<dyn crate::cdn::HostHealth>,
    /// 构造期默认头快照（UA+Referer）。reqwest 在 send 时才把 client 级默认头
    /// 合并进请求，build() 接缝看不到——此快照供离线测试与诊断 introspection。
    default_headers: HeaderMap,
    options: ClientOptions,
}

impl std::fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpClient")
            .field("signer", &self.signer.is_some())
            .field("signed_hosts", &self.signed_hosts)
            .field("api_hosts", &self.api_hosts)
            .field("breaker_state", &self.breaker.state())
            .field(
                "cookies",
                &self.cookies.read().map(|c| c.len()).unwrap_or(0),
            )
            .finish_non_exhaustive()
    }
}

/// host 门禁核心（纯函数）：URL 的 host **精确**命中表（大小写不敏感）。
/// 只看 host 不看 path（path 级策略由调用方显式选择，D2 表纪律）；
/// 后缀伪装（`api.bilibili.com.evil.com`）不命中。
fn host_matches(url: &str, hosts: &[String]) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    hosts.iter().any(|h| host.eq_ignore_ascii_case(h))
}

/// 签名 host 门禁（纯函数）：host 命中签名表才签 WBI。
pub fn host_is_signed(url: &str, signed_hosts: &[String]) -> bool {
    host_matches(url, signed_hosts)
}

/// API host 门禁（纯函数）：host 命中该表才受限速器 + 风控熔断约束。
pub fn host_is_api(url: &str, api_hosts: &[String]) -> bool {
    host_matches(url, api_hosts)
}

/// Referer 覆盖头的构造：非法值属于配置问题 → Fatal（不是传输抖动）。
fn referer_header(referer: &str) -> Result<HeaderValue> {
    HeaderValue::from_str(referer).map_err(|e| Error::fatal(0, format!("Referer 非法: {e}")))
}

fn apply_proxy(
    builder: reqwest::ClientBuilder,
    mode: &ProxyMode,
) -> Result<reqwest::ClientBuilder> {
    match mode {
        ProxyMode::None => Ok(builder.no_proxy()),
        ProxyMode::System => Ok(builder),
        ProxyMode::Manual(url) => {
            let proxy =
                Proxy::all(url).map_err(|e| Error::fatal(0, format!("代理配置非法 {url}: {e}")))?;
            Ok(builder.proxy(proxy))
        }
    }
}

impl HttpClient {
    /// 按选项构建：rustls TLS、共享 cookie jar、UA/Referer、代理、超时。
    /// 构建失败是配置问题 → Fatal（不是传输抖动）。
    pub fn new(options: ClientOptions) -> Result<Self> {
        let ua = options
            .user_agent
            .clone()
            .unwrap_or_else(|| DEFAULT_UA.to_owned());
        let referer = options
            .referer
            .clone()
            .unwrap_or_else(|| DEFAULT_REFERER.to_owned());
        let ua_value =
            HeaderValue::from_str(&ua).map_err(|e| Error::fatal(0, format!("UA 非法: {e}")))?;
        let mut headers = HeaderMap::new();
        headers.insert(
            REFERER,
            HeaderValue::from_str(&referer)
                .map_err(|e| Error::fatal(0, format!("Referer 非法: {e}")))?,
        );
        headers.insert(USER_AGENT, ua_value.clone());
        let mut builder = Client::builder()
            .user_agent(ua_value.clone())
            .default_headers(headers.clone())
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(10));
        builder = apply_proxy(builder, &options.proxy)?;
        let jar = Arc::new(Jar::default());
        builder = builder.cookie_provider(jar.clone());
        let client = builder
            .build()
            .map_err(|e| Error::fatal(0, format!("HTTP 客户端构建失败: {e}")))?;
        // 短链展开专用：不跟随重定向（b23.tv HEAD 读 Location 的纪律）。
        let no_redirect_builder = Client::builder()
            .user_agent(ua_value.clone())
            .default_headers(headers.clone())
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        let no_redirect = apply_proxy(no_redirect_builder, &options.proxy)?
            .build()
            .map_err(|e| Error::fatal(0, format!("HTTP 客户端构建失败: {e}")))?;
        let signed_hosts = Arc::new(options.signed_hosts.clone().unwrap_or_else(|| {
            DEFAULT_SIGNED_HOSTS
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        }));
        let api_hosts = Arc::new(
            options
                .api_hosts
                .clone()
                .unwrap_or_else(|| DEFAULT_API_HOSTS.iter().map(|s| (*s).to_owned()).collect()),
        );
        // M2 默认实现：保守限速（1 req/s + 突发 2）+ 四信号熔断（冷却 60s）；
        // 注入方可在 ClientOptions 覆盖（测试用 Noop / 手动时钟实现）。
        let rate_limiter: Arc<dyn crate::guard::RateLimiter> = match options.rate_limiter.clone() {
            Some(limiter) => limiter,
            None => Arc::new(crate::token_bucket::TokenBucketLimiter::new()),
        };
        let breaker: Arc<dyn crate::guard::CircuitBreaker> = match options.breaker.clone() {
            Some(breaker) => breaker,
            None => Arc::new(crate::breaker::RiskBreaker::new()),
        };
        let health: Arc<dyn crate::cdn::HostHealth> = match options.health.clone() {
            Some(health) => health,
            None => Arc::new(crate::cdn::HostHealthTable::new()),
        };
        let me = Self {
            client,
            no_redirect,
            jar,
            cookies: Arc::new(RwLock::new(Vec::new())),
            signer: options.signer.clone(),
            signed_hosts,
            api_hosts,
            rate_limiter,
            breaker,
            health,
            default_headers: headers,
            options,
        };
        for c in &me.options.cookies {
            me.install_cookie(c);
        }
        Ok(me)
    }

    /// 探测专用客户端（借 stanzhai probe 设计）：无 cookie jar、无签名、
    /// 紧超时（整体 5s）、空闲连接池放大。探测不污染共享 jar，
    /// 死节点快速失败——下一个候选比重试更便宜。
    pub fn probe_client(&self) -> Result<Client> {
        let ua = self
            .options
            .user_agent
            .clone()
            .unwrap_or_else(|| DEFAULT_UA.to_owned());
        let mut builder = Client::builder()
            .user_agent(
                HeaderValue::from_str(&ua).map_err(|e| Error::fatal(0, format!("UA 非法: {e}")))?,
            )
            // 探测同样需要 Referer：B站 CDN 防盗链校验 Referer，缺了直接 403，
            // 会让所有候选"探测失败"（端到端实测踩到）。jar 仍隔离，不污染。
            .default_headers(self.default_headers.clone())
            .timeout(crate::probe::PROBE_TIMEOUT)
            .connect_timeout(crate::probe::PROBE_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(10))
            .pool_max_idle_per_host(16);
        builder = apply_proxy(builder, &self.options.proxy)?;
        builder
            .build()
            .map_err(|e| Error::fatal(0, format!("探测客户端构建失败: {e}")))
    }

    /// 签名门禁 + 参数追加：host 命中才调 signer.sign，返回值按契约**追加**。
    fn signed_params(&self, url: &str, params: &[(String, String)]) -> Vec<(String, String)> {
        let mut all = params.to_vec();
        if let Some(signer) = &self.signer {
            if host_is_signed(url, &self.signed_hosts) {
                all.extend(signer.sign(params));
            }
        }
        all
    }

    // ---------- M2：API 限速 + 风控熔断门禁 ----------

    /// 是否 API 请求（限速/熔断门禁生效）。媒体/CDN 请求返回 false。
    fn is_api_request(&self, url: &str) -> bool {
        host_is_api(url, &self.api_hosts)
    }

    /// 熔断打开时的人话错误：ReResolve（回解析阶段降温，绝不原地重试）。
    fn breaker_error(&self) -> Error {
        match self.breaker.cooldown_remaining() {
            Some(remaining) => {
                let secs = (remaining.as_secs_f64().ceil() as u64).max(1);
                Error::re_resolve(
                    0,
                    format!("风控熔断中，冷却 {secs}s（暂停 API 请求，避免 IP 被越打越死）"),
                )
            }
            None => Error::re_resolve(0, "风控熔断中，请稍后重试"),
        }
    }

    /// API 请求前置门禁：熔断打开 → 立即失败（不浪费限速令牌）；否则等令牌。
    ///
    /// 非 API host（媒体/CDN）直接放行——下载限速属于 engine 的下载令牌桶。
    async fn api_preflight(&self, url: &str) -> Result<()> {
        if !self.is_api_request(url) {
            return Ok(());
        }
        if !self.breaker.allow_request() {
            return Err(self.breaker_error());
        }
        self.rate_limiter.acquire().await;
        Ok(())
    }

    /// 传输/读体失败记账：半开探测失败 → 重新冷却；Closed 下普通失败不熔断。
    fn note_transport_failure(&self, url: &str) {
        if self.is_api_request(url) {
            self.breaker.record_failure();
        }
    }

    /// 风控信号命中的人话错误（调用前须已 record_risk，冷却计时才准）。
    fn risk_error(&self, status: u16, url: &str) -> Error {
        let tail = self
            .breaker
            .cooldown_remaining()
            .map(|remaining| (remaining.as_secs_f64().ceil() as u64).max(1))
            .map(|secs| format!("，已熔断冷却 {secs}s"))
            .unwrap_or_default();
        Error::re_resolve(
            i64::from(status),
            format!("B站风控信号命中（HTTP {status}，{url}）{tail}"),
        )
    }

    /// 读 API 响应元数据：状态/响应头 → 可选风控检测 + 熔断记账。
    ///
    /// 非 API host 走原始语义（只查状态码，不做风控检测）——保持 M1 行为。
    /// fail_on_status=true 时非 2xx 用 classify::status_error 报错（与 check_status
    /// 完全同一分类）；false 时（raw_status）只把状态原样带回，风控信号仍报 ReResolve。
    async fn read_api_meta(
        &self,
        url: &str,
        resp: reqwest::Response,
        fail_on_status: bool,
    ) -> Result<HttpMeta> {
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        if !self.is_api_request(url) {
            if fail_on_status && !resp.status().is_success() {
                return Err(classify::status_error(status, url));
            }
            let body = resp
                .text()
                .await
                .map_err(|e| classify::from_transport(&e))?;
            return Ok(HttpMeta {
                status,
                headers,
                body,
            });
        }
        // 第一层：状态 + 响应头（412 / gaia 头无需读体即可判定）。
        let head_signals = classify::RiskSignals::from_response(status, &headers, None);
        if head_signals.is_risk_control() {
            self.breaker.record_risk(&head_signals);
            return Err(self.risk_error(status, url));
        }
        if !resp.status().is_success() {
            self.breaker.record_failure();
            if fail_on_status {
                return Err(classify::status_error(status, url));
            }
            let body = resp
                .text()
                .await
                .map_err(|e| classify::from_transport(&e))?;
            return Ok(HttpMeta {
                status,
                headers,
                body,
            });
        }
        let body = match resp.text().await {
            Ok(body) => body,
            Err(e) => {
                self.breaker.record_failure();
                return Err(classify::from_transport(&e));
            }
        };
        // 第二层：JSON 体（根 code 风控族 / code=0 但 data.v_voucher 的隐性风控）。
        let body_signals = classify::RiskSignals::from_response(status, &headers, Some(&body));
        if body_signals.is_risk_control() {
            self.breaker.record_risk(&body_signals);
            return Err(self.risk_error(status, url));
        }
        self.breaker.record_success();
        Ok(HttpMeta {
            status,
            headers,
            body,
        })
    }

    /// 读 API 文本响应（get/get_bytes 之外的文本入口）：门禁记账后只回体。
    async fn read_api_text(&self, url: &str, resp: reqwest::Response) -> Result<String> {
        Ok(self.read_api_meta(url, resp, true).await?.body)
    }

    /// 读 API 原始字节响应（protobuf 等）：状态/头必检，体只在可 UTF-8 时做 JSON 风控检测。
    async fn read_api_bytes(&self, url: &str, resp: reqwest::Response) -> Result<Vec<u8>> {
        if !self.is_api_request(url) {
            let resp = classify::check_status(resp, url).await?;
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| classify::from_transport(&e))?;
            return Ok(bytes.to_vec());
        }
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let head_signals = classify::RiskSignals::from_response(status, &headers, None);
        if head_signals.is_risk_control() {
            self.breaker.record_risk(&head_signals);
            return Err(self.risk_error(status, url));
        }
        if !resp.status().is_success() {
            self.breaker.record_failure();
            return Err(classify::status_error(status, url));
        }
        let bytes = match resp.bytes().await {
            Ok(bytes) => bytes,
            Err(e) => {
                self.breaker.record_failure();
                return Err(classify::from_transport(&e));
            }
        };
        if let Ok(text) = std::str::from_utf8(&bytes) {
            let body_signals = classify::RiskSignals::from_response(status, &headers, Some(text));
            if body_signals.is_risk_control() {
                self.breaker.record_risk(&body_signals);
                return Err(self.risk_error(status, url));
            }
        }
        self.breaker.record_success();
        Ok(bytes.to_vec())
    }

    /// API GET 请求构造器（已签名、未发送）——离线测试接缝：
    /// build() 只构造不联网，可检查最终 URL/头。
    pub fn get_builder(&self, url: &str, params: &[(String, String)]) -> RequestBuilder {
        let all = self.signed_params(url, params);
        let mut req = self.client.get(url);
        if !all.is_empty() {
            req = req.query(&all);
        }
        req
    }

    /// 媒体下载请求构造器：Accept-Encoding: identity（yt-dlp http.py:43，Unlicense）。
    /// 不签名、不追加参数——CDN 鉴权在 URL query 里，签名反而坏事。
    pub fn media_builder(&self, url: &str) -> RequestBuilder {
        self.client.get(url).header(ACCEPT_ENCODING, "identity")
    }

    /// Range 块请求构造器（engine 分块下载用）：identity + bytes=start-end。
    pub fn range_builder(&self, url: &str, start: u64, end: u64) -> RequestBuilder {
        self.media_builder(url)
            .header(RANGE, format!("bytes={start}-{end}"))
    }

    /// 短链展开：HEAD 不跟随重定向，返回 Location（3xx 是预期，不报错）。
    ///
    /// resolver 接缝——短链直链判定依赖"拿到 3xx 的 Location 但不跟随"，
    /// 与主客户端（跟随 10 跳）语义相反，故用独立 no-redirect 客户端。
    pub async fn head_location(&self, url: &str) -> Result<Option<String>> {
        let resp = self
            .no_redirect
            .head(url)
            .send()
            .await
            .map_err(|e| classify::from_transport(&e))?;
        let status = resp.status();
        if status.is_redirection() {
            return Ok(resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_owned()));
        }
        if status.is_success() {
            return Ok(None);
        }
        Err(contract::Error::from_http_status(status.as_u16()))
    }

    /// 显式不签名的 API GET 构造器（pgc/review/passport/nav 等"D2 不签"端点）。
    ///
    /// net 的签名门禁只看 host（api.bilibili.com），pgc 与 wbi 同 host，
    /// 因此"不签"必须由调用方显式选择本构造器而非依赖门禁。
    pub fn unsigned_builder(&self, url: &str, params: &[(String, String)]) -> RequestBuilder {
        let mut req = self.client.get(url);
        if !params.is_empty() {
            req = req.query(params);
        }
        req
    }

    /// GET → 响应元数据（status + headers + body），经完整 API 门禁：
    /// 熔断/限速前置、四信号风控记账、可签名或**显式不签名**、Referer 覆盖。
    ///
    /// 这是 resolver 的 pgc 路径与会话层凭证收割的统一收口——调用方不再碰
    /// inner()。错误分类与 get 一致：传输错误 from_transport；fail-on-status
    /// （默认）时非 2xx 走 classify::status_error；风控命中 ReResolve。
    pub async fn get_with_meta(
        &self,
        url: &str,
        params: &[(String, String)],
        options: GetMetaOptions<'_>,
    ) -> Result<HttpMeta> {
        self.api_preflight(url).await?;
        let mut req = if options.signed {
            self.get_builder(url, params)
        } else {
            self.unsigned_builder(url, params)
        };
        if let Some(referer) = options.referer {
            req = req.header(REFERER, referer_header(referer)?);
        }
        let resp = match req.send().await {
            Ok(resp) => resp,
            Err(e) => {
                self.note_transport_failure(url);
                return Err(classify::from_transport(&e));
            }
        };
        self.read_api_meta(url, resp, !options.raw_status).await
    }

    /// 不签名 GET → 文本（错误按 contract 三分类；API host 受限速/熔断门禁）。
    pub async fn get_unsigned(&self, url: &str, params: &[(String, String)]) -> Result<String> {
        Ok(self
            .get_with_meta(url, params, GetMetaOptions::unsigned())
            .await?
            .body)
    }

    /// 不签名 GET → JSON。
    pub async fn get_json_unsigned<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        params: &[(String, String)],
    ) -> Result<T> {
        let body = self.get_unsigned(url, params).await?;
        serde_json::from_str(&body).map_err(|e| Error::fatal(0, format!("响应 JSON 解析失败: {e}")))
    }

    /// 从可持久化快照移除 cookie（粘贴失败回滚用）。
    ///
    /// 注意：reqwest 的 Jar 无删除 API，jar 内条目在进程退出前仍在；回滚语义
    /// 只保证"快照不再包含它、不会被持久化"，内存残留无实际影响（同名 cookie
    /// 会被后续 set_cookie 覆盖）。
    pub fn remove_cookie(&self, name: &str, domain: &str) {
        let mut cookies = self.cookies.write().unwrap_or_else(|p| p.into_inner());
        cookies.retain(|c| !(c.name == name && c.domain == domain));
    }

    /// 签名 GET → 文本。非 2xx 按 contract 三分类报错；API host 受限速/熔断门禁，
    /// 四信号风控响应返回 ReResolve（绝不傻重试）。
    pub async fn get(&self, url: &str, params: &[(String, String)]) -> Result<String> {
        Ok(self
            .get_with_meta(url, params, GetMetaOptions::signed())
            .await?
            .body)
    }

    /// 签名 GET → JSON。解码失败按 RetryBlock（畸形响应可能是风控页/传输截断，
    /// 原地重试一次比直接失败合理；持续畸形由上层配额兜底）。
    pub async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        params: &[(String, String)],
    ) -> Result<T> {
        let text = self.get(url, params).await?;
        serde_json::from_str(&text)
            .map_err(|e| Error::retry_block(0, format!("JSON 解码失败: {e}")))
    }

    /// 签名 GET → 原始字节（protobuf 等非 UTF-8 载荷；API host 受限速/熔断门禁）。
    pub async fn get_bytes(&self, url: &str, params: &[(String, String)]) -> Result<Vec<u8>> {
        self.api_preflight(url).await?;
        let resp = match self.get_builder(url, params).send().await {
            Ok(resp) => resp,
            Err(e) => {
                self.note_transport_failure(url);
                return Err(classify::from_transport(&e));
            }
        };
        self.read_api_bytes(url, resp).await
    }

    /// POST 表单 → 响应元数据（登录/刷新链路：要原始 Set-Cookie 响应头）。
    ///
    /// 与 [HttpClient::get_with_meta] 同一套门禁（限速 + 熔断 + 风控记账）。
    /// signed 时把签名参数追加进 query（登录链实际用法是显式 unsigned：
    /// passport 登录 API 不需要 WBI）。
    pub async fn post_form_with_meta(
        &self,
        url: &str,
        form: &[(String, String)],
        options: GetMetaOptions<'_>,
    ) -> Result<HttpMeta> {
        self.api_preflight(url).await?;
        let mut req = self.client.post(url).form(form);
        if options.signed {
            let all = self.signed_params(url, &[]);
            if !all.is_empty() {
                req = req.query(&all);
            }
        }
        if let Some(referer) = options.referer {
            req = req.header(REFERER, referer_header(referer)?);
        }
        let resp = match req.send().await {
            Ok(resp) => resp,
            Err(e) => {
                self.note_transport_failure(url);
                return Err(classify::from_transport(&e));
            }
        };
        self.read_api_meta(url, resp, !options.raw_status).await
    }

    /// 签名 POST（JSON 体）→ 文本（API host 受限速/熔断门禁）。
    pub async fn post_json_body(
        &self,
        url: &str,
        params: &[(String, String)],
        json: &impl serde::Serialize,
    ) -> Result<String> {
        self.api_preflight(url).await?;
        let all = self.signed_params(url, params);
        let mut req = self.client.post(url).json(json);
        if !all.is_empty() {
            req = req.query(&all);
        }
        let resp = match req.send().await {
            Ok(resp) => resp,
            Err(e) => {
                self.note_transport_failure(url);
                return Err(classify::from_transport(&e));
            }
        };
        self.read_api_text(url, resp).await
    }

    /// 签名 POST（JSON 体）→ JSON。
    pub async fn post_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        params: &[(String, String)],
        json: &impl serde::Serialize,
    ) -> Result<T> {
        let text = self.post_json_body(url, params, json).await?;
        serde_json::from_str(&text)
            .map_err(|e| Error::retry_block(0, format!("JSON 解码失败: {e}")))
    }

    /// 安装 cookie 到共享 jar + 可持久化集（登录/匿名领取写入，
    /// 域 cookie ".bilibili.com" 匹配全部子域）。同名同域替换。
    pub fn set_cookie(&self, name: &str, value: &str, domain: &str, path: &str) {
        self.install_cookie(&CookieEntry::new(name, value, domain, path));
    }

    fn install_cookie(&self, cookie: &CookieEntry) {
        // Domain 属性使其成为域 cookie（匹配子域）；URL 决定 store 接受的作用域。
        let host = cookie.domain.trim_start_matches('.');
        let Ok(url) = Url::parse(&format!("https://{host}/")) else {
            return;
        };
        let header = format!(
            "{}={}; Domain={}; Path={}",
            cookie.name, cookie.value, cookie.domain, cookie.path
        );
        self.jar.add_cookie_str(&header, &url);
        let mut cookies = self.cookies.write().unwrap_or_else(|p| p.into_inner());
        cookies.retain(|c| !(c.name == cookie.name && c.domain == cookie.domain));
        cookies.push(cookie.clone());
    }

    /// 可持久化 cookie 快照（session crate 落盘用；响应 Set-Cookie 不在此列）。
    pub fn cookie_snapshot(&self) -> Vec<CookieEntry> {
        self.cookies
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 活 jar 对 url 的 Cookie 请求头视图（k=v; k2=v2）——
    /// 观察响应 Set-Cookie 收割结果的唯一公开窗口。
    pub fn jar_cookie_header(&self, url: &str) -> String {
        Url::parse(url)
            .ok()
            .and_then(|u| self.jar.cookies(&u))
            .and_then(|v| v.to_str().ok().map(str::to_owned))
            .unwrap_or_default()
    }

    /// 内部 reqwest Client 只读访问（**仅** engine 的流式/Range 下载与历史测试用）。
    ///
    /// API 请求一律走门禁入口（get/get_json/get_with_meta/get_unsigned/post*）：
    /// 直发会绕过限速令牌桶、四信号熔断与签名门禁。resolver/session 已收口，
    /// 不要再新增生产调用点。
    pub fn inner(&self) -> &Client {
        &self.client
    }

    /// 构造期默认头快照（UA+Referer；send 时由 reqwest 合并进每个请求）。
    pub fn default_headers(&self) -> HeaderMap {
        self.default_headers.clone()
    }

    /// CDN 探测选路（便捷入口）：probe_client + cdn 候选 + 滑动窗口探测。
    pub async fn resolve_download_url(
        &self,
        urls: &[String],
        config: &crate::cdn::CdnConfig,
        min_size: u64,
        health: &dyn crate::cdn::HostHealth,
    ) -> Result<crate::probe::ResolvedUrl> {
        let client = self.probe_client()?;
        crate::probe::resolve_download_url(&client, urls, config, min_size, health).await
    }

    /// 用客户端**内置共享健康表**探测选路（D9：跨任务/跨 resolve 共享冷却状态，
    /// 批量任务不会各自重新发现同一个死节点）。
    ///
    /// driver 的 NetProbe 应优先走本入口；显式传表的 [`Self::resolve_download_url`]
    /// 保留给测试/特殊调用方（M1 API 兼容）。
    pub async fn resolve_download_url_shared(
        &self,
        urls: &[String],
        config: &crate::cdn::CdnConfig,
        min_size: u64,
    ) -> Result<crate::probe::ResolvedUrl> {
        let health = self.health();
        self.resolve_download_url(urls, config, min_size, &*health)
            .await
    }

    /// 内置共享 host 健康表（Clone 共享；可交给 probe/sweep 或诊断）。
    pub fn health(&self) -> Arc<dyn crate::cdn::HostHealth> {
        self.health.clone()
    }

    /// 内置风控熔断器（Clone 共享；诊断/状态查询用）。
    pub fn breaker(&self) -> Arc<dyn crate::guard::CircuitBreaker> {
        self.breaker.clone()
    }

    /// 内置 API 限速器（Clone 共享；诊断用）。
    pub fn rate_limiter(&self) -> Arc<dyn crate::guard::RateLimiter> {
        self.rate_limiter.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wbi::{WbiKeyStore, WbiSigner};

    /// protocol 第二向量（enc_wbi_second_vector）的密钥：a×32 / b×32。
    fn img_a() -> String {
        "a".repeat(32)
    }
    fn sub_b() -> String {
        "b".repeat(32)
    }

    fn signed_client() -> HttpClient {
        let signer =
            WbiSigner::with_clock(WbiKeyStore::with_keys(&img_a(), &sub_b()), || 1_700_000_000);
        HttpClient::new(ClientOptions {
            signer: Some(Arc::new(signer)),
            ..Default::default()
        })
        .unwrap()
    }

    // ---------- host 门禁（纯函数） ----------

    #[test]
    fn host_gate_exact_and_case_insensitive() {
        let gate: Vec<String> = DEFAULT_SIGNED_HOSTS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert!(host_is_signed(
            "https://api.bilibili.com/x/player/wbi/playurl",
            &gate
        ));
        assert!(host_is_signed(
            "https://API.BILIBILI.COM/x/web-interface/nav",
            &gate
        ));
        // 非门禁 host 不签（passport/主站/CDN）。
        assert!(!host_is_signed(
            "https://passport.bilibili.com/x/login",
            &gate
        ));
        assert!(!host_is_signed("https://www.bilibili.com/", &gate));
        assert!(!host_is_signed(
            "https://upos-sz-mirrorhw.bilivideo.com/v.m4s",
            &gate
        ));
        // 后缀伪装不命中（精确 host 匹配，不是 contains）。
        assert!(!host_is_signed(
            "https://api.bilibili.com.evil.com/x",
            &gate
        ));
        assert!(!host_is_signed("https://notapi.bilibili.com/x", &gate));
        // 非法 URL / 无 host 不签。
        assert!(!host_is_signed("::bad::", &gate));
        assert!(!host_is_signed("mailto:a@b.com", &gate));
    }

    // ---------- 默认头与 UA/Referer 可配 ----------

    #[test]
    fn default_headers_ua_and_referer() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        // client 级默认头在 send 时合并；构造期快照可离线断言。
        let h = client.default_headers();
        assert_eq!(h.get(USER_AGENT).unwrap(), DEFAULT_UA);
        assert_eq!(h.get(REFERER).unwrap(), DEFAULT_REFERER);
    }

    #[test]
    fn custom_ua_and_referer() {
        let client = HttpClient::new(ClientOptions {
            user_agent: Some("TestUA/1.0".to_owned()),
            referer: Some("https://www.bilibili.com/video/BV1xx".to_owned()),
            ..Default::default()
        })
        .unwrap();
        let h = client.default_headers();
        assert_eq!(h.get(USER_AGENT).unwrap(), "TestUA/1.0");
        assert_eq!(
            h.get(REFERER).unwrap(),
            "https://www.bilibili.com/video/BV1xx"
        );
    }

    // ---------- 媒体请求 identity（yt-dlp http.py:43） ----------

    #[test]
    fn media_requests_force_identity_encoding() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let req = client
            .media_builder("https://upos.example.com/v.m4s?upsig=abc")
            .build()
            .unwrap();
        assert_eq!(req.headers().get(ACCEPT_ENCODING).unwrap(), "identity");
        // API 请求不强制 identity（允许正常协商）。
        let api = client
            .get_builder("https://api.bilibili.com/x", &[])
            .build()
            .unwrap();
        assert!(api.headers().get(ACCEPT_ENCODING).is_none());
    }

    #[test]
    fn range_builder_sets_range_and_identity() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let req = client
            .range_builder("https://upos.example.com/v.m4s", 0, 4_194_303)
            .build()
            .unwrap();
        assert_eq!(req.headers().get(RANGE).unwrap(), "bytes=0-4194303");
        assert_eq!(req.headers().get(ACCEPT_ENCODING).unwrap(), "identity");
    }

    // ---------- 签名门禁端到端（构造器接缝，不联网） ----------

    #[test]
    fn signer_applies_only_on_gated_host() {
        let client = signed_client();
        let params = vec![
            ("bvid".to_owned(), "BV1xx411c7mD".to_owned()),
            ("cid".to_owned(), "456".to_owned()),
        ];
        // 门禁 host：追加 wts/w_rid，且 w_rid 与 protocol 参考向量一致。
        let req = client
            .get_builder("https://api.bilibili.com/x/player/wbi/playurl", &params)
            .build()
            .unwrap();
        let query = req.url().query().unwrap();
        assert!(query.contains("bvid=BV1xx411c7mD"));
        assert!(query.contains("cid=456"));
        assert!(query.contains("wts=1700000000"));
        assert!(query.contains("w_rid=e920af68b8bd1253325ff8264c67c94a"));
        // 非门禁 host：原样参数，无签名。
        let req2 = client
            .get_builder("https://passport.bilibili.com/x/login", &params)
            .build()
            .unwrap();
        let q2 = req2.url().query().unwrap();
        assert!(!q2.contains("w_rid"));
        assert!(!q2.contains("wts"));
    }

    #[test]
    fn unsigned_client_never_signs() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let req = client
            .get_builder(
                "https://api.bilibili.com/x/player/wbi/playurl",
                &[("bvid".to_owned(), "BV1xx".to_owned())],
            )
            .build()
            .unwrap();
        assert!(!req.url().query().unwrap().contains("w_rid"));
    }

    #[test]
    fn custom_signed_hosts_gate() {
        let signer =
            WbiSigner::with_clock(WbiKeyStore::with_keys(&img_a(), &sub_b()), || 1_700_000_000);
        let client = HttpClient::new(ClientOptions {
            signer: Some(Arc::new(signer)),
            signed_hosts: Some(vec!["api.example.com".to_owned()]),
            ..Default::default()
        })
        .unwrap();
        let params = vec![
            ("bvid".to_owned(), "BV1xx411c7mD".to_owned()),
            ("cid".to_owned(), "456".to_owned()),
        ];
        let req = client
            .get_builder("https://api.example.com/x", &params)
            .build()
            .unwrap();
        assert!(req.url().query().unwrap().contains("w_rid"));
        let req2 = client
            .get_builder("https://api.bilibili.com/x", &params)
            .build()
            .unwrap();
        assert!(!req2.url().query().unwrap().contains("w_rid"));
    }

    // ---------- cookie jar（离线：add_cookie_str/cookies 不联网） ----------

    #[test]
    fn domain_cookie_matches_subdomains_and_snapshot() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        client.set_cookie("SESSDATA", "abc123", ".bilibili.com", "/");
        // 域 cookie 对全部子域可见。
        assert!(client
            .jar_cookie_header("https://api.bilibili.com/x")
            .contains("SESSDATA=abc123"));
        assert!(client
            .jar_cookie_header("https://passport.bilibili.com/x")
            .contains("SESSDATA=abc123"));
        // 外域不可见。
        assert!(!client
            .jar_cookie_header("https://example.com/")
            .contains("SESSDATA"));
        // 快照供 session 持久化。
        let snap = client.cookie_snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(
            snap[0],
            CookieEntry::new("SESSDATA", "abc123", ".bilibili.com", "/")
        );
    }

    #[test]
    fn clone_shares_jar_and_cookie_set() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let clone = client.clone();
        clone.set_cookie("buvid3", "xyz", ".bilibili.com", "/");
        // Clone 共享同一 jar 与可持久化集。
        assert!(client
            .jar_cookie_header("https://api.bilibili.com/")
            .contains("buvid3=xyz"));
        assert_eq!(client.cookie_snapshot().len(), 1);
    }

    #[test]
    fn same_name_domain_replaces() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        client.set_cookie("SESSDATA", "old", ".bilibili.com", "/");
        client.set_cookie("SESSDATA", "new", ".bilibili.com", "/");
        let snap = client.cookie_snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].value, "new");
        assert!(client
            .jar_cookie_header("https://api.bilibili.com/")
            .contains("SESSDATA=new"));
    }

    #[test]
    fn cookies_from_persistence_replayed() {
        let client = HttpClient::new(ClientOptions {
            cookies: vec![CookieEntry::new(
                "SESSDATA",
                "replayed",
                ".bilibili.com",
                "/",
            )],
            ..Default::default()
        })
        .unwrap();
        assert!(client
            .jar_cookie_header("https://api.bilibili.com/")
            .contains("SESSDATA=replayed"));
        assert_eq!(client.cookie_snapshot().len(), 1);
    }

    // ---------- 构建/探测客户端（离线构建，不发送） ----------

    #[test]
    fn probe_client_builds_without_signer() {
        let client = signed_client();
        let probe = client.probe_client().unwrap();
        // 探测客户端独立构建成功；不共享 jar（构造上无 cookie_provider）。
        let _ = probe;
    }

    #[test]
    fn invalid_manual_proxy_is_fatal_config_error() {
        let e = HttpClient::new(ClientOptions {
            proxy: ProxyMode::Manual("::bad-proxy::".to_owned()),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::Fatal);
    }

    #[tokio::test]
    async fn head_location_goes_through_manual_proxy() {
        // 极简 HTTP 代理：只应答绝对 URI 请求（不转发），回 302 让 head_location 取 Location。
        // 证明 resolver 短链展开走共享客户端的 no-redirect 分支时，--proxy 同样生效。
        let proxy = MockServer::start(
            "HTTP/1.1 302 Found",
            vec![("location", "http://target.example/video".to_owned())],
            "",
        );
        let client = HttpClient::new(ClientOptions {
            proxy: ProxyMode::Manual(format!("http://{}", proxy.addr)),
            ..Default::default()
        })
        .expect("带代理的客户端应能构建");
        let location = client
            .head_location("http://example.invalid/short")
            .await
            .expect("HEAD 经代理应拿到 302");
        assert_eq!(location.as_deref(), Some("http://target.example/video"));
        assert_eq!(proxy.request_count(), 1, "请求应到达代理而不是直连");
    }

    #[tokio::test]
    async fn head_location_direct_mode_does_not_use_proxy() {
        // ProxyMode::None 显式 no_proxy：head_location 直达目标（代理不应收到请求）。
        let target = MockServer::start(
            "HTTP/1.1 302 Found",
            vec![("location", "/video".to_owned())],
            "",
        );
        let proxy = MockServer::start("HTTP/1.1 500 Internal Server Error", vec![], "");
        let client = HttpClient::new(ClientOptions {
            proxy: ProxyMode::None,
            ..Default::default()
        })
        .expect("直连客户端应能构建");
        let location = client
            .head_location(&target.url("/short"))
            .await
            .expect("HEAD 直连应拿到 302");
        assert_eq!(location.as_deref(), Some("/video"));
        assert_eq!(target.request_count(), 1);
        assert_eq!(proxy.request_count(), 0, "直连不应经过代理");
    }

    #[test]
    fn manual_socks_proxy_builds_when_socks_feature_enabled() {
        // CLI --proxy 支持 socks5://（Cargo.toml 为 reqwest 启用了 socks 特性）。
        // 构造期不连接代理，这里只证明 URL 被接受。
        HttpClient::new(ClientOptions {
            proxy: ProxyMode::Manual("socks5://127.0.0.1:1080".to_owned()),
            ..Default::default()
        })
        .expect("socks5 代理应能构建客户端");
        HttpClient::new(ClientOptions {
            proxy: ProxyMode::Manual("http://user:pass@127.0.0.1:7890".to_owned()),
            ..Default::default()
        })
        .expect("http 代理应能构建客户端");
    }

    // ---------- M2：API 门禁（离线，不发任何 B站请求） ----------

    use crate::guard::{BreakerState, CircuitBreaker};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    /// 计数限速器：验证"只有 API host 才 acquire"。
    #[derive(Default)]
    struct CountingLimiter {
        count: AtomicUsize,
    }

    impl CountingLimiter {
        fn count(&self) -> usize {
            self.count.load(Ordering::SeqCst)
        }
    }

    impl crate::guard::RateLimiter for CountingLimiter {
        fn acquire(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            self.count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        }
    }

    fn manual_breaker() -> (
        Arc<crate::breaker::RiskBreaker>,
        Arc<crate::clock::ManualClock>,
    ) {
        let clock = Arc::new(crate::clock::ManualClock::new());
        let breaker = Arc::new(crate::breaker::RiskBreaker::with_clock(
            crate::breaker::BreakerConfig::default(),
            clock.clone(),
        ));
        (breaker, clock)
    }

    fn risk_412() -> crate::classify::RiskSignals {
        crate::classify::RiskSignals {
            http_status: 412,
            ..crate::classify::RiskSignals::default()
        }
    }

    #[test]
    fn api_host_gate_exact_match() {
        let gate: Vec<String> = DEFAULT_API_HOSTS.iter().map(|s| (*s).to_owned()).collect();
        assert!(host_is_api(
            "https://api.bilibili.com/x/player/wbi/playurl",
            &gate
        ));
        assert!(host_is_api("https://API.BILIBILI.COM/x", &gate));
        assert!(host_is_api("https://passport.bilibili.com/x/login", &gate));
        // 媒体/CDN 不是 API host。
        assert!(!host_is_api(
            "https://upos-sz-mirrorhw.bilivideo.com/v.m4s",
            &gate
        ));
        assert!(!host_is_api("https://cdn.example.com/v.m4s", &gate));
        // 后缀伪装不命中。
        assert!(!host_is_api("https://api.bilibili.com.evil.com/x", &gate));
        assert!(!host_is_api("::bad::", &gate));
    }

    #[tokio::test]
    async fn preflight_limit_applies_to_api_hosts_only() {
        let limiter = Arc::new(CountingLimiter::default());
        let client = HttpClient::new(ClientOptions {
            rate_limiter: Some(limiter.clone()),
            ..Default::default()
        })
        .unwrap();
        client
            .api_preflight("https://api.bilibili.com/x/player/wbi/playurl")
            .await
            .unwrap();
        assert_eq!(limiter.count(), 1);
        // 媒体/CDN 请求不得被 API 限速器拖慢。
        client
            .api_preflight("https://upos-sz-mirrorhw.bilivideo.com/v.m4s")
            .await
            .unwrap();
        assert_eq!(limiter.count(), 1);
    }

    #[tokio::test]
    async fn open_breaker_fast_fails_with_human_message_without_spending_token() {
        let (breaker, clock) = manual_breaker();
        breaker.record_risk(&risk_412());
        assert_eq!(breaker.state(), BreakerState::Open);
        let limiter = Arc::new(CountingLimiter::default());
        let client = HttpClient::new(ClientOptions {
            rate_limiter: Some(limiter.clone()),
            breaker: Some(breaker.clone()),
            ..Default::default()
        })
        .unwrap();
        let err = client
            .api_preflight("https://api.bilibili.com/x/player/playurl")
            .await
            .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
        assert!(err.message.contains("风控熔断中"), "{}", err.message);
        assert!(err.message.contains("冷却 60s"), "{}", err.message);
        // 熔断快速失败不消耗限速令牌。
        assert_eq!(limiter.count(), 0);
        // 冷却到期 → 半开，重新放行并消耗令牌。
        clock.advance_ms(60_000);
        client
            .api_preflight("https://api.bilibili.com/x/player/playurl")
            .await
            .unwrap();
        assert_eq!(limiter.count(), 1);
    }

    #[tokio::test]
    async fn breaker_and_limiter_bypass_media_hosts() {
        let (breaker, _clock) = manual_breaker();
        breaker.record_risk(&risk_412());
        let limiter = Arc::new(CountingLimiter::default());
        let client = HttpClient::new(ClientOptions {
            rate_limiter: Some(limiter.clone()),
            breaker: Some(breaker),
            ..Default::default()
        })
        .unwrap();
        // CDN host 完全不受熔断/限速影响。
        client
            .api_preflight("https://upos-sz-mirrorhw.bilivideo.com/v.m4s")
            .await
            .unwrap();
        assert_eq!(limiter.count(), 0);
        // API host 仍快速失败。
        assert!(client
            .api_preflight("https://api.bilibili.com/x")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn custom_api_hosts_extend_gate() {
        let (breaker, _clock) = manual_breaker();
        breaker.record_risk(&risk_412());
        let client = HttpClient::new(ClientOptions {
            breaker: Some(breaker),
            api_hosts: Some(vec!["api.example.com".to_owned()]),
            ..Default::default()
        })
        .unwrap();
        // 自定义表之外的 api.bilibili.com 不再受限。
        client
            .api_preflight("https://api.bilibili.com/x")
            .await
            .unwrap();
        assert!(client
            .api_preflight("https://api.example.com/x")
            .await
            .is_err());
    }

    // ---------- M2：真实 HTTP 往返（只绑 127.0.0.1，零外网/B站请求） ----------

    /// 读完整请求头（`\r\n\r\n` 为止）；没收到请求（超时/断开）返回 None。
    fn read_request(stream: &mut std::net::TcpStream) -> Option<Vec<u8>> {
        use std::io::Read;
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return None,
                Ok(n) => {
                    request.extend_from_slice(&chunk[..n]);
                    if request.windows(4).any(|w| w == b"\r\n\r\n") {
                        return Some(request);
                    }
                    if request.len() > 65_536 {
                        return None;
                    }
                }
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return None;
                }
                Err(_) => return None,
            }
        }
    }

    struct MockServer {
        addr: std::net::SocketAddr,
        requests: Arc<AtomicUsize>,
        /// 完整请求字节（请求行 + 头 + body），门禁行为断言用。
        raw_requests: Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start(
            status_line: &'static str,
            headers: Vec<(&'static str, String)>,
            body: &'static str,
        ) -> Self {
            use std::io::Write;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock server");
            listener.set_nonblocking(true).expect("nonblocking");
            let addr = listener.local_addr().expect("local addr");
            let requests = Arc::new(AtomicUsize::new(0));
            let raw_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let thread_requests = requests.clone();
            let thread_raw_requests = raw_requests.clone();
            let thread_stop = stop.clone();
            let handle = std::thread::spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // Windows 上 accept 会继承 listener 的非阻塞标志；不显式
                            // 改回阻塞的话 read 立刻 WouldBlock → 没读到请求就回包关闭，
                            // 客户端会偶发 WSAECONNABORTED（10053）。显式转阻塞 + 读超时。
                            let _ = stream.set_nonblocking(false);
                            let _ =
                                stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                            let Some(request) = read_request(&mut stream) else {
                                // 没收到完整请求（对端断开/超时）：不计数、不回包。
                                continue;
                            };
                            thread_requests.fetch_add(1, Ordering::SeqCst);
                            thread_raw_requests
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .push(request);
                            let mut response = format!("{status_line}\r\n");
                            for (name, value) in &headers {
                                response.push_str(&format!("{name}: {value}\r\n"));
                            }
                            // 统一由 mock 端计算 Content-Length（UTF-8 字节数）。
                            response.push_str(&format!("content-length: {}\r\n", body.len()));
                            response.push_str("connection: close\r\n\r\n");
                            response.push_str(body);
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                requests,
                raw_requests,
                stop,
                handle: Some(handle),
            }
        }

        fn url(&self, path: &str) -> String {
            format!("http://{}{}", self.addr, path)
        }

        fn request_count(&self) -> usize {
            self.requests.load(Ordering::SeqCst)
        }

        /// 最后一个完整请求的原文（UTF-8 有损）；没收到请求时 None。
        fn last_request(&self) -> Option<String> {
            self.raw_requests
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .last()
                .map(|raw| String::from_utf8_lossy(raw).into_owned())
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    /// 面向本地 mock 的客户端：127.0.0.1 当作 API host（限速/熔断门禁生效）。
    fn local_client(
        breaker: Option<Arc<crate::breaker::RiskBreaker>>,
        limiter: Option<Arc<CountingLimiter>>,
    ) -> HttpClient {
        HttpClient::new(ClientOptions {
            api_hosts: Some(vec!["127.0.0.1".to_owned()]),
            breaker: breaker.map(|b| b as Arc<dyn crate::guard::CircuitBreaker>),
            rate_limiter: limiter.map(|l| l as Arc<dyn crate::guard::RateLimiter>),
            ..Default::default()
        })
        .unwrap()
    }

    #[tokio::test]
    async fn http_412_with_gaia_header_opens_breaker_and_blocks_next_request() {
        let server = MockServer::start(
            "HTTP/1.1 412 Precondition Failed",
            vec![
                ("content-type", "application/json".to_owned()),
                ("x-bili-gaia-vvoucher", "gv".to_owned()),
            ],
            "{}",
        );
        let (breaker, _clock) = manual_breaker();
        let client = local_client(Some(breaker.clone()), None);
        let url = server.url("/x/player/playurl");
        let err = client.get(&url, &[]).await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
        assert!(err.message.contains("风控"), "{}", err.message);
        assert_eq!(breaker.state(), BreakerState::Open);
        // 熔断打开后：快速失败，绝不再发第二个请求。
        let err2 = client.get(&url, &[]).await.unwrap_err();
        assert!(err2.message.contains("风控熔断中"), "{}", err2.message);
        assert_eq!(server.request_count(), 1);
    }

    #[tokio::test]
    async fn http_body_risk_code_opens_breaker() {
        let server = MockServer::start(
            "HTTP/1.1 200 OK",
            vec![("content-type", "application/json".to_owned())],
            r#"{"code":-352,"message":"风控校验失败"}"#,
        );
        let (breaker, _clock) = manual_breaker();
        let client = local_client(Some(breaker.clone()), None);
        let err = client.get(&server.url("/x/y"), &[]).await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
        assert!(err.message.contains("风控"), "{}", err.message);
        assert_eq!(breaker.state(), BreakerState::Open);
    }

    #[tokio::test]
    async fn http_body_voucher_with_code_zero_opens_breaker() {
        let body = r#"{"code":0,"data":{"v_voucher":"v1"}}"#;
        let server = MockServer::start(
            "HTTP/1.1 200 OK",
            vec![("content-type", "application/json".to_owned())],
            body,
        );
        let (breaker, _clock) = manual_breaker();
        let client = local_client(Some(breaker.clone()), None);
        let err = client.get(&server.url("/x/y"), &[]).await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
        assert_eq!(breaker.state(), BreakerState::Open);
    }

    #[tokio::test]
    async fn http_success_records_success_and_consumes_one_token() {
        let body = r#"{"code":0,"data":{"ok":true}}"#;
        let server = MockServer::start(
            "HTTP/1.1 200 OK",
            vec![("content-type", "application/json".to_owned())],
            body,
        );
        let (breaker, _clock) = manual_breaker();
        let limiter = Arc::new(CountingLimiter::default());
        let client = local_client(Some(breaker.clone()), Some(limiter.clone()));
        let text = client.get(&server.url("/x/y"), &[]).await.unwrap();
        assert!(text.contains("\"code\":0"));
        assert_eq!(breaker.state(), BreakerState::Closed);
        assert_eq!(limiter.count(), 1);
    }

    #[tokio::test]
    async fn http_500_is_retry_block_and_does_not_open_breaker() {
        let server = MockServer::start("HTTP/1.1 500 Internal Server Error", vec![], "");
        let (breaker, _clock) = manual_breaker();
        let client = local_client(Some(breaker.clone()), None);
        let err = client.get(&server.url("/x/y"), &[]).await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
        assert_eq!(breaker.state(), BreakerState::Closed);
    }

    #[tokio::test]
    async fn half_open_probe_success_closes_breaker() {
        let body = r#"{"code":0,"data":{}}"#;
        let server = MockServer::start(
            "HTTP/1.1 200 OK",
            vec![("content-type", "application/json".to_owned())],
            body,
        );
        let (breaker, clock) = manual_breaker();
        breaker.record_risk(&risk_412());
        let client = local_client(Some(breaker.clone()), None);
        let url = server.url("/x/y");
        // 冷却中：快速失败，不触网。
        assert!(client.get(&url, &[]).await.is_err());
        assert_eq!(server.request_count(), 0);
        // 冷却到期：半开探测一发成功 → 关闭。
        clock.advance_ms(60_000);
        let text = client.get(&url, &[]).await.unwrap();
        assert!(text.contains("\"code\":0"));
        assert_eq!(breaker.state(), BreakerState::Closed);
        assert_eq!(server.request_count(), 1);
    }

    #[tokio::test]
    async fn half_open_probe_500_reopens_breaker() {
        let server = MockServer::start("HTTP/1.1 500 Internal Server Error", vec![], "");
        let (breaker, clock) = manual_breaker();
        breaker.record_risk(&risk_412());
        let client = local_client(Some(breaker.clone()), None);
        let url = server.url("/x/y");
        clock.advance_ms(60_000);
        assert_eq!(breaker.state(), BreakerState::HalfOpen);
        assert_eq!(
            client.get(&url, &[]).await.unwrap_err().kind,
            contract::ErrorKind::RetryBlock
        );
        // 半开探测失败 → 重新冷却（不是放行）。
        assert_eq!(breaker.state(), BreakerState::Open);
    }

    #[tokio::test]
    async fn default_client_has_m2_guards_shared_across_clones() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let clone = client.clone();
        // Clone 共享同一限速器/熔断器/健康表（Arc）。
        assert!(Arc::ptr_eq(&client.breaker(), &clone.breaker()));
        assert!(Arc::ptr_eq(&client.health(), &clone.health()));
        // 默认熔断器为 Closed（健康态）。
        assert_eq!(client.breaker().state(), BreakerState::Closed);
    }

    // ---------- P0-3：get_with_meta 门禁入口（离线，零外网） ----------

    /// 127.0.0.1 同时进签名表与 API 表：同一 host 上可验证"签 vs 显式不签"。
    fn gated_local_client() -> HttpClient {
        let signer =
            WbiSigner::with_clock(WbiKeyStore::with_keys(&img_a(), &sub_b()), || 1_700_000_000);
        HttpClient::new(ClientOptions {
            signer: Some(Arc::new(signer)),
            signed_hosts: Some(vec!["127.0.0.1".to_owned()]),
            api_hosts: Some(vec!["127.0.0.1".to_owned()]),
            rate_limiter: Some(Arc::new(crate::guard::NoopRateLimiter)),
            ..Default::default()
        })
        .unwrap()
    }

    /// 本地 mock 客户端：127.0.0.1 当 API host，限速注入 Noop（测试不等待）。
    fn noop_local_client() -> HttpClient {
        HttpClient::new(ClientOptions {
            api_hosts: Some(vec!["127.0.0.1".to_owned()]),
            rate_limiter: Some(Arc::new(crate::guard::NoopRateLimiter)),
            ..Default::default()
        })
        .unwrap()
    }

    /// 从原始请求文本里取某个头的值（大小写不敏感）。
    fn header_line(request: &str, name: &str) -> Option<String> {
        request.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }

    #[tokio::test]
    async fn get_with_meta_acquires_token_on_api_host_only() {
        let server = MockServer::start(
            "HTTP/1.1 200 OK",
            vec![("content-type", "application/json".to_owned())],
            r#"{"code":0,"data":{}}"#,
        );
        let limiter = Arc::new(CountingLimiter::default());
        let client = local_client(None, Some(limiter.clone()));
        let meta = client
            .get_with_meta(&server.url("/x/y"), &[], GetMetaOptions::signed())
            .await
            .unwrap();
        assert_eq!(meta.status, 200);
        assert!(meta.is_success());
        assert!(meta.body.contains("\"code\":0"));
        // API host：先过限速令牌桶再发。
        assert_eq!(limiter.count(), 1);

        // 非 API host（默认表）：不 acquire（媒体/CDN 不被 API 限速拖慢）。
        let server2 = MockServer::start("HTTP/1.1 200 OK", vec![], "{}");
        let limiter2 = Arc::new(CountingLimiter::default());
        let client2 = HttpClient::new(ClientOptions {
            rate_limiter: Some(limiter2.clone()),
            ..Default::default()
        })
        .unwrap();
        client2
            .get_with_meta(&server2.url("/v.m4s"), &[], GetMetaOptions::signed())
            .await
            .unwrap();
        assert_eq!(limiter2.count(), 0);
    }

    #[tokio::test]
    async fn get_with_meta_unsigned_never_signs_on_signed_host() {
        let server = MockServer::start("HTTP/1.1 200 OK", vec![], "{}");
        let client = gated_local_client();
        let params = vec![("bvid".to_owned(), "BV1xx411c7mD".to_owned())];
        // 同一 host：默认 signed 选项确实追加 wts/w_rid（证明签名门禁在工作）。
        client
            .get_with_meta(
                &server.url("/x/player/wbi/playurl"),
                &params,
                GetMetaOptions::signed(),
            )
            .await
            .unwrap();
        let signed_req = server.last_request().expect("应收到签名请求");
        assert!(signed_req.contains("w_rid="), "{signed_req}");
        assert!(signed_req.contains("wts=1700000000"), "{signed_req}");
        // 显式不签名：同 host、同参数，绝不带签名参数（pgc/review 的 D2 语义）。
        client
            .get_with_meta(
                &server.url("/pgc/player/web/playurl"),
                &params,
                GetMetaOptions::unsigned(),
            )
            .await
            .unwrap();
        let unsigned_req = server.last_request().expect("应收到不签名请求");
        assert!(!unsigned_req.contains("w_rid="), "{unsigned_req}");
        assert!(!unsigned_req.contains("wts="), "{unsigned_req}");
        assert!(unsigned_req.contains("bvid=BV1xx411c7mD"), "{unsigned_req}");
    }

    #[tokio::test]
    async fn get_with_meta_referer_override_applies() {
        let server = MockServer::start(
            "HTTP/1.1 200 OK",
            vec![("content-type", "application/json".to_owned())],
            r#"{"code":0,"result":{}}"#,
        );
        let client = noop_local_client();
        let referer = "https://www.bilibili.com/bangumi/play/ep1113720";
        client
            .get_with_meta(
                &server.url("/pgc/player/web/playurl"),
                &[],
                GetMetaOptions::unsigned().with_referer(referer),
            )
            .await
            .unwrap();
        let req = server.last_request().expect("应收到请求");
        // 只覆盖本请求的 Referer（不是叠加多头）。
        assert_eq!(header_line(&req, "referer").as_deref(), Some(referer));
        assert_eq!(req.matches("referer:").count(), 1, "{req}");
        // 不传覆盖时仍用构造期默认 Referer。
        client
            .get_with_meta(&server.url("/x/y"), &[], GetMetaOptions::unsigned())
            .await
            .unwrap();
        let req2 = server.last_request().expect("应收到第二个请求");
        assert_eq!(
            header_line(&req2, "referer").as_deref(),
            Some(DEFAULT_REFERER)
        );
    }

    #[tokio::test]
    async fn get_with_meta_non_2xx_classification_unchanged() {
        // 非 2xx 默认报错，分类与 check_status（contract::from_http_status）完全一致。
        let client = noop_local_client();
        let cases = [
            (
                "HTTP/1.1 500 Internal Server Error",
                contract::ErrorKind::RetryBlock,
            ),
            ("HTTP/1.1 403 Forbidden", contract::ErrorKind::ReResolve),
            ("HTTP/1.1 404 Not Found", contract::ErrorKind::Fatal),
        ];
        for (status_line, expected) in cases {
            let server = MockServer::start(status_line, vec![], "");
            let err = client
                .get_with_meta(&server.url("/x/y"), &[], GetMetaOptions::signed())
                .await
                .unwrap_err();
            assert_eq!(err.kind, expected, "{status_line}");
            assert!(
                err.message.contains("HTTP "),
                "{status_line}: {}",
                err.message
            );
            assert!(
                err.message.contains("/x/y"),
                "{status_line}: {}",
                err.message
            );
        }
    }

    #[tokio::test]
    async fn get_with_meta_raw_status_returns_non_2xx_as_data() {
        // 会话层要看状态码自行决策（correspond 404）：raw_status 原样带回 status/body。
        let server = MockServer::start(
            "HTTP/1.1 404 Not Found",
            vec![("content-type", "text/plain".to_owned())],
            "not found",
        );
        let client = noop_local_client();
        let meta = client
            .get_with_meta(
                &server.url("/correspond/1/abc"),
                &[],
                GetMetaOptions::unsigned().raw_status(),
            )
            .await
            .unwrap();
        assert_eq!(meta.status, 404);
        assert!(!meta.is_success());
        assert_eq!(meta.body, "not found");
    }

    #[tokio::test]
    async fn get_with_meta_risk_signals_open_breaker_even_raw_status() {
        // 风控信号属于门禁：raw_status 只影响普通非 2xx，412/gaia 仍报 ReResolve 并记账。
        let server = MockServer::start(
            "HTTP/1.1 412 Precondition Failed",
            vec![
                ("content-type", "application/json".to_owned()),
                ("x-bili-gaia-vvoucher", "gv".to_owned()),
            ],
            "{}",
        );
        let (breaker, _clock) = manual_breaker();
        let client = local_client(Some(breaker.clone()), None);
        let err = client
            .get_with_meta(
                &server.url("/x/y"),
                &[],
                GetMetaOptions::unsigned().raw_status(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
        assert!(err.message.contains("风控"), "{}", err.message);
        assert_eq!(breaker.state(), BreakerState::Open);
        assert_eq!(server.request_count(), 1);
    }

    #[tokio::test]
    async fn post_form_with_meta_returns_status_headers_and_body() {
        // 会话层 post_form 收口：表单体编码、状态、Set-Cookie 响应头都要带回。
        let server = MockServer::start(
            "HTTP/1.1 200 OK",
            vec![
                ("content-type", "application/json".to_owned()),
                ("set-cookie", "SESSDATA=abc; Path=/".to_owned()),
            ],
            r#"{"code":0}"#,
        );
        let client = noop_local_client();
        let form = vec![("refresh_token".to_owned(), "rt123".to_owned())];
        let meta = client
            .post_form_with_meta(
                &server.url("/x/passport-login/web/cookie/refresh"),
                &form,
                GetMetaOptions::unsigned().raw_status(),
            )
            .await
            .unwrap();
        assert_eq!(meta.status, 200);
        assert_eq!(meta.body, r#"{"code":0}"#);
        let cookies: Vec<_> = meta.headers.get_all("set-cookie").iter().collect();
        assert_eq!(cookies.len(), 1);
        assert!(cookies[0].to_str().unwrap().contains("SESSDATA=abc"));
        let req = server.last_request().expect("应收到 POST 请求");
        assert!(
            req.starts_with("POST /x/passport-login/web/cookie/refresh"),
            "{req}"
        );
        assert!(
            req.to_lowercase()
                .contains("content-type: application/x-www-form-urlencoded"),
            "{req}"
        );
        assert!(req.contains("refresh_token=rt123"), "{req}");
    }
}
