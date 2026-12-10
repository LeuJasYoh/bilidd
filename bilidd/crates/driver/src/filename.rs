//! 交付文件名与容器决策（纯函数，配测试）。
//!
//! 边界（D11）：mux 收到的 final_stem 视为**已净化**（mux 模块文档明确），
//! 净化职责在本层——标题里的 独立字符、Windows 保留名、结尾点/空格都可能让
//! rename / ffmpeg 失败。容器决策直接委托 mux::container（yt-dlp 规则，Unlicense）。

use contract::{FileRole, ResolvedMedia};

/// Windows 文件名非法字符（跨平台一律过滤，保证产物可拷贝）。
const ILLEGAL_CHARS: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Windows 设备保留名（不区分大小写；加前缀规避）。
const RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 交付主干最大字符数（给 " (n)" 后缀与扩展名留余量）。
const MAX_STEM_CHARS: usize = 120;

/// 标题 -> 安全文件名主干。
///
/// 规则：非法字符替换为下划线；丢弃控制字符；连续空白折叠为一个空格；
/// 去首尾空白与结尾点号/空格；按字符截断（中文安全）；空标题用 fallback；
/// Windows 保留名加下划线前缀。
pub fn sanitize_stem(title: &str, fallback: &str) -> String {
    let mut cleaned = String::with_capacity(title.len());
    for ch in title.chars() {
        if ch.is_control() {
            continue;
        }
        if ILLEGAL_CHARS.contains(&ch) {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut stem = collapsed;
    while stem.ends_with('.') || stem.ends_with(' ') {
        stem.pop();
    }
    let stem: String = stem.chars().take(MAX_STEM_CHARS).collect();
    let stem = if stem.trim().is_empty() {
        let fallback_clean: String = fallback
            .chars()
            .take(MAX_STEM_CHARS)
            .map(|ch| {
                if ILLEGAL_CHARS.contains(&ch) || ch.is_control() {
                    '_'
                } else {
                    ch
                }
            })
            .collect();
        if fallback_clean.trim().is_empty() {
            "bilidd".to_owned()
        } else {
            fallback_clean.trim().to_owned()
        }
    } else {
        stem.trim().to_owned()
    };
    if RESERVED_NAMES
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(name))
    {
        return format!("_{stem}");
    }
    stem
}

/// 解析结果的交付主干：优先标题，退化到任务 id。
pub(crate) fn final_stem(media: &ResolvedMedia, task_id: &str) -> String {
    sanitize_stem(&media.title, task_id)
}

/// 音频 codecs -> 源容器族扩展名（容器兜底判断用）。
///
/// B站常规音频是 fMP4（m4a 族）；Hi-Res FLAC 虽也走 DASH 分轨，但 flac 无法
/// 无损装进 mp4 的常规集合，按 flac 族交给 mux 规则兜底到 mkv。
fn audio_family_ext(codecs: &str) -> &'static str {
    if codecs.to_ascii_lowercase().contains("flac") {
        "flac"
    } else {
        "m4a"
    }
}

/// 输出容器决策：视频/音频 codecs -> mp4/webm/mkv（委托 mux 的 yt-dlp 规则）。
///
/// 只有音频时返回 m4a（走 remux 路径，不进合并容器决策）。
pub(crate) fn choose_container(media: &ResolvedMedia) -> String {
    let mut vcodecs: Vec<&str> = Vec::new();
    let mut acodecs: Vec<&str> = Vec::new();
    let mut aexts: Vec<&str> = Vec::new();
    for spec in &media.files {
        match spec.role {
            FileRole::Video => vcodecs.push(spec.codecs.as_str()),
            FileRole::Audio => {
                acodecs.push(spec.codecs.as_str());
                aexts.push(audio_family_ext(&spec.codecs));
            }
        }
    }
    if vcodecs.is_empty() {
        return if aexts.contains(&"flac") {
            "flac".to_owned()
        } else {
            "m4a".to_owned()
        };
    }
    // vext 传"源容器族"：B站 DASH 视频分轨本质是 fMP4（下载临时名用 .m4s，
    // 但容器兼容判断按 mp4 族算）。
    mux::get_compatible_ext(&vcodecs, &acodecs, &["mp4"], &aexts, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::{FileSpec, MediaKind, TaskIdentity};

    fn media_with(title: &str, video_codec: &str, audio_codec: &str) -> ResolvedMedia {
        ResolvedMedia {
            identity: TaskIdentity {
                kind: MediaKind::Video,
                bvid: Some("BV1xx411c7mD".into()),
                aid: Some(1),
                cid: 1,
                ep_id: None,
                season_id: None,
                qn: 80,
                codecid: 7,
                audio_id: 30280,
            },
            title: title.into(),
            owner: "UP".into(),
            cover_url: None,
            duration: Some(60),
            pubdate: None,
            files: vec![
                FileSpec {
                    role: FileRole::Video,
                    url: "https://cdn.test/v".into(),
                    backup_urls: vec![],
                    size: None,
                    deadline: None,
                    qn: 80,
                    codecid: 7,
                    codecs: video_codec.into(),
                    bandwidth: None,
                },
                FileSpec {
                    role: FileRole::Audio,
                    url: "https://cdn.test/a".into(),
                    backup_urls: vec![],
                    size: None,
                    deadline: None,
                    qn: 30280,
                    codecid: 0,
                    codecs: audio_codec.into(),
                    bandwidth: None,
                },
            ],
            is_drm: false,
            is_preview: false,
            preview_allowed: false,
            available_qns: vec![80],
            available_codecs: vec![7],
            available_audios: vec![30280],
            pages: vec![],
        }
    }

    #[test]
    fn illegal_chars_become_underscore() {
        assert_eq!(
            sanitize_stem("a<b>c:d\"e/f\\g|h?i*j", "x"),
            "a_b_c_d_e_f_g_h_i_j"
        );
    }

    #[test]
    fn chinese_titles_kept_and_spaces_collapsed() {
        // 全角冒号是合法文件名字符（Windows 只禁 ASCII 冒号），保留。
        assert_eq!(sanitize_stem("  标题：  第 1 集  ", "x"), "标题： 第 1 集");
    }

    #[test]
    fn trailing_dots_and_spaces_trimmed() {
        assert_eq!(sanitize_stem("标题...  ", "x"), "标题");
    }

    #[test]
    fn empty_title_uses_fallback_then_constant() {
        assert_eq!(sanitize_stem("   ", "task1"), "task1");
        assert_eq!(sanitize_stem("", ""), "bilidd");
    }

    #[test]
    fn long_title_truncated_by_chars_not_bytes() {
        let long = "中".repeat(300);
        let stem = sanitize_stem(&long, "x");
        assert_eq!(stem.chars().count(), MAX_STEM_CHARS);
    }

    #[test]
    fn reserved_windows_name_prefixed() {
        assert_eq!(sanitize_stem("CON", "x"), "_CON");
        assert_eq!(sanitize_stem("con", "x"), "_con");
    }

    #[test]
    fn container_common_combos() {
        assert_eq!(
            choose_container(&media_with("t", "avc1.640033", "mp4a.40.2")),
            "mp4"
        );
        assert_eq!(
            choose_container(&media_with("t", "hvc1.1.6.L150.90", "mp4a.40.2")),
            "mp4"
        );
        assert_eq!(
            choose_container(&media_with("t", "av01.0.09M.08", "ec-3")),
            "mp4"
        );
        // Hi-Res FLAC 无法进 mp4 -> mkv 兜底。
        assert_eq!(
            choose_container(&media_with("t", "hvc1.1.6.L93.90", "fLaC")),
            "mkv"
        );
    }

    #[test]
    fn audio_only_container_is_m4a() {
        let mut media = media_with("t", "avc1", "mp4a");
        media.files.retain(|spec| spec.role == FileRole::Audio);
        assert_eq!(choose_container(&media), "m4a");
    }

    #[test]
    fn final_stem_uses_sanitized_title() {
        let media = media_with("测试:标题", "avc1", "mp4a");
        assert_eq!(final_stem(&media, "task1"), "测试_标题");
    }
}
