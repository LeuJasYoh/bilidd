//! 重试分类与风控信号检测。
//!
//! 三分类的脊椎在 contract：HTTP 状态默认分类（Error::from_http_status）与
//! B站业务码默认分类（Error::from_bili_code）已由契约层给出——
//! 403/401 → ReResolve（URL 过期/风控，回 resolver 重取，绝不重试死链接）；
//! 5xx/408/429 → RetryBlock（原地退避重试）；404 → Fatal。
//! 本模块补齐两块：
//!
//! 1. **传输错误分类**：reqwest::Error 没有状态码，按错误特征映射三分类。
//!    纯核心 transport_kind 可离线穷举测试（protocol 范式）。
//! 2. **风控四信号检测**（设计草案 D7 细化 / M0 报告）：HTTP 状态 + 根 code +
//!    data.v_voucher + x-bili-gaia-vvoucher 头。Wave1 只做纯检测，
//!    熔断动作留给 M2（guard::CircuitBreaker 接口位）。

use contract::{Error, ErrorKind, Result};
use reqwest::header::HeaderMap;
use serde_json::Value;

/// B站风控响应头（gaia 拦截时下发 voucher，M0 报告设防信号）。
pub const GAIA_VOUCHER_HEADER: &str = "x-bili-gaia-vvoucher";

/// 传输错误 → contract::Error（code=0：传输层没有状态码）。
///
/// 映射意图：builder（URL/头非法）与 redirect（重定向循环）是配置/协议问题，
/// 重试无意义 → Fatal；超时/连接失败/响应体读取或解码失败是传输抖动 → RetryBlock；
/// 其余未识别传输错误默认可重试（宁可多试一次，不把抖动当绝症）。
pub fn from_transport(err: &reqwest::Error) -> Error {
    let kind = transport_kind(err.is_builder(), err.is_redirect());
    // 带上根因链（连接被重置/超时/代理失败…）——用户排障要人话，而不是
    // 只有一句 "error sending request"（风控/断网场景尤其需要区分）。
    let mut detail = err.to_string();
    let mut source = std::error::Error::source(err);
    let mut depth = 0;
    while let Some(cause) = source {
        if depth >= 5 {
            break;
        }
        detail.push_str("；根因: ");
        detail.push_str(&cause.to_string());
        source = cause.source();
        depth += 1;
    }
    Error::new(kind, 0, format!("传输错误: {detail}"))
}

/// 纯核心：传输错误特征 → 三分类。离线穷举测试用。
pub fn transport_kind(is_builder: bool, is_redirect: bool) -> ErrorKind {
    if is_builder || is_redirect {
        ErrorKind::Fatal
    } else {
        ErrorKind::RetryBlock
    }
}

/// HTTP 状态错误（带 URL 上下文），分类委托 contract::Error::from_http_status。
/// 416 的 ±100B 容差由 engine 单独处理（契约注释），net 不做特判。
pub fn status_error(status: u16, url: &str) -> Error {
    let mut e = Error::from_http_status(status);
    e.message = format!("HTTP {status} ({url})");
    e
}

/// 检查响应状态：非 2xx → 按 contract 默认分类报错；2xx 原样返回供调用方读体。
pub async fn check_status(resp: reqwest::Response, url: &str) -> Result<reqwest::Response> {
    let status = resp.status();
    if !status.is_success() {
        return Err(status_error(status.as_u16(), url));
    }
    Ok(resp)
}

/// 从响应头提取 gaia voucher（纯函数）：缺失/非可见 ASCII/空串 → None。
pub fn gaia_voucher(headers: &HeaderMap) -> Option<String> {
    headers
        .get(GAIA_VOUCHER_HEADER)?
        .to_str()
        .ok()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// 风控四信号（D7）：熔断器（M2）的输入快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RiskSignals {
    /// HTTP 状态码（412 = gaia 风控拦截）。
    pub http_status: u16,
    /// B站根业务码（-352/-403/-412 为风控族）。
    pub bili_code: Option<i64>,
    /// data.v_voucher（code=0 也可能带 voucher 的隐性风控）。
    pub data_voucher: Option<String>,
    /// x-bili-gaia-vvoucher 响应头。
    pub gaia_voucher: Option<String>,
}

impl RiskSignals {
    /// 从响应各部件组装四信号（纯函数）。data 为信封的 data/result 节点本身。
    pub fn detect(
        status: u16,
        code: Option<i64>,
        data: Option<&Value>,
        headers: &HeaderMap,
    ) -> Self {
        Self {
            http_status: status,
            bili_code: code,
            data_voucher: data.and_then(protocol::voucher_from_data),
            gaia_voucher: gaia_voucher(headers),
        }
    }

    /// 从一次完整 HTTP 响应组装四信号（纯函数，离线可测）：
    /// 状态 + 响应头 + 可选响应体——体是 JSON 时才可能带根 code / data.v_voucher。
    ///
    /// 覆盖两种 W 形态：`{code, data}` 普通信封与 `{code, result}` PGC 信封；
    /// 非 JSON / 缺字段 / 错类型一律退化为"该信号为空"（不误报、不 panic）。
    pub fn from_response(status: u16, headers: &HeaderMap, body: Option<&str>) -> Self {
        let parsed: Option<Value> = body.and_then(|text| serde_json::from_str(text).ok());
        let code = parsed
            .as_ref()
            .and_then(|value| value.get("code"))
            .and_then(Value::as_i64);
        let data = parsed
            .as_ref()
            .and_then(|value| value.get("data").or_else(|| value.get("result")));
        Self::detect(status, code, data, headers)
    }

    /// 是否命中风控（任一信号即触发；M2 熔断器据此冷却退避而非傻重试）。
    pub fn is_risk_control(&self) -> bool {
        self.http_status == 412
            || matches!(self.bili_code, Some(-352 | -403 | -412))
            || self.data_voucher.is_some()
            || self.gaia_voucher.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderName, HeaderValue};

    // ---------- HTTP 状态分类（经 contract 默认表，net 侧钉死行为） ----------

    #[test]
    fn http_status_retry_block() {
        for s in [408, 429, 500, 502, 503, 504, 599] {
            assert_eq!(
                Error::from_http_status(s).kind,
                ErrorKind::RetryBlock,
                "status {s}"
            );
        }
    }

    #[test]
    fn http_status_re_resolve() {
        for s in [401, 403] {
            assert_eq!(
                Error::from_http_status(s).kind,
                ErrorKind::ReResolve,
                "status {s}"
            );
        }
    }

    #[test]
    fn http_status_fatal() {
        // 404 确认不存在；416 默认 Fatal（engine 另有容差）；400 参数错误。
        for s in [400, 404, 416, 301] {
            assert_eq!(
                Error::from_http_status(s).kind,
                ErrorKind::Fatal,
                "status {s}"
            );
        }
    }

    #[test]
    fn status_error_carries_url_and_code() {
        let e = status_error(403, "https://upos.example.com/v.m4s");
        assert_eq!(e.kind, ErrorKind::ReResolve);
        assert_eq!(e.code, 403);
        assert!(e.message.contains("403"));
        assert!(e.message.contains("upos.example.com"));
    }

    // ---------- B站业务码分类 ----------

    #[test]
    fn bili_code_re_resolve() {
        for c in [-352, -412, -403, -101] {
            assert_eq!(
                Error::from_bili_code(c, "x").kind,
                ErrorKind::ReResolve,
                "code {c}"
            );
        }
    }

    #[test]
    fn bili_code_fatal() {
        for c in [-404, -400, 0, 123] {
            assert_eq!(
                Error::from_bili_code(c, "x").kind,
                ErrorKind::Fatal,
                "code {c}"
            );
        }
    }

    // ---------- 传输错误分类（纯核心穷举） ----------

    #[test]
    fn transport_kind_table() {
        assert_eq!(transport_kind(true, false), ErrorKind::Fatal);
        assert_eq!(transport_kind(false, true), ErrorKind::Fatal);
        assert_eq!(transport_kind(true, true), ErrorKind::Fatal);
        assert_eq!(transport_kind(false, false), ErrorKind::RetryBlock);
    }

    #[tokio::test]
    async fn real_builder_error_is_fatal_no_network() {
        // 非法 URL 在构造期即失败，不会发出任何网络请求（离线安全）。
        let client = reqwest::Client::new();
        let err = client.get("::not-a-url::").send().await.unwrap_err();
        assert!(err.is_builder());
        let e = from_transport(&err);
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert_eq!(e.code, 0);
    }

    // ---------- 风控四信号 ----------

    fn headers_with(name: &str, value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
        h
    }

    #[test]
    fn gaia_voucher_extraction() {
        assert_eq!(
            gaia_voucher(&headers_with(GAIA_VOUCHER_HEADER, "voucher_abc")),
            Some("voucher_abc".to_owned())
        );
        assert_eq!(gaia_voucher(&HeaderMap::new()), None);
        assert_eq!(gaia_voucher(&headers_with(GAIA_VOUCHER_HEADER, "")), None);
        // 无关头不干扰。
        assert_eq!(gaia_voucher(&headers_with("x-other", "v")), None);
    }

    #[test]
    fn risk_signals_four_paths() {
        // 信号1：HTTP 412。
        assert!(RiskSignals::detect(412, None, None, &HeaderMap::new()).is_risk_control());
        // 信号2：根 code 风控族。
        for c in [-352, -403, -412] {
            assert!(
                RiskSignals::detect(200, Some(c), None, &HeaderMap::new()).is_risk_control(),
                "code {c}"
            );
        }
        // 信号3：code=0 但 data 带 v_voucher（隐性风控）。
        let data = serde_json::json!({"v_voucher": "voucher_xyz"});
        assert!(
            RiskSignals::detect(200, Some(0), Some(&data), &HeaderMap::new()).is_risk_control()
        );
        // 信号4：gaia 响应头。
        let h = headers_with(GAIA_VOUCHER_HEADER, "voucher_h");
        assert!(RiskSignals::detect(200, Some(0), None, &h).is_risk_control());
        // 正常响应不误报。
        assert!(!RiskSignals::detect(200, Some(0), None, &HeaderMap::new()).is_risk_control());
        assert!(!RiskSignals::detect(404, Some(-404), None, &HeaderMap::new()).is_risk_control());
    }

    #[test]
    fn risk_signals_detect_assembles_all_parts() {
        let data = serde_json::json!({"v_voucher": "v1"});
        let h = headers_with(GAIA_VOUCHER_HEADER, "v2");
        let s = RiskSignals::detect(412, Some(-352), Some(&data), &h);
        assert_eq!(s.http_status, 412);
        assert_eq!(s.bili_code, Some(-352));
        assert_eq!(s.data_voucher.as_deref(), Some("v1"));
        assert_eq!(s.gaia_voucher.as_deref(), Some("v2"));
        // 空 voucher 不算信号（protocol::voucher_from_data 语义）。
        let empty = serde_json::json!({"v_voucher": ""});
        assert_eq!(
            RiskSignals::detect(200, Some(0), Some(&empty), &HeaderMap::new()).data_voucher,
            None
        );
    }

    // ---------- 从响应体组装（M2 熔断器输入） ----------

    #[test]
    fn from_response_detects_root_code() {
        let body = r#"{"code":-352,"message":"风控校验失败"}"#;
        let s = RiskSignals::from_response(200, &HeaderMap::new(), Some(body));
        assert_eq!(s.bili_code, Some(-352));
        assert!(s.is_risk_control());
    }

    #[test]
    fn from_response_detects_data_and_result_voucher() {
        // 普通 data 信封。
        let data = r#"{"code":0,"data":{"v_voucher":"v1"}}"#;
        assert_eq!(
            RiskSignals::from_response(200, &HeaderMap::new(), Some(data))
                .data_voucher
                .as_deref(),
            Some("v1")
        );
        // PGC result 信封。
        let result = r#"{"code":0,"result":{"v_voucher":"v2"}}"#;
        assert_eq!(
            RiskSignals::from_response(200, &HeaderMap::new(), Some(result))
                .data_voucher
                .as_deref(),
            Some("v2")
        );
    }

    #[test]
    fn from_response_header_and_status_signals() {
        let h = headers_with(GAIA_VOUCHER_HEADER, "gv");
        let s = RiskSignals::from_response(200, &h, Some("not json"));
        assert_eq!(s.gaia_voucher.as_deref(), Some("gv"));
        assert!(s.is_risk_control());
        // 412 即便无体无头也命中。
        assert!(RiskSignals::from_response(412, &HeaderMap::new(), None).is_risk_control());
    }

    #[test]
    fn from_response_non_json_is_not_risk() {
        for body in [
            None,
            Some(""),
            Some("{\"code\":0,\"data\":null}"),
            Some("{\"code\":-404,\"message\":\"not found\"}"),
            Some("<html>error</html>"),
            Some(r#"[1,2,3]"#),
            Some(r#"{"code":"-352"}"#),
        ] {
            let s = RiskSignals::from_response(200, &HeaderMap::new(), body);
            assert!(!s.is_risk_control(), "{body:?} 不应误报风控: {s:?}");
        }
    }
}
