//! 容器兼容决策：codec 集合 → mp4/webm/mkv（纯函数，配测试）。
//!
//! 移植自 yt-dlp utils/_utils.py 的 get_compatible_ext（Unlicense 公有领域，
//! 允许复用），并做 bilidd 特化：
//! - B站 DASH 的 HEVC fourcc 是 hev1/hvc1（杜比视界 dvh1/dvhe），yt-dlp 靠
//!   扩展名兜底间接命中 mp4；我们显式归一化到 hevc，决策更直接；
//! - mp4 音频集合补充 ac-3（AC-3 在 mp4 是标准承载）；
//! - "none"/空 codec 视为缺席（bilidd 音频单独走 remux，不经过本函数）。
//!
//! 规则（与 yt-dlp 同序）：
//! 1. 多路视频/音频（>1）且允许 mkv → mkv（只有 mkv 能装多路同类型流）；
//! 2. 按偏好序（默认 mp4 → webm）查 codec 集合，全包含即命中；
//! 3. codec 不认识时按扩展名族兜底（mp4 系 / webm 系内部互容）；
//! 4. 都不行 → mkv（允许时），否则偏好表末位。

/// mp4 可承载的规范化 codec 集合（yt-dlp COMPATIBLE_CODECS.mp4 + ac-3）。
const MP4_CODECS: &[&str] = &[
    "av1", "hevc", "avc1", "h264", "mp4a", "aacl", "ac-4", "ec-3", "ac-3",
];

/// webm 可承载的规范化 codec 集合（yt-dlp COMPATIBLE_CODECS.webm）。
const WEBM_CODECS: &[&str] = &["av1", "vp9", "vp8", "opus", "vrbs"];

/// 扩展名兼容族（yt-dlp COMPATIBLE_EXTS）：族内扩展名可互相承载。
const COMPATIBLE_EXT_GROUPS: &[&[&str]] = &[
    &[
        "mp3", "mp4", "m4a", "m4p", "m4b", "m4r", "m4v", "ismv", "isma", "mov",
    ],
    &["webm", "weba"],
];

/// codec 串规范化（yt-dlp sanitize_codec 语义 + B站 fourcc 别名）。
///
/// 取第一段（点分 profile 之前）、去掉字符 0、转小写：
/// av01.0.04M.08 → av1；vp09.00.10.08 → vp9；avc1.640032 → avc1。
/// 再把 B站/杜比的 HEVC 别名归一到 hevc。
fn normalize_codec(raw: &str) -> String {
    let head = raw.split('.').next().unwrap_or_default();
    let stripped: String = head
        .chars()
        .filter(|c| *c != '0')
        .collect::<String>()
        .to_ascii_lowercase();
    match stripped.as_str() {
        // B站 DASH HEVC / 杜比视界 fourcc → 规范名。
        "hev1" | "hvc1" | "dvh1" | "dvhe" => "hevc".to_string(),
        _ => stripped,
    }
}

/// 取第一个有意义的 codec（跳过空串与 "none"）。
fn first_codec(codecs: &[&str]) -> Option<String> {
    codecs
        .iter()
        .find(|c| !c.is_empty() && !c.eq_ignore_ascii_case("none"))
        .map(|c| normalize_codec(c))
}

/// 容器兼容决策（通用形态，参数语义同 yt-dlp）。
///
/// - vcodecs/acodecs：各路视频/音频的 codecs 串；
/// - vexts/aexts：各路下载文件的扩展名（不含点）；
/// - preferences：容器偏好序；None = 默认 mp4 → webm，mkv 兜底。
pub fn get_compatible_ext(
    vcodecs: &[&str],
    acodecs: &[&str],
    vexts: &[&str],
    aexts: &[&str],
    preferences: Option<&[&str]>,
) -> String {
    let allow_mkv = preferences.map_or(true, |p| p.contains(&"mkv"));

    // 规则 1：多路同类型流只有 mkv 装得下。
    if allow_mkv && vcodecs.len().max(acodecs.len()) > 1 {
        return "mkv".to_string();
    }

    let vcodec = first_codec(vcodecs);
    let acodec = first_codec(acodecs);

    // 规则 2：codec 集合命中。
    let default_prefs: &[&str] = &["mp4", "webm"];
    let prefs = preferences.unwrap_or(default_prefs);
    for ext in prefs {
        if *ext == "mkv" {
            return "mkv".to_string();
        }
        let set: &[&str] = match *ext {
            "mp4" => MP4_CODECS,
            "webm" => WEBM_CODECS,
            _ => continue,
        };
        // 至少认识一路 codec 才谈得上集合命中（双缺席走扩展名兜底）。
        if vcodec.is_none() && acodec.is_none() {
            continue;
        }
        let fits = |c: &Option<String>| c.as_deref().map_or(true, |c| set.contains(&c));
        if fits(&vcodec) && fits(&acodec) {
            return ext.to_string();
        }
    }

    // 规则 3：扩展名族兜底。
    let ext_candidates: Vec<&str> = match preferences {
        Some(p) => p.to_vec(),
        None => vexts.to_vec(),
    };
    for ext in ext_candidates {
        if ext == "mkv" {
            return "mkv".to_string();
        }
        let mut current: Vec<&str> = vec![ext];
        current.extend(vexts.iter().copied());
        current.extend(aexts.iter().copied());
        current.sort_unstable();
        current.dedup();
        if current.len() == 1 {
            return ext.to_string();
        }
        if COMPATIBLE_EXT_GROUPS
            .iter()
            .any(|group| current.iter().all(|e| group.contains(e)))
        {
            return ext.to_string();
        }
    }

    // 规则 4：mkv 万能兜底。
    if allow_mkv {
        "mkv".to_string()
    } else {
        preferences
            .and_then(|p| p.last().copied())
            .unwrap_or("mp4")
            .to_string()
    }
}

/// 便捷形态：单路视频 + 单路音频（bilidd 合并主路径）。
pub fn merge_ext(vcodec: &str, acodec: &str, vext: &str, aext: &str) -> String {
    get_compatible_ext(&[vcodec], &[acodec], &[vext], &[aext], None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_fourcc() {
        assert_eq!(normalize_codec("avc1.640032"), "avc1");
        assert_eq!(normalize_codec("av01.0.04M.08"), "av1");
        assert_eq!(normalize_codec("vp09.00.10.08"), "vp9");
        assert_eq!(normalize_codec("hev1.1.6.L93.B0"), "hevc");
        assert_eq!(normalize_codec("hvc1.1.6.L120.90"), "hevc");
        assert_eq!(normalize_codec("dvh1.05.06"), "hevc");
        assert_eq!(normalize_codec("mp4a.40.2"), "mp4a");
        assert_eq!(normalize_codec("ec-3"), "ec-3");
        assert_eq!(normalize_codec("fLaC"), "flac");
        assert_eq!(normalize_codec("opus"), "opus");
    }

    #[test]
    fn bilibili_common_combos() {
        // AVC + AAC → mp4（最常见投稿）。
        assert_eq!(merge_ext("avc1.640032", "mp4a.40.2", "mp4", "m4a"), "mp4");
        // HEVC + AAC → mp4（B站 hev1 fourcc 显式归一化）。
        assert_eq!(
            merge_ext("hev1.1.6.L93.B0", "mp4a.40.2", "mp4", "m4a"),
            "mp4"
        );
        // AV1 + AAC → mp4。
        assert_eq!(merge_ext("av01.0.04M.08", "mp4a.40.2", "mp4", "m4a"), "mp4");
        // 杜比视界 + 杜比全景声（ec-3）→ mp4（-strict unofficial 保 box）。
        assert_eq!(merge_ext("dvh1.05.06", "ec-3", "mp4", "m4a"), "mp4");
        // Hi-Res FLAC + HEVC → mkv（flac 不在 mp4/webm 集合）。
        assert_eq!(merge_ext("hev1.1.6.L93.B0", "flac", "mp4", "flac"), "mkv");
    }

    #[test]
    fn webm_combos() {
        assert_eq!(merge_ext("vp09.00.10.08", "opus", "webm", "weba"), "webm");
        assert_eq!(merge_ext("av01.0.04M.08", "opus", "webm", "weba"), "webm");
        // av1 两栖，opus 只在 webm → webm。
        assert_eq!(merge_ext("av1", "opus", "mp4", "weba"), "webm");
    }

    #[test]
    fn multi_stream_goes_mkv() {
        assert_eq!(
            get_compatible_ext(
                &["avc1", "avc1"],
                &["mp4a"],
                &["mp4", "mp4"],
                &["m4a"],
                None
            ),
            "mkv"
        );
        assert_eq!(
            get_compatible_ext(
                &["avc1"],
                &["mp4a", "mp4a"],
                &["mp4"],
                &["m4a", "m4a"],
                None
            ),
            "mkv"
        );
    }

    #[test]
    fn unknown_codec_falls_back_to_ext_family() {
        // 未知 codec，但扩展名同属 mp4 族 → mp4。
        assert_eq!(merge_ext("xyzw", "mp4a.40.2", "mp4", "m4a"), "mp4");
        // 扩展名跨族且 codec 不认识 → mkv。
        assert_eq!(merge_ext("xyzw", "zzzz", "mp4", "weba"), "mkv");
    }

    #[test]
    fn preferences_order_honored() {
        // 偏好 webm 优先，但 avc1+mp4a 装不进 webm → 落到 mp4。
        assert_eq!(
            get_compatible_ext(
                &["avc1"],
                &["mp4a"],
                &["mp4"],
                &["m4a"],
                Some(&["webm", "mp4"])
            ),
            "mp4"
        );
        // 偏好 mkv 直接命中。
        assert_eq!(
            get_compatible_ext(&["avc1"], &["mp4a"], &["mp4"], &["m4a"], Some(&["mkv"])),
            "mkv"
        );
        // 禁 mkv 且都不兼容 → 偏好末位兜底。
        assert_eq!(
            get_compatible_ext(
                &["xyzw"],
                &["zzzz"],
                &["mp4"],
                &["weba"],
                Some(&["webm", "mp4"])
            ),
            "mp4"
        );
    }

    #[test]
    fn none_codec_is_absent() {
        // 视频缺席（纯音频场景理论上不走本函数，防御性验证）。
        assert_eq!(
            get_compatible_ext(&["none"], &["mp4a"], &[], &["m4a"], None),
            "mp4"
        );
    }

    #[test]
    fn same_ext_single_family() {
        // 规则 3 的 current == {ext} 分支：vexts/aexts 都空时取候选自身。
        assert_eq!(
            get_compatible_ext(&[], &[], &[], &[], Some(&["mp4"])),
            "mp4"
        );
    }
}
