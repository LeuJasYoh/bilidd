//! hash_id —— 内容身份查重键（D11，纯函数、零 IO）。
//!
//! 设计意图：
//! - 查重按**内容身份**（kind/bvid/aid/cid/ep_id/season_id），**不含**画质
//!   qn/编码 codecid/音质 audio_id —— 同一内容换画质重下仍算重复，与
//!   stanzhai 的查重语义一致（借设计不抄代码，实现自研）。
//! - 规范化序列化：字段名排序（BTreeMap）、紧凑 JSON、None 字段省略、
//!   bvid 去首尾空白。同一身份无论构造顺序如何，字节串唯一 → MD5 确定。
//! - 算法变更时递增 HASH_ID_VERSION，供库层触发全量重算（rehash）。

use std::collections::BTreeMap;

use contract::TaskIdentity;
use md5::{Digest, Md5};
use serde_json::Value;

/// hash_id 算法版本（写入 PRAGMA user_version，变更触发 rehash）。
pub const HASH_ID_VERSION: i64 = 1;

/// 身份字段规范化 JSON（确定性字节串，查重与测试的公共基准）。
///
/// 规则：键按字典序；紧凑分隔符；None/空 bvid 省略；cid 恒在。
pub fn canonical_identity_json(identity: &TaskIdentity) -> String {
    let mut fields: BTreeMap<&str, Value> = BTreeMap::new();
    // kind 用 serde 枚举名（"Video"/"Bangumi"/"Cheese"/"Audio"），稳定可读。
    fields.insert(
        "kind",
        serde_json::to_value(identity.kind).expect("MediaKind 序列化不可能失败"),
    );
    if let Some(bvid) = identity
        .bvid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // BV 号大小写敏感（B站约定），只去空白不改大小写。
        fields.insert("bvid", Value::String(bvid.to_owned()));
    }
    if let Some(aid) = identity.aid {
        fields.insert("aid", Value::from(aid));
    }
    fields.insert("cid", Value::from(identity.cid));
    if let Some(ep_id) = identity.ep_id {
        fields.insert("ep_id", Value::from(ep_id));
    }
    if let Some(season_id) = identity.season_id {
        fields.insert("season_id", Value::from(season_id));
    }
    serde_json::to_string(&fields).expect("BTreeMap 序列化不可能失败")
}

/// 内容身份查重键：规范化 JSON 的 MD5 小写 hex（32 字符）。
pub fn hash_id(identity: &TaskIdentity) -> String {
    let json = canonical_identity_json(identity);
    let digest = Md5::digest(json.as_bytes());
    let mut out = String::with_capacity(32);
    for byte in digest {
        out.push(char::from_digit((byte >> 4) as u32, 16).expect("半字节必为 hex"));
        out.push(char::from_digit((byte & 0x0f) as u32, 16).expect("半字节必为 hex"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::MediaKind;

    fn video_identity() -> TaskIdentity {
        TaskIdentity {
            kind: MediaKind::Video,
            bvid: Some("BV1xx411c7mD".into()),
            aid: Some(170001),
            cid: 279786,
            ep_id: None,
            season_id: None,
            qn: 80,
            codecid: 7,
            audio_id: 30280,
        }
    }

    /// 参考向量：规范化 JSON 字节串 → MD5（离线钉死，算法漂移立即报警）。
    #[test]
    fn reference_vectors() {
        let cases: &[(TaskIdentity, &str, &str)] = &[
            (
                video_identity(),
                r#"{"aid":170001,"bvid":"BV1xx411c7mD","cid":279786,"kind":"Video"}"#,
                "09b585c293838db947b278ddf0825b4d",
            ),
            (
                TaskIdentity {
                    kind: MediaKind::Bangumi,
                    bvid: Some("BV1ab411c7eF".into()),
                    aid: Some(123456),
                    cid: 654321,
                    ep_id: Some(300001),
                    season_id: Some(200001),
                    qn: 120,
                    codecid: 12,
                    audio_id: 30280,
                },
                r#"{"aid":123456,"bvid":"BV1ab411c7eF","cid":654321,"ep_id":300001,"kind":"Bangumi","season_id":200001}"#,
                "2962e3a8dc8ea6e0a572318095f33055",
            ),
            (
                TaskIdentity {
                    kind: MediaKind::Audio,
                    bvid: None,
                    aid: None,
                    cid: 999,
                    ep_id: None,
                    season_id: None,
                    qn: 0,
                    codecid: 0,
                    audio_id: 30280,
                },
                r#"{"cid":999,"kind":"Audio"}"#,
                "70561ddf9d9a9d3cf2b0ad0e6d842bfd",
            ),
        ];
        for (identity, canonical, expected) in cases {
            assert_eq!(canonical_identity_json(identity), *canonical);
            assert_eq!(hash_id(identity), *expected);
        }
    }

    #[test]
    fn deterministic_across_calls_and_clones() {
        let a = video_identity();
        let b = a.clone();
        assert_eq!(hash_id(&a), hash_id(&b));
        assert_eq!(hash_id(&a), hash_id(&a));
        assert_eq!(hash_id(&a).len(), 32);
    }

    /// 画质/编码/音质不参与查重：同内容不同 rendition 仍是同一 hash。
    #[test]
    fn quality_fields_do_not_affect_hash() {
        let mut a = video_identity();
        let base = hash_id(&a);
        a.qn = 120;
        a.codecid = 13;
        a.audio_id = 30250;
        assert_eq!(hash_id(&a), base);
    }

    /// 内容字段任一变化必须改变 hash（不同分P/不同集不互撞）。
    #[test]
    fn content_fields_change_hash() {
        let base = video_identity();
        let mut variants = Vec::new();
        let mut v = base.clone();
        v.cid += 1;
        variants.push(v);
        let mut v = base.clone();
        v.bvid = Some("BV1xx411c7mE".into());
        variants.push(v);
        let mut v = base.clone();
        v.aid = Some(170002);
        variants.push(v);
        let mut v = base.clone();
        v.kind = MediaKind::Bangumi;
        variants.push(v);
        let mut v = base.clone();
        v.ep_id = Some(1);
        variants.push(v);
        let mut v = base.clone();
        v.season_id = Some(1);
        variants.push(v);
        let mut v = base.clone();
        v.bvid = None;
        variants.push(v);
        for v in &variants {
            assert_ne!(hash_id(v), hash_id(&base));
        }
    }

    /// bvid 规范化：去首尾空白；大小写敏感（BV 号约定）。
    #[test]
    fn bvid_trimmed_but_case_sensitive() {
        let mut a = video_identity();
        a.bvid = Some("  BV1xx411c7mD\t".into());
        assert_eq!(hash_id(&a), hash_id(&video_identity()));
        a.bvid = Some("bv1xx411c7md".into());
        assert_ne!(hash_id(&a), hash_id(&video_identity()));
        // 空白 bvid 视同 None（省略字段）。
        a.bvid = Some("   ".into());
        let mut none = video_identity();
        none.bvid = None;
        assert_eq!(hash_id(&a), hash_id(&none));
    }
}
