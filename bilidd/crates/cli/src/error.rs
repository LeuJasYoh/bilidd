//! CLI 错误与退出码约定（薄壳统一出口）。
//!
//! 退出码（与 main.rs 模块文档一致）：
//! - 0：成功（含 Ctrl+C 优雅暂停——暂停不是失败）；
//! - 1：运行错误（网络/解析/下载失败；多链接时任一失败即 1）；
//! - 2：参数错误（clap 用法错误、配置值非法、--ffmpeg 路径不存在等）。
//!
//! 命令实现里需要"自行打印结果但仍要让进程以非 0 退出"时用 [CliError::Exit]，
//! 避免 main 再打印一遍错误（如 get 的 JSON 结果数组）。

use std::fmt;

use contract::Error;

/// CLI 统一错误：决定退出码与输出形态。
#[derive(Debug, Clone)]
pub enum CliError {
    /// 参数错误：配置值非法、输入文件不可读、命令不支持的选项等（退出码 2）。
    Usage(String),
    /// 运行错误：内核返回的下载/网络/解析错误（退出码 1）。
    Runtime(Error),
    /// 命令已自行输出结果：直接以给定码退出（不再打印错误）。
    Exit(i32),
}

impl CliError {
    /// 进程退出码。
    pub fn exit_code(&self) -> i32 {
        match self {
            CliError::Usage(_) => 2,
            CliError::Runtime(_) => 1,
            CliError::Exit(code) => *code,
        }
    }
}

impl From<Error> for CliError {
    fn from(error: Error) -> Self {
        CliError::Runtime(error)
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Usage(message) => write!(f, "参数错误: {message}"),
            CliError::Runtime(error) => write!(f, "{error}"),
            CliError::Exit(code) => write!(f, "以退出码 {code} 结束"),
        }
    }
}

impl std::error::Error for CliError {}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ErrorKind;

    #[test]
    fn exit_codes_follow_convention() {
        assert_eq!(CliError::Usage("x".into()).exit_code(), 2);
        assert_eq!(CliError::Runtime(Error::fatal(1, "boom")).exit_code(), 1);
        assert_eq!(CliError::Exit(130).exit_code(), 130);
        assert_eq!(CliError::Exit(0).exit_code(), 0);
    }

    #[test]
    fn kernel_errors_convert_to_runtime() {
        let error = Error::new(ErrorKind::ReResolve, -101, "登录态失效");
        let cli: CliError = error.into();
        assert_eq!(cli.exit_code(), 1);
        assert!(cli.to_string().contains("登录态失效"));
    }
}
