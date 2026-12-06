//! 人话格式化：字节/速度/时长/百分比/时间戳（G2 完整实现，参考 CLI `ui.rs` 语义）。
//!
//! 约定：纯函数、无状态；输出直接进 `TaskRow`，前端不再二次格式化。

const BYTE_UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];

/// 字节数 → 人话（B/KiB/MiB/GiB，1 位小数；对齐 CLI 语义）。
///
/// 以 1024 进位；`0` 显示 `0 B`，`1024` 显示 `1.0 KiB`。
pub fn bytes(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < BYTE_UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", BYTE_UNITS[unit])
}

/// 瞬时速度 → 人话（`1.2 MiB/s`；未知/0 返回 `—`）。
///
/// G2 实现：复用 [`bytes`] 并追加 `/s`；需与 CLI 的缺失值文案一致。
pub fn speed(_bps: Option<f64>) -> String {
    todo!("G2：speed → \"x MiB/s\"（None/0 返回 \"—\"）")
}

/// 时长秒数 → `mm:ss` / `h:mm:ss`。
pub fn duration(_seconds: u64) -> String {
    todo!("G2：duration → mm:ss / h:mm:ss")
}

/// 进度百分比：0–100，保留 1 位小数；总量未知（None/0）返回 0.0。
pub fn percent(done: u64, total: Option<u64>) -> f64 {
    match total {
        Some(t) if t > 0 => {
            let value = (done.min(t) as f64 / t as f64) * 100.0;
            (value * 10.0).round() / 10.0
        }
        _ => 0.0,
    }
}

/// unix 秒 → 本地日期时间（`YYYY-MM-DD HH:mm`）。
///
/// G2 待定：本地时区需要 std 之外的能力；D1 白名单目前无 time/chrono 类库，
/// 需 lead 拍板（可选：扩展白名单、或只输出 UTC、或交给前端 `Intl.DateTimeFormat`）。
pub fn local_datetime(_unix_secs: u64) -> String {
    todo!("G2：unix 秒 → 本地日期时间（时区方案待定，见 doc）")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_formats_binary_units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.0 KiB");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(bytes(3 * 1024 * 1024 * 1024), "3.0 GiB");
    }

    #[test]
    fn percent_clamps_and_rounds() {
        assert_eq!(percent(0, Some(100)), 0.0);
        assert_eq!(percent(50, Some(100)), 50.0);
        assert_eq!(percent(1, Some(3)), 33.3);
        assert_eq!(percent(200, Some(100)), 100.0);
        assert_eq!(percent(5, None), 0.0);
        assert_eq!(percent(5, Some(0)), 0.0);
    }
}
