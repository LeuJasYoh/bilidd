//! # net —— bilidd 共享 HTTP 客户端层（M2：限速 + 风控熔断 + CDN 健康表）
//!
//! 面向 contract 契约编程：错误一律映射为 [`contract::Error`] 三分类
//! （RetryBlock / ReResolve / Fatal），签名钩子实现 [`contract::RequestSigner`]。
//!
//! ## 模块
//!
//! - [`client`]：共享 reqwest Client（rustls TLS）+ 共享 cookie jar（Clone 共享同一 jar），
//!   默认桌面 Edge UA + Referer=https://www.bilibili.com/；媒体下载请求
//!   Accept-Encoding: identity（防压缩致长度不一致，借 yt-dlp http.py:43，Unlicense）；
//!   签名按 host 门禁（默认只对 api.bilibili.com）；**API 请求**（get/get_json/
//!   get_unsigned/get_with_meta/post*）send 前过限速令牌桶与风控熔断门禁，
//!   响应按四信号记账；get_with_meta 是"要状态/响应头"调用方（resolver pgc、
//!   会话登录凭证收割）的统一门禁入口，可显式不签名并覆盖 Referer，
//!   调用方不需要再碰 inner()。媒体/CDN 请求（media_builder/range_builder）
//!   不限速、不熔断。
//! - [`wbi`]：WBI 签名器（实现 contract::RequestSigner），密钥会话级缓存、
//!   30s 节流 + 单飞懒加载、nav fail-open（不查 code 直取 wbi_img，M0 D3 实测背书）。
//!   密码学与编码全部委托 protocol::wbi（%20 语义，金向量钉死）。
//! - [`classify`]：重试分类（传输错误 → 三分类；HTTP 状态/B站业务码默认分类在
//!   contract::Error，本模块补传输侧与风控四信号检测）。
//! - [`cdn`]：CDN 候选工程纯函数——PCDN/mcdn 黑名单（只匹配 host）、镜像改写
//!   （换 host 保留 path+query）、两层偏好排序、区域判定。
//! - [`probe`]：CDN 探测——HEAD 优先、405/无尺寸回退 Range: bytes=0-0，
//!   Content-Range total 优先、text/json 识别为错误页；滑动窗口并发 4。
//! - [`clock`]：可注入单调时钟（毫秒）——限速/熔断/健康表共用，测试零睡眠。
//! - [`token_bucket`]：API 令牌桶限速器（默认保守 1 req/s + 突发 2；纯数学核心
//!   注入时钟可测），实现 [`guard::RateLimiter`]。
//! - [`breaker`]：四信号风控熔断器（状态机 Closed/Open/HalfOpen，冷却 60s 可配，
//!   半开探测），实现 [`guard::CircuitBreaker`]。
//! - [`guard`]：限速器 / 熔断器 trait 契约 + 无操作占位（Noop*）。
//! - [`cdn::HostHealthTable`]：真实 host 健康表（连败 2 次冷却 180s、成功清零、
//!   冷却到期自动复位、降级不剔除）；[`cdn::NoopHealth`] 为无操作占位。
//!
//! ## 纪律
//!
//! - 核心逻辑纯函数化、离线可测试（学 protocol 范式）；IO 留在边缘
//!   （client/probe 的 send 路径）。**单元测试不向B站发任何真实网络请求**：
//!   签名/分类/候选/探测编排全部用注入时钟、脚本化结果与参考向量离线覆盖。
//! - 许可证：stanzhai-bilidown 为 GPL-3.0，**只借设计不抄代码**（本 crate 全部自研实现，
//!   镜像列表/黑名单等事实数据除外）；yt-dlp 为 Unlicense 公有领域，可借鉴复用。
//! - 设计决策依据：design/设计草案.md D2/D3/D7/D9 与 M0 验证报告修订节。

pub mod breaker;
pub mod cdn;
pub mod classify;
pub mod client;
pub mod clock;
pub mod guard;
pub mod probe;
pub mod token_bucket;
pub mod wbi;

pub use breaker::{BreakerConfig, BreakerCore, RiskBreaker};
pub use cdn::{
    candidate_urls, candidate_urls_with_health, filter_pcdn, host_of, is_blacklisted_host,
    parse_area, rewrite_host, Area, CdnConfig, CdnServer, HostHealth, HostHealthConfig,
    HostHealthTable, NoopHealth, AREA_ZONE_API, CHINA_COUNTRY_CODES, HOST_BLACKLIST,
};
pub use classify::{
    check_status, from_transport, gaia_voucher, status_error, transport_kind, RiskSignals,
    GAIA_VOUCHER_HEADER,
};
pub use client::{
    host_is_api, host_is_signed, ClientOptions, CookieEntry, GetMetaOptions, HttpClient, HttpMeta,
    ProxyMode, CONNECT_TIMEOUT, DEFAULT_API_HOSTS, DEFAULT_REFERER, DEFAULT_SIGNED_HOSTS,
    DEFAULT_UA, READ_TIMEOUT,
};
pub use clock::{Clock, ManualClock, SystemClock};
pub use guard::{BreakerState, CircuitBreaker, NoopBreaker, NoopRateLimiter, RateLimiter};
pub use probe::{
    extract_file_size, probe_once, resolve_download_url, sweep, ProbeOutcome, ResolvedUrl,
    DEFAULT_MIN_FILE_SIZE, PROBE_CONCURRENCY, PROBE_TIMEOUT,
};
pub use token_bucket::{TokenBucketConfig, TokenBucketCore, TokenBucketLimiter};
pub use wbi::{WbiError, WbiKeyStore, WbiSigner, FETCH_THROTTLE, NAV_API};
