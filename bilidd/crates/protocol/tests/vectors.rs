//! 参考向量测试 —— 事实数据（输入 → 期望输出）提取自：
//! 1. bilibili-API-collect wbi.md 的文档 golden vectors V1–V5（encodeURIComponent
//!    语义，空格 → %20）；
//! 2. stanzhai-bilidown 的测试向量（仅提取数据，不复制其源码实现；其参数无空格，
//!    不受 '+'/%20 编码语义差异影响）；
//! 3. 自造边界向量（用独立实现预计算，不用本 crate 输出当期望）。
//!
//! 全部测试为本地纯计算，不访问任何B站域名。

use protocol::envelope::{voucher_from_data, PgcResponse, Response};
use protocol::quality::{
    audio_label, audio_qn, codec_name, codecid, codecid_from_codecs, video_label, video_qn,
};
use protocol::wbi::{enc_wbi, mixin_key, wbi_keys_from_nav, WbiError, MIXIN_KEY_ENC_TAB};
use protocol::{buvid_fp, buvid_fp_hex, hexsign, murmur3_x64_128};

/// 默认 UA（与参考项目 defaults.json / vectors.rs 一致的事实数据）。
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/147.0.0.0 Safari/537.36 Edg/147.0.0.0";
const IMG: &str = "7cd084941338484aae1ad9425b84077c";
const SUB: &str = "4932caff0ff746eab6f01bf08b70ac45";

// ---------- WBI ----------

#[test]
fn mixin_key_permutation() {
    let img = "a".repeat(32);
    let sub = "b".repeat(32);
    let key = mixin_key(&img, &sub).expect("keys long enough");
    assert_eq!(key.len(), 32);
    // 混淆表首项 46 → orig[46] 落在 sub 段 → 'b'；第 3 项 18 → img 段 → 'a'。
    assert!(key.starts_with('b'));
    assert_eq!(key.as_bytes()[2], b'a');
    // 表长 64、最大下标 63，与 orig 长度一致。
    assert_eq!(MIXIN_KEY_ENC_TAB.len(), 64);
    assert_eq!(*MIXIN_KEY_ENC_TAB.iter().max().unwrap(), 63);
}

#[test]
fn mixin_key_real_keys_spot_check() {
    let key = mixin_key(IMG, SUB).unwrap();
    assert_eq!(key.len(), 32);
    // orig[46] = SUB[14] = 'e'。
    assert!(key.starts_with('e'));
}

#[test]
fn enc_wbi_reference_vector() {
    let params = vec![
        ("foo".to_owned(), "bar'b(a)z!*".to_owned()),
        ("n".to_owned(), "12".to_owned()),
    ];
    let signed = enc_wbi(&params, IMG, SUB, 1_772_841_600).expect("sign ok");
    assert_eq!(signed.w_rid, "ee8d391467694942682caea256bab88d");
    assert_eq!(
        signed.query(),
        "foo=barbaz&n=12&wts=1772841600&w_rid=ee8d391467694942682caea256bab88d"
    );
}

#[test]
fn enc_wbi_second_vector() {
    let img = "a".repeat(32);
    let sub = "b".repeat(32);
    let params = vec![
        ("bvid".to_owned(), "BV1xx411c7mD".to_owned()),
        ("cid".to_owned(), "456".to_owned()),
    ];
    let signed = enc_wbi(&params, &img, &sub, 1_700_000_000).expect("sign ok");
    assert_eq!(signed.w_rid, "e920af68b8bd1253325ff8264c67c94a");
    assert_eq!(
        signed.query(),
        "bvid=BV1xx411c7mD&cid=456&wts=1700000000&w_rid=e920af68b8bd1253325ff8264c67c94a"
    );
}

#[test]
fn enc_wbi_unicode_space_and_reserved_encoding() {
    // 自造边界向量（独立实现按 %20 语义重新预计算）：空格→%20，'+'→%2B，
    // 中文/emoji 按 UTF-8 大写 %XX；键排序按 UTF-8 字节字典序，中文键在 ASCII 键后。
    let params = vec![
        ("q".to_owned(), "a b+c".to_owned()),
        ("中文".to_owned(), "值".to_owned()),
        ("emoji".to_owned(), "🚀".to_owned()),
    ];
    let signed = enc_wbi(&params, IMG, SUB, 1_700_000_000).unwrap();
    assert_eq!(
        signed.query(),
        "emoji=%F0%9F%9A%80&q=a%20b%2Bc&wts=1700000000&%E4%B8%AD%E6%96%87=%E5%80%BC&w_rid=01cc85560607ef9f4364dcec3c16be96"
    );
}

// ---------- 文档 golden vectors（bilibili-API-collect wbi.md，%20 语义） ----------

#[test]
fn doc_golden_v1_mixin_and_wrid() {
    assert_eq!(
        mixin_key(IMG, SUB).unwrap(),
        "ea1db124af3c7062474693fa704f4ff8"
    );
    let params = vec![
        ("foo".to_owned(), "114".to_owned()),
        ("bar".to_owned(), "514".to_owned()),
        ("zab".to_owned(), "1919810".to_owned()),
    ];
    let signed = enc_wbi(&params, IMG, SUB, 1_702_204_169).unwrap();
    assert_eq!(signed.w_rid, "8f6f2b5b3d485fe1886cec6a0be8c5d4");
}

#[test]
fn doc_golden_v2() {
    let params = vec![("aid".to_owned(), "2".to_owned())];
    let signed = enc_wbi(&params, IMG, SUB, 1_744_823_207).unwrap();
    assert_eq!(signed.w_rid, "a3cd246bd42c066932752b24694eaf0d");
}

#[test]
fn doc_golden_v3_space_percent20() {
    // 关键向量：值含空格，文档语义必须编为 %20 而非 '+'。
    let params = vec![
        ("foo".to_owned(), "114".to_owned()),
        ("bar".to_owned(), "514".to_owned()),
        ("hello".to_owned(), "世 界".to_owned()),
    ];
    let signed = enc_wbi(&params, IMG, SUB, 1_744_823_207).unwrap();
    assert_eq!(signed.w_rid, "93acf59d85f74453e40cea00056c3daf");
    assert!(signed.query().contains("hello=%E4%B8%96%20%E7%95%8C"));
    assert_eq!(
        signed.query(),
        "bar=514&foo=114&hello=%E4%B8%96%20%E7%95%8C&wts=1744823207&w_rid=93acf59d85f74453e40cea00056c3daf"
    );
}

#[test]
fn doc_golden_v4_playurl_params() {
    let params = vec![
        ("avid".to_owned(), "1755630705".to_owned()),
        ("cid".to_owned(), "1574294582".to_owned()),
        ("fnval".to_owned(), "4048".to_owned()),
        ("fnver".to_owned(), "0".to_owned()),
        ("fourk".to_owned(), "1".to_owned()),
        ("qn".to_owned(), "32".to_owned()),
    ];
    let signed = enc_wbi(&params, IMG, SUB, 1_717_922_933).unwrap();
    assert_eq!(signed.w_rid, "43571b838a1611fa121189083cfc1784");
}

#[test]
fn doc_golden_v5_mixin_key_other_keys() {
    let img = "653657f524a547ac981ded72ea172057";
    let sub = "6e4909c702f846728e64f6007736a338";
    assert_eq!(
        mixin_key(img, sub).unwrap(),
        "72136226c6a73669787ee4fd02a74c27"
    );
}

#[test]
fn enc_wbi_ignores_incoming_wts_and_w_rid() {
    // 本 crate 约定：入参中的 wts/w_rid 被忽略，wts 统一追加、w_rid 由签名生成。
    let params = vec![
        ("wts".to_owned(), "1".to_owned()),
        ("w_rid".to_owned(), "fake".to_owned()),
        ("a".to_owned(), "b".to_owned()),
    ];
    let signed = enc_wbi(&params, IMG, SUB, 1_700_000_000).unwrap();
    assert_eq!(
        signed.params,
        vec![
            ("a".to_owned(), "b".to_owned()),
            ("wts".to_owned(), "1700000000".to_owned()),
        ]
    );
    assert!(signed.query().starts_with("a=b&wts=1700000000&w_rid="));
    assert_eq!(signed.w_rid.len(), 32);
}

#[test]
fn enc_wbi_short_keys_error() {
    let e = enc_wbi(&[] as &[(&str, &str)], &"a".repeat(31), &"b".repeat(31), 0)
        .expect_err("short keys must fail");
    assert_eq!(
        e,
        WbiError::KeyTooShort {
            img_len: 31,
            sub_len: 31
        }
    );
    assert!(e.to_string().contains("signature key"));
}

#[test]
fn wbi_keys_from_nav_urls() {
    let data = serde_json::json!({
        "wbi_img": {
            "img_url": "https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png",
            "sub_url": "https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png"
        }
    });
    let (img, sub) = wbi_keys_from_nav(&data).expect("keys present");
    assert_eq!(img, IMG);
    assert_eq!(sub, SUB);
    assert!(wbi_keys_from_nav(&serde_json::json!({})).is_none());
    assert!(
        wbi_keys_from_nav(&serde_json::json!({"wbi_img": {"img_url": "https://x/a.png"}}))
            .is_none()
    );
}

// ---------- murmur3 / buvid_fp ----------

#[test]
fn murmur3_buvid_fp_reference() {
    assert_eq!(buvid_fp_hex(UA, 31), "7fe1916b46b7235c95fda0c2387f3114");
    assert_eq!(buvid_fp(UA), "7fe1916b46b7235c95fda0c2387f3114");
    assert_eq!(buvid_fp_hex("abc", 31), "f04961ae49bab9266bb906b7e9ce9afb");
    assert_eq!(
        buvid_fp_hex("0123456789ABCDEFG", 31),
        "db11b32c20e335317dbed7bc3b71dcc"
    );
    assert_eq!(
        buvid_fp_hex(&"x".repeat(16), 31),
        "fc32dee9448418daceebbc07908613b4"
    );
    assert_eq!(
        buvid_fp_hex(&"y".repeat(33), 31),
        "f35db14c4b35b8c38f16293e0ea29463"
    );
}

#[test]
fn murmur3_empty_input() {
    // 自造边界向量（独立实现预计算）：空输入、seed=31。
    assert_eq!(buvid_fp_hex("", 31), "24700f9f1986800ab4fcc880530dd0ed");
}

#[test]
fn murmur3_no_zero_padding_semantics() {
    // h2 = 0x07dbed7bc3b71dcc 只有 15 位 hex（前导零不补），总长 31 而非 32。
    let (h1, h2) = murmur3_x64_128(b"0123456789ABCDEFG", 31);
    assert_eq!(h1, 0xdb11_b32c_20e3_3531);
    assert_eq!(h2, 0x07db_ed7b_c3b7_1dcc);
    let fp = buvid_fp_hex("0123456789ABCDEFG", 31);
    assert_eq!(fp.len(), 31);
    assert_eq!(fp, format!("{:x}{:x}", h1, h2));
}

// ---------- bili_ticket ----------

#[test]
fn ticket_hexsign_reference() {
    assert_eq!(
        hexsign(1_792_157_326),
        "b9e74108967effcebab92605ba985f4b726cdf26f225b63cec29df1b5e259335"
    );
    assert_eq!(
        hexsign(1_700_000_000),
        "bb79f0d980ffbb51597aa1a3e8b55603025cc1322ac766f4c1a98852e6182514"
    );
}

// ---------- qn / codecid ----------

#[test]
fn video_qn_table_roundtrip() {
    let cases = [
        ("auto", 200u32),
        ("8K", 127),
        ("杜比视界", 126),
        ("HDR", 125),
        ("4K_SDR", 122),
        ("4K", 120),
        ("1080P60", 116),
        ("1080P+", 112),
        ("AI", 100),
        ("1080P", 80),
        ("720P", 64),
        ("480P", 32),
        ("360P", 16),
        ("240P", 6),
    ];
    for (label, qn) in cases {
        assert_eq!(video_qn(label), Some(qn), "label {label}");
        assert_eq!(video_label(qn), Some(label), "qn {qn}");
    }
    assert_eq!(video_qn("1080p"), Some(80)); // ASCII 大小写不敏感
    assert_eq!(video_qn("nonexistent"), None);
    assert_eq!(video_label(999), None);
}

#[test]
fn audio_qn_table_roundtrip() {
    let cases = [
        ("auto", 30300u32),
        ("HiRes", 30251),
        ("杜比全景声", 30250),
        ("192K", 30280),
        ("132K", 30232),
        ("64K", 30216),
    ];
    for (label, qn) in cases {
        assert_eq!(audio_qn(label), Some(qn), "label {label}");
        assert_eq!(audio_label(qn), Some(label), "qn {qn}");
    }
    assert_eq!(audio_qn("hires"), Some(30251));
    assert_eq!(audio_qn("flac"), None);
    assert_eq!(audio_label(30299), None);
}

#[test]
fn codecid_table_roundtrip() {
    let cases = [("auto", 20u32), ("AVC", 7), ("HEVC", 12), ("AV1", 13)];
    for (name, id) in cases {
        assert_eq!(codecid(name), Some(id), "name {name}");
        assert_eq!(codec_name(id), Some(name), "id {id}");
    }
    assert_eq!(codecid("avc"), Some(7));
    assert_eq!(codecid("vp9"), None);
    assert_eq!(codec_name(99), None);
}

#[test]
fn codecid_from_codecs_prefixes() {
    assert_eq!(codecid_from_codecs("avc1.640032"), Some(7));
    assert_eq!(codecid_from_codecs("hev1.1.6.L93.B0"), Some(12));
    assert_eq!(codecid_from_codecs("hvc1.1.6.L93.B0"), Some(12));
    assert_eq!(codecid_from_codecs("dvh1.08.06"), Some(12));
    assert_eq!(codecid_from_codecs("av01.0.04M.08"), Some(13));
    assert_eq!(codecid_from_codecs("AVC1.640032"), Some(7)); // 忽略大小写
    assert_eq!(codecid_from_codecs("  av01.0.00M.08  "), Some(13)); // 忽略首尾空白
    assert_eq!(codecid_from_codecs("mp4a.40.2"), None); // 音频串不在映射内
    assert_eq!(codecid_from_codecs(""), None);
}

// ---------- 响应信封 ----------

#[test]
fn envelope_success() {
    let r: Response<serde_json::Value> =
        serde_json::from_value(serde_json::json!({"code": 0, "message": "0", "data": {"x": 1}}))
            .unwrap();
    assert!(r.is_ok());
    let data = r.into_data().unwrap();
    assert_eq!(data["x"], 1);
}

#[test]
fn envelope_business_error() {
    let r: Response<serde_json::Value> =
        serde_json::from_value(serde_json::json!({"code": -404, "message": "啥都木有"})).unwrap();
    assert!(!r.is_ok());
    let e = r.into_data().unwrap_err();
    assert_eq!(e.code, -404);
    assert_eq!(e.message, "啥都木有");
    assert!(e.to_string().contains("-404"));
}

#[test]
fn envelope_missing_code_defaults_to_error() {
    // 缺省策略：缺 code 默认 -1，按业务错误处理。
    let r: Response<serde_json::Value> =
        serde_json::from_value(serde_json::json!({"data": 1})).unwrap();
    assert_eq!(r.code, -1);
    assert!(!r.is_ok());
    assert_eq!(r.into_data().unwrap_err().code, -1);
}

#[test]
fn envelope_missing_data_with_code_zero() {
    let r: Response<serde_json::Value> =
        serde_json::from_value(serde_json::json!({"code": 0, "message": "0"})).unwrap();
    assert!(r.is_ok());
    let e = r.into_data().unwrap_err();
    assert_eq!(e.code, -1);
    assert!(e.message.contains("data"));
}

#[test]
fn envelope_message_defaults_to_empty() {
    let r: Response<i32> =
        serde_json::from_value(serde_json::json!({"code": 0, "data": 7})).unwrap();
    assert_eq!(r.message, "");
    assert_eq!(r.into_data().unwrap(), 7);
}

#[test]
fn pgc_envelope_result_variant() {
    let ok: PgcResponse<serde_json::Value> = serde_json::from_value(
        serde_json::json!({"code": 0, "message": "success", "result": {"y": 2}}),
    )
    .unwrap();
    assert!(ok.is_ok());
    assert_eq!(ok.into_result().unwrap()["y"], 2);

    let err: PgcResponse<serde_json::Value> =
        serde_json::from_value(serde_json::json!({"code": -404, "message": "啥都木有"})).unwrap();
    let e = err.into_result().unwrap_err();
    assert_eq!(e.code, -404);

    // PGC 信封不接受 data 字段作为载荷；缺 result 且 code=0 → 畸形响应错误。
    let malformed: PgcResponse<serde_json::Value> =
        serde_json::from_value(serde_json::json!({"code": 0, "data": {"y": 2}})).unwrap();
    assert_eq!(malformed.into_result().unwrap_err().code, -1);
}

// ---------- 风控 voucher 检测 ----------

#[test]
fn voucher_with_code_zero() {
    // 风控场景：code=0 但 data.v_voucher 存在；is_ok() 为 true，须靠 voucher_from_data 识破。
    let r: Response<serde_json::Value> = serde_json::from_value(serde_json::json!({
        "code": 0, "message": "0", "data": {"v_voucher": "voucher_abc123"}
    }))
    .unwrap();
    assert!(r.is_ok());
    let data = r.into_data().unwrap();
    assert_eq!(voucher_from_data(&data).as_deref(), Some("voucher_abc123"));
}

#[test]
fn voucher_with_minus_352() {
    let r: Response<serde_json::Value> = serde_json::from_value(serde_json::json!({
        "code": -352, "message": "风控校验失败", "data": {"v_voucher": "voucher_xyz"}
    }))
    .unwrap();
    assert!(!r.is_ok());
    assert_eq!(
        voucher_from_data(r.data.as_ref().unwrap()).as_deref(),
        Some("voucher_xyz")
    );
}

#[test]
fn voucher_normal_and_invalid_none() {
    // 正常载荷 / 缺字段 / 空串 / 非字符串 / 非对象 → None。
    assert_eq!(voucher_from_data(&serde_json::json!({"x": 1})), None);
    assert_eq!(voucher_from_data(&serde_json::json!({})), None);
    assert_eq!(
        voucher_from_data(&serde_json::json!({"v_voucher": ""})),
        None
    );
    assert_eq!(
        voucher_from_data(&serde_json::json!({"v_voucher": 42})),
        None
    );
    assert_eq!(voucher_from_data(&serde_json::json!(null)), None);
    let r: Response<serde_json::Value> =
        serde_json::from_value(serde_json::json!({"code": 0, "data": {"x": 1}})).unwrap();
    assert_eq!(voucher_from_data(&r.into_data().unwrap()), None);
}
