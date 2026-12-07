//! 链接分类（纯函数）：用户输入 -> 内容身份（不做任何网络 IO）。
//!
//! 支持的形态（M1 范围，设计草案 §3 resolver）：
//! - 投稿：BV 号 / av 号 / 视频页 URL，可带 p 参数指定分P；
//! - 番剧/影视：ep（单集）、ss（整季）、md（影评号/媒体号）URL，或裸 ep123/ss123/md123；
//! - 短链 b23.tv：只识别并原样返回，展开由上层走 HEAD（不跟随重定向）完成；
//! - CLI 便捷入口：裸 BV 号/av 号。
//!
//! 短链单独成变体（LinkTarget::Short）而非在分类器里发请求：本模块保持纯函数，
//! 网络动作在 resolve/api 边缘，测试可完全离线（注入桩）。
//!
//! 不支持其它站点或路径：返回 Fatal（参数/输入错误，重试无意义）。
//! 链接里不认识的 query 参数一律忽略；p 参数非法（0/非数字）按"未指定"处理。

use contract::{Error, Result};
use reqwest::Url;

/// 分类结果：内容身份。短链保留 URL 待展开。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// 投稿视频；bvid/aid 二选一（view 接口两者都收）。
    Video {
        /// BV 号（输入形如 BV1xx411c7mD 时给出）。
        bvid: Option<String>,
        /// av 号。
        aid: Option<u64>,
        /// 分P 序号（URL 的 p 参数，1 起）。
        page: Option<u32>,
    },
    /// 番剧单集。
    BangumiEp {
        /// ep 号。
        ep_id: u64,
    },
    /// 番剧整季（M1 解析为首集；整季展开属 M3 批量）。
    BangumiSeason {
        /// ss 号。
        season_id: u64,
    },
    /// 番剧/影视媒体号（md，影评号）；先用 pgc/review/user 换 season_id。
    BangumiMedia {
        /// md 号。
        media_id: u64,
    },
    /// b23.tv 短链，需 HEAD 展开后再分类。
    Short {
        /// 归一化后的短链 URL。
        url: String,
    },
}

impl LinkTarget {
    /// 人类可读的目标类型（错误消息/日志用，不含内部细节）。
    pub fn kind_name(&self) -> &'static str {
        match self {
            LinkTarget::Video { .. } => "投稿视频",
            LinkTarget::BangumiEp { .. } => "番剧单集",
            LinkTarget::BangumiSeason { .. } => "番剧整季",
            LinkTarget::BangumiMedia { .. } => "番剧媒体号",
            LinkTarget::Short { .. } => "短链",
        }
    }
}

/// 主站域名白名单（精确匹配，防 api.bilibili.com.evil.com 之类的后缀伪装）。
const BILI_HOSTS: [&str; 3] = ["bilibili.com", "www.bilibili.com", "m.bilibili.com"];
/// 短链域名（b23.tv 是B站官方分享短链）。
const SHORT_HOSTS: [&str; 2] = ["b23.tv", "www.b23.tv"];

/// 链接/裸 ID -> 内容身份（纯函数）。
pub fn classify(input: &str) -> Result<LinkTarget> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(unsupported(input));
    }
    // 裸 ID 形态优先：BV/av/ep/ss/md（CLI 便捷入口）。
    if let Some(target) = classify_bare_id(trimmed) {
        return Ok(target);
    }
    let url = match normalize_url(trimmed) {
        Some(url) => url,
        // 分享文案（标题+链接）整段 parse 失败时，抽内嵌链接再试。
        None => normalize_url(&extract_embedded_url(trimmed).ok_or_else(|| unsupported(input))?)
            .ok_or_else(|| unsupported(input))?,
    };
    classify_url(&url, input)
}

/// 分享文案容错：B站客户端/网页「复制链接」常带标题文案（如
/// 「【标题】 https://www.bilibili.com/video/BV…?share_source=copy_web」）。
/// 整段不是合法 URL 时，从文本里抽第一个链接 token：取最早出现的 scheme/域名标记，
/// 向后只收 ASCII 非空白字符（B站链接均 ASCII；遇中文/空白即停，避免把后续文案粘进 path）。
pub fn extract_embedded_url(text: &str) -> Option<String> {
    const MARKERS: [&str; 4] = ["https://", "http://", "b23.tv/", "bilibili.com/"];
    let start = MARKERS.iter().filter_map(|m| text.find(m)).min()?;
    let token: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii() && !c.is_whitespace())
        .collect();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// 裸 ID：BV1xx411c7mD / av170001 / ep1113720 / ss48831 / md24097891。
fn classify_bare_id(input: &str) -> Option<LinkTarget> {
    let lower = input.to_ascii_lowercase();
    if lower.starts_with("bv") {
        return canonical_bvid(input).map(|bvid| LinkTarget::Video {
            bvid: Some(bvid),
            aid: None,
            page: None,
        });
    }
    for (prefix, make) in [("av", 0u8), ("ep", 1), ("ss", 2), ("md", 3)] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let value: u64 = digits.parse().ok()?;
            if value == 0 {
                return None;
            }
            return Some(match make {
                0 => LinkTarget::Video {
                    bvid: None,
                    aid: Some(value),
                    page: None,
                },
                1 => LinkTarget::BangumiEp { ep_id: value },
                2 => LinkTarget::BangumiSeason { season_id: value },
                _ => LinkTarget::BangumiMedia { media_id: value },
            });
        }
    }
    None
}

/// 无 scheme 的输入补 https://（b23.tv/xxx、www.bilibili.com/video/... 常见于粘贴）。
fn normalize_url(input: &str) -> Option<Url> {
    let candidate = if input.contains("://") {
        input.to_owned()
    } else if input.contains('.') {
        format!("https://{input}")
    } else {
        return None;
    };
    Url::parse(&candidate).ok()
}

fn classify_url(url: &Url, input: &str) -> Result<LinkTarget> {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if SHORT_HOSTS.contains(&host.as_str()) {
        // 短链保持完整 URL（去掉 fragment），HEAD 用。
        let mut clean = url.clone();
        clean.set_fragment(None);
        return Ok(LinkTarget::Short {
            url: clean.to_string(),
        });
    }
    if !BILI_HOSTS.contains(&host.as_str()) {
        return Err(Error::fatal(
            0,
            format!("暂不支持的链接域名：{host}（仅支持 bilibili.com / b23.tv）：{input}"),
        ));
    }
    let segments: Vec<&str> = url
        .path_segments()
        .map(|it| it.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let first = segments.first().copied().unwrap_or("");
    match first {
        "video" => {
            let id = segments.get(1).copied().ok_or_else(|| unsupported(input))?;
            let mut target = parse_video_id(id)
                .ok_or_else(|| Error::fatal(0, format!("无法识别的视频 ID：{id}")))?;
            if let LinkTarget::Video { page, .. } = &mut target {
                *page = page_from_query(url);
            }
            Ok(target)
        }
        "bangumi" => match segments.get(1).copied() {
            Some("play") => {
                let id = segments.get(2).copied().ok_or_else(|| unsupported(input))?;
                parse_bangumi_play_id(id).ok_or_else(|| {
                    Error::fatal(0, format!("无法识别的番剧 ID：{id}（应为 ep/ss 开头）"))
                })
            }
            Some("media") => {
                let id = segments.get(2).copied().ok_or_else(|| unsupported(input))?;
                parse_media_id(id).ok_or_else(|| {
                    Error::fatal(0, format!("无法识别的媒体号：{id}（应为 md 开头）"))
                })
            }
            _ => Err(unsupported(input)),
        },
        _ => {
            // 活动页/合集页等：query 带 bvid 时仍可定位到具体投稿
            // （yt-dlp 对 /festival/xxx?bvid=... 同款处理）。
            if let Some(bvid) = query_bvid(url) {
                return Ok(LinkTarget::Video {
                    bvid: Some(bvid),
                    aid: None,
                    page: page_from_query(url),
                });
            }
            Err(unsupported(input))
        }
    }
}

/// /video/BV... 或 /video/av... 的第二段。
fn parse_video_id(id: &str) -> Option<LinkTarget> {
    if let Some(bvid) = canonical_bvid(id) {
        return Some(LinkTarget::Video {
            bvid: Some(bvid),
            aid: None,
            page: None,
        });
    }
    let lower = id.to_ascii_lowercase();
    if let Some(digits) = lower.strip_prefix("av") {
        let aid: u64 = digits.parse().ok()?;
        if aid > 0 {
            return Some(LinkTarget::Video {
                bvid: None,
                aid: Some(aid),
                page: None,
            });
        }
    }
    None
}

fn parse_bangumi_play_id(id: &str) -> Option<LinkTarget> {
    let lower = id.to_ascii_lowercase();
    if let Some(digits) = lower.strip_prefix("ep") {
        let ep_id: u64 = digits.parse().ok()?;
        return (ep_id > 0).then_some(LinkTarget::BangumiEp { ep_id });
    }
    if let Some(digits) = lower.strip_prefix("ss") {
        let season_id: u64 = digits.parse().ok()?;
        return (season_id > 0).then_some(LinkTarget::BangumiSeason { season_id });
    }
    None
}

fn parse_media_id(id: &str) -> Option<LinkTarget> {
    let lower = id.to_ascii_lowercase();
    let digits = lower.strip_prefix("md")?;
    let media_id: u64 = digits.parse().ok()?;
    (media_id > 0).then_some(LinkTarget::BangumiMedia { media_id })
}

/// BV 号规范化：前缀大小写容错为 BV，主体必须是 10 位 ASCII 字母数字
/// （B站 BV 号总长 12；主体大小写敏感，不能整体小写化）。
fn canonical_bvid(input: &str) -> Option<String> {
    if input.len() != 12 {
        return None;
    }
    let (prefix, rest) = input.split_at(2);
    if !prefix.eq_ignore_ascii_case("bv") {
        return None;
    }
    if !rest.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some(format!("BV{rest}"))
}

fn page_from_query(url: &Url) -> Option<u32> {
    url.query_pairs()
        .find(|(k, _)| k == "p")
        .and_then(|(_, v)| v.parse::<u32>().ok())
        .filter(|p| *p > 0)
}

fn query_bvid(url: &Url) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == "bvid")
        .and_then(|(_, v)| canonical_bvid(v.trim()))
}

fn unsupported(_input: &str) -> Error {
    Error::fatal(0, "无效的链接".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_text_with_title_extracts_url() {
        // 真实分享文案（客户端 copy_web）：标题文案 + 空格 + 带 share_source/vd_source 的 URL。
        let share = "【5年重播3000次！【名场面制造机】《亮剑》系列回来了！】 https://www.bilibili.com/video/BV16mapzhERt/?share_source=copy_web&vd_source=84b0aba52e250abb908ab1f475b84721";
        assert_eq!(
            classify(share).unwrap(),
            LinkTarget::Video {
                bvid: Some("BV16mapzhERt".to_owned()),
                aid: None,
                page: None
            }
        );
        // 无空格粘连 + 链接后紧跟中文文案：只收 ASCII token，不把文案粘进 path。
        assert_eq!(
            classify("好康的https://www.bilibili.com/video/BV1xx411c7mD【转发】").unwrap(),
            LinkTarget::Video {
                bvid: Some("BV1xx411c7mD".to_owned()),
                aid: None,
                page: None
            }
        );
        // 无 scheme 的分享短链 token。
        assert!(matches!(
            classify("分享 b23.tv/abc123 给你"),
            Ok(LinkTarget::Short { .. })
        ));
        // 非B站链接仍拒绝（抽到第一个 URL 但域名不在白名单）。
        assert!(classify("看看 https://example.com/video/BV1xx411c7mD").is_err());
        // 纯文案无链接仍拒绝。
        assert!(classify("【标题】没有链接").is_err());
    }

    #[test]
    fn bare_bvid_and_av() {
        assert_eq!(
            classify("BV1xx411c7mD").unwrap(),
            LinkTarget::Video {
                bvid: Some("BV1xx411c7mD".to_owned()),
                aid: None,
                page: None
            }
        );
        // 前缀大小写容错；主体大小写保留。
        assert_eq!(
            classify("bv1xx411c7mD").unwrap(),
            LinkTarget::Video {
                bvid: Some("BV1xx411c7mD".to_owned()),
                aid: None,
                page: None
            }
        );
        assert_eq!(
            classify("av170001").unwrap(),
            LinkTarget::Video {
                bvid: None,
                aid: Some(170001),
                page: None
            }
        );
        assert!(classify("BV123").is_err());
        assert!(classify("av0").is_err());
        assert!(classify("av12x").is_err());
    }

    #[test]
    fn bare_bangumi_ids() {
        assert_eq!(
            classify("ep1113720").unwrap(),
            LinkTarget::BangumiEp { ep_id: 1113720 }
        );
        assert_eq!(
            classify("ss48831").unwrap(),
            LinkTarget::BangumiSeason { season_id: 48831 }
        );
        assert_eq!(
            classify("md24097891").unwrap(),
            LinkTarget::BangumiMedia { media_id: 24097891 }
        );
        assert!(classify("ep0").is_err());
    }

    #[test]
    fn video_urls_and_p_param() {
        for url in [
            "https://www.bilibili.com/video/BV1xx411c7mD",
            "https://www.bilibili.com/video/BV1xx411c7mD/",
            "https://m.bilibili.com/video/BV1xx411c7mD?spm=1",
            "www.bilibili.com/video/BV1xx411c7mD",
            "bilibili.com/video/BV1xx411c7mD",
        ] {
            assert_eq!(
                classify(url).unwrap(),
                LinkTarget::Video {
                    bvid: Some("BV1xx411c7mD".to_owned()),
                    aid: None,
                    page: None
                },
                "url {url}"
            );
        }
        assert_eq!(
            classify("https://www.bilibili.com/video/av170001?p=3").unwrap(),
            LinkTarget::Video {
                bvid: None,
                aid: Some(170001),
                page: Some(3)
            }
        );
        // p 非法按未指定处理。
        for p in ["p=0", "p=abc", "p=-1", "p="] {
            let url = format!("https://www.bilibili.com/video/BV1xx411c7mD?{p}");
            assert_eq!(
                classify(&url).unwrap(),
                LinkTarget::Video {
                    bvid: Some("BV1xx411c7mD".to_owned()),
                    aid: None,
                    page: None
                },
                "p {p}"
            );
        }
    }

    #[test]
    fn bangumi_urls() {
        assert_eq!(
            classify("https://www.bilibili.com/bangumi/play/ep1113720").unwrap(),
            LinkTarget::BangumiEp { ep_id: 1113720 }
        );
        assert_eq!(
            classify("https://www.bilibili.com/bangumi/play/ss48831/").unwrap(),
            LinkTarget::BangumiSeason { season_id: 48831 }
        );
        assert_eq!(
            classify("https://www.bilibili.com/bangumi/media/md24097891").unwrap(),
            LinkTarget::BangumiMedia { media_id: 24097891 }
        );
        assert!(classify("https://www.bilibili.com/bangumi/play/xx1").is_err());
        assert!(classify("https://www.bilibili.com/bangumi/media/ss1").is_err());
    }

    #[test]
    fn short_link_detected() {
        assert_eq!(
            classify("https://b23.tv/abc123").unwrap(),
            LinkTarget::Short {
                url: "https://b23.tv/abc123".to_owned()
            }
        );
        assert_eq!(
            classify("b23.tv/abc123#frag").unwrap(),
            LinkTarget::Short {
                url: "https://b23.tv/abc123".to_owned()
            }
        );
    }

    #[test]
    fn festival_bvid_query_fallback() {
        assert_eq!(
            classify("https://www.bilibili.com/festival/bh3-7th?bvid=BV1tr4y1f7p2&p=2").unwrap(),
            LinkTarget::Video {
                bvid: Some("BV1tr4y1f7p2".to_owned()),
                aid: None,
                page: Some(2)
            }
        );
    }

    #[test]
    fn rejects_unrelated_links() {
        for url in [
            "https://example.com/video/BV1xx411c7mD",
            "https://evilbilibili.com/video/BV1xx411c7mD",
            "https://www.bilibili.com/video/",
            "https://www.bilibili.com/space/12345",
            "不是链接",
            "",
        ] {
            let e = classify(url).unwrap_err();
            assert_eq!(e.kind, contract::ErrorKind::Fatal, "url {url}");
        }
    }

    #[test]
    fn kind_names() {
        assert_eq!(classify("BV1xx411c7mD").unwrap().kind_name(), "投稿视频");
        assert_eq!(classify("ep1").unwrap().kind_name(), "番剧单集");
    }
}
