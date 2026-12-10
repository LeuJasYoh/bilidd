//! 会员感知选流（纯函数）：dash 实际流 -> 一条视频 + 一条音频。
//!
//! 选流基准（docs/画质与内容类型参数.md §1-3 + M0 实测）：
//! - **support_formats 是声明表不可信**（可能含账号无权限档位），一律以
//!   dash.video / dash.audio 实际返回为准；
//! - 目标 qn（StreamPreference.qn，None=自动最高；200=auto 哨兵）：取 <= 目标的最高
//!   可用档；目标低于所有可用档时取最低档（绝不悄悄升档骗用户）；
//! - **HDR(125)/杜比视界(126)/HDR Vivid(129) 仅 HEVC**：这些 qn 的非 HEVC 流
//!   一律过滤（M0 实测 125 只有 hvc1.2.4.H150.90）；
//! - 编码偏好序 codec_order 可配（默认 [13,12,7] = AV1>HEVC>AVC，省带宽）；
//!   未覆盖时保底取该 qn 带宽最高者（服务端顺序不可依赖）；
//! - 音频优先级：显式 audio_id > flac(30251) > dolby(30250) > 常规 id 降序；
//!   **flac/dolby 节点存在但 audio 为空必须跳过**（M0 实测常见）；
//!   节点内的 id 必须与预期值一致（30251/30250），否则视为不可用（防御）。
//!
//! 全部为纯函数：输入解析后的 Dash/偏好，输出选中的流；URL/字节大小不在此处探测。

use contract::{Error, Result, StreamPreference};

use crate::parse::{Dash, DashStream};

/// qn=200 是本项目约定的 auto 哨兵值（protocol::quality 同源）。
pub const QN_AUTO: u32 = 200;
/// HDR 真彩：仅 HEVC。
pub const QN_HDR: u32 = 125;
/// 杜比视界：仅 HEVC(dvh1)。
pub const QN_DOLBY_VISION: u32 = 126;
/// HDR Vivid：文档称仅 APP，防御性按 HDR 处理（同样只接受 HEVC）。
pub const QN_HDR_VIVID: u32 = 129;
/// Hi-Res 无损音频 id。
pub const AUDIO_HIRES: u32 = 30251;
/// 杜比全景声音频 id。
pub const AUDIO_DOLBY: u32 = 30250;
/// HEVC 编码 codecid。
pub const CODECID_HEVC: u32 = 12;

/// 音频选择结果 + 视频选择结果（仅音频模式 video 为 None；无音轨投稿 audio 为 None）。
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedStreams {
    /// 选中视频流（audio_only 时为 None）。
    pub video: Option<DashStream>,
    /// 选中音频流（无音轨投稿且未显式指定音质时为 None）。
    pub audio: Option<DashStream>,
}

/// 流的有效 codecid：优先服务端字段；缺失/0 时从 codecs 串前缀推导
/// （avc1->7 / hev1|hvc1|dvh1->12 / av01->13）。未知返回 0。
pub fn effective_codecid(stream: &DashStream) -> u32 {
    if stream.codecid != 0 {
        stream.codecid
    } else {
        protocol::quality::codecid_from_codecs(&stream.codecs).unwrap_or(0)
    }
}

/// HDR 族 qn 判定。
pub fn is_hdr_qn(qn: u32) -> bool {
    matches!(qn, QN_HDR | QN_DOLBY_VISION | QN_HDR_VIVID)
}

/// 编码约束：HDR 族只接受 HEVC；其余不限。
fn codec_allowed(stream: &DashStream) -> bool {
    !is_hdr_qn(stream.id) || effective_codecid(stream) == CODECID_HEVC
}

/// 选视频流。
pub fn select_video(dash: &Dash, pref: &StreamPreference) -> Result<DashStream> {
    // 先剔除违反编码约束的流（HDR 非 HEVC 是脏数据/未来协议漂移，防御性丢弃）。
    let candidates: Vec<&DashStream> = dash.video.iter().filter(|s| codec_allowed(s)).collect();
    if candidates.is_empty() {
        return Err(Error::fatal(
            0,
            if dash.video.is_empty() {
                "dash.video 为空（无可用视频流）"
            } else {
                "dash.video 中无符合编码约束的流（HDR 仅 HEVC）"
            },
        ));
    }
    let qn = pick_qn(&candidates, pref.qn);
    let at_qn: Vec<&DashStream> = candidates.iter().copied().filter(|s| s.id == qn).collect();
    // 编码偏好序：靠前优先；同 qn+同编码有多条时取带宽最高者。
    for codec in &pref.codec_order {
        if let Some(found) = at_qn
            .iter()
            .copied()
            .filter(|s| effective_codecid(s) == *codec)
            .max_by_key(|s| s.bandwidth.unwrap_or(0))
        {
            return Ok(found.clone());
        }
    }
    // codec_order 未覆盖（服务端给了表外编码）：保底取带宽最高者。
    at_qn
        .iter()
        .copied()
        .max_by_key(|s| s.bandwidth.unwrap_or(0))
        .cloned()
        .ok_or_else(|| Error::fatal(0, format!("qn={qn} 下没有可用视频流")))
}

/// 目标画质 -> 实际 qn。
fn pick_qn(candidates: &[&DashStream], target: Option<u32>) -> u32 {
    let target = target.filter(|q| *q != QN_AUTO);
    match target {
        Some(t) => {
            let below: Option<u32> = candidates.iter().map(|s| s.id).filter(|q| *q <= t).max();
            // 目标低于所有可用档：取最低档，绝不升档。
            below.unwrap_or_else(|| candidates.iter().map(|s| s.id).min().unwrap_or(0))
        }
        None => candidates.iter().map(|s| s.id).max().unwrap_or_default(),
    }
}

/// 选音频流（优先级见模块文档）。
pub fn select_audio(dash: &Dash, pref: &StreamPreference) -> Result<DashStream> {
    let flac = dash
        .flac
        .as_ref()
        .and_then(|node| node.audio.as_ref())
        .filter(|a| a.id == AUDIO_HIRES);
    let dolby = dash
        .dolby
        .as_ref()
        .and_then(|node| node.audio.as_deref())
        .and_then(|list| list.iter().find(|a| a.id == AUDIO_DOLBY));

    // 显式指定音质：必须精确命中，缺失直接报错（不静默降档）。
    if let Some(want) = pref.audio_id {
        let hit = match want {
            AUDIO_HIRES => flac,
            AUDIO_DOLBY => dolby,
            _ => dash.audio.iter().find(|a| a.id == want),
        };
        return match hit {
            Some(stream) => Ok(stream.clone()),
            None => Err(Error::fatal(
                0,
                format!(
                    "请求音质 id={want} 不可用；实际可用：{:?}",
                    available_audio_ids(dash)
                ),
            )),
        };
    }
    // 自动：Hi-Res > 杜比全景声 > 常规 id 降序。
    if pref.prefer_hires {
        if let Some(stream) = flac {
            return Ok(stream.clone());
        }
    }
    if pref.prefer_dolby {
        if let Some(stream) = dolby {
            return Ok(stream.clone());
        }
    }
    dash.audio
        .iter()
        .max_by_key(|a| a.id)
        .cloned()
        .ok_or_else(|| Error::fatal(0, "dash.audio 为空（无可用音频流）"))
}

/// 实际可用音质 id 列表（降序去重），错误消息用。
pub fn available_audio_ids(dash: &Dash) -> Vec<u32> {
    let mut ids: Vec<u32> = Vec::new();
    if let Some(flac) = dash.flac.as_ref().and_then(|n| n.audio.as_ref()) {
        ids.push(flac.id);
    }
    if let Some(list) = dash.dolby.as_ref().and_then(|n| n.audio.as_deref()) {
        ids.extend(list.iter().map(|a| a.id));
    }
    ids.extend(dash.audio.iter().map(|a| a.id));
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.dedup();
    ids
}

/// 实际可用视频画质 qn 列表（降序去重，过滤不符合 HDR 约束的流）。
pub fn available_video_qns(dash: &Dash) -> Vec<u32> {
    let mut qns: Vec<u32> = dash
        .video
        .iter()
        .filter(|s| codec_allowed(s))
        .map(|s| s.id)
        .collect();
    qns.sort_unstable_by(|a, b| b.cmp(a));
    qns.dedup();
    qns
}

/// 实际可用视频编码 codecid 列表（去重，过滤未知 0）。
pub fn available_video_codecs(dash: &Dash) -> Vec<u32> {
    let mut codecs: Vec<u32> = dash
        .video
        .iter()
        .filter(|s| codec_allowed(s))
        .map(effective_codecid)
        .filter(|c| *c != 0)
        .collect();
    codecs.sort_unstable_by(|a, b| b.cmp(a));
    codecs.dedup();
    codecs
}

/// 一次选出视频 + 音频（支持仅音频模式与无音轨视频兜底）。
pub fn select_streams(dash: &Dash, pref: &StreamPreference) -> Result<SelectedStreams> {
    if pref.audio_only {
        return Ok(SelectedStreams {
            video: None,
            audio: Some(select_audio(dash, pref)?),
        });
    }
    let video = select_video(dash, pref)?;
    let audio = match select_audio(dash, pref) {
        Ok(stream) => Some(stream),
        // 无音轨视频投稿（dash.audio/flac/dolby 均空）且用户未显式指定音质：允许单视频直出。
        Err(_) if pref.audio_id.is_none() && available_audio_ids(dash).is_empty() => None,
        Err(error) => return Err(error),
    };
    Ok(SelectedStreams {
        video: Some(video),
        audio,
    })
}

/// 流的 URL：主 URL + 去重后的备用 URL 列表。
///
/// baseUrl 为空时退用第一条 backupUrl（服务端偶发）；两者皆空视为畸形响应
/// -> RetryBlock（可能是一次截断/风控页，重取一次合理）。
pub fn stream_urls(stream: &DashStream) -> Result<(String, Vec<String>)> {
    let primary = if !stream.base_url.trim().is_empty() {
        stream.base_url.clone()
    } else {
        stream.backup_url.first().cloned().unwrap_or_default()
    };
    if primary.is_empty() {
        return Err(Error::retry_block(
            0,
            format!("流 id={} 无可用 URL（baseUrl/backupUrl 皆空）", stream.id),
        ));
    }
    let mut backups: Vec<String> = Vec::new();
    for url in &stream.backup_url {
        if !url.is_empty() && url != &primary && !backups.contains(url) {
            backups.push(url.clone());
        }
    }
    Ok((primary, backups))
}

/// 从 CDN URL 的 query 提取 deadline（绝对 unix 秒；M0 实测签发时刻+7200s）。
///
/// D1：任务身份不存 URL，URL 只进 FileSpec；deadline 是这里唯一值得固化的易变信息
/// （engine 用它判断"URL 年龄 > 90min 即重取"）。
pub fn deadline_from_url(url: &str) -> Option<u64> {
    let parsed = reqwest::Url::parse(url).ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == "deadline")
        .and_then(|(_, v)| v.parse::<u64>().ok())
}

/// 短链展开结果是否可接受（非短链、非空）：纯函数，供 resolve 判定。
pub fn is_expanded(url: &str) -> bool {
    let trimmed = url.trim();
    !trimmed.is_empty() && !trimmed.to_ascii_lowercase().contains("b23.tv")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{parse_playurl, Dash};
    use serde_json::Value;

    fn load(name: &str) -> Value {
        let text = match name {
            "video" => include_str!("../tests/fixtures/playurl_video.json"),
            "flac" => include_str!("../tests/fixtures/playurl_flac.json"),
            "hdr" => include_str!("../tests/fixtures/playurl_hdr_pgc.json"),
            other => panic!("unknown fixture {other}"),
        };
        serde_json::from_str(text).unwrap()
    }

    fn dash(name: &str) -> Dash {
        parse_playurl(&load(name)).unwrap().dash.unwrap()
    }

    fn pref() -> StreamPreference {
        StreamPreference::default()
    }

    // ---------- 视频：默认自动最高 + 编码偏好 ----------

    #[test]
    fn auto_picks_highest_qn_and_av1_by_default() {
        let d = dash("video");
        let v = select_video(&d, &pref()).unwrap();
        // 最高 qn=116；默认 codec_order [13,12,7] 先 AV1。
        assert_eq!(v.id, 116);
        assert_eq!(effective_codecid(&v), 13);
        assert!(v.codecs.starts_with("av01"));
    }

    #[test]
    fn hevc_preference_overrides_default_order() {
        let d = dash("video");
        let p = StreamPreference {
            codec_order: vec![12, 7, 13],
            ..pref()
        };
        let v = select_video(&d, &p).unwrap();
        assert_eq!(v.id, 116);
        assert_eq!(effective_codecid(&v), 12);
        assert!(v.codecs.starts_with("hvc1"));
    }

    #[test]
    fn target_qn_downgrades_to_nearest_available() {
        let d = dash("video");
        let p = StreamPreference {
            qn: Some(100),
            ..pref()
        };
        // 100 无流 -> 取 <=100 的最高可用 80。
        assert_eq!(select_video(&d, &p).unwrap().id, 80);
        let p = StreamPreference {
            qn: Some(116),
            ..pref()
        };
        assert_eq!(select_video(&d, &p).unwrap().id, 116);
        // qn=200（auto 哨兵）等价 None。
        let p = StreamPreference {
            qn: Some(QN_AUTO),
            ..pref()
        };
        assert_eq!(select_video(&d, &p).unwrap().id, 116);
    }

    #[test]
    fn target_below_all_never_upscales() {
        let d = dash("video");
        let p = StreamPreference {
            qn: Some(6),
            ..pref()
        };
        // 所有流都高于 6 -> 取最低 16，不升到 116。
        assert_eq!(select_video(&d, &p).unwrap().id, 16);
    }

    #[test]
    fn unknown_codec_falls_back_to_highest_bandwidth() {
        let d = Dash {
            video: vec![
                DashStream {
                    id: 80,
                    codecs: "vp09.00.10.08".to_owned(),
                    codecid: 0,
                    bandwidth: Some(1000),
                    ..Default::default()
                },
                DashStream {
                    id: 80,
                    codecs: "unknown".to_owned(),
                    codecid: 0,
                    bandwidth: Some(2000),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let v = select_video(&d, &pref()).unwrap();
        assert_eq!(v.bandwidth, Some(2000));
    }

    #[test]
    fn empty_video_streams_error() {
        let d = Dash::default();
        let e = select_video(&d, &pref()).unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::Fatal);
        assert!(e.message.contains("dash.video 为空"));
    }

    // ---------- HDR 仅 HEVC ----------

    #[test]
    fn hdr_qn_requires_hevc() {
        let d = dash("hdr");
        // 自动选最高 -> 125 HDR；dash 里 125 只有 HEVC，必须选中 codecid=12。
        let v = select_video(&d, &pref()).unwrap();
        assert_eq!(v.id, QN_HDR);
        assert_eq!(effective_codecid(&v), CODECID_HEVC);
        assert!(v.codecs.starts_with("hvc1.2.4.H150"));
        // 即便偏好序把 AVC 放第一，HDR 档也不会选 AVC。
        let p = StreamPreference {
            codec_order: vec![7, 12, 13],
            ..pref()
        };
        let v = select_video(&d, &p).unwrap();
        assert_eq!(v.id, QN_HDR);
        assert_eq!(effective_codecid(&v), 12);
        // 目标 120：三编码齐全，按偏好序取。
        let p = StreamPreference {
            qn: Some(120),
            codec_order: vec![13, 12, 7],
            ..pref()
        };
        let v = select_video(&d, &p).unwrap();
        assert_eq!(v.id, 120);
        assert_eq!(effective_codecid(&v), 13);
    }

    #[test]
    fn dirty_hdr_avc_stream_is_filtered_out() {
        // 防御：服务端若在 qn125 给了 AVC，必须过滤而不是下载（HDR 仅 HEVC）。
        let d = Dash {
            video: vec![
                DashStream {
                    id: QN_HDR,
                    codecs: "avc1.640033".to_owned(),
                    codecid: 7,
                    bandwidth: Some(9999),
                    ..Default::default()
                },
                DashStream {
                    id: 120,
                    codecs: "hev1.1.6.L153.90".to_owned(),
                    codecid: 12,
                    bandwidth: Some(100),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let v = select_video(&d, &pref()).unwrap();
        assert_eq!(v.id, 120, "脏 HDR AVC 流必须被丢弃");
        assert_eq!(effective_codecid(&v), 12);
    }

    #[test]
    fn codecid_derived_from_codecs_when_missing() {
        let d = Dash {
            video: vec![DashStream {
                id: 80,
                codecs: "hev1.1.6.L120.90".to_owned(),
                codecid: 0,
                ..Default::default()
            }],
            ..Default::default()
        };
        let v = select_video(&d, &pref()).unwrap();
        assert_eq!(effective_codecid(&v), 12);
    }

    // ---------- 音频：flac/dolby/常规 ----------

    #[test]
    fn default_audio_prefers_regular_highest_when_flac_absent() {
        let d = dash("video");
        let a = select_audio(&d, &pref()).unwrap();
        // 常规 id 降序：30280。
        assert_eq!(a.id, 30280);
        assert_eq!(a.codecs, "mp4a.40.2");
    }

    #[test]
    fn flac_node_with_real_stream_wins() {
        let d = dash("flac");
        let a = select_audio(&d, &pref()).unwrap();
        assert_eq!(a.id, AUDIO_HIRES);
        assert_eq!(a.codecs, "fLaC");
        assert_eq!(a.bandwidth, Some(1680705));
        // prefer_hires=false -> 回常规 30280（dolby 节点空，跳过）。
        let p = StreamPreference {
            prefer_hires: false,
            ..pref()
        };
        assert_eq!(select_audio(&d, &p).unwrap().id, 30280);
    }

    #[test]
    fn flac_node_present_but_audio_null_is_skipped() {
        let d = Dash {
            audio: vec![DashStream {
                id: 30280,
                ..Default::default()
            }],
            flac: Some(crate::parse::FlacNode {
                display: Some(true),
                audio: None,
            }),
            ..Default::default()
        };
        assert_eq!(select_audio(&d, &pref()).unwrap().id, 30280);
    }

    #[test]
    fn flac_node_with_wrong_id_is_skipped() {
        // 防御：节点内 id 不是 30251 视为不可用（M0 结论要求保留 id 校验）。
        let d = Dash {
            audio: vec![DashStream {
                id: 30280,
                ..Default::default()
            }],
            flac: Some(crate::parse::FlacNode {
                display: Some(true),
                audio: Some(DashStream {
                    id: 99999,
                    codecs: "fLaC".to_owned(),
                    ..Default::default()
                }),
            }),
            ..Default::default()
        };
        assert_eq!(select_audio(&d, &pref()).unwrap().id, 30280);
    }

    #[test]
    fn dolby_empty_node_skipped_but_real_audio_used() {
        // 空 dolby（M0 实测常见）必须跳过。
        let d = dash("video"); // dolby.audio = null
        assert_eq!(select_audio(&d, &pref()).unwrap().id, 30280);
        // 有真实 30250 时优先于常规。
        let with_dolby = Dash {
            audio: vec![DashStream {
                id: 30280,
                ..Default::default()
            }],
            dolby: Some(crate::parse::DolbyNode {
                kind: Some(1),
                audio: Some(vec![DashStream {
                    id: AUDIO_DOLBY,
                    codecs: "ec-3".to_owned(),
                    ..Default::default()
                }]),
            }),
            ..Default::default()
        };
        assert_eq!(select_audio(&with_dolby, &pref()).unwrap().id, AUDIO_DOLBY);
        // prefer_dolby=false -> 常规。
        let p = StreamPreference {
            prefer_dolby: false,
            ..pref()
        };
        assert_eq!(select_audio(&with_dolby, &p).unwrap().id, 30280);
    }

    #[test]
    fn explicit_audio_id_hit_and_miss() {
        let d = dash("flac");
        let p = StreamPreference {
            audio_id: Some(30216),
            ..pref()
        };
        assert_eq!(select_audio(&d, &p).unwrap().id, 30216);
        let p = StreamPreference {
            audio_id: Some(AUDIO_HIRES),
            ..pref()
        };
        assert_eq!(select_audio(&d, &p).unwrap().id, AUDIO_HIRES);
        // 目标不可用 -> Fatal，消息列出可用 id（不静默降档）。
        let p = StreamPreference {
            audio_id: Some(AUDIO_DOLBY),
            ..pref()
        };
        let e = select_audio(&d, &p).unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::Fatal);
        assert!(e.message.contains("30251"));
        assert!(e.message.contains("30280"));
    }

    #[test]
    fn empty_audio_error() {
        let d = Dash::default();
        let e = select_audio(&d, &pref()).unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::Fatal);
    }

    #[test]
    fn select_streams_combines() {
        let d = dash("video");
        let s = select_streams(&d, &pref()).unwrap();
        assert_eq!(s.video.as_ref().unwrap().id, 116);
        assert_eq!(s.audio.as_ref().unwrap().id, 30280);
    }

    #[test]
    fn audio_only_and_silent_video_supported() {
        let d = dash("video");
        let audio_pref = StreamPreference {
            audio_only: true,
            ..pref()
        };
        let only_audio = select_streams(&d, &audio_pref).unwrap();
        assert!(only_audio.video.is_none());
        assert_eq!(only_audio.audio.as_ref().unwrap().id, 30280);

        // 无音轨视频：自动模式允许单视频流。
        let silent = Dash {
            video: d.video.clone(),
            ..Default::default()
        };
        let only_video = select_streams(&silent, &pref()).unwrap();
        assert_eq!(only_video.video.as_ref().unwrap().id, 116);
        assert!(only_video.audio.is_none());
    }

    // ---------- URL / deadline ----------

    #[test]
    fn stream_urls_primary_and_backup() {
        let d = dash("video");
        // 默认偏好选 AV1（无 backup）；HEVC 档才有镜像 backup，两个都验证。
        let av1 = select_video(&d, &pref()).unwrap();
        let (primary, backups) = stream_urls(&av1).unwrap();
        assert!(primary.contains("v116_av1"));
        assert!(backups.is_empty());
        let p = StreamPreference {
            codec_order: vec![12, 7, 13],
            ..pref()
        };
        let hevc = select_video(&d, &p).unwrap();
        let (primary, backups) = stream_urls(&hevc).unwrap();
        assert!(primary.contains("v116_hevc"));
        assert_eq!(backups.len(), 1);
        assert!(backups[0].contains("upos-sz-mirrorcos"));
    }

    #[test]
    fn stream_urls_falls_back_to_backup() {
        let stream = DashStream {
            id: 80,
            base_url: String::new(),
            backup_url: vec![
                "https://a.example.com/x?deadline=1".to_owned(),
                "https://b.example.com/x?deadline=1".to_owned(),
            ],
            ..Default::default()
        };
        let (primary, backups) = stream_urls(&stream).unwrap();
        assert_eq!(primary, "https://a.example.com/x?deadline=1");
        assert_eq!(backups, vec!["https://b.example.com/x?deadline=1"]);
    }

    #[test]
    fn stream_urls_empty_is_retry_block() {
        let stream = DashStream {
            id: 80,
            ..Default::default()
        };
        let e = stream_urls(&stream).unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::RetryBlock);
    }

    #[test]
    fn deadline_extraction() {
        assert_eq!(
            deadline_from_url("https://upos.example.com/v.m4s?upsig=abc&deadline=1796480981&e=1"),
            Some(1796480981)
        );
        assert_eq!(
            deadline_from_url("https://upos.example.com/v.m4s?deadline=abc"),
            None
        );
        assert_eq!(deadline_from_url("https://upos.example.com/v.m4s"), None);
        assert_eq!(deadline_from_url("not a url"), None);
    }

    #[test]
    fn expanded_url_guard() {
        assert!(is_expanded("https://www.bilibili.com/video/BV1xx411c7mD"));
        assert!(!is_expanded(""));
        assert!(!is_expanded("https://b23.tv/abc"));
    }
}
