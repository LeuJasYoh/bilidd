//! 扫码登录协议：generate / poll 响应解析与状态映射（纯函数）。
//!
//! 协议要点（`design/M0-协议文档调研.md` §1，M0 B1 实测背书）：
//!
//! - generate：GET qrcode/generate → `data.url`（二维码内容，交给 CLI 用 qrcode crate
//!   渲染成图）+ `data.qrcode_key`（32 字符轮询凭据，180 秒有效）；
//! - poll：GET qrcode/poll?qrcode_key=… → **根 code 恒 0，真正的状态在
//!   `data.code`**：
//!
//!   | data.code | 含义 |
//!   | --- | --- |
//!   | 0 | 登录成功（响应 Set-Cookie 下发凭证 + data.refresh_token 非空） |
//!   | 86101 | 未扫码 |
//!   | 86090 | 已扫码待确认 |
//!   | 86038 | 二维码已过期（180 秒超时） |
//!
//!   只判根 code 会把“未扫码/已过期”误判成成功——这是必须踩住的历史坑
//!   （bilidowndown 踩过类似坑，见 analysis 报告）。
//! - 未知正数状态码归为过期（重新生成二维码代价极低；宁可让用户重扫，也绝不
//!   把未知响应当成功）。
//!
//! 本模块只做解析/映射；HTTP 编排在 [`crate::login`]，二维码渲染是 CLI 的事。

use contract::{Error, Result};
use protocol::Response;
use serde::Deserialize;

/// 申请二维码。
pub const QR_GENERATE_URL: &str =
    "https://passport.bilibili.com/x/passport-login/web/qrcode/generate";
/// 轮询扫码状态。
pub const QR_POLL_URL: &str = "https://passport.bilibili.com/x/passport-login/web/qrcode/poll";
/// 二维码有效期（秒）：文档 180 秒，M0 B1 实测一致。
pub const QR_TTL_SECONDS: u64 = 180;
/// 建议轮询间隔（毫秒）：M0 B1 实测 2 秒、无风控；调用方负责 sleep。
pub const QR_POLL_INTERVAL_MS: u64 = 2000;

/// 申请二维码的可选参数（B站 Web 前端同款埋点；文档称无必填参数）。
pub fn qr_generate_params() -> Vec<(String, String)> {
    vec![
        ("source".to_owned(), "main-fe-header".to_owned()),
        ("go_url".to_owned(), "https://www.bilibili.com/".to_owned()),
        ("web_location".to_owned(), "333.1007".to_owned()),
    ]
}

/// 轮询参数。
pub fn qr_poll_params(qrcode_key: &str) -> Vec<(String, String)> {
    vec![("qrcode_key".to_owned(), qrcode_key.to_owned())]
}

/// 二维码申请结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCodeInfo {
    /// 二维码内容 URL（交给 CLI 渲染成二维码图片/终端码）。
    pub url: String,
    /// 轮询凭据（32 字符）。
    pub qrcode_key: String,
}

/// generate 的 data 载荷（serde wire 类型）。
#[derive(Debug, Clone, Deserialize)]
struct QrGenerateDataWire {
    url: String,
    qrcode_key: String,
}

/// 解析 generate 响应。
pub fn parse_qr_generate(body: &str) -> Result<QrCodeInfo> {
    let envelope: Response<QrGenerateDataWire> =
        serde_json::from_str(body).map_err(|e| super::json_decode_error("二维码 generate", &e))?;
    if envelope.code != 0 {
        return Err(super::bili_error(envelope.code, &envelope.message));
    }
    let data = envelope
        .data
        .ok_or_else(|| Error::retry_block(0, "二维码 generate 响应缺少 data 字段"))?;
    if data.url.is_empty() || data.qrcode_key.is_empty() {
        return Err(Error::retry_block(
            0,
            "二维码 generate 响应 url/qrcode_key 为空",
        ));
    }
    Ok(QrCodeInfo {
        url: data.url,
        qrcode_key: data.qrcode_key,
    })
}

/// 扫码轮询状态（内层 data.code 的语义映射）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrPollStatus {
    /// 0：登录成功。
    Success,
    /// 86101：未扫码。
    WaitingForScan,
    /// 86090：已扫码待确认。
    WaitingForConfirmation,
    /// 86038（及其它未知正数码）：二维码过期，需重新生成。
    Expired,
    /// 内层 data.code 缺失（异常响应，不能当成功）。
    Malformed,
}

impl QrPollStatus {
    /// data.code → 状态（纯映射）。
    pub fn from_code(code: i64) -> Self {
        match code {
            0 => Self::Success,
            86101 => Self::WaitingForScan,
            86090 => Self::WaitingForConfirmation,
            86038 => Self::Expired,
            -1 => Self::Malformed,
            _ => Self::Expired,
        }
    }

    /// 是否终态（成功或过期；Malformed 也按终态报错处理）。
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Success | Self::Expired | Self::Malformed)
    }

    /// data.code 的原始数值（诊断用）。
    pub fn code(self) -> i64 {
        match self {
            Self::Success => 0,
            Self::WaitingForScan => 86101,
            Self::WaitingForConfirmation => 86090,
            Self::Expired => 86038,
            Self::Malformed => -1,
        }
    }
}

/// 轮询响应解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrPollData {
    /// 状态映射结果。
    pub status: QrPollStatus,
    /// 登录成功时的 refresh_token（M2 刷新必需凭证；未登录为空 → None）。
    pub refresh_token: Option<String>,
    /// 登录时间（服务端毫秒时间戳；无 → None）。
    pub timestamp_ms: Option<u64>,
    /// 游戏分站跨域登录 URL（可交叉校验 cookie 齐全；无 → None）。
    pub cross_domain_url: Option<String>,
    /// 状态消息原文。
    pub message: String,
}

/// 内层 data 的 wire 类型。**缺省 code = -1（Malformed）**：缺字段的响应绝不
/// 能落进 “0 = 成功” 分支（protocol::Response 的同一缺省策略）。
#[derive(Debug, Clone, Deserialize)]
struct QrPollDataWire {
    #[serde(default = "missing_code")]
    code: i64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    timestamp: u64,
    #[serde(default)]
    url: String,
}

/// 缺 code 的哨兵值：-1 = 畸形响应。
fn missing_code() -> i64 {
    -1
}

/// 解析 poll 响应（外层信封 + 内层 data.code 双层检查）。
pub fn parse_qr_poll(body: &str) -> Result<QrPollData> {
    let envelope: Response<QrPollDataWire> =
        serde_json::from_str(body).map_err(|e| super::json_decode_error("二维码 poll", &e))?;
    // 文档：根 code 恒 0；但畸形/风控响应仍要按业务错误处理。
    if envelope.code != 0 {
        return Err(super::bili_error(envelope.code, &envelope.message));
    }
    let data = envelope
        .data
        .ok_or_else(|| Error::retry_block(0, "二维码 poll 响应缺少 data 字段"))?;
    let status = QrPollStatus::from_code(data.code);
    if status == QrPollStatus::Malformed {
        return Err(Error::retry_block(
            0,
            "二维码 poll 响应缺少内层 data.code（不能误判为成功）",
        ));
    }
    Ok(QrPollData {
        status,
        refresh_token: (!data.refresh_token.is_empty()).then_some(data.refresh_token),
        timestamp_ms: (data.timestamp > 0).then_some(data.timestamp),
        cross_domain_url: (!data.url.is_empty()).then_some(data.url),
        message: data.message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GENERATE_OK: &str = r#"{"code":0,"message":"0","ttl":1,"data":{"url":"https://passport.bilibili.com/h5-app/passport/login/scan?navhide=1&qrcode_key=4f1a2b3c4d5e6f708192a3b4c5d6e7f8","qrcode_key":"4f1a2b3c4d5e6f708192a3b4c5d6e7f8"}}"#;

    #[test]
    fn generate_parses_url_and_key() {
        let info = parse_qr_generate(GENERATE_OK).unwrap();
        assert!(info.url.contains("qrcode_key="));
        assert_eq!(info.qrcode_key, "4f1a2b3c4d5e6f708192a3b4c5d6e7f8");
    }

    #[test]
    fn generate_root_error_is_business_error() {
        let err =
            parse_qr_generate(r#"{"code":-400,"message":"请求错误","data":null}"#).unwrap_err();
        assert_eq!(err.code, -400);
        assert!(err.message.contains("请求错误"));
    }

    #[test]
    fn generate_missing_data_is_retry_block() {
        let err = parse_qr_generate(r#"{"code":0,"message":"0"}"#).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }

    #[test]
    fn generate_empty_key_is_retry_block() {
        let err =
            parse_qr_generate(r#"{"code":0,"data":{"url":"u","qrcode_key":""}}"#).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }

    #[test]
    fn poll_status_mapping_table() {
        assert_eq!(QrPollStatus::from_code(0), QrPollStatus::Success);
        assert_eq!(QrPollStatus::from_code(86101), QrPollStatus::WaitingForScan);
        assert_eq!(
            QrPollStatus::from_code(86090),
            QrPollStatus::WaitingForConfirmation
        );
        assert_eq!(QrPollStatus::from_code(86038), QrPollStatus::Expired);
        assert_eq!(QrPollStatus::from_code(-1), QrPollStatus::Malformed);
        assert_eq!(QrPollStatus::from_code(86100), QrPollStatus::Expired);
        assert_eq!(QrPollStatus::from_code(-101), QrPollStatus::Expired);
    }

    #[test]
    fn poll_status_code_roundtrip() {
        for status in [
            QrPollStatus::Success,
            QrPollStatus::WaitingForScan,
            QrPollStatus::WaitingForConfirmation,
            QrPollStatus::Expired,
            QrPollStatus::Malformed,
        ] {
            assert_eq!(QrPollStatus::from_code(status.code()), status);
        }
    }

    #[test]
    fn poll_waiting_for_scan() {
        let data = parse_qr_poll(
            r#"{"code":0,"message":"0","ttl":1,"data":{"code":86101,"message":"","refresh_token":"","timestamp":0,"url":""}}"#,
        )
        .unwrap();
        assert_eq!(data.status, QrPollStatus::WaitingForScan);
        assert!(data.refresh_token.is_none());
        assert!(data.timestamp_ms.is_none());
        assert!(data.cross_domain_url.is_none());
    }

    #[test]
    fn poll_scanned_waiting_confirmation() {
        let data = parse_qr_poll(
            r#"{"code":0,"data":{"code":86090,"message":"已扫码","refresh_token":""}}"#,
        )
        .unwrap();
        assert_eq!(data.status, QrPollStatus::WaitingForConfirmation);
        assert_eq!(data.message, "已扫码");
    }

    #[test]
    fn poll_expired() {
        let data =
            parse_qr_poll(r#"{"code":0,"data":{"code":86038,"message":"二维码已失效"}}"#).unwrap();
        assert_eq!(data.status, QrPollStatus::Expired);
        assert!(data.status.is_terminal());
    }

    #[test]
    fn poll_success_extracts_all_fields() {
        let data = parse_qr_poll(
            r#"{"code":0,"message":"0","ttl":1,"data":{"code":0,"message":"","refresh_token":"0123456789abcdef0123456789abcdef","timestamp":1796480981000,"url":"https://passport.biligame.com/crossDomain?DedeUserID=1"}}"#,
        )
        .unwrap();
        assert_eq!(data.status, QrPollStatus::Success);
        assert_eq!(
            data.refresh_token.as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        assert_eq!(data.timestamp_ms, Some(1_796_480_981_000));
        assert!(data.cross_domain_url.unwrap().contains("crossDomain"));
    }

    #[test]
    fn poll_missing_inner_code_never_succeeds() {
        let err = parse_qr_poll(r#"{"code":0,"data":{"message":""}}"#).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
        assert!(err.message.contains("data.code"));
    }

    #[test]
    fn poll_root_error_is_business_error() {
        let err = parse_qr_poll(r#"{"code":-412,"message":"请求被拦截"}"#).unwrap_err();
        assert_eq!(err.code, -412);
    }

    #[test]
    fn poll_malformed_json_is_retry_block() {
        let err = parse_qr_poll("<html>风控页</html>").unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::RetryBlock);
    }

    #[test]
    fn query_params_are_documented() {
        let poll = qr_poll_params("key");
        assert_eq!(poll, vec![("qrcode_key".to_owned(), "key".to_owned())]);
        let gen = qr_generate_params();
        assert!(gen.iter().any(|(k, _)| k == "source"));
        assert!(gen.iter().any(|(k, _)| k == "go_url"));
    }
}
