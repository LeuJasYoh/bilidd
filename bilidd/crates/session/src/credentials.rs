//! 凭证包：cookies + refresh_token + obtained_at（序列化 / 校验 / 回放）。
//!
//! 这是 vault 里实际加密保存的载荷，也是 M2 四步刷新的输入输出单元：
//!
//! - `cookies`：登录 Set-Cookie 收割或 Cookie 粘贴得到的整套 cookie
//!   （net::CookieEntry，带 domain/path，可原样回放进 net 的共享 jar）；
//! - `refresh_token`：扫码成功响应体 `data.refresh_token`（M0 B1 实测 32 字符；
//!   M2 刷新必需，M1 只持久化不使用）；空串归一化为 None；
//! - `obtained_at`：获得时刻（unix 秒），供心跳/刷新调度与排查用；
//! - `uname` / `mid`：登录时 nav 校验顺带得到的展示信息（可选）。
//!
//! 设计要点：
//! - **必须含非空 SESSDATA**（D12 凭证最小面）；其余键缺失只报告不拒绝；
//! - cookie 规范化：按 (name, domain) 去重（后者覆盖，浏览器语义）后排序，
//!   序列化字节确定（便于原子写 diff 与测试钉死）；
//! - 版本号 `version`：格式演进的安全阀，读到未知版本拒绝而不是猜测；
//! - 本类型只做数据与校验，**加密/落盘在 [`crate::vault`]**。

use contract::{Error, Result};
use net::{ClientOptions, CookieEntry};
use serde::{Deserialize, Serialize};

use crate::cookie::{CookieSet, LOGIN_COOKIE_KEYS, SESSDATA};

/// 当前凭证包格式版本。
pub const CREDENTIAL_BUNDLE_VERSION: u32 = 1;

/// 缺省版本号（旧文件无 version 字段时按 1 处理）。
fn default_version() -> u32 {
    CREDENTIAL_BUNDLE_VERSION
}

/// 登录凭证包（vault 加密载荷）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialBundle {
    /// 格式版本（见 [`CREDENTIAL_BUNDLE_VERSION`]）。
    #[serde(default = "default_version")]
    pub version: u32,
    /// 整套 cookie（域 cookie，可回放）。
    #[serde(default)]
    pub cookies: Vec<CookieEntry>,
    /// M2 刷新令牌（登录响应体下发；空串归一化为 None）。
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// 获得时刻（unix 秒）。
    #[serde(default)]
    pub obtained_at: u64,
    /// 用户名（nav 校验顺带；可选）。
    #[serde(default)]
    pub uname: Option<String>,
    /// 用户 mid（nav 校验顺带；可选）。
    #[serde(default)]
    pub mid: Option<u64>,
}

impl CredentialBundle {
    /// 构造并校验凭证包（必须有 SESSDATA；cookie 去重排序；空 refresh_token → None）。
    pub fn new(
        cookies: Vec<CookieEntry>,
        refresh_token: Option<String>,
        obtained_at: u64,
        uname: Option<String>,
        mid: Option<u64>,
    ) -> Result<Self> {
        let bundle = Self {
            version: CREDENTIAL_BUNDLE_VERSION,
            cookies: normalize_cookies(cookies),
            refresh_token: refresh_token.filter(|token| !token.is_empty()),
            obtained_at,
            uname: uname.filter(|name| !name.is_empty()),
            mid,
        };
        bundle.validate()?;
        Ok(bundle)
    }

    /// 校验：版本支持 + 必须有非空 SESSDATA。
    pub fn validate(&self) -> Result<()> {
        if self.version != CREDENTIAL_BUNDLE_VERSION {
            return Err(Error::fatal(
                0,
                format!(
                    "不支持的凭证格式版本 {}（本版本只认 {}）",
                    self.version, CREDENTIAL_BUNDLE_VERSION
                ),
            ));
        }
        if !self.has_login() {
            return Err(Error::fatal(0, "凭证包缺少 SESSDATA（登录态核心凭证）"));
        }
        Ok(())
    }

    /// 是否具备登录态（非空 SESSDATA）。
    pub fn has_login(&self) -> bool {
        self.cookie_value(SESSDATA)
            .map(|value| !value.is_empty())
            .unwrap_or(false)
    }

    /// 按名取 cookie 值（同名取第一条；规范化后已去重）。
    pub fn cookie_value(&self, name: &str) -> Option<&str> {
        self.cookies
            .iter()
            .find(|cookie| cookie.name == name)
            .map(|cookie| cookie.value.as_str())
    }

    /// SESSDATA（校验用；缺失返回 Fatal）。
    pub fn sessdata(&self) -> Result<&str> {
        self.cookie_value(SESSDATA)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| Error::fatal(0, "凭证包缺少 SESSDATA"))
    }

    /// bili_jct（M2 刷新 csrf；可能缺失）。
    pub fn bili_jct(&self) -> Option<&str> {
        self.cookie_value("bili_jct")
    }

    /// 整套 cookie（回放给 net 客户端）。
    pub fn cookie_entries(&self) -> &[CookieEntry] {
        &self.cookies
    }

    /// CookieSet 视图。
    pub fn cookie_set(&self) -> CookieSet {
        let mut set = CookieSet::new();
        for cookie in &self.cookies {
            set.insert(cookie.name.clone(), cookie.value.clone());
        }
        set
    }

    /// 登录 4 键中缺失的键（bili_jct 缺失不影响下载，但 M2 刷新会失败）。
    pub fn missing_login_keys(&self) -> Vec<&'static str> {
        LOGIN_COOKIE_KEYS
            .iter()
            .filter(|key| self.cookie_value(key).is_none())
            .copied()
            .collect()
    }

    /// 回放进 net 客户端选项（ClientOptions.cookies）。
    pub fn apply_to_client_options(&self, options: &mut ClientOptions) {
        options.cookies = self.cookies.clone();
    }

    /// 序列化为 JSON 字节（vault 加密载荷）。
    pub fn to_json_bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|e| Error::fatal(0, format!("凭证序列化失败: {e}")))
    }

    /// 从 JSON 字节解析并校验。
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self> {
        let mut bundle: Self = serde_json::from_slice(bytes)
            .map_err(|e| Error::fatal(0, format!("凭证 JSON 解析失败: {e}")))?;
        bundle.cookies = normalize_cookies(bundle.cookies);
        bundle.refresh_token = bundle.refresh_token.filter(|token| !token.is_empty());
        bundle.validate()?;
        Ok(bundle)
    }
}

/// cookie 规范化：按 (name, domain) 去重（后者覆盖）后排序，保证确定性。
fn normalize_cookies(cookies: Vec<CookieEntry>) -> Vec<CookieEntry> {
    let mut by_key: std::collections::BTreeMap<(String, String), CookieEntry> =
        std::collections::BTreeMap::new();
    for cookie in cookies {
        by_key.insert((cookie.name.clone(), cookie.domain.clone()), cookie);
    }
    by_key.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessdata_bundle() -> CredentialBundle {
        let mut set = CookieSet::new();
        set.insert("SESSDATA", "abc%2Cdef");
        set.insert("bili_jct", "0123456789abcdef0123456789abcdef");
        set.insert("DedeUserID", "123456789");
        CredentialBundle::new(
            set.to_net_entries(),
            Some("token".to_owned()),
            1_796_480_981,
            Some("端粒酶劫".to_owned()),
            Some(123_456_789),
        )
        .unwrap()
    }

    #[test]
    fn new_requires_sessdata() {
        let err = CredentialBundle::new(vec![], None, 0, None, None).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
        assert!(err.message.contains("SESSDATA"));
    }

    #[test]
    fn new_dedupes_and_sorts_cookies() {
        let cookies = vec![
            CookieEntry::new("sid", "b", ".bilibili.com", "/"),
            CookieEntry::new("SESSDATA", "old", ".bilibili.com", "/"),
            CookieEntry::new("SESSDATA", "new", ".bilibili.com", "/"),
        ];
        let bundle = CredentialBundle::new(cookies, None, 1, None, None).unwrap();
        assert_eq!(bundle.cookies.len(), 2);
        assert_eq!(bundle.cookie_value(SESSDATA), Some("new"));
        assert_eq!(bundle.cookies[0].name, "SESSDATA");
        assert_eq!(bundle.cookies[1].name, "sid");
    }

    #[test]
    fn empty_refresh_token_and_uname_normalized() {
        let mut set = CookieSet::new();
        set.insert("SESSDATA", "v");
        let bundle = CredentialBundle::new(
            set.to_net_entries(),
            Some(String::new()),
            1,
            Some(String::new()),
            None,
        )
        .unwrap();
        assert!(bundle.refresh_token.is_none());
        assert!(bundle.uname.is_none());
    }

    #[test]
    fn json_roundtrip_preserves_fields() {
        let bundle = sessdata_bundle();
        let bytes = bundle.to_json_bytes().unwrap();
        let back = CredentialBundle::from_json_bytes(&bytes).unwrap();
        assert_eq!(back, bundle);
        assert_eq!(back.refresh_token.as_deref(), Some("token"));
        assert_eq!(back.obtained_at, 1_796_480_981);
        assert_eq!(back.uname.as_deref(), Some("端粒酶劫"));
        assert_eq!(back.mid, Some(123_456_789));
    }

    #[test]
    fn json_is_deterministic() {
        let bundle = sessdata_bundle();
        assert_eq!(
            bundle.to_json_bytes().unwrap(),
            bundle.to_json_bytes().unwrap()
        );
        let back = CredentialBundle::from_json_bytes(&bundle.to_json_bytes().unwrap()).unwrap();
        assert_eq!(
            back.to_json_bytes().unwrap(),
            bundle.to_json_bytes().unwrap()
        );
    }

    #[test]
    fn json_rejects_unknown_version() {
        let json = r#"{"version":2,"cookies":[{"name":"SESSDATA","value":"v","domain":".bilibili.com","path":"/"}],"obtained_at":1}"#;
        let err = CredentialBundle::from_json_bytes(json.as_bytes()).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
        assert!(err.message.contains("版本"));
    }

    #[test]
    fn json_without_version_defaults_to_one() {
        let json = r#"{"cookies":[{"name":"SESSDATA","value":"v","domain":".bilibili.com","path":"/"}],"obtained_at":1}"#;
        let bundle = CredentialBundle::from_json_bytes(json.as_bytes()).unwrap();
        assert_eq!(bundle.version, CREDENTIAL_BUNDLE_VERSION);
    }

    #[test]
    fn json_rejects_missing_sessdata() {
        let json = r#"{"version":1,"cookies":[{"name":"bili_jct","value":"x","domain":".bilibili.com","path":"/"}],"obtained_at":1}"#;
        let err = CredentialBundle::from_json_bytes(json.as_bytes()).unwrap_err();
        assert!(err.message.contains("SESSDATA"));
    }

    #[test]
    fn json_rejects_garbage() {
        let err = CredentialBundle::from_json_bytes(b"{oops").unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
    }

    #[test]
    fn cookie_set_view_and_missing_keys() {
        let bundle = sessdata_bundle();
        let set = bundle.cookie_set();
        assert_eq!(set.get(SESSDATA), Some("abc%2Cdef"));
        let missing = bundle.missing_login_keys();
        assert!(missing.contains(&"DedeUserID__ckMd5"));
        assert!(!missing.contains(&SESSDATA));
        assert!(bundle.bili_jct().is_some());
        assert!(bundle.has_login());
        assert_eq!(bundle.sessdata().unwrap(), "abc%2Cdef");
    }

    #[test]
    fn apply_to_client_options_replays_cookies() {
        let bundle = sessdata_bundle();
        let mut options = ClientOptions::default();
        bundle.apply_to_client_options(&mut options);
        assert_eq!(options.cookies, bundle.cookies);
    }
}
