//! 内核错误类型与三分类。
//!
//! 失败语义三分类是 engine/net/resolver 协同的脊椎：
//! - RetryBlock：传输抖动/5xx/内容不足，原地退避重试；
//! - ReResolve：401/403/URL过期/持续低速，回 resolver 重新取流，绝不重试死链接；
//! - Fatal：404确认不存在/DRM/参数错误，直接失败。

use std::fmt;

/// 失败语义三分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// 原地退避重试（传输错误/5xx/内容不足）。
    RetryBlock,
    /// 回 resolver 重新取流（401/403/URL过期/风控/持续低速）。
    ReResolve,
    /// 直接失败（404/DRM/参数错误）。
    Fatal,
}

/// 内核统一错误。
#[derive(Debug, Clone)]
pub struct Error {
    /// 失败语义分类。
    pub kind: ErrorKind,
    /// B站业务码或 HTTP 状态码（无则 0）。
    pub code: i64,
    /// 人话错误消息。
    pub message: String,
}

impl Error {
    /// 构造错误。
    pub fn new(kind: ErrorKind, code: i64, message: impl Into<String>) -> Self {
        Self {
            kind,
            code,
            message: message.into(),
        }
    }

    /// 可重试块错误。
    pub fn retry_block(code: i64, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::RetryBlock, code, message)
    }

    /// 需重新取流错误。
    pub fn re_resolve(code: i64, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::ReResolve, code, message)
    }

    /// 致命错误。
    pub fn fatal(code: i64, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Fatal, code, message)
    }

    /// 从 HTTP 状态码做默认分类（下载侧；416 由 engine 单独容差处理）。
    ///
    /// 412 = IP 被服务端风控拦截（M0 文档 errcode.md），必须 ReResolve：
    /// 回解析阶段降温/换流，绝不原地重试（B站风控下重试只会加深封禁）。
    pub fn from_http_status(status: u16) -> Self {
        let kind = match status {
            408 | 429 | 500..=599 => ErrorKind::RetryBlock,
            401 | 403 | 412 => ErrorKind::ReResolve,
            _ => ErrorKind::Fatal,
        };
        Self::new(kind, status as i64, format!("HTTP {status}"))
    }

    /// 从B站业务码做默认分类。
    pub fn from_bili_code(code: i64, message: impl Into<String>) -> Self {
        let kind = match code {
            -352 | -412 | -403 | -101 => ErrorKind::ReResolve,
            -404 => ErrorKind::Fatal,
            _ => ErrorKind::Fatal,
        };
        Self::new(kind, code, message)
    }

    /// 是否应重新取流。
    pub fn is_re_resolve(&self) -> bool {
        self.kind == ErrorKind::ReResolve
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{:?}] code={} {}", self.kind, self.code, self.message)
    }
}

impl std::error::Error for Error {}

/// 内核 Result 别名。
pub type Result<T> = std::result::Result<T, Error>;
