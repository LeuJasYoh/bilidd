//! 人话格式化：字节/速度/时长/百分比/UTC 日期（纯函数、无状态）。
//!
//! 语义来源：
//! - CLI `crates/cli/src/ui.rs`：KiB=1024 进位、1 位小数、`mm:ss`/`h:mm:ss`；
//! - GUI demo `frontend/src/utils/format.ts`：速度 0/缺失显示 `—`（不伪造 0 B/s 闪烁），
//!   未知字节数显示「未知」，百分比 1 位小数。
//!
//! **本地日期时间不在这里格式化**：unix 时间戳原样交给前端 `Intl.DateTimeFormat`
//! （D1：不引 chrono/time）。只有命名模板 `{date}` 需要固定 UTC 日期，用
//! Howard Hinnant `civil_from_days` 纯整数算法（对齐 driver `naming.rs`）。
//!
//! 输出直接进 `TaskRow`，前端只渲染；等宽数字靠 CSS
//! `font-variant-numeric: tabular-nums`，不在这里补空格。

const BYTE_UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];

/// 缺失值占位符（速度/百分比：不伪造 0，避免 2Hz 刷新时闪 0）。
pub const DASH: &str = "—";

/// 未知字节数占位符（对齐 demo `formatBytes(null)` 的「未知」）。
pub const UNKNOWN: &str = "未知";

/// 字节数 → 人话（B/KiB/MiB/GiB/TiB，1 位小数；以 1024 进位）。
///
/// `0` 显示 `0 B`，`1023` 显示 `1023 B`，`1024` 显示 `1.0 KiB`。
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

/// 可选字节数 → 人话（`None` 显示「未知」）。
pub fn bytes_opt(n: Option<u64>) -> String {
    n.map(bytes).unwrap_or_else(|| UNKNOWN.to_owned())
}

/// 瞬时速度 → 人话（`1.2 MiB/s`）。
///
/// `None`/`<= 0`/非有限值（NaN/inf）返回 `—`，与 demo `formatSpeed` 一致。
pub fn speed(bps: Option<f64>) -> String {
    match bps {
        Some(value) if value.is_finite() && value > 0.0 => {
            format!("{}/s", bytes(value.round() as u64))
        }
        _ => DASH.to_owned(),
    }
}

/// 时长秒数 → `mm:ss` / `h:mm:ss`（分钟补零；对齐 CLI `format_duration`）。
///
/// demo `formatDuration` 在小时为 0 时分钟不补零（`3:07`），此处按设计
/// 「mm:ss」与 CLI 语义统一补零（`03:07`）。
pub fn duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

/// 进度百分比：0–100，保留 1 位小数；总量未知（None/0）返回 0.0。
///
/// 已下载超过总量时夹到 100.0（断点续传/重取流后字节可能略超）。
pub fn percent(done: u64, total: Option<u64>) -> f64 {
    match total {
        Some(total) if total > 0 => {
            let value = (done.min(total) as f64 / total as f64) * 100.0;
            (value * 10.0).round() / 10.0
        }
        _ => 0.0,
    }
}

/// 可选进度百分比：总量未知 → `None`（界面显示 `—`，不伪造 0%）。
pub fn percent_opt(done: u64, total: Option<u64>) -> Option<f64> {
    match total {
        Some(total) if total > 0 => Some(percent(done, Some(total))),
        _ => None,
    }
}

/// 百分比 → 展示文本（`50.0%`；输入已按 1 位小数量化）。
pub fn percent_text(value: f64) -> String {
    format!("{value:.1}%")
}

/// 可选百分比 → 展示文本（`None` 显示 `—`）。
pub fn percent_text_opt(value: Option<f64>) -> String {
    value.map(percent_text).unwrap_or_else(|| DASH.to_owned())
}

/// unix 纪元天数 → 公历年月日（Howard Hinnant civil_from_days，纯整数运算）。
///
/// 与 driver `naming.rs` 的实现一致（重复一小段纯算法，避免 ui-logic 依赖 driver）。
pub fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// unix 秒 → UTC 日期 `YYYY-MM-DD`（**只用于命名模板/导出，界面日期用前端 Intl**）。
pub fn date_utc(unix_secs: u64) -> String {
    let (year, month, day) = civil_from_days((unix_secs / 86_400) as i64);
    format!("{year:04}-{month:02}-{day:02}")
}

/// 命名模板 `{date}` 的取值（UTC，`YYYY-MM-DD`）。
///
/// 对齐 driver `naming::format_pubdate_date`：发布时间 `None`/`0` 渲染为空串
/// （很多接口缺省 0；模板作者决定空值后的结果，正常调用方会先校验模板）。
pub fn date_token_utc(pubdate: Option<u64>) -> String {
    match pubdate {
        Some(secs) if secs > 0 => date_utc(secs),
        _ => String::new(),
    }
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
    fn bytes_opt_marks_unknown() {
        assert_eq!(bytes_opt(None), "未知");
        assert_eq!(bytes_opt(Some(2048)), "2.0 KiB");
    }

    #[test]
    fn speed_uses_dash_for_missing_or_zero() {
        assert_eq!(speed(None), "—");
        assert_eq!(speed(Some(0.0)), "—");
        assert_eq!(speed(Some(-1.0)), "—");
        assert_eq!(speed(Some(f64::NAN)), "—");
        assert_eq!(speed(Some(f64::INFINITY)), "—");
        assert_eq!(speed(Some(1024.0)), "1.0 KiB/s");
        assert_eq!(speed(Some(2.0 * 1024.0 * 1024.0)), "2.0 MiB/s");
    }

    #[test]
    fn duration_formats_mm_ss_and_h_mm_ss() {
        assert_eq!(duration(0), "00:00");
        assert_eq!(duration(9), "00:09");
        assert_eq!(duration(65), "01:05");
        assert_eq!(duration(754), "12:34");
        assert_eq!(duration(3661), "1:01:01");
        assert_eq!(duration(10_380), "2:53:00");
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

    #[test]
    fn percent_opt_and_text() {
        assert_eq!(percent_opt(0, Some(100)), Some(0.0));
        assert_eq!(percent_opt(1, Some(3)), Some(33.3));
        assert_eq!(percent_opt(5, Some(0)), None);
        assert_eq!(percent_opt(5, None), None);
        assert_eq!(percent_text(50.0), "50.0%");
        assert_eq!(percent_text(33.3), "33.3%");
        assert_eq!(percent_text(100.0), "100.0%");
        assert_eq!(percent_text_opt(None), "—");
        assert_eq!(percent_text_opt(Some(0.0)), "0.0%");
    }

    #[test]
    fn date_utc_matches_reference_days() {
        assert_eq!(date_utc(0), "1970-01-01");
        assert_eq!(date_utc(86_400), "1970-01-02");
        assert_eq!(date_utc(1_700_000_000), "2023-11-14");
        // 闰日 / 年末边界。
        assert_eq!(date_utc(951_782_400), "2000-02-29");
        assert_eq!(date_utc(1_704_067_199), "2023-12-31");
        assert_eq!(date_utc(1_704_067_200), "2024-01-01");
    }

    #[test]
    fn date_token_mirrors_driver_naming_semantics() {
        assert_eq!(date_token_utc(Some(1_700_000_000)), "2023-11-14");
        assert_eq!(date_token_utc(Some(0)), "");
        assert_eq!(date_token_utc(None), "");
    }

    #[test]
    fn civil_from_days_roundtrips_epoch_and_negative_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
    }
}
