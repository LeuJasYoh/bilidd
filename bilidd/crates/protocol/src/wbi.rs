//! WBI 签名 —— B站 Web 端部分接口要求的请求签名机制。
//!
//! 算法（公开资料 bilibili-API-collect）：
//! 1. 从 nav 接口 data.wbi_img.img_url / sub_url 两个 URL 提取文件名（去扩展名），
//!    各为 32 位 hex，拼接成 64 位 orig；
//! 2. 按固定混淆表 MIXIN_KEY_ENC_TAB 依次取 orig 的字符，前 32 个即 mixin_key；
//! 3. 每个参数值剔除 ! ' ( ) * 五个字符，追加 wts（秒级时间戳），按键名字典序排序；
//! 4. percent-encode（encodeURIComponent 语义：空格 → %20，未保留字符
//!    A-Za-z0-9-_.~ 原样，其余按 UTF-8 字节大写 %XX，'+' 编为 %2B）拼成 query；
//! 5. w_rid = MD5(query + mixin_key) 的 32 位小写 hex。
//!
//! 编码语义说明：在野存在两种实现——bilibili-API-collect 文档为 encodeURIComponent
//! 语义（空格 → %20），stanzhai 参考项目为 Python urlencode 语义（空格 → '+'）。
//! 本 crate 以文档可复算向量为准采用 %20；服务端对两种编码的容忍度待实测。

use md5::{Digest, Md5};
use serde_json::Value;

/// 固定混淆表：64 项，每项是 orig（img_key + sub_key，64 字符）的下标。
pub const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

/// mixin_key 字符数：取混淆表前 32 项。
pub const MIXIN_KEY_LEN: usize = 32;

/// WBI 签名错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WbiError {
    /// img_key / sub_key 长度不足 32 字符，无法推导 mixin_key。
    KeyTooShort { img_len: usize, sub_len: usize },
}

impl std::fmt::Display for WbiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::KeyTooShort { img_len, sub_len } => write!(
                f,
                "WBI signature key 长度不足：img_key={img_len}，sub_key={sub_len}（各需至少 32 字符）"
            ),
        }
    }
}

impl std::error::Error for WbiError {}

/// 推导 mixin_key：orig = img_key + sub_key，按混淆表取前 32 个字符。
///
/// 两个 key 正常各为 32 位 hex；此处只要求长度 ≥ 32（更长时仍按表取下标）。
pub fn mixin_key(img_key: &str, sub_key: &str) -> Result<String, WbiError> {
    let img: Vec<char> = img_key.chars().collect();
    let sub: Vec<char> = sub_key.chars().collect();
    if img.len() < MIXIN_KEY_LEN || sub.len() < MIXIN_KEY_LEN {
        return Err(WbiError::KeyTooShort {
            img_len: img.len(),
            sub_len: sub.len(),
        });
    }
    let orig: Vec<char> = img.into_iter().chain(sub).collect();
    Ok(MIXIN_KEY_ENC_TAB[..MIXIN_KEY_LEN]
        .iter()
        .map(|&i| orig[i])
        .collect())
}

/// enc_wbi 的结果：排序后的参数（含 wts、不含 w_rid）与签名。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedQuery {
    /// 按键名字典序排序的参数；值已剔除 !'()*，并含追加的 wts。
    pub params: Vec<(String, String)>,
    /// 32 位小写 hex 的 MD5 签名。
    pub w_rid: String,
}

impl SignedQuery {
    /// 完整 query 串：排序参数 + "&w_rid=<签名>"，可直接拼到 URL 之后。
    pub fn query(&self) -> String {
        let mut q = encode_query(&self.params);
        q.push_str("&w_rid=");
        q.push_str(&self.w_rid);
        q
    }
}

/// 对参数做 WBI 签名。
///
/// 约定（本 crate 自定）：入参中若已含 wts / w_rid 会被忽略——
/// wts 由本函数统一追加，w_rid 由签名生成，避免重复键。
pub fn enc_wbi<K: AsRef<str>, V: AsRef<str>>(
    params: &[(K, V)],
    img_key: &str,
    sub_key: &str,
    wts: u64,
) -> Result<SignedQuery, WbiError> {
    let key = mixin_key(img_key, sub_key)?;
    let mut cleaned: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (k.as_ref().to_owned(), sanitize_value(v.as_ref())))
        .filter(|(k, _)| k != "wts" && k != "w_rid")
        .collect();
    cleaned.push(("wts".to_owned(), wts.to_string()));
    // 键名字典序：String 的 Ord 按 UTF-8 字节逐字节比较，与 Python sorted 一致。
    cleaned.sort_by(|a, b| a.0.cmp(&b.0));
    let query = encode_query(&cleaned);
    let mut hasher = Md5::new();
    hasher.update(query.as_bytes());
    hasher.update(key.as_bytes());
    let w_rid = crate::hex_lower(&hasher.finalize());
    Ok(SignedQuery {
        params: cleaned,
        w_rid,
    })
}

/// 剔除参数值中的 ! ' ( ) * 五个字符（B站签名规范要求）。
fn sanitize_value(v: &str) -> String {
    v.chars()
        .filter(|c| !matches!(c, '!' | '\'' | '(' | ')' | '*'))
        .collect()
}

/// 拼接 k=v&k=v（键与值都做 percent-encode）。
fn encode_query(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// percent-encode 单分量（encodeURIComponent 语义）：
/// 未保留字符 A-Za-z0-9-_.~ 原样；其余（含空格与 '+'）按 UTF-8 字节大写 %XX，
/// 即空格 → %20、'+' → %2B。
fn percent_encode(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

/// 从 nav 接口响应的 data 节点提取 (img_key, sub_key)。
///
/// 取 wbi_img.img_url / sub_url 的最后路径段并去掉扩展名（如 .png）。
/// 任一字段缺失或为空时返回 None。纯 JSON 计算，不做任何网络请求。
pub fn wbi_keys_from_nav(data: &Value) -> Option<(String, String)> {
    let wbi_img = data.get("wbi_img")?;
    let img = url_stem(wbi_img.get("img_url")?.as_str()?)?;
    let sub = url_stem(wbi_img.get("sub_url")?.as_str()?)?;
    Some((img, sub))
}

/// URL → 文件名去扩展名：先去掉 query/fragment，再取最后路径段、去最后一个点号后缀。
fn url_stem(url: &str) -> Option<String> {
    let path = url.split(|c| c == '?' || c == '#').next().unwrap_or(url);
    let last = path.rsplit('/').next().unwrap_or(path);
    let stem = last.rsplit_once('.').map(|(s, _)| s).unwrap_or(last);
    if stem.is_empty() {
        None
    } else {
        Some(stem.to_owned())
    }
}
