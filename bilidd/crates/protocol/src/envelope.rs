//! B站 API 响应信封。
//!
//! 普通接口返回 {code, message, data}；PGC（番剧/影视）接口返回
//! {code, message, result}。code == 0 表示成功，非 0 为业务错误。
//!
//! ## 缺省策略（本 crate 自定，特此文档化）
//!
//! - 缺 code：默认 -1，**按业务错误处理**——宁可把异常响应误报为错误，
//!   也不能把缺少状态码的响应当成功；
//! - 缺 message：默认空字符串；
//! - 缺 data / result：为 None；code == 0 但载荷缺失时，into_data / into_result
//!   返回 code = -1 的 ApiError（视为畸形响应）。
//!
//! ## 风控 voucher 检测
//!
//! WBI 签名失败等风控场景下，服务端可能返回 code=0 但 data.v_voucher="voucher_..."
//! （也可能 -352 带 voucher），仅看 code 会把风控响应当成功。调用方应配合
//! voucher_from_data 检测载荷中的 voucher。注意：完整熔断还须检查响应头
//! x-bili-gaia-vvoucher——响应头不在本纯函数 crate 范围内，由后续 net crate 处理。

use serde::Deserialize;
use serde_json::Value;

/// 业务错误：code != 0，或 code == 0 但载荷缺失。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// B站业务状态码（0 表示成功；-1 为本 crate 的缺省/畸形响应哨兵值）。
    pub code: i64,
    /// 服务端错误消息（可能为空）。
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() {
            write!(f, "B站业务错误 code={}", self.code)
        } else {
            write!(f, "B站业务错误 code={}: {}", self.code, self.message)
        }
    }
}

impl std::error::Error for ApiError {}

/// 缺 code 时的默认值：-1（按错误处理，见模块文档）。
fn default_code() -> i64 {
    -1
}

/// 从响应载荷中检测风控 voucher：取 data.v_voucher 的非空字符串值。
///
/// 入参为信封的 data/result 节点本身（不是整个信封）。字段缺失、非字符串
/// 或空串均返回 None。纯 JSON 计算；is_ok() 只检查 code，调用方须另行
/// 用本函数排查 code=0 的风控响应（见模块文档）。
pub fn voucher_from_data(data: &Value) -> Option<String> {
    let v = data.get("v_voucher")?.as_str()?;
    if v.is_empty() {
        None
    } else {
        Some(v.to_owned())
    }
}

/// 普通响应信封：{code, message, data}。
#[derive(Debug, Clone, Deserialize)]
pub struct Response<T> {
    /// 业务状态码；缺失时默认 -1。
    #[serde(default = "default_code")]
    pub code: i64,
    /// 服务端消息；缺失时默认空串。
    #[serde(default)]
    pub message: String,
    /// 业务载荷；错误响应中常缺失，故为 Option。
    pub data: Option<T>,
}

impl<T> Response<T> {
    /// code == 0 即视为成功（不检查载荷是否存在）。
    pub fn is_ok(&self) -> bool {
        self.code == 0
    }

    /// 取出业务载荷：code != 0 → 业务错误；code == 0 但缺 data → 畸形响应错误。
    pub fn into_data(self) -> Result<T, ApiError> {
        if self.code != 0 {
            return Err(ApiError {
                code: self.code,
                message: self.message,
            });
        }
        self.data.ok_or(ApiError {
            code: -1,
            message: "响应缺少 data 字段".to_owned(),
        })
    }
}

/// PGC 响应信封：{code, message, result}（番剧/影视等接口）。
#[derive(Debug, Clone, Deserialize)]
pub struct PgcResponse<T> {
    /// 业务状态码；缺失时默认 -1。
    #[serde(default = "default_code")]
    pub code: i64,
    /// 服务端消息；缺失时默认空串。
    #[serde(default)]
    pub message: String,
    /// 业务载荷（PGC 用 result 字段）；错误响应中常缺失，故为 Option。
    pub result: Option<T>,
}

impl<T> PgcResponse<T> {
    /// code == 0 即视为成功（不检查载荷是否存在）。
    pub fn is_ok(&self) -> bool {
        self.code == 0
    }

    /// 取出业务载荷：code != 0 → 业务错误；code == 0 但缺 result → 畸形响应错误。
    pub fn into_result(self) -> Result<T, ApiError> {
        if self.code != 0 {
            return Err(ApiError {
                code: self.code,
                message: self.message,
            });
        }
        self.result.ok_or(ApiError {
            code: -1,
            message: "响应缺少 result 字段".to_owned(),
        })
    }
}
