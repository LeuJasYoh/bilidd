//! M1 回归：playurl 双拼写（baseUrl + base_url 并存）——
//! 真实响应同时返回两种拼写，serde 的 alias 会报 duplicate field；
//! resolver::parse::normalize_dual_keys 在反序列化前把 camelCase 归一成 snake_case，
//! 且 snake_case 为权威值（同名字段只允许出现一次）。
//!
//! 夹具 playurl_dual_keys.json 为**合成/脱敏**数据（URL 仅形状模仿真实响应，
//! 无真实 cookie/token/鉴权参数）。本测试全部离线。

use contract::StreamPreference;
use resolver::parse::{parse_playurl, DashStream};
use resolver::select::{select_streams, stream_urls};

const DUAL: &str = include_str!("fixtures/playurl_dual_keys.json");

fn raw() -> serde_json::Value {
    serde_json::from_str(DUAL).expect("双拼写夹具必须是合法 JSON")
}

/// 夹具本身必须能复现原始 bug：同一逻辑字段的两种拼写直接喂给 serde 会报
/// duplicate field（证明下面的解析测试确实覆盖了 normalize_dual_keys 修复）。
#[test]
fn dual_spelling_fixture_reproduces_serde_duplicate_field() {
    let stream = raw()
        .pointer("/data/dash/video/0")
        .cloned()
        .expect("夹具应含 /data/dash/video/0");
    let err = serde_json::from_value::<DashStream>(stream)
        .expect_err("baseUrl 与 base_url 并存时必须触发 duplicate field");
    let message = err.to_string();
    assert!(
        message.contains("duplicate field"),
        "期望 duplicate field 错误，实际: {message}"
    );
}

/// 双拼写 playurl 能正常解析并完成选流；同名字段以 snake_case 为准。
#[test]
fn dual_spelling_playurl_parses_and_selects_snake_case_values() {
    let info = parse_playurl(&raw()).expect("双拼写 playurl 应能正常解析（camelCase 已归一）");
    let dash = info.dash_required().expect("应解析出 DASH 载荷");
    assert_eq!(dash.video.len(), 3);
    assert_eq!(dash.audio.len(), 2);

    // 默认偏好（AV1 > HEVC > AVC）：qn 80 选中 HEVC。
    let selected = select_streams(dash, &StreamPreference::default()).expect("默认偏好应能选流");
    let sel_video = selected.video.as_ref().expect("应选中视频流");
    let sel_audio = selected.audio.as_ref().expect("应选中音频流");
    assert_eq!(sel_video.id, 80);
    assert_eq!(sel_video.codecid, 12);
    assert_eq!(
        sel_video.base_url,
        "https://upos-sz-mirrorhw.bilivideo.com/v80_hevc.m4s?deadline=1796480981",
        "snake_case base_url 必须权威（camelCase 值被丢弃）"
    );
    assert_eq!(
        sel_video.frame_rate.as_deref(),
        Some("60.000"),
        "snake_case frame_rate 必须权威（camel 的 CAMEL_RATE 不得漏出）"
    );
    assert!(
        sel_audio
            .base_url
            .starts_with("https://upos-sz-mirrorhw.bilivideo.com/a30280"),
        "音频 URL: {}",
        sel_audio.base_url
    );

    // 指定 AVC：主 URL / backupUrl 双拼写同样以 snake_case 为准。
    let avc_pref = StreamPreference {
        qn: Some(80),
        codec_order: vec![7],
        ..Default::default()
    };
    let avc = select_streams(dash, &avc_pref).expect("显式 AVC 偏好应能选流");
    let avc_video = avc.video.as_ref().expect("应选中 AVC 视频流");
    assert_eq!(avc_video.codecid, 7);
    let (primary, backups) = stream_urls(avc_video).expect("AVC 流应有主 URL");
    assert!(
        primary.starts_with("https://upos-sz-mirrorhw.bilivideo.com/v80_avc.m4s"),
        "primary={primary}"
    );
    assert_eq!(
        backups,
        vec![
            "https://upos-sz-mirrorcos.bilivideo.com/v80_avc_backup.m4s?deadline=1796480981"
                .to_owned()
        ],
        "backup_url 也必须取 snake_case 值"
    );
    // camel-only 的伪造值绝不能漏进候选 URL（双拼写归一的核心风险）。
    assert!(!primary.contains("camel-only"), "primary={primary}");
    assert!(
        backups.iter().all(|url| !url.contains("camel-only")),
        "backups={backups:?}"
    );
}
