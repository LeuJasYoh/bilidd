//! cookie 刷新四步（M2 实现）+ nav 心跳。
//!
//! M0 B3 已在真实账号上把四步全部走通（`docs/M0-协议验证报告.md` §6 B3），
//! 并确认：refresh=false 也能强制刷新、服务端 timestamp 可用（与本地差 -41ms）、
//! confirm 后旧 SESSDATA 即时仍有效（B3a，失效有传播延迟）。本模块按该事实实现：
//!
//! ## 四步流程
//!
//! 1. **cookie/info**：`GET passport…/x/passport-login/web/cookie/info?csrf=<bili_jct>`
//!    → data.refresh: bool、data.timestamp: 毫秒时间戳。refresh=false 只是服务端
//!    建议、**不是门禁**（[`RefreshService::refresh_forced`] 仍会走完整刷新）；
//! 2. **correspondPath → refresh_csrf**：
//!    `correspondPath = lowercase_hex(RSA_OAEP_SHA256(B站公钥, "refresh_"+ts_ms))`
//!    （RSA 1024 位 → 128 字节 → 256 个 hex 字符），
//!    `GET https://www.bilibili.com/correspond/1/{path}` 带当前 cookie，
//!    从返回 HTML 的 `<div id="1-name">refresh_csrf</div>` 提取 32 位 hex；
//!    404 / 解析不到 → 改用**本地时钟**时间戳重算一次（correspondPath 有短时效）；
//! 3. **cookie/refresh**：`POST passport…/web/cookie/refresh` 表单
//!    csrf（当前 bili_jct）、refresh_csrf、source=main_web、refresh_token（旧值）
//!    → code=0 + data.refresh_token（新值）+ Set-Cookie 一套新凭证；
//! 4. **confirm/refresh**：`POST passport…/web/confirm/refresh` 表单
//!    csrf（**新** bili_jct）、refresh_token（**旧** token）→ code=0。
//!
//! ## 安全与一致性约定（trait [`CredentialRefresher`] 契约）
//!
//! - **单飞**：[`RefreshService`] 内用异步锁串行化，同一时刻只有一次刷新在跑；
//!   并发调用者排队，等前者完成后重新按 cookie/info 判定（通常返回 NotNeeded），
//!   绝不并发消费同一个 refresh_token；
//! - **原子轮换**：新凭证先经 [`CredentialStore::save`]（临时文件 + rename / keyring
//!   原子替换）成功落盘，**之后**才调 confirm；confirm 失败不丢新凭证，只降级为
//!   [`RefreshState::Degraded`]（旧凭证也保留在内存回滚槽，B3a 实测旧 SESSDATA
//!   不立即失效，回滚安全）。落盘失败时旧凭证文件保持原样（原子写语义）；
//! - **失败不丢任务**：-101 / -111 / 86095 → [`RefreshOutcome::NeedRelogin`]；
//!   网络错误 / 风控 → 可重试错误（旧凭证继续可用，上层暂停相关任务即可）；
//! - **凭证面最小化**：刷新只用 cookie 集 + refresh_token，不引入新凭证字段，
//!   [`CredentialBundle`] 序列化格式保持 M1 兼容（version/cookies/refresh_token/
//!   obtained_at/uname/mid）。
//!
//! ## 纯函数 / 离线测试
//!
//! 协议细节全部落在纯函数（解析、表单、RSA、错误映射、状态机），HTTP 只经
//! [`crate::transport::SessionHttp`] 注入，时钟经 [`RefreshClock`] 注入；
//! 单元测试用脚本桩，**不向 B站发任何真实请求**。
//!
//! ## 许可证纪律
//!
//! 四步事实来自公开协议文档 + M0 实测；实现全部自研（stanzhai 为 GPL-3.0，
//! 只借设计不抄代码）。

use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use contract::{Error, Result};
use net::CookieEntry;
use protocol::Response;
use rand::rngs::OsRng;
use rsa::pkcs8::DecodePublicKey;
use rsa::{Oaep, RsaPublicKey};
use serde::Deserialize;
use sha2::Sha256;

use crate::cookie::{CookieHarvest, CookieSet, BILI_JCT, DEFAULT_COOKIE_DOMAIN, SESSDATA};
use crate::credentials::CredentialBundle;
use crate::nav::{parse_nav, NavInfo, NAV_URL};
use crate::transport::{BoxFuture, SessionHttp};
use crate::vault::CredentialStore;

/// 步骤①：检查是否需要刷新。
pub const COOKIE_INFO_URL: &str = "https://passport.bilibili.com/x/passport-login/web/cookie/info";
/// 步骤②：correspond 页面前缀（后接 256 hex 的 correspondPath；文档版本号 /1/）。
pub const CORRESPOND_URL_PREFIX: &str = "https://www.bilibili.com/correspond/1/";
/// 步骤③：刷新 cookie。
pub const COOKIE_REFRESH_URL: &str =
    "https://passport.bilibili.com/x/passport-login/web/cookie/refresh";
/// 步骤④：确认轮换（让旧 token 对应 cookie 失效）。
pub const CONFIRM_REFRESH_URL: &str =
    "https://passport.bilibili.com/x/passport-login/web/confirm/refresh";

/// B站 RSA 公钥（文档原样；1024 位，OAEP-SHA256 → 128 字节 → 256 hex）。
pub const BILI_RSA_PUBLIC_KEY_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDLgd2OAkcGVtoE3ThUREbio0Eg\nUc/prcajMKXvkCKFCWhJYJcLkcM2DKKcSeFpD/j6Boy538YXnR6VhcuUJOhH2x71\nnzPjfdTcqMz7djHum0qSZA0AyCBDABUqCrfNgCiJ00Ra7GmRj+YCK1NJEuewlb40\nJNrRuoEUXpabUzGB8QIDAQAB\n-----END PUBLIC KEY-----\n";

/// correspondPath 的 hex 长度（RSA 1024 位 = 128 字节 = 256 hex）。
pub const CORRESPOND_PATH_HEX_LEN: usize = 256;

/// B站业务码：账号未登录（需重新登录）。
pub const CODE_NOT_LOGGED_IN: i64 = -101;
/// B站业务码：csrf 校验失败（bili_jct 失效，同样需重新登录）。
pub const CODE_CSRF_INVALID: i64 = -111;
/// B站业务码：refresh_csrf 错误 / refresh_token 可能已被浏览器轮换。
pub const CODE_REFRESH_TOKEN_ROTATED: i64 = 86095;
/// B站业务码：refreshToken 已过期（真实网络实测遇到）→ 必须重新登录。
pub const CODE_REFRESH_TOKEN_EXPIRED: i64 = 86032;

/// 刷新状态机（设计草案 D6；与 M0 §6 B3a 的“旧凭证不立即失效”事实对齐）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshState {
    /// 凭证可用，无需刷新。
    Valid,
    /// 本日/本轮尚未询问 cookie/info。
    CheckDue,
    /// cookie/info 判定需要刷新（data.refresh=true，或调用方强制）。
    RefreshNeeded,
    /// 四步刷新进行中（单飞锁内，其它调用排队）。
    InProgress,
    /// 刷新失败但旧凭证可能仍可用：降级继续用旧凭证（B3a：旧 SESSDATA 不立即失效）。
    Degraded {
        /// 人话原因（供日志/界面）。
        reason: String,
    },
    /// 必须重新扫码（-101 / -111 / token 被浏览器轮换）。
    NeedRelogin {
        /// 人话原因。
        reason: String,
    },
}

impl RefreshState {
    /// 构造“降级继续用旧凭证”状态。
    pub fn degraded(reason: impl Into<String>) -> Self {
        Self::Degraded {
            reason: reason.into(),
        }
    }

    /// 构造“必须重新登录”状态。
    pub fn need_relogin(reason: impl Into<String>) -> Self {
        Self::NeedRelogin {
            reason: reason.into(),
        }
    }

    /// 该状态下是否还能继续用现有凭证下载（D6：刷新失败则暂停相关任务而非丢弃）。
    pub fn allows_download(&self) -> bool {
        matches!(
            self,
            Self::Valid
                | Self::CheckDue
                | Self::RefreshNeeded
                | Self::InProgress
                | Self::Degraded { .. }
        )
    }

    /// 是否必须人工重新登录。
    pub fn needs_relogin(&self) -> bool {
        matches!(self, Self::NeedRelogin { .. })
    }
}

/// 一次刷新尝试的结果（trait 返回类型）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    /// cookie/info 判定无需刷新（本次未消费 token）。
    NotNeeded,
    /// 四步成功：新凭证包（含新 refresh_token）+ 旧 token（confirm 用/回滚槽）。
    Refreshed {
        /// 轮换后的新凭证（已由 [`RefreshService`] 原子落盘）。
        credentials: CredentialBundle,
        /// 旧 refresh_token（confirm/refresh 的 csrf 对端；也是回滚槽内容）。
        old_refresh_token: Option<String>,
    },
    /// 刷新无法继续，必须重新扫码（不丢任务，只暂停）。
    NeedRelogin {
        /// 人话原因（例如“refresh_token 已被浏览器轮换”）。
        reason: String,
    },
}

/// 刷新器接口（依赖 [`crate::transport::SessionHttp`] 注入 HTTP）。
///
/// 契约约定：
/// - **单飞**：同一时刻只允许一次刷新，其它调用返回/等待同一结果；
/// - **原子轮换**：新凭证先成功落盘，再调 confirm；confirm 失败不丢新凭证；
/// - **失败不丢任务**：返回 [`RefreshOutcome::NeedRelogin`] 而不是让上层丢任务数据；
/// - **不假设旧凭证立即失效**（B3a）。
pub trait CredentialRefresher: Send + Sync {
    /// 对当前凭证执行一次刷新判定 + 刷新（或直接返回无需刷新）。
    fn refresh<'a>(
        &'a self,
        current: &'a CredentialBundle,
    ) -> BoxFuture<'a, Result<RefreshOutcome>>;
}

/// 旧占位实现（保留公开 API 兼容）：明确报“未实现”，调用方据此降级为心跳 + 重登提示。
///
/// M2 的真实实现是 [`RefreshService`]；本类型留给仍按占位接线的调用方/测试。
#[derive(Debug, Clone, Copy, Default)]
pub struct PendingRefresher;

impl CredentialRefresher for PendingRefresher {
    fn refresh<'a>(
        &'a self,
        _current: &'a CredentialBundle,
    ) -> BoxFuture<'a, Result<RefreshOutcome>> {
        Box::pin(async move {
            Err(Error::fatal(
                0,
                "cookie 刷新四步属 M2（M0 B3 已实测流程，Wave2 仅留接口）",
            ))
        })
    }
}

/// 刷新/心跳用时钟注入点（便于离线测试固定时间；生产用 [`SystemClock`]）。
pub trait RefreshClock: Send + Sync {
    /// 当前 unix 毫秒。
    fn now_unix_ms(&self) -> u64;

    /// 当前 unix 秒（默认由毫秒换算）。
    fn now_unix(&self) -> u64 {
        self.now_unix_ms() / 1000
    }
}

/// 系统时钟（默认实现）。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl RefreshClock for SystemClock {
    fn now_unix_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// 步骤①的 cookie/info 载荷。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CookieInfo {
    /// data.refresh：服务端“建议刷新”标志（仅建议，不是门禁）。
    pub refresh: bool,
    /// data.timestamp：服务端毫秒时间戳（M0 B3 实测可用；0 表示缺失，调用方换本地时钟）。
    pub timestamp_ms: u64,
}

/// cookie/info 的 wire data。
#[derive(Debug, Clone, Default, Deserialize)]
struct CookieInfoWire {
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    timestamp: u64,
}

/// cookie/info 的查询参数（GET query）。
pub fn cookie_info_params(csrf: &str) -> Vec<(String, String)> {
    vec![("csrf".to_owned(), csrf.to_owned())]
}

/// 解析 cookie/info 响应（纯函数）。
///
/// code=0 → [`CookieInfo`]；code≠0 → 契约分类错误（-101 为 ReResolve，由
/// [`RefreshService`] 映射成“需重登”）；缺 data → RetryBlock（畸形）。
pub fn parse_cookie_info(body: &str) -> Result<CookieInfo> {
    let envelope: Response<CookieInfoWire> =
        serde_json::from_str(body).map_err(|e| super::json_decode_error("cookie/info", &e))?;
    if envelope.code != 0 {
        return Err(super::bili_error(envelope.code, &envelope.message));
    }
    let data = envelope
        .data
        .ok_or_else(|| Error::retry_block(0, "cookie/info 响应缺少 data 字段"))?;
    Ok(CookieInfo {
        refresh: data.refresh,
        timestamp_ms: data.timestamp,
    })
}

/// 刷新失败类别（D6 降级策略；纯映射，便于离线穷举测试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshFailureKind {
    /// 登录态已失效：-101 未登录 / -111 csrf 失效 → 必须重新扫码。
    NeedRelogin,
    /// 86095：refresh_csrf 错误或 refresh_token 已被浏览器轮换 → 提示重登。
    BrowserRotated,
    /// 网络错误 / 风控 / 未知码 → 可稍后重试（旧凭证保留）。
    Retryable,
}

impl RefreshFailureKind {
    /// 该类失败的人话原因（日志/界面共用）。
    pub fn reason(self, code: i64) -> String {
        match self {
            Self::NeedRelogin => format!(
                "刷新失败（code={code}）：登录态已失效，需要重新扫码或粘贴 Cookie"
            ),
            Self::BrowserRotated => format!(
                "刷新失败（code={code}）：refresh_token 可能已被浏览器轮换（同一账号在别处登录/刷新过），需要重新扫码或粘贴 Cookie"
            ),
            Self::Retryable => format!(
                "刷新暂时失败（code={code}）：网络抖动或风控，稍后重试即可；旧凭证仍然保留"
            ),
        }
    }

    /// 是否必须人工重新登录。
    pub fn needs_relogin(self) -> bool {
        matches!(self, Self::NeedRelogin | Self::BrowserRotated)
    }
}

/// 业务码 → 失败类别（纯函数；未知码按“可重试”保守处理，绝不把未知失败当成重登）。
pub fn classify_refresh_failure(code: i64) -> RefreshFailureKind {
    match code {
        CODE_NOT_LOGGED_IN | CODE_CSRF_INVALID | CODE_REFRESH_TOKEN_EXPIRED => {
            RefreshFailureKind::NeedRelogin
        }
        CODE_REFRESH_TOKEN_ROTATED => RefreshFailureKind::BrowserRotated,
        _ => RefreshFailureKind::Retryable,
    }
}

/// 步骤③的响应载荷（解析后）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshResult {
    /// 新 refresh_token（响应体 data.refresh_token；缺失时调用方沿用旧值）。
    pub refresh_token: Option<String>,
    /// Set-Cookie 收割到的 cookie（M0 B3 实测新 6 键）。
    pub cookies: Vec<CookieEntry>,
    /// 6 键判据中的缺失项（只告警不失败，B站未来增删键时暴露）。
    pub missing: Vec<&'static str>,
}

/// cookie/refresh 的 wire data。
#[derive(Debug, Clone, Default, Deserialize)]
struct RefreshDataWire {
    #[serde(default)]
    refresh_token: Option<String>,
}

/// 步骤③表单（纯函数；source=main_web 为 M0 B3 实测值）。
pub fn cookie_refresh_form(
    csrf: &str,
    refresh_csrf: &str,
    refresh_token: &str,
) -> Vec<(String, String)> {
    vec![
        ("csrf".to_owned(), csrf.to_owned()),
        ("refresh_csrf".to_owned(), refresh_csrf.to_owned()),
        ("source".to_owned(), "main_web".to_owned()),
        ("refresh_token".to_owned(), refresh_token.to_owned()),
    ]
}

/// 步骤④表单（纯函数）：csrf 必须是**新** bili_jct、refresh_token 是**旧** token。
pub fn confirm_refresh_form(csrf: &str, refresh_token: &str) -> Vec<(String, String)> {
    vec![
        ("csrf".to_owned(), csrf.to_owned()),
        ("refresh_token".to_owned(), refresh_token.to_owned()),
    ]
}

/// 解析 cookie/refresh 响应（纯函数）。
///
/// code=0 → [`RefreshResult`]；code≠0 → 契约错误（-101/-111/86095 由
/// [`RefreshService`] 按 [`classify_refresh_failure`] 降级）。
pub fn parse_refresh_response(
    body: &str,
    set_cookies: &[String],
    default_domain: &str,
) -> Result<RefreshResult> {
    let envelope: Response<RefreshDataWire> =
        serde_json::from_str(body).map_err(|e| super::json_decode_error("cookie/refresh", &e))?;
    if envelope.code != 0 {
        return Err(super::bili_error(envelope.code, &envelope.message));
    }
    let data = envelope
        .data
        .ok_or_else(|| Error::retry_block(0, "cookie/refresh 响应缺少 data 字段"))?;
    let harvest = CookieHarvest::from_set_cookie_headers(set_cookies, default_domain)?;
    Ok(RefreshResult {
        refresh_token: data.refresh_token.filter(|token| !token.is_empty()),
        cookies: harvest.cookies,
        missing: harvest.missing,
    })
}

/// 解析 confirm/refresh 响应（纯函数）：只要求 code=0。
pub fn parse_confirm_response(body: &str) -> Result<()> {
    let envelope: Response<serde_json::Value> =
        serde_json::from_str(body).map_err(|e| super::json_decode_error("confirm/refresh", &e))?;
    if envelope.code != 0 {
        return Err(super::bili_error(envelope.code, &envelope.message));
    }
    Ok(())
}

/// 步骤②的 RSA 明文：refresh_{毫秒时间戳}（纯函数，便于测试钉死）。
pub fn correspond_path_input(timestamp_ms: u64) -> String {
    format!("refresh_{timestamp_ms}")
}

/// 解析 B站公钥 PEM（BEGIN PUBLIC KEY = SubjectPublicKeyInfo DER）。
///
/// 不依赖 rsa 的 pem 特性：手工剥 PEM 头尾 + base64 解码，再走 pkcs8 DER
/// 解析（workspace 已锁定 pkcs8 传递依赖，避免多拉一份 pem crate）。
pub fn parse_bili_public_key(pem: &str) -> Result<RsaPublicKey> {
    let der = decode_pem_body(pem, "PUBLIC KEY")?;
    RsaPublicKey::from_public_key_der(&der)
        .map_err(|e| Error::fatal(0, format!("B站 RSA 公钥解析失败: {e}")))
}

/// 从 PEM 文本中取出 base64 正文并解码为 DER。
fn decode_pem_body(pem: &str, label: &str) -> Result<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = pem
        .find(&begin)
        .ok_or_else(|| Error::fatal(0, format!("PEM 缺少 {begin} 头")))?
        + begin.len();
    let tail = &pem[start..];
    let stop = tail
        .find(&end)
        .ok_or_else(|| Error::fatal(0, format!("PEM 缺少 {end} 尾")))?;
    let base64_body: String = tail[..stop].split_whitespace().collect();
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(base64_body.as_bytes())
        .map_err(|e| Error::fatal(0, format!("PEM base64 解码失败: {e}")))
}

/// 小写 hex 编码（correspondPath 的最终形态）。
pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// 用给定公钥计算 correspondPath：
/// lowercase_hex(RSA-OAEP-SHA256(pubkey, "refresh_{ts}"))。
pub fn correspond_path_with_key(public_key: &RsaPublicKey, timestamp_ms: u64) -> Result<String> {
    let plaintext = correspond_path_input(timestamp_ms);
    let mut rng = OsRng;
    let ciphertext = public_key
        .encrypt(&mut rng, Oaep::new::<Sha256>(), plaintext.as_bytes())
        .map_err(|e| Error::fatal(0, format!("correspondPath RSA-OAEP 加密失败: {e}")))?;
    Ok(hex_lower(&ciphertext))
}

/// 用文档 PEM 公钥计算 correspondPath（生产路径；每次刷新重算，OAEP 自带随机性）。
pub fn correspond_path_from_pem(pem: &str, timestamp_ms: u64) -> Result<String> {
    let public_key = parse_bili_public_key(pem)?;
    correspond_path_with_key(&public_key, timestamp_ms)
}

/// 从 correspond 页面 HTML 提取 refresh_csrf（纯函数）。
///
/// 文档形态：`<div id="1-name">32位hex</div>`。不引 HTML 解析库：
/// 定位 id="1-name" 所在的标签，取其文本内容并校验 32 位 hex。
/// 找不到/长度不符/非 hex → None（调用方按“path 过期”重取）。
pub fn parse_refresh_csrf(html: &str) -> Option<String> {
    let marker = "id=\"1-name\"";
    let marker_pos = html.find(marker)?;
    let tag_start = html[..marker_pos].rfind('<')?;
    let tag_end = tag_start + html[tag_start..].find('>')?;
    let content_start = tag_end + 1;
    let content_end = content_start + html[content_start..].find('<')?;
    let text = html[content_start..content_end].trim();
    if text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(text.to_ascii_lowercase())
    } else {
        None
    }
}

/// M2 cookie 刷新服务：四步编排 + 单飞锁 + 原子轮换 + nav 心跳。
///
/// 只依赖注入的 [`SessionHttp`]、[`CredentialStore`] 与 [`RefreshClock`]，
/// 因此可离线测试；生产入口见 [`Self::with_system_clock`]。
pub struct RefreshService {
    http: Arc<dyn SessionHttp>,
    store: CredentialStore,
    clock: Arc<dyn RefreshClock>,
    public_key: RsaPublicKey,
    /// 单飞锁：同一时刻只允许一次刷新（排队而非并发消费 token）。
    flight: tokio::sync::Mutex<()>,
    /// 状态机快照（短锁，不跨 await 持有）。
    state: Mutex<RefreshState>,
    /// 内存回滚槽：轮换前的旧凭证包（B3a：旧 SESSDATA 不立即失效，可回滚）。
    backup: Mutex<Option<CredentialBundle>>,
}

impl std::fmt::Debug for RefreshService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RefreshService")
            .field("state", &self.state())
            .field(
                "has_backup",
                &self.backup.lock().map(|b| b.is_some()).unwrap_or(false),
            )
            .finish_non_exhaustive()
    }
}

impl RefreshService {
    /// 用文档内置的 B站公钥构造生产服务。
    pub fn new(
        http: Arc<dyn SessionHttp>,
        store: CredentialStore,
        clock: Arc<dyn RefreshClock>,
    ) -> Result<Self> {
        let public_key = parse_bili_public_key(BILI_RSA_PUBLIC_KEY_PEM)?;
        Ok(Self::with_public_key(http, store, clock, public_key))
    }

    /// 用系统时钟构造（CLI 便捷入口）。
    pub fn with_system_clock(http: Arc<dyn SessionHttp>, store: CredentialStore) -> Result<Self> {
        Self::new(http, store, Arc::new(SystemClock))
    }

    /// 用自定义公钥构造（离线测试用测试密钥对验证 RSA 明文；生产用 [`Self::new`]）。
    pub fn with_public_key(
        http: Arc<dyn SessionHttp>,
        store: CredentialStore,
        clock: Arc<dyn RefreshClock>,
        public_key: RsaPublicKey,
    ) -> Self {
        Self {
            http,
            store,
            clock,
            public_key,
            flight: tokio::sync::Mutex::new(()),
            state: Mutex::new(RefreshState::CheckDue),
            backup: Mutex::new(None),
        }
    }

    /// 当前刷新状态（调用方据此提示用户/调度任务）。
    pub fn state(&self) -> RefreshState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or(RefreshState::CheckDue)
    }

    /// 内存回滚槽里的旧凭证（最近一次成功轮换前的凭证）。
    pub fn last_backup(&self) -> Option<CredentialBundle> {
        self.backup.lock().ok().and_then(|backup| backup.clone())
    }

    /// 刷新 store 里当前持久化的凭证（读 → 四步 → 原子落盘）。
    pub async fn refresh_stored(&self) -> Result<RefreshOutcome> {
        let bundle = self
            .store
            .load()?
            .ok_or_else(|| Error::fatal(0, "没有可刷新的凭证，请先扫码登录或粘贴 Cookie"))?;
        self.refresh_once(&bundle, false).await
    }

    /// 执行一次刷新判定（refresh=false 时不刷新；单飞锁内）。
    pub async fn refresh_once(
        &self,
        current: &CredentialBundle,
        force: bool,
    ) -> Result<RefreshOutcome> {
        self.refresh_inner(current, force).await
    }

    /// 强制刷新：忽略 cookie/info 的 refresh=false 建议（“仅建议不门禁”）。
    pub async fn refresh_forced(&self, current: &CredentialBundle) -> Result<RefreshOutcome> {
        self.refresh_inner(current, true).await
    }

    /// nav 心跳：判 isLogin / uname，并同步状态机。
    ///
    /// 未登录 → [`RefreshState::NeedRelogin`]；已登录 → [`RefreshState::Valid`]。
    /// 风控（voucher/412/-352）→ 契约 ReResolve 错误上抛（不误判成未登录）。
    pub async fn check_health(&self) -> Result<NavInfo> {
        let reply = self.http.get(NAV_URL, &[]).await?;
        let reply = reply.ensure_success("nav 心跳")?;
        let nav = parse_nav(&reply.body)?;
        self.set_state(if nav.is_login {
            RefreshState::Valid
        } else {
            RefreshState::need_relogin(
                "nav 心跳返回未登录（isLogin=false），请重新扫码或粘贴 Cookie",
            )
        });
        Ok(nav)
    }

    /// 回滚到内存回滚槽里的旧凭证（例如新凭证 nav 校验失败时）。
    ///
    /// 无回滚槽 → Ok(false)；回滚会原子落盘旧凭证并把旧 cookie 装回共享 jar。
    pub fn rollback_to_backup(&self) -> Result<bool> {
        let Some(backup) = self.last_backup() else {
            return Ok(false);
        };
        self.store.save(&backup)?;
        for cookie in backup.cookie_entries() {
            self.http.install_cookie(cookie);
        }
        self.set_state(RefreshState::Valid);
        Ok(true)
    }

    fn set_state(&self, state: RefreshState) {
        if let Ok(mut current) = self.state.lock() {
            *current = state;
        }
    }

    /// 核心编排（单飞锁内；全部步骤见模块文档）。
    async fn refresh_inner(
        &self,
        current: &CredentialBundle,
        force: bool,
    ) -> Result<RefreshOutcome> {
        // 单飞：并发调用排队（持锁跨 await），后到者会重新按 cookie/info 判定。
        let _flight = self.flight.lock().await;

        // 0. 本地前置检查（缺 bili_jct/refresh_token 时刷新必然失败，直接提示重登，
        //    不浪费一次真实请求；粘贴 Cookie 登录没有 refresh_token，属正常降级）。
        if !current.has_login() {
            return Ok(self.relogin("凭证包缺少 SESSDATA，无法刷新".to_owned()));
        }
        if current.bili_jct().is_none() {
            return Ok(self.relogin("凭证缺少 bili_jct（csrf），无法刷新".to_owned()));
        }
        if current.refresh_token.is_none() {
            return Ok(self.relogin(
                "凭证缺少 refresh_token（粘贴 Cookie 登录或旧版凭证），需要重新扫码登录".to_owned(),
            ));
        }

        // 把当前 cookie 装进共享 jar：correspond 页面要用当前登录 cookie。
        for cookie in current.cookie_entries() {
            self.http.install_cookie(cookie);
        }
        self.set_state(RefreshState::CheckDue);

        // 1. cookie/info
        let info = match self.fetch_cookie_info(current).await {
            Ok(info) => info,
            Err(error) => return self.failure_outcome(error),
        };
        if !info.refresh && !force {
            self.set_state(RefreshState::Valid);
            return Ok(RefreshOutcome::NotNeeded);
        }
        self.set_state(RefreshState::RefreshNeeded);

        // 2. correspondPath → refresh_csrf（404/解析失败换本地时间戳重试一次）
        let (refresh_csrf, _path) = match self.fetch_refresh_csrf(info.timestamp_ms).await {
            Ok(value) => value,
            Err(error) => return self.failure_outcome(error),
        };

        // 3. cookie/refresh：拿新 6 键 + 新 refresh_token
        let parsed = match self.request_refresh(current, &refresh_csrf).await {
            Ok(parsed) => parsed,
            Err(error) => return self.failure_outcome(error),
        };
        let old_refresh_token = current.refresh_token.clone();
        let new_credentials = match self.rotated_bundle(current, &parsed) {
            Ok(bundle) => bundle,
            Err(error) => return self.failure_outcome(error),
        };

        // 4a. 先备份旧包（内存回滚槽），再原子落盘新凭证；落盘失败时旧文件保持原样。
        if let Ok(mut backup) = self.backup.lock() {
            *backup = Some(current.clone());
        }
        self.store.save(&new_credentials)?;
        for cookie in new_credentials.cookie_entries() {
            self.http.install_cookie(cookie);
        }

        // 4b. confirm：让旧 token 对应 cookie 失效。失败不影响已落盘的新凭证。
        let confirm_error = self
            .request_confirm(
                &new_credentials,
                old_refresh_token.as_deref().unwrap_or_default(),
            )
            .await
            .err();

        let outcome = RefreshOutcome::Refreshed {
            credentials: new_credentials,
            old_refresh_token,
        };
        match confirm_error {
            None => {
                self.set_state(RefreshState::Valid);
                Ok(outcome)
            }
            Some(error) => {
                self.set_state(RefreshState::degraded(format!(
                    "confirm/refresh 失败（{}）；新凭证已原子落盘仍可继续使用，旧 token 失效确认可稍后补做",
                    error.message
                )));
                Ok(outcome)
            }
        }
    }

    /// 步骤①（HTTP）。
    async fn fetch_cookie_info(&self, current: &CredentialBundle) -> Result<CookieInfo> {
        let csrf = current
            .bili_jct()
            .ok_or_else(|| Error::fatal(0, "凭证缺少 bili_jct，无法请求 cookie/info"))?;
        let params = cookie_info_params(csrf);
        let reply = self.http.get(COOKIE_INFO_URL, &params).await?;
        let reply = reply.ensure_success("cookie/info")?;
        parse_cookie_info(&reply.body)
    }

    /// 步骤②（HTTP）：优先用服务端 timestamp；404/解析失败换本地时钟重算一次。
    async fn fetch_refresh_csrf(&self, server_timestamp_ms: u64) -> Result<(String, String)> {
        let first_timestamp = if server_timestamp_ms > 0 {
            server_timestamp_ms
        } else {
            self.clock.now_unix_ms()
        };
        let mut last_error: Option<Error> = None;
        for attempt in 0..2u8 {
            // attempt 0：服务端 timestamp（实测比本地准）；attempt 1：本地时钟兜底。
            let timestamp = if attempt == 0 {
                first_timestamp
            } else {
                self.clock.now_unix_ms()
            };
            let path = correspond_path_with_key(&self.public_key, timestamp)?;
            let url = format!("{CORRESPOND_URL_PREFIX}{path}");
            let reply = self.http.get(&url, &[]).await?;
            if reply.status == 404 {
                last_error = Some(Error::retry_block(
                    404,
                    "correspond 页面 404（correspondPath 过期），改用本地时间戳重试",
                ));
                continue;
            }
            let reply = reply.ensure_success("correspond/1")?;
            match parse_refresh_csrf(&reply.body) {
                Some(csrf) => return Ok((csrf, path)),
                None => {
                    last_error = Some(Error::retry_block(
                        0,
                        "correspond 页面未找到 refresh_csrf（div#1-name 缺失或不是 32 位 hex）",
                    ));
                    continue;
                }
            }
        }
        Err(last_error
            .unwrap_or_else(|| Error::retry_block(0, "correspond 页面获取 refresh_csrf 失败")))
    }

    /// 步骤③（HTTP）。
    async fn request_refresh(
        &self,
        current: &CredentialBundle,
        refresh_csrf: &str,
    ) -> Result<RefreshResult> {
        let csrf = current
            .bili_jct()
            .ok_or_else(|| Error::fatal(0, "凭证缺少 bili_jct，无法 cookie/refresh"))?;
        let token = current
            .refresh_token
            .as_deref()
            .ok_or_else(|| Error::fatal(0, "凭证缺少 refresh_token，无法 cookie/refresh"))?;
        let form = cookie_refresh_form(csrf, refresh_csrf, token);
        let reply = self.http.post_form(COOKIE_REFRESH_URL, &form).await?;
        let reply = reply.ensure_success("cookie/refresh")?;
        parse_refresh_response(&reply.body, &reply.set_cookies, DEFAULT_COOKIE_DOMAIN)
    }

    /// 步骤④（HTTP）。
    async fn request_confirm(
        &self,
        new_credentials: &CredentialBundle,
        old_refresh_token: &str,
    ) -> Result<()> {
        let csrf = new_credentials
            .bili_jct()
            .ok_or_else(|| Error::fatal(0, "刷新后凭证缺少 bili_jct，无法 confirm/refresh"))?;
        let form = confirm_refresh_form(csrf, old_refresh_token);
        let reply = self.http.post_form(CONFIRM_REFRESH_URL, &form).await?;
        let reply = reply.ensure_success("confirm/refresh")?;
        parse_confirm_response(&reply.body)
    }

    /// 把步骤③响应合成新凭证包（旧 cookie 兜底 + 新 Set-Cookie 覆盖）。
    fn rotated_bundle(
        &self,
        current: &CredentialBundle,
        parsed: &RefreshResult,
    ) -> Result<CredentialBundle> {
        let mut set: CookieSet = current.cookie_set();
        for cookie in &parsed.cookies {
            set.insert(cookie.name.clone(), cookie.value.clone());
        }
        // 必须拿到登录核心键，否则说明响应异常/风控伪装，不能覆盖旧凭证。
        let sessdata_ok = set.get(SESSDATA).map(|v| !v.is_empty()).unwrap_or(false);
        let jct_ok = set.get(BILI_JCT).map(|v| !v.is_empty()).unwrap_or(false);
        if !sessdata_ok || !jct_ok {
            return Err(Error::retry_block(
                0,
                "cookie/refresh 未下发有效 SESSDATA/bili_jct（可能被风控伪装成功），保留旧凭证重试",
            ));
        }
        let refresh_token = parsed
            .refresh_token
            .clone()
            .or_else(|| current.refresh_token.clone());
        CredentialBundle::new(
            set.to_net_entries(),
            refresh_token,
            self.clock.now_unix(),
            current.uname.clone(),
            current.mid,
        )
    }

    /// 失败分类 → 结果/错误（纯契约映射；状态机同步更新）。
    fn failure_outcome(&self, error: Error) -> Result<RefreshOutcome> {
        match classify_refresh_failure(error.code) {
            RefreshFailureKind::NeedRelogin => {
                Ok(self.relogin(RefreshFailureKind::NeedRelogin.reason(error.code)))
            }
            RefreshFailureKind::BrowserRotated => {
                Ok(self.relogin(RefreshFailureKind::BrowserRotated.reason(error.code)))
            }
            RefreshFailureKind::Retryable => {
                self.set_state(RefreshState::degraded(
                    RefreshFailureKind::Retryable.reason(error.code),
                ));
                // 未知业务码按“可重试”保守处理（模块文档契约）：契约层默认把未知
                // 码归 Fatal，这里降为 RetryBlock，避免一次网络抖动就把刷新判死。
                if error.kind == contract::ErrorKind::Fatal {
                    Err(Error::retry_block(error.code, error.message))
                } else {
                    Err(error)
                }
            }
        }
    }

    /// 进入“需重登”状态并构造结果。
    fn relogin(&self, reason: String) -> RefreshOutcome {
        self.set_state(RefreshState::need_relogin(reason.clone()));
        RefreshOutcome::NeedRelogin { reason }
    }
}

impl CredentialRefresher for RefreshService {
    fn refresh<'a>(
        &'a self,
        current: &'a CredentialBundle,
    ) -> BoxFuture<'a, Result<RefreshOutcome>> {
        Box::pin(async move { self.refresh_inner(current, false).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::OnceLock;

    use rsa::RsaPrivateKey;
    use tempfile::TempDir;

    use crate::transport::{HttpReply, SessionHttp};
    use crate::vault::{CredentialStore, EncryptedFileVault};

    /// 服务端 timestamp（M0 B4a 实测可用的形态）。
    const SERVER_TS_MS: u64 = 1_796_480_981_000;
    /// 注入时钟比服务端晚 1 秒，用于验证 404 重试用的是本地时间戳。
    const LOCAL_CLOCK_MS: u64 = SERVER_TS_MS + 1_000;
    const OLD_TOKEN: &str = "old_refresh_token_0123456789abcdef";
    const NEW_TOKEN: &str = "new_refresh_token_0123456789abcdef";
    const REFRESH_CSRF: &str = "0123456789abcdef0123456789abcdef";
    const NEW_JCT: &str = "newjctnewjctnewjctnewjctnewjct12";

    // ---------- 纯函数 ----------

    #[test]
    fn endpoint_constants_match_m0_docs() {
        assert!(COOKIE_INFO_URL.ends_with("/cookie/info"));
        assert!(COOKIE_REFRESH_URL.ends_with("/cookie/refresh"));
        assert!(CONFIRM_REFRESH_URL.ends_with("/confirm/refresh"));
        assert!(CORRESPOND_URL_PREFIX.starts_with("https://www.bilibili.com/correspond/1/"));
        assert!(BILI_RSA_PUBLIC_KEY_PEM.contains("BEGIN PUBLIC KEY"));
        assert!(BILI_RSA_PUBLIC_KEY_PEM.contains("END PUBLIC KEY"));
    }

    #[test]
    fn correspond_path_input_is_refresh_prefixed() {
        assert_eq!(
            correspond_path_input(1_796_480_981_000),
            "refresh_1796480981000"
        );
    }

    #[test]
    fn cookie_info_params_carry_csrf() {
        assert_eq!(
            cookie_info_params("jct"),
            vec![("csrf".to_owned(), "jct".to_owned())]
        );
    }

    #[test]
    fn parse_cookie_info_reads_refresh_and_timestamp() {
        let info = parse_cookie_info(
            r#"{"code":0,"message":"0","ttl":1,"data":{"refresh":true,"timestamp":1796480981000}}"#,
        )
        .unwrap();
        assert!(info.refresh);
        assert_eq!(info.timestamp_ms, 1_796_480_981_000);
        // refresh=false 也能解析（是否刷新由调用方/force 决定，不是门禁）。
        let info = parse_cookie_info(
            r#"{"code":0,"message":"0","ttl":1,"data":{"refresh":false,"timestamp":0}}"#,
        )
        .unwrap();
        assert!(!info.refresh);
        assert_eq!(info.timestamp_ms, 0);
    }

    #[test]
    fn parse_cookie_info_minus_101_is_contract_error() {
        let err = parse_cookie_info(r#"{"code":-101,"message":"账号未登录","ttl":1}"#).unwrap_err();
        assert_eq!(err.code, CODE_NOT_LOGGED_IN);
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
    }

    #[test]
    fn parse_cookie_info_missing_data_is_retry_block() {
        let err = parse_cookie_info(r#"{"code":0,"message":"0"}"#).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }

    #[test]
    fn parse_cookie_info_malformed_is_retry_block() {
        let err = parse_cookie_info("<html>risk control</html>").unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }

    #[test]
    fn refresh_form_matches_m0_four_fields() {
        let form = cookie_refresh_form("c", "r", "t");
        assert_eq!(
            form,
            vec![
                ("csrf".to_owned(), "c".to_owned()),
                ("refresh_csrf".to_owned(), "r".to_owned()),
                ("source".to_owned(), "main_web".to_owned()),
                ("refresh_token".to_owned(), "t".to_owned()),
            ]
        );
    }

    #[test]
    fn confirm_form_uses_new_csrf_and_old_token() {
        let form = confirm_refresh_form("new-jct", "old-token");
        assert_eq!(
            form,
            vec![
                ("csrf".to_owned(), "new-jct".to_owned()),
                ("refresh_token".to_owned(), "old-token".to_owned()),
            ]
        );
    }

    #[test]
    fn parse_refresh_response_harvests_six_keys() {
        let body = refresh_body(NEW_TOKEN);
        let parsed =
            parse_refresh_response(&body, &new_set_cookies(), DEFAULT_COOKIE_DOMAIN).unwrap();
        assert_eq!(parsed.refresh_token.as_deref(), Some(NEW_TOKEN));
        assert_eq!(parsed.cookies.len(), 6);
        assert!(parsed.missing.is_empty(), "missing={:?}", parsed.missing);
        assert_eq!(
            parsed
                .cookies
                .iter()
                .find(|c| c.name == SESSDATA)
                .unwrap()
                .value,
            "new%2Csession"
        );
    }

    #[test]
    fn parse_refresh_response_maps_business_error() {
        let err = parse_refresh_response(
            r#"{"code":86095,"message":"refresh_csrf错误","ttl":1,"data":{}}"#,
            &[],
            DEFAULT_COOKIE_DOMAIN,
        )
        .unwrap_err();
        assert_eq!(err.code, CODE_REFRESH_TOKEN_ROTATED);
        assert_eq!(
            classify_refresh_failure(err.code),
            RefreshFailureKind::BrowserRotated
        );
    }

    #[test]
    fn parse_refresh_response_missing_data_is_retry_block() {
        let err = parse_refresh_response(r#"{"code":0,"message":"0"}"#, &[], DEFAULT_COOKIE_DOMAIN)
            .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }

    #[test]
    fn parse_confirm_response_requires_code_zero() {
        assert!(parse_confirm_response(r#"{"code":0,"message":"0","ttl":1,"data":{}}"#).is_ok());
        let err = parse_confirm_response(r#"{"code":-101,"message":"未登录"}"#).unwrap_err();
        assert_eq!(err.code, CODE_NOT_LOGGED_IN);
        assert!(
            parse_confirm_response("<html>").unwrap_err().kind == contract::ErrorKind::RetryBlock
        );
    }

    #[test]
    fn classify_refresh_failure_matrix() {
        assert_eq!(
            classify_refresh_failure(CODE_NOT_LOGGED_IN),
            RefreshFailureKind::NeedRelogin
        );
        assert_eq!(
            classify_refresh_failure(CODE_CSRF_INVALID),
            RefreshFailureKind::NeedRelogin
        );
        assert_eq!(
            classify_refresh_failure(CODE_REFRESH_TOKEN_ROTATED),
            RefreshFailureKind::BrowserRotated
        );
        // 真实网络实测：86032 refreshToken 已过期 → 必须重登（不能当可重试）。
        assert_eq!(
            classify_refresh_failure(CODE_REFRESH_TOKEN_EXPIRED),
            RefreshFailureKind::NeedRelogin
        );
        // 网络错误（code=0）/风控码/未知码 → 可重试，绝不当成重登。
        for code in [0, -352, -403, -412, 500, 12345] {
            assert_eq!(
                classify_refresh_failure(code),
                RefreshFailureKind::Retryable,
                "code={code}"
            );
        }
        assert!(RefreshFailureKind::NeedRelogin.needs_relogin());
        assert!(RefreshFailureKind::BrowserRotated.needs_relogin());
        assert!(!RefreshFailureKind::Retryable.needs_relogin());
        assert!(RefreshFailureKind::BrowserRotated
            .reason(CODE_REFRESH_TOKEN_ROTATED)
            .contains("浏览器轮换"));
    }

    #[test]
    fn hex_lower_is_lowercase_fixed_width() {
        assert_eq!(hex_lower(&[]), "");
        assert_eq!(hex_lower(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
        assert!(hex_lower(&[0xde, 0xad])
            .chars()
            .all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            hex_lower(&[0xde, 0xad]),
            hex_lower(&[0xde, 0xad]).to_lowercase()
        );
    }

    #[test]
    fn parse_bili_public_key_rejects_garbage() {
        assert!(parse_bili_public_key("not a pem").is_err());
        assert!(parse_bili_public_key(
            "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----"
        )
        .is_err());
    }

    #[test]
    fn bili_public_key_produces_256_hex_path() {
        let public_key = parse_bili_public_key(BILI_RSA_PUBLIC_KEY_PEM).unwrap();
        let path = correspond_path_with_key(&public_key, 1_796_480_981_000).unwrap();
        assert_eq!(path.len(), CORRESPOND_PATH_HEX_LEN);
        assert!(path.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(path.to_ascii_lowercase(), path);
        // OAEP 自带随机性：同一时间戳两次加密结果不同，但都合法。
        let again = correspond_path_with_key(&public_key, 1_796_480_981_000).unwrap();
        assert_ne!(path, again);
        // 文档 PEM 入口等价。
        assert_eq!(
            correspond_path_from_pem(BILI_RSA_PUBLIC_KEY_PEM, 1)
                .unwrap()
                .len(),
            CORRESPOND_PATH_HEX_LEN
        );
    }

    #[test]
    fn rsa_oaep_roundtrip_decrypts_refresh_timestamp() {
        let (private, public) = test_keypair();
        let path = correspond_path_with_key(public, 1_796_480_981_000).unwrap();
        assert_eq!(decrypt_path(&path, private), "refresh_1796480981000");
    }

    #[test]
    fn parse_refresh_csrf_extracts_hex() {
        let html =
            r#"<html><body><div id="1-name">0123456789abcdef0123456789abcdef</div></body></html>"#;
        assert_eq!(
            parse_refresh_csrf(html).as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
    }

    #[test]
    fn parse_refresh_csrf_handles_attrs_and_uppercase() {
        let html =
            r#"<div class="x" id="1-name" data-k="v">0123456789ABCDEF0123456789ABCDEF</div>"#;
        assert_eq!(
            parse_refresh_csrf(html).as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
    }

    #[test]
    fn parse_refresh_csrf_rejects_bad_content() {
        assert!(parse_refresh_csrf("<html>404 Page</html>").is_none());
        assert!(parse_refresh_csrf(r#"<div id="1-name">short</div>"#).is_none());
        assert!(
            parse_refresh_csrf(r#"<div id="1-name">zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz</div>"#)
                .is_none()
        );
        assert!(parse_refresh_csrf(r#"<div id="1-name"></div>"#).is_none());
    }

    #[test]
    fn refresh_state_semantics() {
        assert!(RefreshState::Valid.allows_download());
        assert!(RefreshState::degraded("confirm 失败").allows_download());
        assert!(!RefreshState::need_relogin("-101").allows_download());
        assert!(RefreshState::need_relogin("-101").needs_relogin());
        assert!(!RefreshState::Valid.needs_relogin());
        assert_eq!(
            RefreshState::degraded("x"),
            RefreshState::Degraded {
                reason: "x".to_owned()
            }
        );
    }

    #[tokio::test]
    async fn pending_refresher_is_explicitly_unimplemented() {
        let err = PendingRefresher.refresh(&old_bundle()).await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
        assert!(err.message.contains("M2"));
    }

    // ---------- 离线 HTTP 桩 + 注入时钟 ----------

    enum StubReply {
        Reply(HttpReply),
        Error(Error),
    }

    type RecordedCall = (String, Vec<(String, String)>);

    struct StubHttp {
        queue: Mutex<VecDeque<StubReply>>,
        gets: Mutex<Vec<RecordedCall>>,
        posts: Mutex<Vec<RecordedCall>>,
        installed: Mutex<Vec<CookieEntry>>,
    }

    impl StubHttp {
        fn new(replies: Vec<StubReply>) -> Arc<Self> {
            Arc::new(Self {
                queue: Mutex::new(replies.into()),
                gets: Mutex::new(Vec::new()),
                posts: Mutex::new(Vec::new()),
                installed: Mutex::new(Vec::new()),
            })
        }

        fn gets(&self) -> Vec<(String, Vec<(String, String)>)> {
            self.gets.lock().unwrap().clone()
        }

        fn posts(&self) -> Vec<(String, Vec<(String, String)>)> {
            self.posts.lock().unwrap().clone()
        }

        fn installed_cookies(&self) -> Vec<CookieEntry> {
            self.installed.lock().unwrap().clone()
        }

        fn next(&self) -> Result<HttpReply> {
            match self.queue.lock().unwrap().pop_front() {
                Some(StubReply::Reply(reply)) => Ok(reply),
                Some(StubReply::Error(error)) => Err(error),
                None => Err(Error::fatal(0, "测试桩无脚本回复（请求数超出预期）")),
            }
        }
    }

    impl SessionHttp for StubHttp {
        fn get<'a>(
            &'a self,
            url: &'a str,
            params: &'a [(String, String)],
        ) -> BoxFuture<'a, Result<HttpReply>> {
            self.gets
                .lock()
                .unwrap()
                .push((url.to_owned(), params.to_vec()));
            let result = self.next();
            Box::pin(async move {
                // 让出执行权：让并发测试里的第二个调用者先撞上单飞锁。
                tokio::task::yield_now().await;
                result
            })
        }

        fn post_form<'a>(
            &'a self,
            url: &'a str,
            form: &'a [(String, String)],
        ) -> BoxFuture<'a, Result<HttpReply>> {
            self.posts
                .lock()
                .unwrap()
                .push((url.to_owned(), form.to_vec()));
            let result = self.next();
            Box::pin(async move {
                tokio::task::yield_now().await;
                result
            })
        }

        fn install_cookie(&self, cookie: &CookieEntry) {
            self.installed.lock().unwrap().push(cookie.clone());
        }

        fn cookie_snapshot(&self) -> Vec<CookieEntry> {
            self.installed_cookies()
        }
    }

    struct FixedClock(AtomicU64);

    impl RefreshClock for FixedClock {
        fn now_unix_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn test_keypair() -> &'static (RsaPrivateKey, RsaPublicKey) {
        static PAIR: OnceLock<(RsaPrivateKey, RsaPublicKey)> = OnceLock::new();
        PAIR.get_or_init(|| {
            let mut rng = rand::thread_rng();
            // 仅测试用：1024 位密钥要覆盖 RSA-OAEP 的明文/密文往返。
            let private = RsaPrivateKey::new(&mut rng, 1024).expect("生成测试 RSA 密钥");
            let public = RsaPublicKey::from(&private);
            (private, public)
        })
    }

    fn decrypt_path(path_hex: &str, private: &RsaPrivateKey) -> String {
        let bytes = hex_decode(path_hex);
        let plaintext = private.decrypt(Oaep::new::<Sha256>(), &bytes).unwrap();
        String::from_utf8(plaintext).unwrap()
    }

    fn hex_decode(text: &str) -> Vec<u8> {
        assert!(
            text.len().is_multiple_of(2),
            "hex 长度必须为偶数: {}",
            text.len()
        );
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn old_bundle() -> CredentialBundle {
        let mut set = CookieSet::new();
        set.insert(SESSDATA, "old%2Csession");
        set.insert(BILI_JCT, "oldjct0123456789abcdef01234567");
        set.insert("DedeUserID", "123456789");
        CredentialBundle::new(
            set.to_net_entries(),
            Some(OLD_TOKEN.to_owned()),
            1_700_000_000,
            Some("端粒酶劫".to_owned()),
            Some(123_456_789),
        )
        .unwrap()
    }

    fn info_body(refresh: bool, timestamp: u64) -> String {
        format!(
            r#"{{"code":0,"message":"0","ttl":1,"data":{{"refresh":{refresh},"timestamp":{timestamp}}}}}"#
        )
    }

    fn correspond_html(csrf: &str) -> String {
        format!(r#"<html><body><div id="1-name">{csrf}</div></body></html>"#)
    }

    fn refresh_body(token: &str) -> String {
        format!(
            r#"{{"code":0,"message":"0","ttl":1,"data":{{"refresh_token":"{token}","status":0,"message":""}}}}"#
        )
    }

    fn new_set_cookies() -> Vec<String> {
        vec![
            "SESSDATA=new%2Csession; Path=/; Domain=bilibili.com; HttpOnly; Secure".to_owned(),
            format!("bili_jct={NEW_JCT}; Path=/; Domain=bilibili.com"),
            "DedeUserID=123456789; Path=/; Domain=bilibili.com".to_owned(),
            "DedeUserID__ckMd5=abcdef1234567890; Path=/; Domain=bilibili.com".to_owned(),
            "sid=abcd1234; Path=/; Domain=bilibili.com".to_owned(),
            "default_sites=url%3Dhttps%253A%252F%252Fwww.bilibili.com; Path=/; Domain=bilibili.com"
                .to_owned(),
        ]
    }

    fn reply(status: u16, body: impl Into<String>, set_cookies: Vec<String>) -> StubReply {
        StubReply::Reply(HttpReply::new(status, body.into(), set_cookies))
    }

    fn ok(body: impl Into<String>) -> StubReply {
        reply(200, body, vec![])
    }

    fn happy_replies(info_refresh: bool) -> Vec<StubReply> {
        vec![
            ok(info_body(info_refresh, SERVER_TS_MS)),
            ok(correspond_html(REFRESH_CSRF)),
            reply(200, refresh_body(NEW_TOKEN), new_set_cookies()),
            ok(r#"{"code":0,"message":"0","ttl":1,"data":{}}"#),
        ]
    }

    fn service(replies: Vec<StubReply>) -> (TempDir, Arc<StubHttp>, RefreshService) {
        let dir = TempDir::new().unwrap();
        let stub = StubHttp::new(replies);
        let store = CredentialStore::new(Box::new(EncryptedFileVault::new(dir.path())));
        let clock = Arc::new(FixedClock(AtomicU64::new(LOCAL_CLOCK_MS)));
        let service =
            RefreshService::with_public_key(stub.clone(), store, clock, test_keypair().1.clone());
        (dir, stub, service)
    }

    fn store_in(dir: &TempDir) -> CredentialStore {
        CredentialStore::file(dir.path())
    }

    // ---------- 四步编排（脚本桩，不发真实请求） ----------

    #[tokio::test]
    async fn refresh_not_needed_skips_rotation() {
        let (_dir, stub, service) = service(vec![ok(info_body(false, SERVER_TS_MS))]);
        let outcome = service.refresh_once(&old_bundle(), false).await.unwrap();
        assert_eq!(outcome, RefreshOutcome::NotNeeded);
        assert_eq!(service.state(), RefreshState::Valid);
        // 只请求了 cookie/info，未消费 refresh_token。
        assert_eq!(stub.gets().len(), 1);
        assert!(stub.posts().is_empty());
    }

    #[tokio::test]
    async fn forced_refresh_ignores_refresh_false_and_runs_four_steps() {
        let (dir, stub, service) = service(happy_replies(false));
        let old = old_bundle();
        store_in(&dir).save(&old).unwrap();

        let outcome = service.refresh_forced(&old).await.unwrap();
        let credentials = match outcome {
            RefreshOutcome::Refreshed {
                credentials,
                old_refresh_token,
            } => {
                assert_eq!(old_refresh_token.as_deref(), Some(OLD_TOKEN));
                credentials
            }
            other => panic!("期望 Refreshed，实际 {other:?}"),
        };

        // 新凭证：新 token + 新 6 键；obtained_at 用注入时钟（秒）。
        assert_eq!(credentials.refresh_token.as_deref(), Some(NEW_TOKEN));
        assert_eq!(credentials.cookie_value(SESSDATA), Some("new%2Csession"));
        assert_eq!(credentials.cookie_value(BILI_JCT), Some(NEW_JCT));
        assert_eq!(credentials.obtained_at, LOCAL_CLOCK_MS / 1000);
        assert_eq!(credentials.uname.as_deref(), Some("端粒酶劫"));

        // 已原子落盘；内存回滚槽保留旧凭证（B3a：旧 SESSDATA 不立即失效）。
        assert_eq!(store_in(&dir).load().unwrap(), Some(credentials.clone()));
        assert_eq!(service.last_backup(), Some(old.clone()));
        assert_eq!(service.state(), RefreshState::Valid);

        // 请求顺序与参数。
        let gets = stub.gets();
        assert_eq!(gets.len(), 2);
        assert_eq!(gets[0].0, COOKIE_INFO_URL);
        assert_eq!(
            gets[0].1,
            vec![(
                "csrf".to_owned(),
                "oldjct0123456789abcdef01234567".to_owned()
            )]
        );
        assert!(gets[1].0.starts_with(CORRESPOND_URL_PREFIX));
        let path = gets[1].0.strip_prefix(CORRESPOND_URL_PREFIX).unwrap();
        assert_eq!(path.len(), CORRESPOND_PATH_HEX_LEN);
        assert_eq!(
            decrypt_path(path, &test_keypair().0),
            format!("refresh_{SERVER_TS_MS}")
        );

        let posts = stub.posts();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].0, COOKIE_REFRESH_URL);
        assert_eq!(
            posts[0].1,
            cookie_refresh_form("oldjct0123456789abcdef01234567", REFRESH_CSRF, OLD_TOKEN)
        );
        assert_eq!(posts[1].0, CONFIRM_REFRESH_URL);
        assert_eq!(posts[1].1, confirm_refresh_form(NEW_JCT, OLD_TOKEN));

        // 新旧 cookie 都装进了共享 jar（旧当前 → 新凭证）。
        let installed = stub.installed_cookies();
        assert!(installed
            .iter()
            .any(|cookie| cookie.name == SESSDATA && cookie.value == "new%2Csession"));
    }

    #[tokio::test]
    async fn refresh_needed_runs_four_steps() {
        let (_dir, stub, service) = service(happy_replies(true));
        let outcome = service.refresh_once(&old_bundle(), false).await.unwrap();
        assert!(matches!(outcome, RefreshOutcome::Refreshed { .. }));
        assert_eq!(stub.gets().len(), 2);
        assert_eq!(stub.posts().len(), 2);
    }

    #[tokio::test]
    async fn cookie_info_minus_101_requests_relogin() {
        let (_dir, _stub, service) =
            service(vec![ok(r#"{"code":-101,"message":"账号未登录","ttl":1}"#)]);
        let outcome = service.refresh_once(&old_bundle(), false).await.unwrap();
        assert!(matches!(outcome, RefreshOutcome::NeedRelogin { .. }));
        assert!(service.state().needs_relogin());
        assert!(!service.state().allows_download());
    }

    #[tokio::test]
    async fn refresh_minus_101_requests_relogin_and_keeps_old_credentials() {
        let fails = vec![
            ok(info_body(true, SERVER_TS_MS)),
            ok(correspond_html(REFRESH_CSRF)),
            ok(r#"{"code":-101,"message":"账号未登录","ttl":1,"data":{}}"#),
        ];
        let (dir, stub, service) = service(fails);
        let old = old_bundle();
        store_in(&dir).save(&old).unwrap();

        let outcome = service.refresh_once(&old, false).await.unwrap();
        assert!(matches!(outcome, RefreshOutcome::NeedRelogin { .. }));
        assert!(service.state().needs_relogin());
        // 未落盘、未 confirm；旧凭证原样可继续用。
        assert_eq!(store_in(&dir).load().unwrap(), Some(old));
        assert_eq!(stub.posts().len(), 1);
    }

    #[tokio::test]
    async fn refresh_86032_expired_token_requests_relogin() {
        let fails = vec![
            ok(info_body(true, SERVER_TS_MS)),
            ok(correspond_html(REFRESH_CSRF)),
            ok(r#"{"code":86032,"message":"refreshToken已过期","ttl":1,"data":{}}"#),
        ];
        let (_dir, _stub, service) = service(fails);
        let outcome = service.refresh_once(&old_bundle(), false).await.unwrap();
        match outcome {
            RefreshOutcome::NeedRelogin { reason } => {
                assert!(reason.contains("86032"), "reason={reason}");
            }
            other => panic!("期望 NeedRelogin，实际 {other:?}"),
        }
        assert!(service.state().needs_relogin());
    }

    #[tokio::test]
    async fn refresh_86095_hints_browser_rotation() {
        let fails = vec![
            ok(info_body(true, SERVER_TS_MS)),
            ok(correspond_html(REFRESH_CSRF)),
            ok(r#"{"code":86095,"message":"refresh_csrf错误","ttl":1,"data":{}}"#),
        ];
        let (_dir, _stub, service) = service(fails);
        let outcome = service.refresh_once(&old_bundle(), false).await.unwrap();
        match outcome {
            RefreshOutcome::NeedRelogin { reason } => {
                assert!(reason.contains("86095"), "reason={reason}");
                assert!(reason.contains("浏览器轮换"), "reason={reason}");
            }
            other => panic!("期望 NeedRelogin，实际 {other:?}"),
        }
        assert!(service.state().needs_relogin());
    }

    #[tokio::test]
    async fn refresh_minus_111_csrf_invalid_requests_relogin() {
        let fails = vec![
            ok(info_body(true, SERVER_TS_MS)),
            ok(correspond_html(REFRESH_CSRF)),
            ok(r#"{"code":-111,"message":"csrf 校验失败","ttl":1,"data":{}}"#),
        ];
        let (_dir, _stub, service) = service(fails);
        let outcome = service.refresh_once(&old_bundle(), false).await.unwrap();
        assert!(matches!(outcome, RefreshOutcome::NeedRelogin { .. }));
        assert!(service.state().needs_relogin());
    }

    #[tokio::test]
    async fn correspond_404_retries_with_local_timestamp() {
        let replies = vec![
            ok(info_body(true, SERVER_TS_MS)),
            reply(404, "404 not found", vec![]),
            ok(correspond_html(REFRESH_CSRF)),
            reply(200, refresh_body(NEW_TOKEN), new_set_cookies()),
            ok(r#"{"code":0,"message":"0","ttl":1,"data":{}}"#),
        ];
        let (_dir, stub, service) = service(replies);
        let outcome = service.refresh_once(&old_bundle(), false).await.unwrap();
        assert!(matches!(outcome, RefreshOutcome::Refreshed { .. }));

        let gets = stub.gets();
        assert_eq!(gets.len(), 3, "cookie/info + 两次 correspond");
        let first = gets[1].0.strip_prefix(CORRESPOND_URL_PREFIX).unwrap();
        let second = gets[2].0.strip_prefix(CORRESPOND_URL_PREFIX).unwrap();
        assert_eq!(
            decrypt_path(first, &test_keypair().0),
            format!("refresh_{SERVER_TS_MS}")
        );
        assert_eq!(
            decrypt_path(second, &test_keypair().0),
            format!("refresh_{LOCAL_CLOCK_MS}")
        );
    }

    #[tokio::test]
    async fn correspond_missing_csrf_retries_once_then_succeeds() {
        let replies = vec![
            ok(info_body(true, SERVER_TS_MS)),
            ok("<html>no csrf here</html>"),
            ok(correspond_html(REFRESH_CSRF)),
            reply(200, refresh_body(NEW_TOKEN), new_set_cookies()),
            ok(r#"{"code":0,"message":"0","ttl":1,"data":{}}"#),
        ];
        let (_dir, stub, service) = service(replies);
        let outcome = service.refresh_once(&old_bundle(), false).await.unwrap();
        assert!(matches!(outcome, RefreshOutcome::Refreshed { .. }));
        assert_eq!(stub.gets().len(), 3);
    }

    #[tokio::test]
    async fn confirm_failure_degrades_but_keeps_new_credentials() {
        let replies = vec![
            ok(info_body(true, SERVER_TS_MS)),
            ok(correspond_html(REFRESH_CSRF)),
            reply(200, refresh_body(NEW_TOKEN), new_set_cookies()),
            reply(503, "", vec![]),
        ];
        let (dir, _stub, service) = service(replies);
        let outcome = service.refresh_once(&old_bundle(), false).await.unwrap();
        let credentials = match outcome {
            RefreshOutcome::Refreshed { credentials, .. } => credentials,
            other => panic!("期望 Refreshed，实际 {other:?}"),
        };
        // 新凭证已落盘，状态降级但仍允许继续下载。
        assert_eq!(store_in(&dir).load().unwrap(), Some(credentials));
        assert!(matches!(service.state(), RefreshState::Degraded { .. }));
        assert!(service.state().allows_download());
        assert!(!service.state().needs_relogin());
    }

    #[tokio::test]
    async fn network_error_on_cookie_info_is_retryable_and_keeps_state() {
        let (_dir, _stub, service) =
            service(vec![StubReply::Error(Error::retry_block(0, "读取超时"))]);
        let err = service
            .refresh_once(&old_bundle(), false)
            .await
            .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
        assert!(err.message.contains("读取超时"));
        assert!(matches!(service.state(), RefreshState::Degraded { .. }));
        assert!(service.state().allows_download());
    }

    #[tokio::test]
    async fn missing_refresh_token_needs_relogin_without_http_calls() {
        let (_dir, stub, service) = service(vec![]);
        let mut set = CookieSet::new();
        set.insert(SESSDATA, "v");
        set.insert(BILI_JCT, "j");
        let bundle = CredentialBundle::new(set.to_net_entries(), None, 0, None, None).unwrap();
        let outcome = service.refresh_once(&bundle, false).await.unwrap();
        match outcome {
            RefreshOutcome::NeedRelogin { reason } => {
                assert!(reason.contains("refresh_token"), "reason={reason}")
            }
            other => panic!("期望 NeedRelogin，实际 {other:?}"),
        }
        assert!(stub.gets().is_empty() && stub.posts().is_empty());
        assert!(service.state().needs_relogin());
    }

    #[tokio::test]
    async fn refresh_stored_reads_persisted_bundle() {
        let (dir, _stub, service) = service(happy_replies(true));
        store_in(&dir).save(&old_bundle()).unwrap();
        let outcome = service.refresh_stored().await.unwrap();
        assert!(matches!(outcome, RefreshOutcome::Refreshed { .. }));
    }

    #[tokio::test]
    async fn refresh_stored_without_credentials_is_fatal() {
        let (_dir, _stub, service) = service(vec![]);
        let err = service.refresh_stored().await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
    }

    #[tokio::test]
    async fn rollback_to_backup_restores_old_credentials() {
        let (dir, _stub, svc) = service(happy_replies(true));
        let old = old_bundle();
        store_in(&dir).save(&old).unwrap();
        svc.refresh_once(&old, false).await.unwrap();
        assert!(svc.rollback_to_backup().unwrap());
        assert_eq!(store_in(&dir).load().unwrap(), Some(old));
        assert_eq!(svc.state(), RefreshState::Valid);
        // 无回滚槽时返回 false。
        let (_dir2, _stub2, service2) = service(vec![]);
        assert!(!service2.rollback_to_backup().unwrap());
    }

    #[tokio::test]
    async fn single_flight_serializes_concurrent_refresh() {
        let replies = vec![
            ok(info_body(true, SERVER_TS_MS)),
            ok(correspond_html(REFRESH_CSRF)),
            reply(200, refresh_body(NEW_TOKEN), new_set_cookies()),
            ok(r#"{"code":0,"message":"0","ttl":1,"data":{}}"#),
            // 第二个调用者排队拿到锁后重新判定：已刷新完成 → 不再刷新。
            ok(info_body(false, SERVER_TS_MS)),
        ];
        let (_dir, stub, service) = service(replies);
        let service = Arc::new(service);
        let bundle = old_bundle();

        let spawn = |service: Arc<RefreshService>, bundle: CredentialBundle| {
            tokio::spawn(async move { service.refresh_once(&bundle, false).await })
        };
        let (first, second) = tokio::join!(
            spawn(service.clone(), bundle.clone()),
            spawn(service.clone(), bundle.clone())
        );
        let outcomes = vec![first.unwrap().unwrap(), second.unwrap().unwrap()];

        let refreshed = outcomes
            .iter()
            .filter(|outcome| matches!(outcome, RefreshOutcome::Refreshed { .. }))
            .count();
        let not_needed = outcomes
            .iter()
            .filter(|outcome| matches!(outcome, RefreshOutcome::NotNeeded))
            .count();
        assert_eq!((refreshed, not_needed), (1, 1), "outcomes={outcomes:?}");
        // 只消费了一次 refresh_token（cookie/refresh 只发一次）。
        assert_eq!(
            stub.posts()
                .iter()
                .filter(|(url, _)| url == COOKIE_REFRESH_URL)
                .count(),
            1
        );
        assert_eq!(service.state(), RefreshState::Valid);
    }

    #[tokio::test]
    async fn check_health_reports_login_state() {
        let (_dir, _stub, service) = service(vec![ok(
            r#"{"code":0,"message":"0","ttl":1,"data":{"isLogin":true,"uname":"端粒酶劫","mid":123456789}}"#,
        )]);
        let nav = service.check_health().await.unwrap();
        assert!(nav.is_login);
        assert_eq!(nav.uname, "端粒酶劫");
        assert_eq!(service.state(), RefreshState::Valid);
    }

    #[tokio::test]
    async fn check_health_anonymous_demands_relogin() {
        let (_dir, _stub, service) = service(vec![ok(
            r#"{"code":-101,"message":"账号未登录","ttl":1,"data":{"isLogin":false}}"#,
        )]);
        let nav = service.check_health().await.unwrap();
        assert!(!nav.is_login);
        assert!(service.state().needs_relogin());
    }

    #[tokio::test]
    async fn check_health_risk_control_is_error_not_anonymous() {
        let (_dir, _stub, service) = service(vec![ok(
            r#"{"code":-352,"message":"风控校验失败","ttl":1}"#,
        )]);
        let err = service.check_health().await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
    }

    #[test]
    fn new_service_parses_production_public_key() {
        let dir = TempDir::new().unwrap();
        let stub = StubHttp::new(vec![]);
        let store = CredentialStore::new(Box::new(EncryptedFileVault::new(dir.path())));
        let clock = Arc::new(SystemClock);
        assert!(RefreshService::new(stub, store, clock).is_ok());
    }
}
