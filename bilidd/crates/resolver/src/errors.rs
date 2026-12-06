//! 错误码映射（纯函数）—— resolver 侧的三分类入口。
//!
//! 任务钉死：-352/-412/401/403 → ReResolve（风控/鉴权，回解析层重取，绝不重试死链接）；
//! -404 → Fatal（确认不存在）；其余委托 contract::Error::from_bili_code
//! （-403/-101 亦 ReResolve，未知码 Fatal）。
//! code=0 但载荷带 v_voucher 的隐性风控（M0 D7 四信号之一）→ ReResolve。

use contract::Error;

/// B站业务码 → contract 错误（resolver 显式表 + contract 默认表兜底）。
pub fn map_api_code(code: i64, message: &str) -> Error {
    let msg = if message.is_empty() {
        format!("B站接口错误 code={code}")
    } else {
        message.to_owned()
    };
    match code {
        // 风控族与鉴权拒绝：重新取流（可能伴随熔断冷却，M2 接线）。
        -352 | -412 | 401 | 403 => Error::re_resolve(code, format!("风控/鉴权拒绝：{msg}")),
        -404 => Error::fatal(code, format!("内容不存在：{msg}")),
        // 区域限制/大会员门禁（yt-dlp bilibili.py:1024 同款语义）：人话 Fatal。
        -10403 => Error::fatal(code, format!("区域或会员权限限制：{msg}")),
        _ => Error::from_bili_code(code, msg),
    }
}

/// code=0 但 data.v_voucher 非空：隐性风控响应，按 ReResolve 处理。
/// code 记 0（服务端确实返回 0），分类语义由 kind 承载。
pub fn voucher_error(voucher: &str) -> Error {
    Error::re_resolve(0, format!("风控响应（v_voucher={voucher}），需重新取流"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ErrorKind;

    #[test]
    fn risk_codes_re_resolve() {
        for c in [-352, -412, 401, 403] {
            let e = map_api_code(c, "x");
            assert_eq!(e.kind, ErrorKind::ReResolve, "code {c}");
            assert_eq!(e.code, c);
        }
    }

    #[test]
    fn not_found_fatal() {
        let e = map_api_code(-404, "啥都木有");
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert!(e.message.contains("啥都木有"));
    }

    #[test]
    fn area_limit_fatal_with_human_message() {
        let e = map_api_code(-10403, "");
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert!(e.message.contains("区域或会员权限限制"));
    }

    #[test]
    fn others_delegate_to_contract() {
        // contract 默认表：-403/-101 → ReResolve；-400/未知 → Fatal。
        assert_eq!(map_api_code(-403, "").kind, ErrorKind::ReResolve);
        assert_eq!(map_api_code(-101, "").kind, ErrorKind::ReResolve);
        assert_eq!(map_api_code(-400, "").kind, ErrorKind::Fatal);
        assert_eq!(map_api_code(701, "").kind, ErrorKind::Fatal);
    }

    #[test]
    fn voucher_is_re_resolve() {
        let e = voucher_error("voucher_abc");
        assert_eq!(e.kind, ErrorKind::ReResolve);
        assert!(e.message.contains("voucher_abc"));
    }
}
