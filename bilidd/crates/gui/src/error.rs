//! 命令错误：统一序列化为 {kind, code, message}（设计 §3）。
//!
//! 内核 contract::Error 三分类（retry-block / re-resolve / fatal）原样透传给前端，
//! 前端据 kind 决定「自动重试 / 重新解析 / 直接报错」；非内核错误（IO/参数/
//! 序列化）统一归为 fatal（code 0）。

use serde::Serialize;

/// 前端可见的命令错误（Tauri 会把 Err 分支序列化成这个对象）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandError {
    /// 失败语义分类：retry-block / re-resolve / fatal。
    pub kind: String,
    /// B站业务码或 HTTP 状态码（无则 0）。
    pub code: i64,
    /// 人话错误消息。
    pub message: String,
}

impl CommandError {
    /// 构造错误。
    pub fn new(kind: impl Into<String>, code: i64, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            code,
            message: message.into(),
        }
    }

    /// 致命错误（参数/IO/状态不满足）。
    pub fn fatal(message: impl Into<String>) -> Self {
        Self::new("fatal", 0, message)
    }

    /// IO 错误转命令错误（带操作上下文）。
    pub fn io(context: &str, error: std::io::Error) -> Self {
        Self::fatal(format!("{context}: {error}"))
    }

    /// JSON 错误转命令错误。
    pub fn json(context: &str, error: serde_json::Error) -> Self {
        Self::fatal(format!("{context}: {error}"))
    }
}

impl From<contract::Error> for CommandError {
    fn from(error: contract::Error) -> Self {
        let kind = match error.kind {
            contract::ErrorKind::RetryBlock => "retry-block",
            contract::ErrorKind::ReResolve => "re-resolve",
            contract::ErrorKind::Fatal => "fatal",
        };
        Self::new(kind, error.code, error.message)
    }
}

impl From<std::io::Error> for CommandError {
    fn from(error: std::io::Error) -> Self {
        CommandError::fatal(format!("IO 错误: {error}"))
    }
}

impl From<serde_json::Error> for CommandError {
    fn from(error: serde_json::Error) -> Self {
        CommandError::fatal(format!("JSON 处理失败: {error}"))
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "[{}] code={} {}",
            self.kind, self.code, self.message
        )
    }
}

impl std::error::Error for CommandError {}

/// 命令层结果别名。
pub type CmdResult<T> = Result<T, CommandError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_error_maps_three_kinds_and_code() {
        let retry: CommandError = contract::Error::retry_block(500, "抖动").into();
        assert_eq!(retry.kind, "retry-block");
        assert_eq!(retry.code, 500);
        assert_eq!(retry.message, "抖动");

        let resolve: CommandError = contract::Error::re_resolve(403, "重取流").into();
        assert_eq!(resolve.kind, "re-resolve");

        let fatal: CommandError = contract::Error::fatal(-404, "不存在").into();
        assert_eq!(fatal.kind, "fatal");
        assert_eq!(fatal.code, -404);
    }

    #[test]
    fn helpers_are_fatal_with_zero_code() {
        let io = CommandError::io("读文件", std::io::Error::other("boom"));
        assert_eq!(io.kind, "fatal");
        assert_eq!(io.code, 0);
        assert!(io.message.contains("读文件"));

        let json = CommandError::json("解析", serde_json::from_str::<u8>("x").unwrap_err());
        assert!(json.message.starts_with("解析"));

        assert_eq!(CommandError::fatal("参数非法").kind, "fatal");
    }

    #[test]
    fn serializes_to_kind_code_message_object() {
        let value = serde_json::to_value(CommandError::new("re-resolve", 412, "风控")).unwrap();
        assert_eq!(value["kind"], "re-resolve");
        assert_eq!(value["code"], 412);
        assert_eq!(value["message"], "风控");
    }
}
