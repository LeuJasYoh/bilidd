//! Range 响应判定与 416 容差（纯函数，零 IO）。
//!
//! 设计依据（D8④ + yt-dlp http.py:120-184，Unlicense）：
//!
//! - 只要发了 Range，响应必须是 **206**，且 Content-Range 起点等于请求起点；
//!   否则判"服务器无视 Range 给了整文件"——**整轮丢弃，绝不写盘**（D8④）。
//!   yt-dlp 更激进地清空 .part 整文件重下；我们用 per-block offset 表，只需
//!   丢弃这一轮，也不该在没验证前污染任何字节。
//! - 206 的响应体长度必须等于 Content-Range 声明长度：截断 → RetryBlock
//!   （传输抖动，原地退避重试）；远端总大小与分块规划不符 → ReResolve
//!   （探测到的 size 已过期，必须回 resolver 重新探测/取流）。
//! - **416 特例**（yt-dlp http.py:148-184）：请求范围不可满足时，若本地文件
//!   大小与远端总大小相差 **< 100 字节**，判"已完整下载"（YouTube 历史上偶有
//!   尾部几字节漂移，issue #175）；否则本地文件不可信 → 清空重下。
//!   额外加一道保险：远端总大小还必须与分块规划一致，否则是规划过期 →
//!   ReResolve（重新 probe 大小）。
//!
//! 纯函数化的好处：所有边界（206 缺失/错位/截断、416 容差、200 整文件）
//! 都能在离线单测里穷举，不需要真实 CDN。

use contract::{Error, Result};

use crate::transport::RangeResponse;

/// 416 判定"已完成"的容差（字节）。yt-dlp 用严格不等式
/// `resume_len - 100 < content_length < resume_len + 100`，即 |差| < 100，
/// 这里保持一致（含 100 不算完成）。B站 CDN 换节点后 Content-Length
/// 可能漂移的假设见 docs/analysis/yt-dlp-core.md §4。
pub const TOLERANCE_BYTES: u64 = 100;

/// 解析后的 Content-Range。
///
/// 语法（RFC 7233）：`bytes 0-1023/12345`；`bytes */12345` 表示"范围不可满足
/// 但已知总长"（416 响应常用）；`bytes 0-1023/*` 表示总长未知。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    /// 起点（"*/total" 时为 None）。
    pub start: Option<u64>,
    /// 闭区间终点（"*/total" 时为 None）。
    pub end: Option<u64>,
    /// 远端文件总字节（"*/" 或未给出时为 None）。
    pub total: Option<u64>,
}

impl ContentRange {
    /// 解析 Content-Range 头。畸形一律 None（调用方按"无法验证"丢弃本轮）。
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let lower = raw.get(..5)?;
        if !lower.eq_ignore_ascii_case("bytes") {
            return None;
        }
        let rest = raw[5..].trim_start();
        let (range_part, total_part) = rest.split_once('/')?;
        let total = match total_part.trim() {
            "*" => None,
            n => Some(n.parse::<u64>().ok()?),
        };
        let range_part = range_part.trim();
        if range_part == "*" {
            return Some(Self {
                start: None,
                end: None,
                total,
            });
        }
        let (start, end) = range_part.split_once('-')?;
        let start = start.trim().parse::<u64>().ok()?;
        let end = end.trim().parse::<u64>().ok()?;
        if end < start {
            return None;
        }
        Some(Self {
            start: Some(start),
            end: Some(end),
            total,
        })
    }

    /// 声明区间长度（start/end 都在时）。
    pub fn body_len(&self) -> Option<u64> {
        Some(self.end? - self.start? + 1)
    }
}

/// 一次 Range 响应的裁决结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeVerdict {
    /// 合法 206：可安全写入的响应体（起点 = 请求起点，长度已校验）。
    Partial(Vec<u8>),
    /// 416 且文件已完整（容差内 + 规划一致）：直接把文件视作完成。
    AlreadyComplete,
    /// 416 且本地文件不可信：清空该文件全部 offset 从头重下。
    RestartFromScratch,
    /// 非 206（服务器无视 Range 给了整文件）：**整轮丢弃，绝不写盘**（D8④）。
    DiscardRound,
}

/// 判定一次 Range 响应（纯函数）。
///
/// 参数：
/// - `req_start/req_end`：本次请求的闭区间（`bytes=req_start-req_end`）；
/// - `plan_size`：本地分块规划的文件总大小（探测所得）；
/// - `local_file_len`：目标文件**实际**长度（416 容差判定的接地真值，
///   不是 offset 表记录值——记录值可能落后于真实落盘）。
pub fn classify_range_response(
    resp: RangeResponse,
    req_start: u64,
    req_end: u64,
    plan_size: u64,
    local_file_len: u64,
) -> Result<RangeVerdict> {
    match resp.status {
        206 => {
            // 206 但缺/错 Content-Range：无法证明"只给了请求的范围"，一律丢弃。
            let Some(cr) = resp.content_range else {
                return Ok(RangeVerdict::DiscardRound);
            };
            if cr.start != Some(req_start) {
                return Ok(RangeVerdict::DiscardRound);
            }
            let Some(end) = cr.end else {
                return Ok(RangeVerdict::DiscardRound);
            };
            if end < req_start || end > req_end {
                return Ok(RangeVerdict::DiscardRound);
            }
            // 传输截断（声明 N 字节实收更少）→ 可重试，不写盘。
            let expected = end - req_start + 1;
            if resp.body.len() as u64 != expected {
                return Err(Error::retry_block(
                    0,
                    format!(
                        "206 响应体截断：期望 {expected} 字节，实收 {}",
                        resp.body.len()
                    ),
                ));
            }
            // 远端总大小与规划不符：探测结果过期，交调用方重新取流（D1）。
            if let Some(total) = cr.total {
                if total != plan_size {
                    return Err(Error::re_resolve(
                        0,
                        format!("远端大小 {total} 与分块规划 {plan_size} 不符"),
                    ));
                }
            }
            Ok(RangeVerdict::Partial(resp.body))
        }
        416 => {
            // 尽量从 416 的 "bytes */total" 拿总长；部分服务器只给 Content-Length。
            let total = resp
                .content_range
                .and_then(|c| c.total)
                .or(resp.content_length);
            let Some(total) = total else {
                // 无总长无法做容差判定；清空重下风险太大，交调用方重新取流。
                return Err(Error::re_resolve(416, "416 且响应未携带远端总大小"));
            };
            if !within_tolerance(local_file_len, total) {
                // 本地文件与远端不等（截断/错位）→ 不可信，清空重下。
                return Ok(RangeVerdict::RestartFromScratch);
            }
            if !within_tolerance(plan_size, total) {
                // 本地文件确实完整，但分块规划是旧的 → 需要重新探测/取流。
                return Err(Error::re_resolve(
                    416,
                    format!("416 已完成但远端大小 {total} 与规划 {plan_size} 不符"),
                ));
            }
            Ok(RangeVerdict::AlreadyComplete)
        }
        // 200/204/... 服务器无视 Range 直接给整文件 → 整轮丢弃（D8④）。
        status if (200..=299).contains(&status) => Ok(RangeVerdict::DiscardRound),
        // 正常路径下传输层已把 4xx/5xx 映射成 Err；这里兜底按契约表分类。
        other => Err(Error::from_http_status(other)),
    }
}

/// 探测文件大小时对 Range `bytes=0-0` 响应的解读（纯函数）。
///
/// 206：取 Content-Range 的 total（首选）；200：服务器无视 Range，此时
/// Content-Length 就是整文件大小（传输层对非 206 不读响应体，仅取头）。
pub fn size_from_probe(resp: &RangeResponse) -> Result<u64> {
    match resp.status {
        206 => resp
            .content_range
            .and_then(|c| c.total)
            .ok_or_else(|| Error::fatal(0, "探测响应缺 Content-Range 总大小")),
        416 => resp
            .content_range
            .and_then(|c| c.total)
            .or(resp.content_length)
            .ok_or_else(|| Error::re_resolve(416, "探测 416 且缺远端总大小")),
        status if (200..=299).contains(&status) => resp
            .content_length
            .ok_or_else(|| Error::fatal(0, "探测响应缺 Content-Length")),
        other => Err(Error::from_http_status(other)),
    }
}

/// 字节数是否在 416 容差内（|a-b| < TOLERANCE_BYTES，与 yt-dlp 严格不等式一致）。
pub fn within_tolerance(a: u64, b: u64) -> bool {
    a.abs_diff(b) < TOLERANCE_BYTES
}

/// 便捷入口：解析 Content-Range 字符串。
pub fn parse_content_range(raw: &str) -> Option<ContentRange> {
    ContentRange::parse(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ErrorKind;

    fn resp(status: u16, cr: Option<&str>, len: Option<u64>, body: Vec<u8>) -> RangeResponse {
        RangeResponse {
            status,
            content_range: cr.and_then(ContentRange::parse),
            content_length: len,
            body,
        }
    }

    // ---------- Content-Range 解析 ----------

    #[test]
    fn parse_full_form() {
        let cr = ContentRange::parse("bytes 0-1023/17828788").unwrap();
        assert_eq!(
            cr,
            ContentRange {
                start: Some(0),
                end: Some(1023),
                total: Some(17828788)
            }
        );
        assert_eq!(cr.body_len(), Some(1024));
    }

    #[test]
    fn parse_unsatisfied_and_unknown_total() {
        assert_eq!(
            ContentRange::parse("bytes */12345"),
            Some(ContentRange {
                start: None,
                end: None,
                total: Some(12345)
            })
        );
        assert_eq!(
            ContentRange::parse("bytes 100-199/*"),
            Some(ContentRange {
                start: Some(100),
                end: Some(199),
                total: None
            })
        );
    }

    #[test]
    fn parse_is_case_and_space_tolerant() {
        assert!(ContentRange::parse("Bytes  0-0/10").is_some());
        assert!(ContentRange::parse("bytes 0 - 9 / 100").is_some());
    }

    #[test]
    fn parse_rejects_malformed() {
        for bad in [
            "",
            "items 0-1/2",
            "bytes",
            "bytes 1/2",
            "bytes a-b/2",
            "bytes 9-1/100",
        ] {
            assert_eq!(ContentRange::parse(bad), None, "raw {bad}");
        }
    }

    // ---------- 206 判定 ----------

    #[test]
    fn valid_206_partial_accepted() {
        let body = vec![7u8; 1024];
        let v = classify_range_response(
            resp(206, Some("bytes 0-1023/10000"), Some(1024), body.clone()),
            0,
            4194303,
            10000,
            0,
        )
        .unwrap();
        assert_eq!(v, RangeVerdict::Partial(body));
    }

    #[test]
    fn non_206_is_discarded_never_written() {
        // 服务器无视 Range，回 200 整文件：整轮丢弃（D8④）。
        let v = classify_range_response(
            resp(200, None, Some(10000), Vec::new()),
            0,
            4194303,
            10000,
            0,
        )
        .unwrap();
        assert_eq!(v, RangeVerdict::DiscardRound);
    }

    #[test]
    fn missing_or_mismatched_content_range_discarded() {
        // (Content-Range, 请求起点, 请求终点)
        let cases = [
            (None, 0u64, 1023u64),                  // 缺头
            (Some("bytes 100-199/10000"), 0, 1023), // 起点错位
            (Some("bytes 0-5000/10000"), 0, 1023),  // 响应终点超过请求终点
            (Some("bytes */10000"), 0, 1023),       // 416 式头混进 206
        ];
        for (cr, req_start, req_end) in cases {
            let v = classify_range_response(
                resp(206, cr, None, vec![0u8; 10]),
                req_start,
                req_end,
                10000,
                0,
            )
            .unwrap();
            assert_eq!(v, RangeVerdict::DiscardRound, "cr {cr:?}");
        }
    }

    #[test]
    fn truncated_206_body_is_retry_block() {
        let err = classify_range_response(
            resp(206, Some("bytes 0-1023/10000"), Some(1024), vec![0u8; 100]),
            0,
            4194303,
            10000,
            0,
        )
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::RetryBlock);
    }

    #[test]
    fn remote_size_change_needs_re_resolve() {
        // Content-Range total 与规划不一致 → 探测过期 → ReResolve（不原地重试）。
        let err = classify_range_response(
            resp(206, Some("bytes 0-1023/20000"), Some(1024), vec![0u8; 1024]),
            0,
            4194303,
            10000,
            0,
        )
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::ReResolve);
    }

    // ---------- 416 ±100B 容差 ----------

    #[test]
    fn tolerance_boundary_is_strict_less_than_100() {
        assert!(within_tolerance(1000, 1000));
        assert!(within_tolerance(1000, 1099));
        assert!(within_tolerance(1099, 1000));
        assert!(!within_tolerance(1000, 1100)); // 差 100 不算
        assert!(within_tolerance(1000, 901)); // 差 99 算
        assert!(!within_tolerance(1000, 900)); // 差 100 不算
    }

    #[test]
    fn four_one_six_within_tolerance_is_complete() {
        for diff in [0u64, 1, 99] {
            let v = classify_range_response(
                resp(
                    416,
                    Some(&format!("bytes */{}", 10000 + diff)),
                    None,
                    Vec::new(),
                ),
                0,
                4194303,
                10000,
                10000,
            )
            .unwrap();
            assert_eq!(v, RangeVerdict::AlreadyComplete, "diff {diff}");
        }
    }

    #[test]
    fn four_one_six_outside_tolerance_restarts() {
        let v = classify_range_response(
            resp(416, Some("bytes */20000"), None, Vec::new()),
            0,
            4194303,
            30000,
            10000, // 本地缺一半
        )
        .unwrap();
        assert_eq!(v, RangeVerdict::RestartFromScratch);
    }

    #[test]
    fn four_one_six_complete_but_plan_stale_needs_re_resolve() {
        let err = classify_range_response(
            resp(416, Some("bytes */10000"), None, Vec::new()),
            0,
            4194303,
            30000, // 规划 30000，远端实际 10000
            10000,
        )
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::ReResolve);
    }

    #[test]
    fn four_one_six_uses_content_length_fallback() {
        let v = classify_range_response(
            resp(416, None, Some(9999), Vec::new()),
            0,
            4194303,
            10000,
            10000,
        )
        .unwrap();
        assert_eq!(v, RangeVerdict::AlreadyComplete);
    }

    #[test]
    fn four_one_six_without_total_needs_re_resolve() {
        let err = classify_range_response(resp(416, None, None, Vec::new()), 0, 4194303, 10000, 0)
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::ReResolve);
    }

    // ---------- 大小探测 ----------

    #[test]
    fn probe_size_prefers_content_range_total() {
        let r = resp(206, Some("bytes 0-0/17828788"), Some(1), vec![0]);
        assert_eq!(size_from_probe(&r).unwrap(), 17828788);
    }

    #[test]
    fn probe_size_falls_back_to_content_length_on_200() {
        let r = resp(200, None, Some(17828788), Vec::new());
        assert_eq!(size_from_probe(&r).unwrap(), 17828788);
    }

    #[test]
    fn probe_size_errors_are_classified() {
        assert_eq!(
            size_from_probe(&resp(206, None, Some(1), vec![0]))
                .unwrap_err()
                .kind,
            ErrorKind::Fatal
        );
        assert_eq!(
            size_from_probe(&resp(200, None, None, Vec::new()))
                .unwrap_err()
                .kind,
            ErrorKind::Fatal
        );
    }
}
