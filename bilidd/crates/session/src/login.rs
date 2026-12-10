//! 登录编排：扫码 begin/poll、Cookie 粘贴 + nav 校验、凭证落盘、启动恢复。
//!
//! 编排原则：
//!
//! - **时序由调用方驱动**：库内不 sleep/不 spawn；[`QrLoginFlow::poll_at`] 只做一次
//!   轮询，CLI 负责按 [`crate::qrcode::QR_POLL_INTERVAL_MS`]（M0 B1 实测 2s）循环、
//!   180 秒超时重生成二维码。这样登录状态机本身可离线、可单步测试。
//! - **HTTP 只走 [`crate::transport::SessionHttp`]**：生产实现
//!   [`crate::transport::NetSessionHttp`]，测试用脚本桩，**绝不发真实 B站请求**。
//! - **成功才落盘**：扫码成功/粘贴校验通过后才把 [`CredentialBundle`] 交
//!   [`CredentialStore::save`]（加密 + 原子写）；失败不留半套凭证。
//! - **粘贴失败回滚**：粘贴会先把 cookie 装进共享 jar 再 nav 校验；校验失败时把
//!   同名旧值装回（net 无 remove_cookie API，无法删除此前不存在的 jar cookie——
//!   该残留只活在当前进程内存，进程退出即消失）。
//!
//! ## 典型调用（CLI）
//!
//! 扫码循环（伪代码，非 Rust；仅示意调用顺序）：
//!
//! ```text
//! service = LoginService::new(http, store)
//! flow = service.begin_qr().await?          // 展示 flow.qrcode_url()
//! loop {
//!     match service.poll_qr(&flow, now).await? {
//!         WaitingForScan | WaitingForConfirmation => sleep(2s),
//!         Expired => 重新 begin_qr(),
//!         Success { credentials, .. } => break,   // 已自动加密落盘
//!     }
//! }
//! ```
//!
//! 粘贴：`service.paste_cookie(input, now).await?`（nav 校验通过才保存）。
//! 启动：`service.restore(now).await?`（读 vault → 装 jar → nav 校验）。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use contract::{Error, Result};
use net::CookieEntry;

use crate::cookie::{parse_cookie_input, CookieHarvest, DEFAULT_COOKIE_DOMAIN};
use crate::credentials::CredentialBundle;
use crate::nav::{parse_nav, NavInfo, NAV_URL};
use crate::qrcode::{
    parse_qr_generate, parse_qr_poll, qr_generate_params, qr_poll_params, QrCodeInfo, QrPollStatus,
    QR_GENERATE_URL, QR_POLL_URL,
};
use crate::transport::SessionHttp;
use crate::vault::{BackendKind, CredentialStore};

/// 独立 nav 登录校验（不依赖凭证存储的便捷入口；CLI 心跳/启动自检可用）。
///
/// 语义见 [`crate::nav::parse_nav`]：-101 是匿名（正常结果），风控码 → ReResolve。
pub async fn validate_nav(http: &dyn SessionHttp) -> Result<NavInfo> {
    let reply = http.get(NAV_URL, &[]).await?;
    let reply = reply.ensure_success(NAV_URL)?;
    parse_nav(&reply.body)
}

/// M2 nav 心跳（与 [`validate_nav`] 同义，语义更直白）：判 isLogin/uname。
///
/// 需要“心跳 + 刷新 + 状态机”的一体化入口时用
/// [`crate::refresh::RefreshService::check_health`]（会同步 [`crate::refresh::RefreshState`]）。
pub async fn check_health(http: &dyn SessionHttp) -> Result<NavInfo> {
    validate_nav(http).await
}

/// 当前时间（unix 秒）——凭证 `obtained_at` / 日志用。
pub fn system_now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// 一次扫码轮询的结果（本次 poll 的状态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrPollOutcome {
    /// 86101：未扫码，继续轮询。
    WaitingForScan,
    /// 86090：已扫码待确认，继续轮询。
    WaitingForConfirmation,
    /// 86038：二维码过期，需重新 generate。
    Expired,
    /// 0：登录成功，凭证已收割（是否落盘由调用方决定；
    /// [`LoginService::poll_qr`] 会自动落盘）。
    Success {
        /// 收割到的凭证包（6 键 cookie + refresh_token）。
        credentials: CredentialBundle,
        /// M0 B1 的 6 键判据中缺失的键（正常应为空；非空只告警不失败）。
        missing: Vec<&'static str>,
    },
}

/// 扫码登录会话（begin 之后由调用方反复 [`QrLoginFlow::poll_at`]）。
pub struct QrLoginFlow {
    http: Arc<dyn SessionHttp>,
    info: QrCodeInfo,
}

impl std::fmt::Debug for QrLoginFlow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("QrLoginFlow")
            .field("qrcode_key", &self.info.qrcode_key)
            .field("qrcode_url_len", &self.info.url.len())
            .finish()
    }
}

impl QrLoginFlow {
    /// 二维码内容（交给 CLI 用 qrcode crate 渲染）。
    pub fn qrcode_url(&self) -> &str {
        &self.info.url
    }

    /// 轮询凭据（32 字符）。
    pub fn qrcode_key(&self) -> &str {
        &self.info.qrcode_key
    }

    /// 执行一次轮询（调用方负责 sleep 与超时）。
    ///
    /// 成功分支会从 Set-Cookie 收割 6 键并构造凭证包；缺 SESSDATA 视为失败
    /// （无法构成登录态），其它键缺失只记录在 `missing`。
    pub async fn poll_at(&self, now_unix: u64) -> Result<QrPollOutcome> {
        let reply = self
            .http
            .get(QR_POLL_URL, &qr_poll_params(&self.info.qrcode_key))
            .await?;
        let reply = reply.ensure_success(QR_POLL_URL)?;
        let poll = parse_qr_poll(&reply.body)?;
        match poll.status {
            QrPollStatus::WaitingForScan => Ok(QrPollOutcome::WaitingForScan),
            QrPollStatus::WaitingForConfirmation => Ok(QrPollOutcome::WaitingForConfirmation),
            QrPollStatus::Expired => Ok(QrPollOutcome::Expired),
            QrPollStatus::Success => {
                let harvest = CookieHarvest::from_set_cookie_headers(
                    &reply.set_cookies,
                    DEFAULT_COOKIE_DOMAIN,
                )?;
                if harvest.sessdata().is_none() {
                    return Err(Error::fatal(
                        0,
                        "扫码登录成功但未收割到 SESSDATA（Set-Cookie 异常）",
                    ));
                }
                let CookieHarvest { cookies, missing } = harvest;
                let credentials =
                    CredentialBundle::new(cookies, poll.refresh_token, now_unix, None, None)?;
                Ok(QrPollOutcome::Success {
                    credentials,
                    missing,
                })
            }
            QrPollStatus::Malformed => Err(Error::retry_block(
                0,
                "二维码轮询响应畸形（缺少内层 data.code）",
            )),
        }
    }

    /// 用系统时钟执行一次轮询（CLI 便捷入口）。
    pub async fn poll_now(&self) -> Result<QrPollOutcome> {
        self.poll_at(system_now_unix()).await
    }
}

/// 登录成功后的状态快照（凭证 + nav 校验结果）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginState {
    /// 凭证包。
    pub bundle: CredentialBundle,
    /// nav 校验结果（`is_login=false` 表示凭证已失效，调用方应提示重登）。
    pub nav: NavInfo,
}

impl LoginState {
    /// 登录态是否仍有效。
    pub fn is_login(&self) -> bool {
        self.nav.is_login
    }
}

/// 登录服务门面：把 HTTP 与凭证存储组合成可用的登录流程。
pub struct LoginService {
    http: Arc<dyn SessionHttp>,
    store: CredentialStore,
}

impl LoginService {
    /// 组合 HTTP 客户端与凭证存储。
    pub fn new(http: Arc<dyn SessionHttp>, store: CredentialStore) -> Self {
        Self { http, store }
    }

    /// 底层 HTTP（诊断/复用）。
    pub fn http(&self) -> &Arc<dyn SessionHttp> {
        &self.http
    }

    /// 凭证存储（诊断/删除）。
    pub fn store(&self) -> &CredentialStore {
        &self.store
    }

    /// 实际凭证后端（keyring / 加密文件；CLI 可提示用户）。
    pub fn backend(&self) -> BackendKind {
        self.store.backend()
    }

    /// 申请二维码（GET generate），返回可轮询的流程对象。
    pub async fn begin_qr(&self) -> Result<QrLoginFlow> {
        let reply = self
            .http
            .get(QR_GENERATE_URL, &qr_generate_params())
            .await?;
        let reply = reply.ensure_success(QR_GENERATE_URL)?;
        let info = parse_qr_generate(&reply.body)?;
        Ok(QrLoginFlow {
            http: self.http.clone(),
            info,
        })
    }

    /// 轮询一次；**成功时自动把凭证加密落盘**（返回前完成，失败则 Err）。
    pub async fn poll_qr(&self, flow: &QrLoginFlow, now_unix: u64) -> Result<QrPollOutcome> {
        let outcome = flow.poll_at(now_unix).await?;
        if let QrPollOutcome::Success { credentials, .. } = &outcome {
            self.store.save(credentials)?;
        }
        Ok(outcome)
    }

    /// nav 登录校验（GET nav，解析 isLogin/uname）。
    pub async fn fetch_nav(&self) -> Result<NavInfo> {
        validate_nav(self.http.as_ref()).await
    }

    /// M2 nav 心跳（登录态巡检；CLI 可定时调用后决定是否触发刷新/暂停任务）。
    pub async fn check_health(&self) -> Result<NavInfo> {
        check_health(self.http.as_ref()).await
    }

    /// Cookie 粘贴登录：解析三形态 → 装入共享 jar → nav 校验 → 通过才落盘。
    ///
    /// 校验失败返回 Fatal 并回滚同名旧 cookie；不保存任何凭证。
    pub async fn paste_cookie(&self, input: &str, now_unix: u64) -> Result<LoginState> {
        let cookies = parse_cookie_input(input)?;
        let entries = cookies.to_net_entries();
        let snapshot = self.http.cookie_snapshot();
        for cookie in &entries {
            self.http.install_cookie(cookie);
        }
        match self.fetch_nav().await {
            Ok(nav) if nav.is_login => {
                let bundle = CredentialBundle::new(
                    entries,
                    None,
                    now_unix,
                    Some(nav.uname.clone()),
                    nav.mid,
                )?;
                self.store.save(&bundle)?;
                Ok(LoginState { bundle, nav })
            }
            Ok(_) => {
                self.rollback(&entries, &snapshot);
                Err(Error::fatal(
                    0,
                    "Cookie 无效或已过期（nav isLogin=false）；请重新粘贴或改用扫码登录",
                ))
            }
            Err(error) => {
                self.rollback(&entries, &snapshot);
                Err(error)
            }
        }
    }

    /// 回滚粘贴的 cookie：同名旧值装回（快照里没有的无法删除，见模块文档）。
    fn rollback(&self, installed: &[CookieEntry], snapshot: &[CookieEntry]) {
        for cookie in installed {
            if let Some(previous) = snapshot
                .iter()
                .find(|old| old.name == cookie.name && old.domain == cookie.domain)
            {
                self.http.install_cookie(previous);
            }
        }
    }

    /// 启动恢复：读 vault → 装 jar → nav 校验。
    ///
    /// 无凭证 → Ok(None)；有凭证但 nav 失效 → Some(state) 且 `state.nav.is_login=false`
    /// （由调用方决定提示重登/触发 M2 刷新），绝不静默丢弃凭证。
    pub async fn restore(&self) -> Result<Option<LoginState>> {
        let Some(bundle) = self.store.load()? else {
            return Ok(None);
        };
        for cookie in bundle.cookie_entries() {
            self.http.install_cookie(cookie);
        }
        let nav = self.fetch_nav().await?;
        Ok(Some(LoginState { bundle, nav }))
    }

    /// 读凭证（不装 jar、不校验）。
    pub fn load(&self) -> Result<Option<CredentialBundle>> {
        self.store.load()
    }

    /// 保存凭证（加密 + 原子写）。
    pub fn save(&self, bundle: &CredentialBundle) -> Result<()> {
        self.store.save(bundle)
    }

    /// 删除凭证（注销/故障清理）。
    pub fn delete(&self) -> Result<()> {
        self.store.delete()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use tempfile::TempDir;

    use crate::transport::{BoxFuture, HttpReply, SessionHttp};
    use crate::vault::EncryptedFileVault;

    /// 脚本化回复（队列按调用顺序弹出）。
    enum StubReply {
        Reply(HttpReply),
        Error(Error),
    }

    type RecordedCall = (String, Vec<(String, String)>);

    /// 离线 HTTP 桩：记录调用、弹出脚本回复、模拟 cookie jar。
    struct StubHttp {
        queue: Mutex<VecDeque<StubReply>>,
        calls: Mutex<Vec<RecordedCall>>,
        installed: Mutex<Vec<CookieEntry>>,
    }

    impl StubHttp {
        fn new(replies: Vec<StubReply>) -> Arc<Self> {
            Arc::new(Self {
                queue: Mutex::new(replies.into()),
                calls: Mutex::new(Vec::new()),
                installed: Mutex::new(Vec::new()),
            })
        }

        fn calls(&self) -> Vec<(String, Vec<(String, String)>)> {
            self.calls.lock().unwrap().clone()
        }

        fn installed_cookies(&self) -> Vec<CookieEntry> {
            self.installed.lock().unwrap().clone()
        }

        fn next(&self, url: &str, params: &[(String, String)]) -> Result<HttpReply> {
            self.calls
                .lock()
                .unwrap()
                .push((url.to_owned(), params.to_vec()));
            match self.queue.lock().unwrap().pop_front() {
                Some(StubReply::Reply(reply)) => Ok(reply),
                Some(StubReply::Error(error)) => Err(error),
                None => Err(Error::fatal(0, format!("测试桩无脚本回复: {url}"))),
            }
        }
    }

    impl SessionHttp for StubHttp {
        fn get<'a>(
            &'a self,
            url: &'a str,
            params: &'a [(String, String)],
        ) -> BoxFuture<'a, Result<HttpReply>> {
            let result = self.next(url, params);
            Box::pin(async move { result })
        }

        fn post_form<'a>(
            &'a self,
            url: &'a str,
            form: &'a [(String, String)],
        ) -> BoxFuture<'a, Result<HttpReply>> {
            let result = self.next(url, form);
            Box::pin(async move { result })
        }

        fn install_cookie(&self, cookie: &CookieEntry) {
            self.installed.lock().unwrap().push(cookie.clone());
        }

        fn cookie_snapshot(&self) -> Vec<CookieEntry> {
            self.installed_cookies()
        }
    }

    fn service(replies: Vec<StubReply>) -> (TempDir, Arc<StubHttp>, LoginService) {
        let dir = TempDir::new().unwrap();
        let stub = StubHttp::new(replies);
        let http: Arc<dyn SessionHttp> = stub.clone();
        let store = CredentialStore::new(Box::new(EncryptedFileVault::new(dir.path())));
        (dir, stub, LoginService::new(http, store))
    }

    const GENERATE_OK: &str = r#"{"code":0,"message":"0","ttl":1,"data":{"url":"https://passport.bilibili.com/h5-app/passport/login/scan?qrcode_key=KEY0123456789abcdef0123456789","qrcode_key":"KEY0123456789abcdef0123456789"}}"#;
    const NAV_LOGGED_IN: &str = r#"{"code":0,"message":"0","ttl":1,"data":{"isLogin":true,"uname":"端粒酶劫","mid":123456789}}"#;
    const NAV_ANONYMOUS: &str =
        r#"{"code":-101,"message":"账号未登录","ttl":1,"data":{"isLogin":false}}"#;
    const QR_KEY: &str = "KEY0123456789abcdef0123456789";

    fn poll_body(code: i64) -> String {
        format!(
            r#"{{"code":0,"message":"0","ttl":1,"data":{{"code":{code},"message":"","refresh_token":"","timestamp":0,"url":""}}}}"#
        )
    }

    const POLL_SUCCESS_BODY: &str = r#"{"code":0,"message":"0","ttl":1,"data":{"code":0,"message":"","refresh_token":"0123456789abcdef0123456789abcdef","timestamp":1796480981000,"url":"https://passport.biligame.com/crossDomain?DedeUserID=1"}}"#;

    fn six_set_cookies() -> Vec<String> {
        vec![
            "SESSDATA=ab%2Ccd%2Cef; Path=/; Domain=bilibili.com; Expires=Wed, 15 Nov 2023 07:34:10 GMT; HttpOnly; Secure".to_owned(),
            "bili_jct=0123456789abcdef0123456789abcdef; Path=/; Domain=bilibili.com".to_owned(),
            "DedeUserID=123456789; Path=/; Domain=bilibili.com".to_owned(),
            "DedeUserID__ckMd5=abcdef1234567890; Path=/; Domain=bilibili.com".to_owned(),
            "sid=abcd1234; Path=/; Domain=bilibili.com".to_owned(),
            "default_sites=url%3Dhttps%253A%252F%252Fwww.bilibili.com; Path=/; Domain=bilibili.com".to_owned(),
        ]
    }

    fn sample_bundle() -> CredentialBundle {
        let mut set = crate::cookie::CookieSet::new();
        set.insert("SESSDATA", "saved%2Cvalue");
        set.insert("bili_jct", "0123456789abcdef0123456789abcdef");
        CredentialBundle::new(
            set.to_net_entries(),
            Some("token".to_owned()),
            1_700_000_000,
            None,
            None,
        )
        .unwrap()
    }

    fn begin_reply() -> StubReply {
        StubReply::Reply(HttpReply::new(200, GENERATE_OK, vec![]))
    }

    #[tokio::test]
    async fn begin_qr_parses_and_calls_generate_endpoint() {
        let (_dir, stub, service) = service(vec![begin_reply()]);
        let flow = service.begin_qr().await.unwrap();
        assert_eq!(flow.qrcode_key(), QR_KEY);
        assert!(flow.qrcode_url().contains("qrcode_key="));
        let calls = stub.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, QR_GENERATE_URL);
    }

    #[tokio::test]
    async fn begin_qr_propagates_http_error() {
        let (_dir, _stub, service) =
            service(vec![StubReply::Reply(HttpReply::new(503, "", vec![]))]);
        let err = service.begin_qr().await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }

    #[tokio::test]
    async fn poll_waiting_and_confirmation_statuses() {
        for (code, expected) in [
            (86101i64, QrPollOutcome::WaitingForScan),
            (86090, QrPollOutcome::WaitingForConfirmation),
            (86038, QrPollOutcome::Expired),
        ] {
            let (_dir, _stub, service) = service(vec![
                begin_reply(),
                StubReply::Reply(HttpReply::new(200, poll_body(code), vec![])),
            ]);
            let flow = service.begin_qr().await.unwrap();
            let outcome = service.poll_qr(&flow, 1_800_000_000).await.unwrap();
            assert_eq!(outcome, expected, "code={code}");
            assert!(service.load().unwrap().is_none(), "未登录不应落盘");
        }
    }

    #[tokio::test]
    async fn poll_transport_error_propagates() {
        let (_dir, _stub, service) = service(vec![
            begin_reply(),
            StubReply::Error(Error::retry_block(0, "读取超时")),
        ]);
        let flow = service.begin_qr().await.unwrap();
        let err = service.poll_qr(&flow, 1).await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
        assert!(err.message.contains("读取超时"));
    }

    #[tokio::test]
    async fn poll_success_harvests_six_cookies_and_persists() {
        let (_dir, stub, service) = service(vec![
            begin_reply(),
            StubReply::Reply(HttpReply::new(200, POLL_SUCCESS_BODY, six_set_cookies())),
        ]);
        let flow = service.begin_qr().await.unwrap();
        let outcome = service.poll_qr(&flow, 1_800_000_000).await.unwrap();
        let saved = match outcome {
            QrPollOutcome::Success {
                credentials,
                missing,
            } => {
                assert!(missing.is_empty(), "missing={missing:?}");
                assert_eq!(credentials.cookies.len(), 6);
                assert_eq!(credentials.obtained_at, 1_800_000_000);
                assert_eq!(
                    credentials.refresh_token.as_deref(),
                    Some("0123456789abcdef0123456789abcdef")
                );
                assert_eq!(credentials.cookie_value("SESSDATA"), Some("ab%2Ccd%2Cef"));
                assert!(credentials.has_login());
                credentials
            }
            other => panic!("期望成功，实际 {other:?}"),
        };
        // 已自动落盘。
        assert_eq!(service.load().unwrap().as_ref(), Some(&saved));
        // 轮询请求带 qrcode_key。
        let calls = stub.calls();
        assert_eq!(calls[1].0, QR_POLL_URL);
        assert_eq!(
            calls[1].1,
            vec![("qrcode_key".to_owned(), QR_KEY.to_owned())]
        );
    }

    #[tokio::test]
    async fn poll_success_without_sessdata_is_fatal_and_not_saved() {
        let only_jct = vec!["bili_jct=x; Path=/; Domain=bilibili.com".to_owned()];
        let (_dir, _stub, service) = service(vec![
            begin_reply(),
            StubReply::Reply(HttpReply::new(200, POLL_SUCCESS_BODY, only_jct)),
        ]);
        let flow = service.begin_qr().await.unwrap();
        let err = service.poll_qr(&flow, 1).await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
        assert!(err.message.contains("SESSDATA"));
        assert!(service.load().unwrap().is_none());
    }

    #[tokio::test]
    async fn poll_http_error_maps_to_retry_block() {
        let (_dir, _stub, service) = service(vec![
            begin_reply(),
            StubReply::Reply(HttpReply::new(502, "", vec![])),
        ]);
        let flow = service.begin_qr().await.unwrap();
        let err = service.poll_qr(&flow, 1).await.unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }

    #[tokio::test]
    async fn paste_cookie_accepts_three_forms_and_persists() {
        let inputs = [
            "Cookie: SESSDATA=s1; bili_jct=j1",
            "SESSDATA=s1; bili_jct=j1",
            r#"{"SESSDATA":"s1","bili_jct":"j1"}"#,
        ];
        for input in inputs {
            let (_dir, stub, service) = service(vec![StubReply::Reply(HttpReply::new(
                200,
                NAV_LOGGED_IN,
                vec![],
            ))]);
            let state = service.paste_cookie(input, 1_800_000_000).await.unwrap();
            assert!(state.is_login());
            assert_eq!(state.nav.uname, "端粒酶劫");
            assert_eq!(state.nav.mid, Some(123_456_789));
            assert_eq!(state.bundle.cookie_value("SESSDATA"), Some("s1"));
            assert_eq!(state.bundle.uname.as_deref(), Some("端粒酶劫"));
            assert!(service.load().unwrap().is_some());
            // cookie 已装进 jar（域 .bilibili.com）。
            assert!(stub
                .installed_cookies()
                .iter()
                .any(|c| c.name == "SESSDATA" && c.domain == ".bilibili.com"));
        }
    }

    #[tokio::test]
    async fn paste_cookie_with_invalid_nav_errors_and_does_not_save() {
        let (_dir, _stub, service) = service(vec![StubReply::Reply(HttpReply::new(
            200,
            NAV_ANONYMOUS,
            vec![],
        ))]);
        let err = service
            .paste_cookie("SESSDATA=expired", 1)
            .await
            .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
        assert!(err.message.contains("无效或已过期"));
        assert!(service.load().unwrap().is_none());
    }

    #[tokio::test]
    async fn paste_cookie_without_sessdata_never_calls_http() {
        let (_dir, stub, service) = service(vec![]);
        let err = service.paste_cookie("bili_jct=j1", 1).await.unwrap_err();
        assert!(err.message.contains("SESSDATA"));
        assert!(stub.calls().is_empty());
    }

    #[tokio::test]
    async fn paste_cookie_rolls_back_previous_value_on_failure() {
        let (_dir, stub, service) = service(vec![StubReply::Reply(HttpReply::new(
            200,
            NAV_ANONYMOUS,
            vec![],
        ))]);
        // 先模拟 jar 里已有旧 SESSDATA，再粘贴一个新值校验失败 → 旧值装回。
        stub.install_cookie(&CookieEntry::new("SESSDATA", "old", ".bilibili.com", "/"));
        let _ = service.paste_cookie("SESSDATA=new", 1).await.unwrap_err();
        let installed = stub.installed_cookies();
        assert_eq!(installed.len(), 3, "旧值 + 新值 + 回滚旧值");
        assert_eq!(installed.last().unwrap().value, "old");
    }

    #[tokio::test]
    async fn validate_nav_free_function_works_on_stub() {
        let (_dir, stub, _service) = service(vec![StubReply::Reply(HttpReply::new(
            200,
            NAV_LOGGED_IN,
            vec![],
        ))]);
        let nav = validate_nav(stub.as_ref()).await.unwrap();
        assert!(nav.is_login);
        assert_eq!(nav.uname, "端粒酶劫");
    }

    #[tokio::test]
    async fn validate_nav_anonymous_is_not_error() {
        let (_dir, _stub, service) = service(vec![StubReply::Reply(HttpReply::new(
            200,
            NAV_ANONYMOUS,
            vec![],
        ))]);
        let nav = service.fetch_nav().await.unwrap();
        assert!(!nav.is_login);
    }

    #[tokio::test]
    async fn restore_installs_cookies_and_returns_state() {
        let (_dir, stub, service) = service(vec![StubReply::Reply(HttpReply::new(
            200,
            NAV_LOGGED_IN,
            vec![],
        ))]);
        let bundle = sample_bundle();
        service.save(&bundle).unwrap();
        let state = service.restore().await.unwrap().unwrap();
        assert!(state.is_login());
        assert_eq!(state.bundle, bundle);
        assert!(stub
            .installed_cookies()
            .iter()
            .any(|c| c.name == "SESSDATA"));
    }

    #[tokio::test]
    async fn restore_without_credentials_returns_none_and_skips_http() {
        let (_dir, stub, service) = service(vec![]);
        assert!(service.restore().await.unwrap().is_none());
        assert!(stub.calls().is_empty());
    }

    #[tokio::test]
    async fn delete_credentials_removes_vault() {
        let (_dir, _stub, service) = service(vec![]);
        service.save(&sample_bundle()).unwrap();
        assert!(service.load().unwrap().is_some());
        service.delete().unwrap();
        assert!(service.load().unwrap().is_none());
    }

    #[test]
    fn system_now_is_plausible() {
        assert!(system_now_unix() > 1_700_000_000);
    }
}
