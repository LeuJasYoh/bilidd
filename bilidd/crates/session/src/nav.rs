//! 登录校验：nav 响应解析（纯函数；HTTP 在 [`crate::login`]）。
//!
//! `GET api.bilibili.com/x/web-interface/nav` 是登录态的权威探针：
//! - code=0 + `data.isLogin=true` → 已登录（顺带 uname/mid）；
//! - **code=-101 → 未登录**（匿名 nav 的正常返回，M0 A1 实测；不是错误，
//!   不能当失败抛出去）；
//! - code 其它非 0（-352/-403/-412）→ 风控/失效，按契约分类（ReResolve）；
//! - code=0 但 `data.v_voucher` 非空 → 风控伪装成功（D7 四信号之一），ReResolve。
//!
//! 注意：nav 同时是 WBI 密钥来源（wbi_img.img_url/sub_url）；密钥治理属 net
//! 的 WbiKeyStore 职责，本模块不重复解析，保持单一职责。

use contract::{Error, Result};
use protocol::Response;
use serde::Deserialize;

/// 登录态探针。
pub const NAV_URL: &str = "https://api.bilibili.com/x/web-interface/nav";

/// 登录态快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NavInfo {
    /// 是否已登录。
    pub is_login: bool,
    /// 用户名（未登录为空串）。
    pub uname: String,
    /// 用户 mid（未登录/缺失为 None）。
    pub mid: Option<u64>,
}

impl NavInfo {
    /// 匿名/未登录状态。
    pub fn anonymous() -> Self {
        Self::default()
    }

    /// 已登录用户。
    pub fn user(uname: impl Into<String>, mid: Option<u64>) -> Self {
        Self {
            is_login: true,
            uname: uname.into(),
            mid,
        }
    }
}

/// nav 的 data wire 类型。
#[derive(Debug, Clone, Default, Deserialize)]
struct NavDataWire {
    #[serde(rename = "isLogin", default)]
    is_login: bool,
    #[serde(default)]
    uname: String,
    #[serde(default)]
    mid: u64,
    /// 风控 voucher（D7：code=0 也可能带，必须识破）。
    #[serde(default)]
    v_voucher: Option<String>,
}

/// 解析 nav 响应。
///
/// - -101 → 匿名（正常结果）；
/// - 其它非 0 → 契约分类错误；
/// - code=0 但带 voucher → ReResolve（风控伪装成功）；
/// - isLogin=false（code=0）→ 匿名（部分环境匿名返回 code=0）。
pub fn parse_nav(body: &str) -> Result<NavInfo> {
    let envelope: Response<NavDataWire> =
        serde_json::from_str(body).map_err(|e| super::json_decode_error("nav", &e))?;
    if envelope.code == -101 {
        return Ok(NavInfo::anonymous());
    }
    if envelope.code != 0 {
        return Err(super::bili_error(envelope.code, &envelope.message));
    }
    let data = envelope
        .data
        .ok_or_else(|| Error::retry_block(0, "nav 响应缺少 data 字段"))?;
    if let Some(voucher) = data.v_voucher.as_deref().filter(|v| !v.is_empty()) {
        return Err(Error::re_resolve(
            0,
            format!(
                "nav 响应含风控 voucher（{}…），登录态不可信",
                &voucher[..voucher.len().min(16)]
            ),
        ));
    }
    if !data.is_login {
        return Ok(NavInfo::anonymous());
    }
    Ok(NavInfo::user(
        data.uname,
        (data.mid > 0).then_some(data.mid),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_code_minus_101_is_not_an_error() {
        let nav = parse_nav(
            r#"{"code":-101,"message":"账号未登录","ttl":1,"data":{"isLogin":false,"uname":"","mid":0,"wbi_img":{"img_url":"https://i0.hdslb.com/bfs/wbi/abc.png","sub_url":"https://i0.hdslb.com/bfs/wbi/def.png"}}}"#,
        )
        .unwrap();
        assert_eq!(nav, NavInfo::anonymous());
    }

    #[test]
    fn logged_in_parses_uname_and_mid() {
        let nav = parse_nav(
            r#"{"code":0,"message":"0","ttl":1,"data":{"isLogin":true,"uname":"端粒酶劫","mid":123456789,"wbi_img":{"img_url":"https://i0.hdslb.com/bfs/wbi/abc.png","sub_url":"https://i0.hdslb.com/bfs/wbi/def.png"}}}"#,
        )
        .unwrap();
        assert!(nav.is_login);
        assert_eq!(nav.uname, "端粒酶劫");
        assert_eq!(nav.mid, Some(123_456_789));
    }

    #[test]
    fn code_zero_islogin_false_is_anonymous() {
        let nav = parse_nav(r#"{"code":0,"data":{"isLogin":false}}"#).unwrap();
        assert!(!nav.is_login);
    }

    #[test]
    fn voucher_disguised_success_is_re_resolve() {
        let err = parse_nav(
            r#"{"code":0,"data":{"isLogin":true,"uname":"x","mid":1,"v_voucher":"voucher_abc123"}}"#,
        )
        .unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
    }

    #[test]
    fn risk_code_maps_to_re_resolve() {
        let err = parse_nav(r#"{"code":-352,"message":"风控校验失败"}"#).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::ReResolve);
        assert_eq!(err.code, -352);
    }

    #[test]
    fn missing_data_is_retry_block() {
        let err = parse_nav(r#"{"code":0,"message":"0"}"#).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }

    #[test]
    fn malformed_json_is_retry_block() {
        let err = parse_nav("<html></html>").unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }
}
