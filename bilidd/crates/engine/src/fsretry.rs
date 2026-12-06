//! 文件访问错误分类 + 少量重试（M2 跨进程恢复硬化）。
//!
//! ## 依据
//!
//! yt-dlp 的 `wrap_file_access`（common.py:232-250，Unlicense）只对
//! `EACCES`/`EINVAL` 重试（`file_access_retries` 默认 3），其他 `OSError`
//! 只报一次不重试。真实世界里这两个错误最常见来源是：杀毒软件扫描新写入的
//! 分片、Windows 搜索索引器短暂占用、网络盘/移动盘挂载抖动——重试一次通常
//! 就好；而 `ENOSPC`/`EROFS`/`ENOENT` 重试只会把失败时间拖长，必须立即 Fatal。
//!
//! Rust 已把 errno 归一化成 `io::ErrorKind`：EACCES → `PermissionDenied`，
//! EINVAL → `InvalidInput`（Windows 的 ERROR_ACCESS_DENIED / ERROR_INVALID_PARAMETER
//! 也映射到这两类）。因此这里按 kind 分类，不依赖平台 errno 数值。
//!
//! ## 纪律
//!
//! 只有**幂等或可安全重放**的文件操作才能套这个重试：open / seek+write 同一段 /
//! flush / set_len / metadata。写坏文件的故障（写入部分失败后重试整段会重写
//! 同一偏移处的同样字节）由调用方保证重放安全。

use std::io;
use std::path::Path;
use std::time::Duration;

use contract::{Error, ErrorKind, Result};

/// 默认文件访问重试次数（含首次；与 yt-dlp `file_access_retries=3` 对齐）。
pub const DEFAULT_FILE_ACCESS_RETRIES: u32 = 3;
/// 单次重试间隔上限（避免把 IO 故障拖成分钟级等待）。
pub const MAX_RETRY_DELAY: Duration = Duration::from_millis(200);

/// 该 IO 错误是否值得重试（仅短暂占用/参数竞争类：EACCES / EINVAL）。
pub fn is_retryable_file_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
    )
}

/// IO 错误 → 契约错误：磁盘/权限问题一律 Fatal（不冒充传输抖动反复重试）。
pub fn io_error(context: &str, path: &Path, err: &io::Error) -> Error {
    let mut message = format!("{context} {}: {err}", path.display());
    if is_retryable_file_error(err) {
        message.push_str("（文件被占用/权限竞争，已按 EACCES/EINVAL 规则少量重试仍失败）");
    }
    Error::new(ErrorKind::Fatal, 0, message)
}

/// 执行文件操作，仅对 `is_retryable_file_error` 的错误重试（最多 `attempts` 次，
/// 含首次；`attempts=0` 按 1 次处理）。
///
/// 重试间隔 = `delay * 第几次重试`，封顶 [`MAX_RETRY_DELAY`]。返回最后一次原始
/// IO 错误，由调用方决定语义（如 metadata 的 NotFound 是"文件不存在"而非错误）。
pub fn retry_file_access_io<T>(
    attempts: u32,
    delay: Duration,
    mut op: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let attempts = attempts.max(1);
    let mut tries = 0u32;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(err) => {
                tries += 1;
                if is_retryable_file_error(&err) && tries < attempts {
                    let wait = delay.saturating_mul(tries).min(MAX_RETRY_DELAY);
                    if !wait.is_zero() {
                        // 文件系统调用本身是同步的；这里只做毫秒级退避，不引入异步依赖。
                        std::thread::sleep(wait);
                    }
                    continue;
                }
                return Err(err);
            }
        }
    }
}

/// `retry_file_access_io` 的契约错误版本（把最终错误映射成 Fatal）。
pub fn retry_file_access<T>(
    context: &str,
    path: &Path,
    attempts: u32,
    delay: Duration,
    op: impl FnMut() -> io::Result<T>,
) -> Result<T> {
    retry_file_access_io(attempts, delay, op).map_err(|err| io_error(context, path, &err))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err_kind(kind: io::ErrorKind) -> io::Error {
        io::Error::new(kind, "模拟错误")
    }

    // ---------- 分类 ----------

    #[test]
    fn only_eacces_einval_kinds_are_retryable() {
        assert!(is_retryable_file_error(&err_kind(
            io::ErrorKind::PermissionDenied
        )));
        assert!(is_retryable_file_error(&err_kind(
            io::ErrorKind::InvalidInput
        )));
        for kind in [
            io::ErrorKind::NotFound,
            io::ErrorKind::StorageFull,
            io::ErrorKind::WriteZero,
            io::ErrorKind::Other,
            io::ErrorKind::BrokenPipe,
        ] {
            assert!(!is_retryable_file_error(&err_kind(kind)), "{kind:?}");
        }
    }

    #[test]
    fn io_error_is_fatal_and_carries_context() {
        let err = io_error(
            "写入目标文件",
            Path::new("D:/x/y.m4s"),
            &err_kind(io::ErrorKind::Other),
        );
        assert_eq!(err.kind, ErrorKind::Fatal);
        assert!(err.message.contains("写入目标文件"));
        assert!(err.message.contains("y.m4s"));
        // 可重试类错误在耗尽后带人话提示。
        let err = io_error(
            "打开目标文件",
            Path::new("y.m4s"),
            &err_kind(io::ErrorKind::PermissionDenied),
        );
        assert!(err.message.contains("重试"));
    }

    // ---------- 重试行为 ----------

    #[test]
    fn retryable_error_is_retried_then_succeeds() {
        let mut calls = 0u32;
        let got = retry_file_access(
            "打开目标文件",
            Path::new("f"),
            3,
            Duration::ZERO,
            || {
                calls += 1;
                if calls < 3 {
                    Err(err_kind(io::ErrorKind::PermissionDenied))
                } else {
                    Ok(42)
                }
            },
        )
        .unwrap();
        assert_eq!(got, 42);
        assert_eq!(calls, 3);
    }

    #[test]
    fn non_retryable_error_fails_on_first_attempt() {
        let mut calls = 0u32;
        let err = retry_file_access(
            "打开目标文件",
            Path::new("f"),
            5,
            Duration::ZERO,
            || -> io::Result<()> {
                calls += 1;
                Err(err_kind(io::ErrorKind::NotFound))
            },
        )
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(err.kind, ErrorKind::Fatal);
        assert!(err.message.contains("f"));
    }

    #[test]
    fn retry_budget_is_bounded_and_reports_exhaustion() {
        let mut calls = 0u32;
        let err = retry_file_access(
            "flush 目标文件",
            Path::new("f"),
            3,
            Duration::ZERO,
            || -> io::Result<()> {
                calls += 1;
                Err(err_kind(io::ErrorKind::InvalidInput))
            },
        )
        .unwrap_err();
        assert_eq!(calls, 3, "重试预算必须有界（含首次共 3 次）");
        assert_eq!(err.kind, ErrorKind::Fatal);
        assert!(err.message.contains("重试"));
    }

    #[test]
    fn zero_attempts_still_tries_once() {
        let mut calls = 0u32;
        let _ = retry_file_access_io(0, Duration::ZERO, || -> io::Result<()> {
            calls += 1;
            Err(err_kind(io::ErrorKind::Other))
        })
        .unwrap_err();
        assert_eq!(calls, 1);
    }

    #[test]
    fn raw_io_version_preserves_error_kind_for_callers() {
        // 探测文件时调用方需要区分 NotFound（文件消失，不是错误）。
        let err = retry_file_access_io(3, Duration::ZERO, || -> io::Result<()> {
            Err(err_kind(io::ErrorKind::NotFound))
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
