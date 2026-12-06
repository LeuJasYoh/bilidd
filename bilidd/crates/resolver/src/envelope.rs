//! B站 API 响应信封的防御性剥壳（纯函数，零 IO）。
//!
//! 普通接口是 {code, message, data}；PGC（番剧/影视）接口是
//! {code, message, result}。而番剧 playurl 在野至少观察到三种嵌套变体
//! （思路借 yt-dlp extractor/bilibili.py:1007-1020，Unlicense 公有领域，
//! 本实现自研，仅保留其"逐层下钻"的行为语义）：
//!
//! 1. {code, result: {...}}                  —— 旧版 pgc playurl（M0 实测 result 直接含 dash）；
//! 2. {code, raw: {data: {...}}}             —— 页面内嵌/SSR 变体；
//! 3. {data: {code, result: {...}}}          —— v2 playurl 变体。
//!
//! peel() 把这些变体统一成"业务码 + 载荷节点"两个出口：
//! 剥壳层只负责找到正确层级，**不吞业务错误**——业务码由调用方用
//! errors::map_api_code 映射三分类；code 缺失按成功处理（SSR 内嵌数据不带
//! code），但调用方仍应用 protocol::voucher_from_data 排查 code=0 的隐性风控。
//!
//! playurl 的 result 还可能再包一层 video_info（v2 路线），
//! 由 playinfo_body() 下钻，与信封剥壳分开，避免把"信封"和"取流载荷"混为一谈。

use serde_json::Value;

/// 剥壳结果：业务码（缺失 = None）+ 消息 + 载荷节点。
#[derive(Debug, Clone, PartialEq)]
pub struct Peeled {
    /// B站业务码；None 表示响应没有 code 字段（SSR 内嵌数据），按成功处理。
    pub code: Option<i64>,
    /// 服务端消息（缺失为空串）。
    pub message: String,
    /// 载荷节点（普通接口的 data / PGC 的 result / 三种变体剥到底的公共层）。
    pub body: Value,
}

impl Peeled {
    /// 业务码为 0 或缺失时视为成功（只做"码"层面判断，风控 voucher 另行检查）。
    pub fn is_ok(&self) -> bool {
        self.code.map_or(true, |c| c == 0)
    }
}

/// 防御性剥壳：依次尝试 raw -> data -> result 下钻，收集业务码与消息。
///
/// 下钻顺序刻意与 yt-dlp 一致（先 raw 再 data 再 result），因为三种变体的
/// 差异只在"包装层放在哪"，最终载荷都在同一层（playurl 的 dash、
/// view 的 title 等）。任何一层缺失或不是对象都直接跳过，不会报错。
pub fn peel(raw: &Value) -> Peeled {
    let mut code = raw.get("code").and_then(Value::as_i64);
    let mut message = raw
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut cur = raw.clone();

    // 变体 2：整包藏在 raw 下（raw.data.*）。
    if let Some(raw_node) = cur.get("raw").filter(|v| v.is_object()) {
        cur = raw_node.clone();
    }
    // 变体 3 / 普通 data 信封：data 下钻。
    if let Some(data_node) = cur.get("data").filter(|v| v.is_object()) {
        cur = data_node.clone();
    }
    // code 位于内层（变体 3）时补取；根层有码则不覆盖（根码优先，与 yt-dlp 一致）。
    if code.is_none() {
        code = cur.get("code").and_then(Value::as_i64);
    }
    if message.is_empty() {
        message = cur
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
    }
    // 三种变体的共同归宿：PGC result。
    if let Some(result_node) = cur.get("result").filter(|v| v.is_object()) {
        cur = result_node.clone();
    }
    Peeled {
        code,
        message,
        body: cur,
    }
}

/// 取流载荷下钻：v2 路线在 result 下还有一层 video_info 包装。
///
/// 旧版 pgc playurl 的 result 直接就是取流载荷（含 dash），此时原样返回；
/// 两种路线因此共用同一套 parse_playurl。
pub fn playinfo_body(body: &Value) -> &Value {
    body.get("video_info")
        .filter(|v| v.is_object())
        .unwrap_or(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_data_envelope() {
        let raw = json!({"code": 0, "message": "0", "data": {"title": "t"}});
        let p = peel(&raw);
        assert_eq!(p.code, Some(0));
        assert!(p.is_ok());
        assert_eq!(p.body["title"], "t");
    }

    #[test]
    fn pgc_result_envelope() {
        let raw = json!({"code": 0, "message": "success", "result": {"season_id": 48831}});
        let p = peel(&raw);
        assert_eq!(p.code, Some(0));
        assert_eq!(p.body["season_id"], 48831);
    }

    #[test]
    fn variant_raw_data_nesting() {
        // 变体 2：{code, raw: {data: {video_info: ...}}}。
        let raw = json!({
            "code": 0,
            "raw": {"data": {"video_info": {"dash": {"video": []}}}}
        });
        let p = peel(&raw);
        assert_eq!(p.code, Some(0));
        assert!(p.body.get("video_info").is_some());
        assert_eq!(playinfo_body(&p.body)["dash"]["video"], json!([]));
    }

    #[test]
    fn variant_data_result_nesting() {
        // 变体 3：{data: {code, result: {video_info: ...}}}（v2 playurl）。
        let raw = json!({
            "data": {
                "code": 0,
                "message": "success",
                "result": {"video_info": {"dash": {"audio": []}}}
            }
        });
        let p = peel(&raw);
        assert_eq!(p.code, Some(0));
        assert_eq!(p.message, "success");
        assert!(p.body.get("video_info").is_some());
        assert_eq!(playinfo_body(&p.body)["dash"]["audio"], json!([]));
    }

    #[test]
    fn missing_code_is_treated_as_ok() {
        // SSR 内嵌数据没有 code：按成功处理（业务错误由上层按需另判）。
        let raw = json!({"result": {"video_info": {}}});
        let p = peel(&raw);
        assert_eq!(p.code, None);
        assert!(p.is_ok());
    }

    #[test]
    fn business_error_preserved() {
        let raw = json!({"code": -352, "message": "风控校验失败", "data": null});
        let p = peel(&raw);
        assert_eq!(p.code, Some(-352));
        assert!(!p.is_ok());
        assert_eq!(p.message, "风控校验失败");
        // data 为 null 时不下钻，body 保持根节点。
        assert_eq!(p.body["code"], -352);
    }

    #[test]
    fn legacy_pgc_playinfo_has_no_video_info_wrapper() {
        // 旧版 pgc playurl：result 直接就是取流载荷。
        let raw = json!({"code": 0, "result": {"accept_quality": [80], "dash": {"video": []}}});
        let p = peel(&raw);
        assert_eq!(playinfo_body(&p.body)["accept_quality"], json!([80]));
    }
}
