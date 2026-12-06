//! WBI 签名器 —— 实现 contract::RequestSigner，密码学/编码全部委托 protocol::wbi。
//!
//! 设计来源（许可证纪律）：
//! - stanzhai-bilidown auth/wbi.rs（GPL-3.0）：**只借设计不抄代码**——
//!   密钥会话级（不落盘）、单飞懒加载、30s 节流、fail-open；
//! - yt-dlp extractor/bilibili.py:134-167（Unlicense 公有领域）：nav 取键 +
//!   时间戳缓存节流的行为参照；
//! - M0 验证报告 D3 修订：nav 匿名（code=-101）仍返回 wbi_img，**fail-open 成立**——
//!   取键不查 code，直取 data.wbi_img；密钥"每日更替"未证实，保留遇 -403 主动刷新。
//!
//! ## 契约语义（重要）
//!
//! contract::RequestSigner::sign 返回**需追加的参数**。本实现只追加
//! [("wts", …), ("w_rid", …)] 两个键，不返回全量参数——避免调用方追加后重复键。
//! 签名按 protocol::wbi 的 %20 语义（金向量钉死）对"剔除 !'()* 后排序的 query"计算；
//! 当前 playurl/view 参数不含 !'()* 与空格，发送值与签名值一致。
//! 若未来接口参数含这些字符（如搜索 keyword），需要契约升级为"全量替换"语义
//! （已向 lead 提需求）；Wave1 以追加语义为准。
//!
//! ## fail-open 两层
//!
//! 1. 取键 fail-open：nav 不查 code（匿名 -101 也带 wbi_img）；
//! 2. 签名 fail-open：密钥未就绪/推导失败时 sign 返回空 Vec，请求 unsigned 照发
//!    （M0 D2：匿名 playurl 当前不强制 WBI），由服务端给出自己的错误。

use std::future::Future;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use contract::RequestSigner;
use protocol::wbi::{enc_wbi, wbi_keys_from_nav, MIXIN_KEY_LEN};
use serde_json::Value;

/// nav 接口：WBI 密钥来源（匿名可达，M0 实测）。
pub const NAV_API: &str = "https://api.bilibili.com/x/web-interface/nav";
/// 取键节流窗口：30s 内不重复打 nav（借 stanzhai FETCH_THROTTLE_SECONDS 设计）。
pub const FETCH_THROTTLE: Duration = Duration::from_secs(30);

/// WBI 取键错误（签名本身 fail-open，不在此列）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WbiError {
    /// 密钥未就绪且处于节流窗口（或密钥长度不足）。
    KeysUnavailable,
    /// nav 拉取失败（网络/响应缺 wbi_img）。
    FetchFailed(String),
}

impl std::fmt::Display for WbiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::KeysUnavailable => write!(f, "WBI 密钥不可用（未就绪或 30s 节流窗口内）"),
            Self::FetchFailed(msg) => write!(f, "WBI 密钥拉取失败: {msg}"),
        }
    }
}

impl std::error::Error for WbiError {}

/// 会话级 WBI 密钥缓存：不落盘、单飞懒加载、30s 节流。
///
/// Clone 共享同一份密钥与同一把单飞锁——客户端 Clone 后签名一致，
/// 一次 nav 刷新全体生效（借 stanzhai WbiKeyStore 设计）。
#[derive(Clone)]
pub struct WbiKeyStore {
    keys: Arc<RwLock<(String, String)>>,
    /// 单飞锁 + 上次尝试时刻（锁横跨 fetch，后来者等锁后复查 ready 即复用结果）。
    gate: Arc<tokio::sync::Mutex<Option<Instant>>>,
    /// 时钟注入接缝：离线测试用假时钟验证节流窗口。
    clock: Arc<dyn Fn() -> Instant + Send + Sync>,
}

impl Default for WbiKeyStore {
    fn default() -> Self {
        Self::new()
    }
}

impl WbiKeyStore {
    /// 空密钥起步（会话级：从不落盘，陈旧密钥不会签出 -403）。
    pub fn new() -> Self {
        Self {
            keys: Arc::new(RwLock::new((String::new(), String::new()))),
            gate: Arc::new(tokio::sync::Mutex::new(None)),
            clock: Arc::new(Instant::now),
        }
    }

    /// 预置密钥（测试/已知密钥注入）。
    pub fn with_keys(img_key: &str, sub_key: &str) -> Self {
        let me = Self::new();
        *me.keys.write().unwrap_or_else(|p| p.into_inner()) =
            (img_key.to_owned(), sub_key.to_owned());
        me
    }

    /// 测试接缝：注入单调时钟（节流窗口判定用）。
    pub fn with_clock(clock: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        Self {
            clock: Arc::new(clock),
            ..Self::new()
        }
    }

    /// 当前密钥快照。
    pub fn keys(&self) -> (String, String) {
        self.keys.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// 密钥就绪：img/sub 各 ≥ 32 字符（protocol::mixin_key 的最低要求）。
    pub fn ready(&self) -> bool {
        let (img, sub) = self.keys();
        img.chars().count() >= MIXIN_KEY_LEN && sub.chars().count() >= MIXIN_KEY_LEN
    }

    /// 从 nav 响应的 **data 节点** 提取并覆盖密钥（protocol::wbi_keys_from_nav）。
    /// fail-open：调用方不查 code——匿名 nav code=-101 仍带 wbi_img（M0 D3）。
    pub fn store_from_nav(&self, data: &Value) -> bool {
        match wbi_keys_from_nav(data) {
            Some((img, sub)) => {
                *self.keys.write().unwrap_or_else(|p| p.into_inner()) = (img, sub);
                true
            }
            None => false,
        }
    }

    /// 单飞懒加载：就绪即返回；否则持锁取键（30s 节流），后来者等锁后
    /// 复查 ready 复用第一个的结果，不会并发打 nav。
    ///
    /// fetch 由调用方注入（生产 = HttpClient.get_json(NAV_API)，测试 = 脚本化响应），
    /// 返回完整 nav 信封 JSON；本函数只取其 data 节点（fail-open 不查 code）。
    pub async fn ensure<F, Fut>(&self, fetch: F) -> Result<(), WbiError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Value, String>>,
    {
        if self.ready() {
            return Ok(());
        }
        let mut last = self.gate.lock().await;
        // 单飞：等到锁时第一个可能已成功，复查即复用。
        if self.ready() {
            return Ok(());
        }
        let now = (self.clock)();
        if let Some(prev) = *last {
            if now.duration_since(prev) < FETCH_THROTTLE {
                return Err(WbiError::KeysUnavailable);
            }
        }
        *last = Some(now);
        // 锁横跨 fetch：并发调用者在此排队，而非各自打 nav。
        let resp = fetch().await.map_err(WbiError::FetchFailed)?;
        let data = resp.get("data").cloned().unwrap_or(Value::Null);
        if self.store_from_nav(&data) {
            Ok(())
        } else {
            Err(WbiError::FetchFailed("nav 响应缺少 wbi_img".to_owned()))
        }
    }
}

/// WBI 签名器：contract::RequestSigner 实现。
///
/// sign 为同步 trait 方法，**永不阻塞**：只用已缓存密钥；未就绪返回空（fail-open）。
/// 密钥预热是调用方的异步动作（ensure_keys），典型时序：
/// resolver 取流前先 await signer.ensure_keys(&client)（失败可忽略，unsigned 照发）。
#[derive(Clone)]
pub struct WbiSigner {
    store: WbiKeyStore,
    /// wts 时钟注入接缝（测试钉死时间戳以复算参考向量）。
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl WbiSigner {
    /// 系统时钟（unix 秒）。
    pub fn new(store: WbiKeyStore) -> Self {
        Self::with_clock(store, || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or_default()
        })
    }

    /// 测试接缝：注入 wts 时钟。
    pub fn with_clock(store: WbiKeyStore, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self {
            store,
            clock: Arc::new(clock),
        }
    }

    /// 密钥仓库访问（会话级共享）。
    pub fn store(&self) -> &WbiKeyStore {
        &self.store
    }

    /// 预热密钥：经共享客户端单飞拉 nav（30s 节流）。
    /// nav 在 api.bilibili.com 门禁内，但密钥未就绪时 sign 返回空 → 本次 nav unsigned，
    /// 无递归问题。失败返回 WbiError；调用方可忽略（fail-open unsigned 照发）。
    pub async fn ensure_keys(&self, client: &crate::client::HttpClient) -> Result<(), WbiError> {
        self.store
            .ensure(|| async {
                client
                    .get_json::<Value>(NAV_API, &[])
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
    }
}

impl RequestSigner for WbiSigner {
    /// 追加 wts/w_rid（契约"追加"语义，见模块文档）。
    /// 密钥未就绪或推导失败 → 空 Vec（fail-open，请求 unsigned 照发）。
    fn sign(&self, params: &[(String, String)]) -> Vec<(String, String)> {
        let (img, sub) = self.store.keys();
        let wts = (self.clock)();
        match enc_wbi(params, &img, &sub, wts) {
            Ok(signed) => vec![
                ("wts".to_owned(), wts.to_string()),
                ("w_rid".to_owned(), signed.w_rid),
            ],
            Err(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// protocol 参考向量同源事实数据（bilibili-API-collect 文档密钥）。
    const IMG: &str = "7cd084941338484aae1ad9425b84077c";
    const SUB: &str = "4932caff0ff746eab6f01bf08b70ac45";

    /// 匿名 nav 响应形状：code=-101 但 data.wbi_img 仍在（M0 D3 fail-open 依据）。
    fn nav_json(code: i64) -> Value {
        serde_json::json!({
            "code": code,
            "message": if code == 0 { "0" } else { "账号未登录" },
            "ttl": 1,
            "data": {
                "isLogin": code == 0,
                "wbi_img": {
                    "img_url": format!("https://i0.hdslb.com/bfs/wbi/{IMG}.png"),
                    "sub_url": format!("https://i0.hdslb.com/bfs/wbi/{SUB}.png"),
                }
            }
        })
    }

    // ---------- 签名：protocol 参考向量复算 ----------

    #[test]
    fn sign_matches_protocol_reference_vector() {
        let signer = WbiSigner::with_clock(WbiKeyStore::with_keys(IMG, SUB), || 1_772_841_600);
        let params = vec![
            ("foo".to_owned(), "bar'b(a)z!*".to_owned()),
            ("n".to_owned(), "12".to_owned()),
        ];
        let extra = signer.sign(&params);
        // 契约追加语义：只返回 wts/w_rid 两键。
        assert_eq!(extra.len(), 2);
        assert_eq!(extra[0], ("wts".to_owned(), "1772841600".to_owned()));
        // 与 protocol/tests/vectors.rs enc_wbi_reference_vector 同值。
        assert_eq!(
            extra[1],
            (
                "w_rid".to_owned(),
                "ee8d391467694942682caea256bab88d".to_owned()
            )
        );
        // 交叉核对：与 protocol::enc_wbi 直接计算一致。
        let direct = enc_wbi(&params, IMG, SUB, 1_772_841_600).unwrap();
        assert_eq!(extra[1].1, direct.w_rid);
    }

    #[test]
    fn sign_matches_doc_golden_v1() {
        let signer = WbiSigner::with_clock(WbiKeyStore::with_keys(IMG, SUB), || 1_702_204_169);
        let params = vec![
            ("foo".to_owned(), "114".to_owned()),
            ("bar".to_owned(), "514".to_owned()),
            ("zab".to_owned(), "1919810".to_owned()),
        ];
        let extra = signer.sign(&params);
        assert_eq!(extra[1].1, "8f6f2b5b3d485fe1886cec6a0be8c5d4");
    }

    #[test]
    fn sign_playurl_vector() {
        // protocol 第二向量（enc_wbi_second_vector）：a×32/b×32 密钥 + bvid/cid。
        let signer = WbiSigner::with_clock(
            WbiKeyStore::with_keys(&"a".repeat(32), &"b".repeat(32)),
            || 1_700_000_000,
        );
        let params = vec![
            ("bvid".to_owned(), "BV1xx411c7mD".to_owned()),
            ("cid".to_owned(), "456".to_owned()),
        ];
        let extra = signer.sign(&params);
        assert_eq!(extra[1].1, "e920af68b8bd1253325ff8264c67c94a");
    }

    #[test]
    fn sign_empty_keys_fails_open() {
        let signer = WbiSigner::with_clock(WbiKeyStore::new(), || 1_700_000_000);
        assert!(signer
            .sign(&[("bvid".to_owned(), "BV1xx".to_owned())])
            .is_empty());
        // 短密钥同样 fail-open（protocol KeyTooShort）。
        let short = WbiSigner::with_clock(WbiKeyStore::with_keys("abc", "def"), || 1);
        assert!(short.sign(&[]).is_empty());
    }

    #[test]
    fn sign_ignores_incoming_wts_wrid() {
        // protocol 约定：入参 wts/w_rid 被忽略，wts 由签名器统一追加。
        let signer = WbiSigner::with_clock(
            WbiKeyStore::with_keys(&"a".repeat(32), &"b".repeat(32)),
            || 1_700_000_000,
        );
        let params = vec![
            ("bvid".to_owned(), "BV1xx411c7mD".to_owned()),
            ("cid".to_owned(), "456".to_owned()),
            ("wts".to_owned(), "999".to_owned()),
            ("w_rid".to_owned(), "junk".to_owned()),
        ];
        let extra = signer.sign(&params);
        assert_eq!(extra[0].1, "1700000000");
        assert_eq!(extra[1].1, "e920af68b8bd1253325ff8264c67c94a");
    }

    // ---------- 密钥仓库：fail-open 提取 ----------

    #[test]
    fn store_from_nav_ignores_code_fail_open() {
        for code in [0, -101, -352] {
            let store = WbiKeyStore::new();
            let resp = nav_json(code);
            let data = resp.get("data").unwrap();
            assert!(store.store_from_nav(data), "code {code}");
            assert_eq!(store.keys(), (IMG.to_owned(), SUB.to_owned()));
            assert!(store.ready());
        }
    }

    #[test]
    fn store_from_nav_missing_wbi_img() {
        let store = WbiKeyStore::new();
        assert!(!store.store_from_nav(&serde_json::json!({})));
        assert!(
            !store.store_from_nav(&serde_json::json!({"wbi_img": {"img_url": "", "sub_url": ""}}))
        );
        assert!(!store.ready());
    }

    // ---------- ensure：单飞 + 30s 节流（假时钟 + 脚本化 fetch，零网络） ----------

    #[tokio::test]
    async fn ensure_single_flight_one_fetch() {
        let store = WbiKeyStore::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let fetch = || {
            let c = calls.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                // 让出执行权：并发调用者必须等锁复用，而不是各自打 nav。
                tokio::task::yield_now().await;
                Ok(nav_json(-101))
            }
        };
        let (a, b, c) = tokio::join!(
            store.ensure(fetch),
            store.ensure(fetch),
            store.ensure(fetch)
        );
        assert!(a.is_ok() && b.is_ok() && c.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(store.ready());
    }

    #[tokio::test]
    async fn ensure_throttle_30s_with_fake_clock() {
        let base = Instant::now();
        let secs = Arc::new(AtomicU64::new(0));
        let s = secs.clone();
        let store =
            WbiKeyStore::with_clock(move || base + Duration::from_secs(s.load(Ordering::SeqCst)));
        let calls = Arc::new(AtomicUsize::new(0));

        // 第一次：fetch 失败 → 记录尝试时刻，密钥仍空。
        let c = calls.clone();
        let r = store
            .ensure(|| {
                let c = c.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Err("network down".to_owned())
                }
            })
            .await;
        assert_eq!(r, Err(WbiError::FetchFailed("network down".to_owned())));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // +10s：节流窗口内 → 不再 fetch，直接 KeysUnavailable。
        secs.store(10, Ordering::SeqCst);
        let c = calls.clone();
        let r = store
            .ensure(|| {
                let c = c.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(nav_json(-101))
                }
            })
            .await;
        assert_eq!(r, Err(WbiError::KeysUnavailable));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // +31s：窗口过期 → 重新 fetch 成功。
        secs.store(31, Ordering::SeqCst);
        let c = calls.clone();
        let r = store
            .ensure(|| {
                let c = c.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(nav_json(-101))
                }
            })
            .await;
        assert!(r.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(store.ready());

        // 就绪后：即使时钟再跳，也不 fetch（ready 短路）。
        secs.store(1000, Ordering::SeqCst);
        let c = calls.clone();
        let r = store
            .ensure(|| {
                let c = c.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(nav_json(0))
                }
            })
            .await;
        assert!(r.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn ensure_nav_without_wbi_img_is_fetch_failed() {
        let store = WbiKeyStore::new();
        let r = store
            .ensure(|| async { Ok(serde_json::json!({"code": 0, "data": {}})) })
            .await;
        assert!(matches!(r, Err(WbiError::FetchFailed(_))));
        assert!(!store.ready());
    }

    #[tokio::test]
    async fn ensure_clone_shares_keys_and_gate() {
        let store = WbiKeyStore::new();
        let clone = store.clone();
        store.ensure(|| async { Ok(nav_json(-101)) }).await.unwrap();
        // Clone 共享同一密钥：一次刷新全体生效。
        assert!(clone.ready());
        assert_eq!(clone.keys(), (IMG.to_owned(), SUB.to_owned()));
    }

    #[test]
    fn signer_is_object_safe_and_send_sync() {
        fn assert_signer<T: RequestSigner + Send + Sync>(_: &T) {}
        let signer = WbiSigner::new(WbiKeyStore::new());
        assert_signer(&signer);
        let dyn_signer: Arc<dyn RequestSigner> = Arc::new(signer);
        assert!(dyn_signer.sign(&[]).is_empty());
    }
}
