//! stderr 子串 → 人话错误 + 契约三分类（纯函数，配测试）。
//!
//! 分类语义面向 contract::ErrorKind（设计参考 stanzhai 错误映射，GPL 只借设计）：
//! - RetryBlock：瞬时性问题（文件被占用/看门狗超时），原地退避重试有意义；
//! - ReResolve：输入文件损坏/缺失，重试死文件无意义，回 resolver 重新取流下载；
//! - Fatal：环境/参数问题（磁盘满/权限/ffmpeg 构建缺陷），直接失败给用户人话。
//!
//! 匹配规则：按表序首个命中生效（子串包含匹配，ffmpeg 英文消息格式固定）。

use contract::{Error, ErrorKind};

/// 一条映射规则：stderr 子串 → (分类, 人话消息)。
pub struct StderrRule {
    pub needle: &'static str,
    pub kind: ErrorKind,
    pub message: &'static str,
}

/// 映射表（顺序敏感：更具体的在前）。
pub const STDERR_RULES: &[StderrRule] = &[
    StderrRule {
        needle: "No space left on device",
        kind: ErrorKind::Fatal,
        message: "磁盘空间不足，请清理磁盘后重试。",
    },
    StderrRule {
        needle: "Permission denied",
        kind: ErrorKind::Fatal,
        message: "权限不足，无法读写文件（可能被杀毒软件或系统保护拦截）。",
    },
    StderrRule {
        needle: "Invalid data found when processing input",
        kind: ErrorKind::ReResolve,
        message: "下载的文件已损坏，需重新取流下载。",
    },
    StderrRule {
        needle: "moov atom not found",
        kind: ErrorKind::ReResolve,
        message: "媒体文件不完整（moov 缺失，可能下载中断），需重新下载。",
    },
    StderrRule {
        needle: "Output file is empty",
        kind: ErrorKind::ReResolve,
        message: "合并输出为空，输入文件可能损坏，需重新下载。",
    },
    StderrRule {
        needle: "No such file or directory",
        kind: ErrorKind::ReResolve,
        message: "输入文件或目录缺失（可能被移动或删除），需重新下载。",
    },
    StderrRule {
        needle: "Device or resource busy",
        kind: ErrorKind::RetryBlock,
        message: "文件被其他程序占用，稍后重试。",
    },
    StderrRule {
        needle: "Resource temporarily unavailable",
        kind: ErrorKind::RetryBlock,
        message: "资源暂时不可用（文件可能被占用），稍后重试。",
    },
    StderrRule {
        needle: "Could not open file",
        kind: ErrorKind::RetryBlock,
        message: "无法打开文件（可能被其他程序占用），稍后重试。",
    },
    StderrRule {
        needle: "Could not create output file",
        kind: ErrorKind::Fatal,
        message: "无法创建输出文件，请检查目录权限与磁盘状态。",
    },
    StderrRule {
        needle: "Error opening output file",
        kind: ErrorKind::Fatal,
        message: "无法打开输出文件，请检查目录权限与磁盘状态。",
    },
    StderrRule {
        needle: "Unable to find a suitable output format",
        kind: ErrorKind::Fatal,
        message: "无法识别输出格式（输出扩展名异常）。",
    },
    StderrRule {
        needle: "not currently supported in container",
        kind: ErrorKind::Fatal,
        message: "容器不支持该编码组合（容器决策异常，请反馈）。",
    },
    StderrRule {
        needle: "Unknown encoder",
        kind: ErrorKind::Fatal,
        message: "ffmpeg 缺少所需编码器（构建不完整，请更换 ffmpeg）。",
    },
    StderrRule {
        needle: "Unknown decoder",
        kind: ErrorKind::Fatal,
        message: "ffmpeg 缺少所需解码器（构建不完整，请更换 ffmpeg）。",
    },
    StderrRule {
        needle: "Invalid argument",
        kind: ErrorKind::Fatal,
        message: "ffmpeg 参数错误（请反馈命令行）。",
    },
];

/// 首个命中的映射规则（无命中 → None）。
pub fn map_stderr(stderr: &str) -> Option<&'static StderrRule> {
    STDERR_RULES.iter().find(|r| stderr.contains(r.needle))
}

/// 看门狗超时错误：300s 无任何输出，进程已被终止。
/// 分类 RetryBlock：可能是瞬时卡顿，原地重试一次有意义。
pub fn watchdog_error() -> Error {
    Error::retry_block(
        0,
        "ffmpeg 长时间无输出（看门狗超时），已终止本次合并，可重试。",
    )
}

/// 启动失败错误（exe 不存在/不可执行）。Fatal：环境问题。
pub fn spawn_error(detail: &str) -> Error {
    Error::fatal(0, format!("无法启动 ffmpeg：{detail}"))
}

/// 非零退出（或信号终止）错误：先查映射表，未命中给通用人话 + 末行线索。
pub fn exit_error(code: Option<i32>, stderr: &str) -> Error {
    if let Some(rule) = map_stderr(stderr) {
        return Error::new(rule.kind, code.unwrap_or(0) as i64, rule.message);
    }
    let last_line = stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("(无 stderr 输出)");
    let message = match code {
        Some(c) => format!("ffmpeg 合并失败（退出码 {c}）：{last_line}"),
        None => format!("ffmpeg 被信号终止：{last_line}"),
    };
    Error::fatal(code.unwrap_or(0) as i64, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_full_maps_fatal() {
        let e = exit_error(
            Some(1),
            "avcodec: No space left on device
",
        );
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert!(e.message.contains("磁盘空间不足"));
    }

    #[test]
    fn invalid_data_maps_re_resolve() {
        let e = exit_error(
            Some(1),
            "video_1.mp4: Invalid data found when processing input",
        );
        assert_eq!(e.kind, ErrorKind::ReResolve);
        assert!(e.message.contains("损坏"));
    }

    #[test]
    fn permission_maps_fatal() {
        let e = exit_error(Some(1), "output_1.mp4: Permission denied");
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert!(e.message.contains("权限"));
    }

    #[test]
    fn busy_maps_retry_block() {
        let e = exit_error(Some(1), "Device or resource busy");
        assert_eq!(e.kind, ErrorKind::RetryBlock);
        let e = exit_error(Some(1), "Could not open file 'x'");
        assert_eq!(e.kind, ErrorKind::RetryBlock);
    }

    #[test]
    fn missing_input_maps_re_resolve() {
        let e = exit_error(Some(1), "video_1.mp4: No such file or directory");
        assert_eq!(e.kind, ErrorKind::ReResolve);
    }

    #[test]
    fn moov_missing_maps_re_resolve() {
        let e = exit_error(Some(1), "mov,mp4: moov atom not found");
        assert_eq!(e.kind, ErrorKind::ReResolve);
    }

    #[test]
    fn every_rule_has_kind_and_message() {
        for rule in STDERR_RULES {
            let e = exit_error(Some(2), rule.needle);
            assert_eq!(e.kind, rule.kind, "needle: {}", rule.needle);
            assert_eq!(e.message, rule.message);
            assert!(!rule.message.is_empty());
        }
    }

    #[test]
    fn first_match_wins() {
        // 同时含磁盘满与权限问题 → 表序在前的磁盘满生效。
        let stderr = "Permission denied\nNo space left on device";
        let rule = map_stderr(stderr).unwrap();
        assert_eq!(rule.needle, "No space left on device");
    }

    #[test]
    fn unmapped_failure_is_fatal_with_last_line() {
        let e = exit_error(Some(69), "some warning\nweird internal error xyz");
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert_eq!(e.code, 69);
        assert!(e.message.contains("退出码 69"));
        assert!(e.message.contains("weird internal error xyz"));
    }

    #[test]
    fn signal_death_without_code() {
        let e = exit_error(None, "");
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert!(e.message.contains("信号"));
    }

    #[test]
    fn watchdog_is_retry_block() {
        let e = watchdog_error();
        assert_eq!(e.kind, ErrorKind::RetryBlock);
        assert!(e.message.contains("看门狗"));
    }

    #[test]
    fn spawn_failure_is_fatal() {
        let e = spawn_error("系统找不到指定的文件。");
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert!(e.message.contains("无法启动 ffmpeg"));
    }

    #[test]
    fn map_stderr_no_match_is_none() {
        assert!(map_stderr("everything is fine").is_none());
    }
}
