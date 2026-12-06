//! Cookie 解析与 Set-Cookie 收割（纯函数，离线可测）。
//!
//! 两条输入路径：
//!
//! 1. **Cookie 粘贴登录**（[`parse_cookie_input`]）：接受三种常见形态——
//!    - 浏览器 DevTools 复制的请求头：`Cookie: SESSDATA=…; bili_jct=…`；
//!    - 裸键值串：`SESSDATA=…; bili_jct=…`（分号或换行分隔等价）；
//!    - JSON 对象：`{"SESSDATA":"…","bili_jct":"…"}`（扩展导出常用形态）。
//!    三种形态都必须含 SESSDATA（D12 凭证最小面：下载主链路只需它）。
//! 2. **扫码成功 Set-Cookie 收割**（[`CookieHarvest`]）：M0 B1 实测登录成功下发
//!    6 键，其中 `default_sites` 是公开文档未载的新键。收割只认“响应里真实出现
//!    的键”，并报告缺失项（未来 B站增删键时上层可告警而不是静默）。
//!
//! 设计要点：
//! - 值是**原样保留**的（SESSDATA 内含 URL 编码，绝不能解码后重存）；
//! - 同名 cookie 后者覆盖前者（浏览器语义；文档化，不静默丢弃）；
//! - 域统一规范化为 `.bilibili.com`（B站登录 Set-Cookie 的 Domain=bilibili.com，
//!   加前导点让全部子域可见；net 的 CookieEntry 回放依赖这个域形态）；
//! - 空值 Set-Cookie 等价删除（`Max-Age=0` 语义），收割时移除而非存空串。

use std::collections::BTreeMap;

use contract::{Error, Result};
use net::CookieEntry;
use serde_json::Value;

/// 登录态核心 cookie（缺了它就没有登录态，D12）。
pub const SESSDATA: &str = "SESSDATA";
/// CSRF token：M2 刷新/注销等必要 POST 的 `csrf` 参数（D12 最小面之外）。
pub const BILI_JCT: &str = "bili_jct";
/// 用户 uid。
pub const DEDE_USER_ID: &str = "DedeUserID";
/// uid 校验 md5（随登录集携带，B站自己校验用）。
pub const DEDE_USER_ID_CK_MD5: &str = "DedeUserID__ckMd5";
/// 会话 id。
pub const SID: &str = "sid";
/// 站点清单（URL 编码 JSON；M0 B1 实测新键，文档未载）。
pub const DEFAULT_SITES: &str = "default_sites";

/// 登录集必需/常见的 4 键（stanzhai 设计观察；我们是自研实现）。
pub const LOGIN_COOKIE_KEYS: [&str; 4] = [SESSDATA, BILI_JCT, DEDE_USER_ID, DEDE_USER_ID_CK_MD5];

/// M0 B1 实测登录 Set-Cookie 全量 6 键（收割完整性的判据）。
pub const HARVEST_COOKIE_KEYS: [&str; 6] = [
    SESSDATA,
    BILI_JCT,
    DEDE_USER_ID,
    DEDE_USER_ID_CK_MD5,
    SID,
    DEFAULT_SITES,
];

/// B站域 cookie 的统一形态（前导点 = 全部子域可见）。
pub const DEFAULT_COOKIE_DOMAIN: &str = ".bilibili.com";
/// B站 cookie 路径统一为根。
pub const DEFAULT_COOKIE_PATH: &str = "/";

/// cookie 名 → 值的有序集合（BTreeMap 保证序列化/遍历确定性）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookieSet {
    entries: BTreeMap<String, String>,
}

impl CookieSet {
    /// 空集合。
    pub fn new() -> Self {
        Self::default()
    }

    /// 写入一条 cookie（空名忽略；同名覆盖并返回旧值）。
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) -> Option<String> {
        let name = name.into();
        if name.is_empty() {
            return None;
        }
        self.entries.insert(name, value.into())
    }

    /// 按名取值。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries.get(name).map(String::as_str)
    }

    /// 是否包含某键。
    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// 条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 有序迭代（名, 值）。
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// 构造 Cookie 请求头值（`k=v; k2=v2`，纯函数，供诊断/测试）。
    pub fn to_cookie_header(&self) -> String {
        self.entries
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// 转 net 层可回放的 CookieEntry（域 `.bilibili.com`、路径 `/`）。
    pub fn to_net_entries(&self) -> Vec<CookieEntry> {
        self.entries
            .iter()
            .map(|(k, v)| CookieEntry::new(k, v, DEFAULT_COOKIE_DOMAIN, DEFAULT_COOKIE_PATH))
            .collect()
    }

    /// 生成登录最小集（只保留 4 个登录键中实际存在的）。
    pub fn login_subset(&self) -> CookieSet {
        let mut out = CookieSet::new();
        for key in LOGIN_COOKIE_KEYS {
            if let Some(v) = self.get(key) {
                out.insert(key, v);
            }
        }
        out
    }
}

/// 解析 Cookie 粘贴输入（三种形态；必须有 SESSDATA）。
///
/// 失败一律 Fatal：用户输入问题重试无意义，应直接提示重新粘贴。
pub fn parse_cookie_input(input: &str) -> Result<CookieSet> {
    let body = strip_cookie_prefix(input).trim();
    if body.is_empty() {
        return Err(Error::fatal(0, "Cookie 输入为空"));
    }
    let set = if body.starts_with('{') {
        parse_cookie_json(body)?
    } else {
        parse_cookie_pairs(body)?
    };
    require_sessdata(&set)?;
    Ok(set)
}

/// 去掉可选的 `Cookie:` 头前缀（大小写不敏感；按字节判断避免非 ASCII 切片 panic）。
fn strip_cookie_prefix(input: &str) -> &str {
    let trimmed = input.trim_start();
    const PREFIX: &[u8] = b"cookie:";
    if trimmed.len() >= PREFIX.len()
        && trimmed.as_bytes()[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
    {
        trimmed[PREFIX.len()..].trim_start()
    } else {
        trimmed
    }
}

/// 必须有非空 SESSDATA（D12：凭证面最小化，但最小集不能为空）。
fn require_sessdata(set: &CookieSet) -> Result<()> {
    match set.get(SESSDATA) {
        Some(v) if !v.is_empty() => Ok(()),
        _ => Err(Error::fatal(
            0,
            "Cookie 必须包含 SESSDATA（登录态核心凭证）",
        )),
    }
}

/// `k=v; …` / 换行分隔形态。值为空串是合法的（B站会下发空 cookie 清值）。
fn parse_cookie_pairs(body: &str) -> Result<CookieSet> {
    let mut set = CookieSet::new();
    for token in body.split(|c: char| c == ';' || c == '\n' || c == '\r') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let Some((name, value)) = token.split_once('=') else {
            return Err(Error::fatal(
                0,
                format!("Cookie 片段缺少 '='：{token}（期望 k=v; k2=v2 形态）"),
            ));
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::fatal(0, format!("Cookie 片段缺少名字：{token}")));
        }
        set.insert(name, trim_quotes(value.trim()));
    }
    Ok(set)
}

/// JSON 对象形态。值接受字符串/数字/布尔（兼容手写与扩展导出），
/// 对象/数组/null 明确拒绝（无法表达为 cookie 值）。
fn parse_cookie_json(body: &str) -> Result<CookieSet> {
    let value: Value = serde_json::from_str(body)
        .map_err(|e| Error::fatal(0, format!("Cookie JSON 解析失败: {e}")))?;
    let Value::Object(map) = value else {
        return Err(Error::fatal(
            0,
            "Cookie JSON 必须是对象 {name: value}（如 {\"SESSDATA\":\"…\"}）",
        ));
    };
    let mut set = CookieSet::new();
    for (name, value) in map {
        let value = match value {
            Value::String(s) => s,
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            other => {
                return Err(Error::fatal(
                    0,
                    format!("Cookie JSON 字段 {name} 的值必须是字符串/数字/布尔，实际是 {other}"),
                ))
            }
        };
        set.insert(name, value);
    }
    Ok(set)
}

/// 去掉包裹值的一对双引号（用户从某些工具复制时常见）。
fn trim_quotes(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

/// 单条 Set-Cookie 的结构化视图（保留属性，供收割与诊断）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetCookie {
    /// cookie 名。
    pub name: String,
    /// cookie 值（原样，不解码）。
    pub value: String,
    /// 规范化后的域（见 [`normalize_domain`]）。
    pub domain: String,
    /// 路径（缺省 `/`）。
    pub path: String,
    /// Secure 属性。
    pub secure: bool,
    /// HttpOnly 属性。
    pub http_only: bool,
    /// Max-Age 属性（秒；无则 None）。
    pub max_age: Option<i64>,
    /// Expires 属性原文（不解析成时间，避免引时间库）。
    pub expires: Option<String>,
    /// SameSite 属性原文。
    pub same_site: Option<String>,
}

/// 解析一条 Set-Cookie 头。
///
/// - 缺 Domain 时用 `default_domain`（请求 host；B站登录 cookie 都带 Domain）；
/// - 属性名大小写不敏感，未知属性忽略（前向兼容）；
/// - 值里的 `=` 全保留（SESSDATA 是 URL 编码串，可能带 `%3D` 但不会裸 `=`；
///   仍用 split_once 保证不截断）。
pub fn parse_set_cookie(header: &str, default_domain: &str) -> Result<SetCookie> {
    let mut parts = header.split(|c: char| c == ';');
    let first = parts.next().unwrap_or("").trim();
    let Some((name, value)) = first.split_once('=') else {
        return Err(Error::fatal(0, format!("Set-Cookie 缺少 '='：{header}")));
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::fatal(0, format!("Set-Cookie 缺少名字：{header}")));
    }
    let mut cookie = SetCookie {
        name: name.to_owned(),
        value: value.trim().to_owned(),
        domain: normalize_domain(default_domain),
        path: DEFAULT_COOKIE_PATH.to_owned(),
        secure: false,
        http_only: false,
        max_age: None,
        expires: None,
        same_site: None,
    };
    for attr in parts {
        let attr = attr.trim();
        if attr.is_empty() {
            continue;
        }
        let (key, val) = match attr.split_once('=') {
            Some((key, val)) => (key.trim(), val.trim()),
            None => (attr, ""),
        };
        match key.to_ascii_lowercase().as_str() {
            "domain" => {
                if !val.is_empty() {
                    cookie.domain = normalize_domain(val);
                }
            }
            "path" => {
                if val.starts_with('/') {
                    cookie.path = val.to_owned();
                }
            }
            "max-age" => {
                if let Ok(secs) = val.parse::<i64>() {
                    cookie.max_age = Some(secs);
                }
            }
            "expires" => cookie.expires = Some(val.to_owned()),
            "samesite" => cookie.same_site = Some(val.to_owned()),
            "secure" => cookie.secure = true,
            "httponly" => cookie.http_only = true,
            _ => {}
        }
    }
    Ok(cookie)
}

/// 域规范化：`bilibili.com` / `.bilibili.com` → `.bilibili.com`（全子域可见）；
/// 其它 host 原样保留（net 以 `Domain=<host>` 安装，等价 host 域 cookie）。
pub fn normalize_domain(domain: &str) -> String {
    let host = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    if host.is_empty() || host == "bilibili.com" {
        DEFAULT_COOKIE_DOMAIN.to_owned()
    } else {
        host
    }
}

/// 登录 Set-Cookie 收割结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieHarvest {
    /// 本次响应真实下发的 cookie（按名排序，确定性）。
    pub cookies: Vec<CookieEntry>,
    /// 6 键判据中缺失的键（B站未来改键时暴露给上层告警）。
    pub missing: Vec<&'static str>,
}

impl CookieHarvest {
    /// 从原始 Set-Cookie 头列表收割（轮询成功响应的所有 Set-Cookie 全量传入）。
    ///
    /// 空值等价删除（浏览器语义）：从结果中移除同名 cookie。
    pub fn from_set_cookie_headers(headers: &[String], default_domain: &str) -> Result<Self> {
        let mut by_name: BTreeMap<String, CookieEntry> = BTreeMap::new();
        for header in headers {
            let cookie = parse_set_cookie(header, default_domain)?;
            if cookie.value.is_empty() {
                by_name.remove(&cookie.name);
            } else {
                by_name.insert(
                    cookie.name.clone(),
                    CookieEntry::new(&cookie.name, &cookie.value, &cookie.domain, &cookie.path),
                );
            }
        }
        let missing = HARVEST_COOKIE_KEYS
            .iter()
            .filter(|key| !by_name.contains_key(**key))
            .copied()
            .collect();
        Ok(Self {
            cookies: by_name.into_values().collect(),
            missing,
        })
    }

    /// 按名取收割到的 cookie。
    pub fn get(&self, name: &str) -> Option<&CookieEntry> {
        self.cookies.iter().find(|c| c.name == name)
    }

    /// 6 键是否全部下发（M0 B1 形态）。
    pub fn is_complete(&self) -> bool {
        self.missing.is_empty()
    }

    /// SESSDATA 值（登录成功判据；缺失返回 None）。
    pub fn sessdata(&self) -> Option<&str> {
        self.get(SESSDATA).map(|c| c.value.as_str())
    }

    /// 转 CookieSet 视图（便于与粘贴路径共用校验）。
    pub fn to_cookie_set(&self) -> CookieSet {
        let mut set = CookieSet::new();
        for cookie in &self.cookies {
            set.insert(cookie.name.clone(), cookie.value.clone());
        }
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn six_key_headers() -> Vec<String> {
        vec![
            "SESSDATA=ab%2Ccd%2Cef; Path=/; Domain=bilibili.com; Expires=Wed, 15 Nov 2023 07:34:10 GMT; HttpOnly; Secure".to_owned(),
            "bili_jct=0123456789abcdef0123456789abcdef; Path=/; Domain=bilibili.com".to_owned(),
            "DedeUserID=123456789; Path=/; Domain=bilibili.com".to_owned(),
            "DedeUserID__ckMd5=abcdef1234567890; Path=/; Domain=bilibili.com".to_owned(),
            "sid=abcd1234; Path=/; Domain=bilibili.com".to_owned(),
            "default_sites=url%3Dhttps%253A%252F%252Fwww.bilibili.com; Path=/; Domain=bilibili.com".to_owned(),
        ]
    }

    #[test]
    fn parse_cookie_header_with_prefix() {
        let set = parse_cookie_input("Cookie: SESSDATA=abc; bili_jct=def").unwrap();
        assert_eq!(set.get(SESSDATA), Some("abc"));
        assert_eq!(set.get(BILI_JCT), Some("def"));
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn parse_cookie_header_prefix_case_insensitive() {
        let set = parse_cookie_input("  cOoKiE:SESSDATA=abc").unwrap();
        assert_eq!(set.get(SESSDATA), Some("abc"));
    }

    #[test]
    fn parse_plain_pairs_and_newlines() {
        let set = parse_cookie_input("SESSDATA=abc; bili_jct=def\r\nDedeUserID=42;").unwrap();
        assert_eq!(set.get(SESSDATA), Some("abc"));
        assert_eq!(set.get(BILI_JCT), Some("def"));
        assert_eq!(set.get(DEDE_USER_ID), Some("42"));
        assert_eq!(set.len(), 3);
    }

    #[test]
    fn parse_json_object_with_string_values() {
        let set =
            parse_cookie_input(r#"{"SESSDATA":"abc","bili_jct":"def","DedeUserID":"42"}"#).unwrap();
        assert_eq!(set.get(SESSDATA), Some("abc"));
        assert_eq!(set.get(DEDE_USER_ID), Some("42"));
    }

    #[test]
    fn parse_json_accepts_number_and_bool_scalars() {
        let set = parse_cookie_input(r#"{"SESSDATA":"abc","DedeUserID":42,"flag":true}"#).unwrap();
        assert_eq!(set.get(DEDE_USER_ID), Some("42"));
        assert_eq!(set.get("flag"), Some("true"));
    }

    #[test]
    fn parse_json_rejects_non_scalar_value() {
        let err = parse_cookie_input(r#"{"SESSDATA":"abc","bad":["x"]}"#).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
    }

    #[test]
    fn parse_rejects_without_sessdata() {
        let err = parse_cookie_input("bili_jct=def").unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
        assert!(err.message.contains("SESSDATA"));
    }

    #[test]
    fn parse_rejects_empty_sessdata_value() {
        let err = parse_cookie_input("SESSDATA=; bili_jct=def").unwrap_err();
        assert!(err.message.contains("SESSDATA"));
    }

    #[test]
    fn parse_rejects_empty_input() {
        let err = parse_cookie_input("   ").unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
    }

    #[test]
    fn parse_rejects_bad_json() {
        let err = parse_cookie_input("{not json").unwrap_err();
        assert!(err.message.contains("JSON"));
    }

    #[test]
    fn parse_rejects_token_without_equals() {
        let err = parse_cookie_input("SESSDATA=abc; garbage").unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Fatal);
    }

    #[test]
    fn parse_strips_wrapping_quotes() {
        let set = parse_cookie_input(r#"SESSDATA="abc"; bili_jct="def""#).unwrap();
        assert_eq!(set.get(SESSDATA), Some("abc"));
        assert_eq!(set.get(BILI_JCT), Some("def"));
    }

    #[test]
    fn last_duplicate_wins() {
        let set = parse_cookie_input("SESSDATA=old; SESSDATA=new").unwrap();
        assert_eq!(set.get(SESSDATA), Some("new"));
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn value_keeps_equals_and_percent_encoding() {
        let set = parse_cookie_input("SESSDATA=a=b%3D%2Cc; x=1").unwrap();
        assert_eq!(set.get(SESSDATA), Some("a=b%3D%2Cc"));
    }

    #[test]
    fn parse_set_cookie_full_attributes() {
        let sc = parse_set_cookie(
            "SESSDATA=v; Path=/; Domain=.bilibili.com; Expires=Wed, 15 Nov 2023 07:34:10 GMT; Max-Age=3600; HttpOnly; Secure; SameSite=Lax",
            "passport.bilibili.com",
        )
        .unwrap();
        assert_eq!(sc.name, "SESSDATA");
        assert_eq!(sc.value, "v");
        assert_eq!(sc.domain, ".bilibili.com");
        assert_eq!(sc.path, "/");
        assert_eq!(sc.max_age, Some(3600));
        assert!(sc.http_only);
        assert!(sc.secure);
        assert_eq!(sc.same_site.as_deref(), Some("Lax"));
        assert!(sc.expires.unwrap().contains("2023"));
    }

    #[test]
    fn parse_set_cookie_defaults_domain_and_path() {
        let sc = parse_set_cookie("x=y", "api.bilibili.com").unwrap();
        assert_eq!(sc.domain, "api.bilibili.com");
        assert_eq!(sc.path, "/");
        assert!(!sc.secure);
    }

    #[test]
    fn parse_set_cookie_rejects_malformed() {
        assert!(parse_set_cookie("noequals", "bilibili.com").is_err());
        assert!(parse_set_cookie("=v", "bilibili.com").is_err());
    }

    #[test]
    fn normalize_domain_variants() {
        assert_eq!(normalize_domain("bilibili.com"), ".bilibili.com");
        assert_eq!(normalize_domain(".bilibili.com"), ".bilibili.com");
        assert_eq!(normalize_domain(".BILIBILI.COM"), ".bilibili.com");
        assert_eq!(normalize_domain(""), ".bilibili.com");
        assert_eq!(
            normalize_domain("passport.bilibili.com"),
            "passport.bilibili.com"
        );
        assert_eq!(normalize_domain("example.com"), "example.com");
    }

    #[test]
    fn harvest_six_keys_complete() {
        let harvest =
            CookieHarvest::from_set_cookie_headers(&six_key_headers(), "passport.bilibili.com")
                .unwrap();
        assert!(harvest.is_complete(), "missing={:?}", harvest.missing);
        assert_eq!(harvest.cookies.len(), 6);
        assert_eq!(harvest.sessdata(), Some("ab%2Ccd%2Cef"));
        for c in &harvest.cookies {
            assert_eq!(c.domain, ".bilibili.com");
            assert_eq!(c.path, "/");
        }
        let names: Vec<&str> = harvest.cookies.iter().map(|c| c.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }

    #[test]
    fn harvest_reports_missing_keys() {
        let headers = vec!["SESSDATA=v; Domain=bilibili.com".to_owned()];
        let harvest =
            CookieHarvest::from_set_cookie_headers(&headers, "passport.bilibili.com").unwrap();
        assert!(!harvest.is_complete());
        assert!(harvest.missing.contains(&BILI_JCT));
        assert_eq!(harvest.missing.len(), 5);
    }

    #[test]
    fn harvest_empty_value_deletes_cookie() {
        let headers = vec![
            "SESSDATA=v; Domain=bilibili.com".to_owned(),
            "SESSDATA=; Domain=bilibili.com; Max-Age=0".to_owned(),
        ];
        let harvest =
            CookieHarvest::from_set_cookie_headers(&headers, "passport.bilibili.com").unwrap();
        assert!(harvest.get(SESSDATA).is_none());
    }

    #[test]
    fn harvest_to_cookie_set_and_header() {
        let harvest =
            CookieHarvest::from_set_cookie_headers(&six_key_headers(), "passport.bilibili.com")
                .unwrap();
        let set = harvest.to_cookie_set();
        assert_eq!(set.len(), 6);
        let header = set.to_cookie_header();
        assert!(header.contains("SESSDATA=ab%2Ccd%2Cef"));
        assert!(header.contains("; "));
    }

    #[test]
    fn cookie_set_to_net_entries_roundtrip() {
        let set = parse_cookie_input("SESSDATA=abc; bili_jct=def").unwrap();
        let entries = set.to_net_entries();
        assert_eq!(entries.len(), 2);
        for entry in &entries {
            assert_eq!(entry.domain, ".bilibili.com");
            assert_eq!(entry.path, "/");
        }
        let by_name: BTreeMap<&str, &str> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.value.as_str()))
            .collect();
        assert_eq!(by_name["SESSDATA"], "abc");
    }

    #[test]
    fn login_subset_keeps_only_known_keys() {
        let set = parse_cookie_input("SESSDATA=abc; buvid3=zzz; bili_jct=def").unwrap();
        let subset = set.login_subset();
        assert_eq!(subset.len(), 2);
        assert!(subset.get("buvid3").is_none());
    }
}
