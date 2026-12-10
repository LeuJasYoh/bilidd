//! 列表解析（M3-1）：收藏夹/合集/系列/UP 空间投稿/稍后再看/medialist -> 统一 ListItem。
//!
//! 供 M3-2 driver 批量编排消费：本模块只负责"列表链接 -> 条目清单"，不解析播放流。
//!
//! ## 端点事实（来源：docs/analysis/ 报告 + 参考项目代码，只借设计不抄代码）
//!
//! | 列表 | 端点 | 分页/终止 | 签名 |
//! | --- | --- | --- | --- |
//! | 收藏夹 | /x/v3/fav/resource/list | pn + ps=40，data.has_more 终止 | 不签 |
//! | 合集 | /x/polymer/web-space/seasons_archives_list | page_num + page_size=30，data.page.total | 不签 |
//! | 系列 | /x/series/archives | pn + ps=30，data.page.total/size | 不签 |
//! | 空间投稿 | /x/space/wbi/arc/search | pn + ps=40，data.page.count，WBI + dm_img 四件套 | **签** |
//! | 稍后再看 | /x/v2/history/toview/web | 全量单次（yt-dlp 同款） | 不签 |
//! | medialist | /x/v2/medialist/resource/list | oid=上页末条 id 游标 + has_more，ps=20 | 不签 |
//!
//! 签名策略沿用 D2 显式表：只有空间投稿端点走 WBI（分析报告与 yt-dlp 均签名）；
//! 其余五个端点不签名（stanzhai 的 favlist 属 NO_WBI 家族，yt-dlp 对其余列表也不调
//! _sign_wbi）——它们同样落在 api.bilibili.com，必须经 net::GetMetaOptions::unsigned()
//! 显式表达"不签"，不能靠 host 门禁区分。
//!
//! ## 收藏夹主路径：resource/list 分页（而非 resource/ids 一次全量）
//!
//! 资料（yt-dlp bilibili.py:1640-1663）用 /x/v3/fav/resource/ids 一次拿全量 bvid，
//! 但 ids 响应只有 id/bvid（无 owner/duration），补元数据要逐条请求 view；
//! 本实现选 resource/list 分页：响应自带 info(标题/UP) + medias(标题/UP/时长/发布时间)，
//! 请求量 O(页数) 且带 has_more 终止。ids 端点常量保留供诊断，不作为主路径。
//!
//! ## 失败语义
//!
//! - 第一页失败：错误直接上抛（contract 三分类由 errors::map_api_code / net 门禁给出）；
//! - 后续页失败：返回已得条目 + warnings（不吞错、不静默，警告文案带原始错误）；
//! - 跨页按 bvid/aid 去重；跨页重复条目不重复产出。
//!
//! ## 节流
//!
//! 页间默认间隔 2s（参考项目 auto_parse_interval 默认值），经 Sleeper 注入：
//! 生产用 ThreadSleeper（不把 tokio runtime 绑进 resolver），测试用 NoopSleeper
//! 或记录型 sleeper 置 0 时长。
//!
//! ## 不支持条目（不猜）
//!
//! 列表里的番剧条目只有资料明确给出 ep_id/season_id 时才产出 ListItemKind::Bangumi；
//! 只有 ogv/bangumi 展示信息而没有身份字段时产出 ListItemKind::Unsupported 并写明原因，
//! 交给上层逐条报告，绝不猜测。

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use contract::{Error, Result};
use reqwest::Url;
use serde_json::Value;

use crate::api::BoxFuture;
use crate::parse;

/// 收藏夹资源列表（分页全量，data.has_more 终止；stanzhai list.rs:37,399-409）。
pub const FAV_RESOURCE_LIST_API: &str = "https://api.bilibili.com/x/v3/fav/resource/list";
/// 收藏夹全量 id（yt-dlp bilibili.py:1650 的主路径；本实现仅保留常量，
/// 不用它当主路径，原因见模块文档——ids 无 owner/duration，补元数据反而多 N 次请求）。
pub const FAV_RESOURCE_IDS_API: &str = "https://api.bilibili.com/x/v3/fav/resource/ids";
/// 合集（season）条目列表（stanzhai list.rs:40-41,719-726 / yt-dlp bilibili.py:1529）。
pub const SEASONS_ARCHIVES_API: &str =
    "https://api.bilibili.com/x/polymer/web-space/seasons_archives_list";
/// 系列（series）条目列表（stanzhai list.rs:39,742-751 / yt-dlp bilibili.py:1595）。
pub const SERIES_ARCHIVES_API: &str = "https://api.bilibili.com/x/series/archives";
/// UP 空间投稿（WBI 签名 + dm_img 四件套；stanzhai list.rs:35,330-357 / yt-dlp bilibili.py:1397）。
pub const SPACE_ARC_SEARCH_API: &str = "https://api.bilibili.com/x/space/wbi/arc/search";
/// 稍后再看（需登录；stanzhai list.rs:43,838-846 / yt-dlp bilibili.py:1681）。
pub const TOVIEW_API: &str = "https://api.bilibili.com/x/v2/history/toview/web";
/// 通用播放列表（oid 游标 + has_more；yt-dlp bilibili.py:1767）。
pub const MEDIALIST_RESOURCE_API: &str = "https://api.bilibili.com/x/v2/medialist/resource/list";

/// 收藏夹单页条数（stanzhai FAVLIST_PS=40；服务端允许值）。
pub const FAV_PS: u32 = 40;
/// 空间投稿单页条数（stanzhai SPACE_PS=40；yt-dlp 用 30，取 Python 版对齐值 40）。
pub const SPACE_PS: u32 = 40;
/// 合集单页条数（两参考项目一致 30）。
pub const SEASON_PS: u32 = 30;
/// 系列单页条数（两参考项目一致 30）。
pub const SERIES_PS: u32 = 30;
/// 稍后再看单页条数（全量单次时仅作为请求参数）。
pub const TOVIEW_PS: u32 = 20;
/// medialist 单页条数（yt-dlp ps=20）。
pub const MEDIALIST_PS: u32 = 20;
/// medialist/resource/list 的 type=3（收藏夹播放列表，yt-dlp 从页面 SSR 得到的值）。
pub const MEDIALIST_TYPE_FAV: u32 = 3;
/// web_location 埋点：空间/收藏夹/合集/系列（分析报告 web_location 小节）。
pub const WEB_LOCATION_SPACE: &str = "333.1387";
/// web_location 埋点：稍后再看。
pub const WEB_LOCATION_TOVIEW: &str = "333.881";
/// 页间默认节流间隔：2s（参考项目 auto_parse_interval 默认值）。
pub const DEFAULT_PAGE_INTERVAL: Duration = Duration::from_secs(2);
/// 分页防御上限：防止服务端 has_more 恒真/游标不前进导致死循环。
pub const DEFAULT_MAX_PAGES: u32 = 1000;

// ===========================================================================
// 目标分类（纯函数，零 IO）
// ===========================================================================

/// 可解析的列表目标（真实 URL 形态见 classify_list 文档与测试）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListTarget {
    /// 收藏夹：space.bilibili.com/{mid}/favlist?fid=、/medialist/detail/ml{id}、裸 fav{id}。
    Fav {
        /// 收藏夹 id（media_id / fid）。
        media_id: u64,
    },
    /// 合集（season）：/lists/{id}?type=season、/channel/collectiondetail?sid=。
    Season {
        /// UP 主 mid。
        mid: u64,
        /// 合集 id。
        season_id: u64,
    },
    /// 系列（series）：/lists/{id}?type=series、/channel/seriesdetail?sid=。
    Series {
        /// UP 主 mid。
        mid: u64,
        /// 系列 id。
        series_id: u64,
    },
    /// UP 空间投稿：space.bilibili.com/{mid}[/video]。
    Space {
        /// UP 主 mid。
        mid: u64,
        /// 空间内搜索关键词（URL 的 keyword 参数，空则 None）。
        keyword: Option<String>,
    },
    /// 稍后再看（需登录）。
    ToView,
    /// 通用 medialist 播放列表（ml{id}；type 固定 3，见 MEDIALIST_TYPE_FAV）。
    MediaList {
        /// medialist 的 biz_id（URL 里的 ml 号）。
        oid: u64,
    },
}

impl ListTarget {
    /// 人类可读的目标类型（错误消息/日志用）。
    pub fn kind_name(&self) -> &'static str {
        match self {
            ListTarget::Fav { .. } => "收藏夹",
            ListTarget::Season { .. } => "合集",
            ListTarget::Series { .. } => "系列",
            ListTarget::Space { .. } => "UP空间投稿",
            ListTarget::ToView => "稍后再看",
            ListTarget::MediaList { .. } => "播放列表",
        }
    }
}

/// 主站域名白名单（精确匹配，防后缀伪装）。
const BILI_HOSTS: [&str; 4] = [
    "bilibili.com",
    "www.bilibili.com",
    "m.bilibili.com",
    "space.bilibili.com",
];

/// 列表链接/裸 ID -> 列表目标（纯函数，零 IO）。
///
/// 支持的真实形态（依据 yt-dlp bilibili.py:1493-1762 / stanzhai list.rs 的链接处理）：
/// - 收藏夹：space.bilibili.com/{mid}/favlist?fid={id}、
///   www.bilibili.com/medialist/detail/ml{id}、裸 fav{id}；
/// - 合集：space.bilibili.com/{mid}/lists/{sid}?type=season（缺省 type 亦按合集）、
///   space.bilibili.com/{mid}/channel/collectiondetail?sid={sid}；
/// - 系列：.../lists/{sid}?type=series、.../channel/seriesdetail?sid={sid}；
/// - 空间：space.bilibili.com/{mid}、/{mid}/video、/{mid}/upload/video（keyword 参数）；
/// - 稍后再看：www.bilibili.com/watchlater、/list/watchlater、/medialist/play/watchlater；
/// - medialist：www.bilibili.com/list/ml{id}、/medialist/play/ml{id}、裸 ml{id}。
///
/// 短链（b23.tv）不在此展开（保留纯函数纪律），由上层先用 BiliApi::expand_short 展开。
pub fn classify_list(input: &str) -> Result<ListTarget> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(unsupported(input));
    }
    // 裸 ID 形态优先（CLI 便捷入口）。
    if let Some(target) = classify_bare_list_id(trimmed) {
        return Ok(target);
    }
    let url = match normalize_url(trimmed) {
        Some(url) => url,
        // 分享文案（标题+链接）整段 parse 失败时，抽内嵌链接再试（与 link::classify 同纪律）。
        None => normalize_url(
            &crate::link::extract_embedded_url(trimmed).ok_or_else(|| unsupported(input))?,
        )
        .ok_or_else(|| unsupported(input))?,
    };
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if host == "b23.tv" || host == "www.b23.tv" {
        return Err(Error::fatal(0, "短链未展开".to_owned()));
    }
    if !BILI_HOSTS.contains(&host.as_str()) {
        return Err(Error::fatal(0, format!("不支持的域名：{host}")));
    }
    let segments: Vec<&str> = url
        .path_segments()
        .map(|it| it.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    classify_list_path(&url, &segments, input)
}

/// 裸列表 ID：fav{id} / ml{id}。
fn classify_bare_list_id(input: &str) -> Option<ListTarget> {
    let lower = input.to_ascii_lowercase();
    if let Some(digits) = lower.strip_prefix("fav") {
        return parse_positive(digits).map(|media_id| ListTarget::Fav { media_id });
    }
    if let Some(digits) = lower.strip_prefix("ml") {
        return parse_positive(digits).map(|oid| ListTarget::MediaList { oid });
    }
    None
}

/// 无 scheme 的输入补 https://（粘贴的 space.bilibili.com/... 很常见）。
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

fn classify_list_path(url: &Url, segments: &[&str], input: &str) -> Result<ListTarget> {
    match segments.first().copied().unwrap_or("") {
        // 稍后再看：/watchlater（可带 #/list 片段）、/list/watchlater、/medialist/play/watchlater。
        "watchlater" => Ok(ListTarget::ToView),
        "list" => classify_list_play(segments, input),
        "medialist" => classify_medialist(segments.get(1).copied(), input),
        // 单内容页面：明确提示走单内容解析，避免误当列表。
        "video" | "bangumi" => Err(Error::fatal(
            0,
            format!("这是单内容链接，请用 resolver::classify（非列表）：{input}"),
        )),
        first if is_digits(first) => classify_space_path(url, segments, input),
        _ => Err(unsupported(input)),
    }
}

/// /list/...：watchlater 或 medialist 播放页（/list/ml{id}）。
fn classify_list_play(segments: &[&str], input: &str) -> Result<ListTarget> {
    match segments.get(1).copied() {
        Some("watchlater") => Ok(ListTarget::ToView),
        Some(second) => match parse_ml_id(second) {
            Some(oid) => Ok(ListTarget::MediaList { oid }),
            None => Err(Error::fatal(
                0,
                format!(
                    "暂不支持的播放页列表链接（无法从 URL 判定 medialist type/biz_id，需页面 SSR）：{input}"
                ),
            )),
        },
        None => Err(unsupported(input)),
    }
}

/// /medialist/detail/ml{id} 是收藏夹详情页（yt-dlp bilibili.py:1617 同款，归入收藏夹）；
/// /medialist/play/ml{id} 是收藏夹播放页 -> 通用 medialist；play/watchlater 是稍后再看。
fn classify_medialist(second: Option<&str>, input: &str) -> Result<ListTarget> {
    match second {
        Some("play") => {
            let Some(third) = path_segment(input, 2) else {
                return Err(unsupported(input));
            };
            if third == "watchlater" {
                return Ok(ListTarget::ToView);
            }
            match parse_ml_id(&third) {
                Some(oid) => Ok(ListTarget::MediaList { oid }),
                None => Err(Error::fatal(
                    0,
                    format!("无法识别 medialist 播放页的 ml 号：{input}"),
                )),
            }
        }
        // /medialist/detail/ml{id}：收藏夹详情页（yt-dlp bilibili.py:1617 同款，归入收藏夹）。
        Some("detail") => match path_segment(input, 2).and_then(|text| parse_ml_id(&text)) {
            Some(media_id) => Ok(ListTarget::Fav { media_id }),
            None => Err(Error::fatal(
                0,
                format!("无法识别收藏夹详情页的 ml 号：{input}"),
            )),
        },
        _ => Err(unsupported(input)),
    }
}

/// 取 URL 路径第 idx 段（已过滤空段；失败返回 None）。
fn path_segment(input: &str, idx: usize) -> Option<String> {
    Url::parse(input).ok().and_then(|url| {
        url.path_segments()
            .and_then(|mut it| it.nth(idx).map(str::to_owned))
    })
}

fn parse_ml_id(text: &str) -> Option<u64> {
    let lower = text.to_ascii_lowercase();
    parse_positive(lower.strip_prefix("ml")?)
}

/// space.bilibili.com/{mid}[/video|/upload/video|/favlist|/lists/{id}|/channel/...]。
fn classify_space_path(url: &Url, segments: &[&str], input: &str) -> Result<ListTarget> {
    let mid = parse_positive(segments.first().copied().unwrap_or(""))
        .ok_or_else(|| unsupported(input))?;
    let keyword = query_str(url, "keyword")
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    match segments.get(1).copied() {
        None => Ok(ListTarget::Space { mid, keyword }),
        Some("video") => Ok(ListTarget::Space { mid, keyword }),
        Some("upload") if segments.get(2).copied() == Some("video") => {
            Ok(ListTarget::Space { mid, keyword })
        }
        Some("favlist") => {
            let media_id = query_u64(url, "fid")
                .ok_or_else(|| Error::fatal(0, format!("收藏夹链接缺少 fid 参数：{input}")))?;
            Ok(ListTarget::Fav { media_id })
        }
        Some("lists") => {
            let sid = segments
                .get(2)
                .and_then(|segment| parse_positive(segment))
                .ok_or_else(|| Error::fatal(0, format!("列表链接缺少列表 id：{input}")))?;
            // type=series 明确为系列；缺省/type=season 均按合集（yt-dlp 对无 type 的 lists
            // 链接按合集处理，BilibiliCollectionListIE 与 SeriesListIE 互斥）。
            if query_str(url, "type").as_deref() == Some("series") {
                Ok(ListTarget::Series {
                    mid,
                    series_id: sid,
                })
            } else {
                Ok(ListTarget::Season {
                    mid,
                    season_id: sid,
                })
            }
        }
        Some("channel") => {
            let sid = query_u64(url, "sid")
                .ok_or_else(|| Error::fatal(0, format!("频道列表链接缺少 sid 参数：{input}")))?;
            match segments.get(2).copied() {
                Some("collectiondetail") => Ok(ListTarget::Season {
                    mid,
                    season_id: sid,
                }),
                Some("seriesdetail") => Ok(ListTarget::Series {
                    mid,
                    series_id: sid,
                }),
                _ => Err(unsupported(input)),
            }
        }
        Some(_) => Err(unsupported(input)),
    }
}

fn parse_positive(digits: &str) -> Option<u64> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value: u64 = digits.parse().ok()?;
    (value > 0).then_some(value)
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn query_str(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .filter(|value| !value.is_empty())
}

fn query_u64(url: &Url, name: &str) -> Option<u64> {
    query_str(url, name).and_then(|text| parse_positive(&text))
}

fn unsupported(input: &str) -> Error {
    Error::fatal(0, format!("无法识别的列表链接：{input}"))
}

// ===========================================================================
// 统一条目模型
// ===========================================================================

/// 列表条目类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListItemKind {
    /// 投稿视频（可用 bvid/aid 走单内容解析）。
    Video,
    /// 番剧/影视（有 ep_id 走 ep 解析，或 season_id 走整季首集解析）。
    Bangumi,
    /// 不支持：缺身份字段或特殊占位条目；原因在 unsupported_reason。
    Unsupported,
}

impl ListItemKind {
    /// 类型名（日志/展示用）。
    pub fn name(self) -> &'static str {
        match self {
            ListItemKind::Video => "投稿视频",
            ListItemKind::Bangumi => "番剧",
            ListItemKind::Unsupported => "不支持",
        }
    }
}

/// 统一列表条目：六类列表 + 一页/一游标页的解析结果，供 driver 批量编排消费。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    /// 条目类型。
    pub kind: ListItemKind,
    /// BV 号（URL/接口原样，大小写保留）。
    pub bvid: Option<String>,
    /// av 号。
    pub aid: Option<u64>,
    /// 番剧单集 ep 号（仅 Bangumi）。
    pub ep_id: Option<u64>,
    /// 番剧季/合集 ss 号（仅 Bangumi；与 ep_id 二选一或同时存在）。
    pub season_id: Option<u64>,
    /// 多P 投稿的分P 序号（1 起；单P 视频与普通列表条目为 None）。
    pub page: Option<u32>,
    /// 标题。
    pub title: String,
    /// UP 主/作者名（列表响应不带时为空字符串，不额外补请求）。
    pub owner: String,
    /// 时长（秒）。
    pub duration: Option<u64>,
    /// 发布时间（unix 秒）。
    pub pubdate: Option<u64>,
    /// 不支持原因（仅 Unsupported；人话，绝不猜身份）。
    pub unsupported_reason: Option<String>,
}

impl ListItem {
    /// 是否可交给单内容解析（Video/Bangumi）。
    pub fn is_supported(&self) -> bool {
        self.kind != ListItemKind::Unsupported
    }
}

/// 一页解析结果（各端点统一形状；不同端点只填自己有的分页字段）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListPage {
    /// 列表标题（收藏夹 info.title / 合集 meta.name；其余端点没有则为 None）。
    pub title: Option<String>,
    /// 本页条目。
    pub items: Vec<ListItem>,
    /// 服务端报告的总条数（收藏夹 media_count / 合集/系列 page.total / 空间 page.count）。
    pub total: Option<u64>,
    /// 服务端 has_more（收藏夹/medialist 有；其余端点由 total 推导，None）。
    pub has_more: Option<bool>,
    /// 下一页游标（medialist 用上页末条 id；其余 None）。
    pub next_cursor: Option<u64>,
    /// 服务端返回的实际单页条数（合集 page.page_size / 系列 page.size / 空间 page.ps）。
    pub page_size: Option<u32>,
}

/// 一次列表解析的完整结果（可能因后续页失败而为部分结果，见 warnings）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaList {
    /// 列表标题（能确定时给出）。
    pub title: Option<String>,
    /// 服务端报告的总条数（部分结果时仍保留，便于上层展示进度）。
    pub total: Option<u64>,
    /// 已得条目（跨页去重后，含 Unsupported 条目）。
    pub items: Vec<ListItem>,
    /// 非致命警告（后续页失败/提前终止/去重计数等；不吞错）。
    pub warnings: Vec<String>,
}

impl MediaList {
    /// 可解析条目迭代器。
    pub fn supported(&self) -> impl Iterator<Item = &ListItem> {
        self.items.iter().filter(|item| item.is_supported())
    }

    /// 不支持条目迭代器。
    pub fn unsupported(&self) -> impl Iterator<Item = &ListItem> {
        self.items.iter().filter(|item| !item.is_supported())
    }
}

// ===========================================================================
// 纯解析函数（响应 JSON -> ListPage）
// ===========================================================================

/// 收藏夹分页响应（data.info + data.medias + data.has_more）。
pub fn parse_fav_page(raw: &Value) -> Result<ListPage> {
    let body = parse::checked_body(raw)?;
    let data = response_data(&body, "收藏夹", &["info", "medias"])?;
    let info = data.get("info");
    let title = info.and_then(|node| str_field(node, "title"));
    let total = info.and_then(|node| u64_field(node, "media_count"));
    let items = array_at(data, "medias")
        .iter()
        .map(fav_item)
        .collect::<Vec<_>>();
    let has_more = data.get("has_more").and_then(Value::as_bool);
    Ok(ListPage {
        title,
        items,
        total,
        has_more,
        next_cursor: None,
        page_size: None,
    })
}

/// 合集分页响应（data.meta + data.archives + data.page{page_size,total}）。
pub fn parse_season_page(raw: &Value) -> Result<ListPage> {
    let body = parse::checked_body(raw)?;
    let data = response_data(&body, "合集", &["archives"])?;
    let meta = data.get("meta");
    let title = meta.and_then(|node| str_field(node, "name").or_else(|| str_field(node, "title")));
    let page = data.get("page");
    let total = page.and_then(|node| u64_field(node, "total"));
    let page_size = page
        .and_then(|node| u64_field(node, "page_size"))
        .map(|value| value as u32);
    let items = array_at(data, "archives")
        .iter()
        .map(archive_item)
        .collect::<Vec<_>>();
    Ok(ListPage {
        title,
        items,
        total,
        has_more: None,
        next_cursor: None,
        page_size,
    })
}

/// 系列分页响应（data.archives + data.page{size,total}；系列元数据接口不在本轮范围）。
pub fn parse_series_page(raw: &Value) -> Result<ListPage> {
    let body = parse::checked_body(raw)?;
    let data = response_data(&body, "系列", &["archives"])?;
    let page = data.get("page");
    let total = page.and_then(|node| u64_field(node, "total"));
    let page_size = page
        .and_then(|node| u64_field(node, "size"))
        .map(|value| value as u32);
    let items = array_at(data, "archives")
        .iter()
        .map(archive_item)
        .collect::<Vec<_>>();
    Ok(ListPage {
        title: None,
        items,
        total,
        has_more: None,
        next_cursor: None,
        page_size,
    })
}

/// 空间投稿分页响应（data.list.vlist + data.page{ps,count}）。
///
/// meta.attribute == 156 的条目是"隐藏合集"占位（yt-dlp bilibili.py:1429-1433），
/// 不是可下载视频：产出 Unsupported + 原因（请改用合集链接），不猜测。
pub fn parse_space_page(raw: &Value) -> Result<ListPage> {
    let body = parse::checked_body(raw)?;
    let data = response_data(&body, "空间投稿", &["list"])?;
    let page = data.get("page");
    let total = page.and_then(|node| u64_field(node, "count"));
    let page_size = page
        .and_then(|node| u64_field(node, "ps"))
        .map(|value| value as u32);
    let items = data
        .pointer("/list/vlist")
        .and_then(Value::as_array)
        .map(|list| list.iter().map(space_item).collect())
        .unwrap_or_default();
    Ok(ListPage {
        title: None,
        items,
        total,
        has_more: None,
        next_cursor: None,
        page_size,
    })
}

/// 稍后再看响应（data.list + data.count；全量单次，无分页游标）。
pub fn parse_toview_page(raw: &Value) -> Result<ListPage> {
    let body = parse::checked_body(raw)?;
    let data = response_data(&body, "稍后再看", &["list", "count"])?;
    let total = data.get("count").and_then(Value::as_u64);
    let items = array_at(data, "list")
        .iter()
        .map(toview_item)
        .collect::<Vec<_>>();
    Ok(ListPage {
        title: Some("稍后再看".to_owned()),
        items,
        total,
        has_more: Some(false),
        next_cursor: None,
        page_size: None,
    })
}

/// medialist 响应（data.media_list + data.has_more；游标 = 本页末条 id）。
pub fn parse_medialist_page(raw: &Value) -> Result<ListPage> {
    let body = parse::checked_body(raw)?;
    let data = response_data(&body, "播放列表", &["media_list", "has_more"])?;
    let list = array_at(data, "media_list");
    let items = list.iter().map(medialist_item).collect::<Vec<_>>();
    let next_cursor = list.last().and_then(entry_oid);
    let has_more = data.get("has_more").and_then(Value::as_bool);
    Ok(ListPage {
        title: None,
        items,
        total: None,
        has_more,
        next_cursor,
        page_size: None,
    })
}

/// 剥壳后确认载荷是对象且至少有一个预期字段（否则按 RetryBlock 畸形响应处理）。
fn response_data<'a>(body: &'a Value, what: &str, expected: &[&str]) -> Result<&'a Value> {
    let object = body.as_object().ok_or_else(|| {
        Error::retry_block(
            0,
            format!("{what} 响应载荷不是对象（畸形响应，可能被截断）"),
        )
    })?;
    if !expected.iter().any(|key| object.contains_key(*key)) {
        return Err(Error::retry_block(
            0,
            format!("{what} 响应缺少预期字段 {expected:?}（畸形响应或风控页）"),
        ));
    }
    Ok(body)
}

fn array_at<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// 收藏夹条目：medias[] 自带 title/upper/duration/pubtime；番剧条目有 ogv 子对象。
fn fav_item(raw: &Value) -> ListItem {
    let mut title = str_field(raw, "title").unwrap_or_default();
    let ogv = raw.get("ogv").filter(|node| node.is_object());
    if let Some(ogv) = ogv {
        let ogv_title = str_field(ogv, "title").unwrap_or_default();
        if title.is_empty() {
            title = ogv_title;
        }
        let intro = str_field(ogv, "intro").unwrap_or_default();
        if !intro.is_empty() {
            title = if title.is_empty() {
                intro
            } else {
                format!("{title} - {intro}")
            };
        }
    }
    make_item(raw, title, owner_of(raw), duration_of(raw), pubdate_of(raw))
}

/// 合集/系列 archives[] 条目：aid/bvid/title/duration/pubdate（部分响应带 author）。
fn archive_item(raw: &Value) -> ListItem {
    make_item(
        raw,
        str_field(raw, "title").unwrap_or_default(),
        owner_of(raw),
        duration_of(raw),
        pubdate_of(raw),
    )
}

/// 空间 vlist[] 条目：author/length("MM:SS")/created。
fn space_item(raw: &Value) -> ListItem {
    let hidden_collection = raw
        .pointer("/meta/attribute")
        .and_then(Value::as_u64)
        .map(|attribute| attribute == 156)
        .unwrap_or(false);
    if hidden_collection {
        return ListItem {
            kind: ListItemKind::Unsupported,
            bvid: None,
            aid: None,
            ep_id: None,
            season_id: raw
                .pointer("/meta/id")
                .and_then(Value::as_u64)
                .filter(|id| *id > 0),
            page: None,
            title: str_field(raw, "title").unwrap_or_default(),
            owner: owner_of(raw),
            duration: None,
            pubdate: pubdate_of(raw),
            unsupported_reason: Some(
                "空间隐藏合集占位条目（meta.attribute=156），请改用合集列表链接".to_owned(),
            ),
        };
    }
    make_item(
        raw,
        str_field(raw, "title").unwrap_or_default(),
        owner_of(raw),
        duration_of(raw),
        pubdate_of(raw),
    )
}

/// 稍后再看条目：owner.name + 可选 bangumi.ep_id。
fn toview_item(raw: &Value) -> ListItem {
    make_item(
        raw,
        str_field(raw, "title").unwrap_or_default(),
        owner_of(raw),
        duration_of(raw),
        pubdate_of(raw),
    )
}

/// medialist 条目：字段名 bv_id（B站历史拼写），其余同收藏夹 media 形状。
fn medialist_item(raw: &Value) -> ListItem {
    make_item(
        raw,
        str_field(raw, "title").unwrap_or_default(),
        owner_of(raw),
        duration_of(raw),
        pubdate_of(raw),
    )
}

/// 由原始条目 + 各端点已取出的展示字段构造统一 ListItem（身份判定集中在这里）。
pub fn make_item(
    raw: &Value,
    title: String,
    owner: String,
    duration: Option<u64>,
    pubdate: Option<u64>,
) -> ListItem {
    let bvid = str_field(raw, "bvid").or_else(|| str_field(raw, "bv_id"));
    let aid = u64_field(raw, "aid")
        .or_else(|| u64_field(raw, "id"))
        .filter(|aid| *aid > 0);
    let (ep_id, season_id) = bangumi_ids(raw);
    let bangumi_marker = raw.get("ogv").filter(|node| node.is_object()).is_some()
        || raw.get("bangumi").filter(|node| node.is_object()).is_some();
    let (kind, unsupported_reason) = if bangumi_marker {
        if ep_id.is_some() || season_id.is_some() {
            (ListItemKind::Bangumi, None)
        } else {
            (
                ListItemKind::Unsupported,
                Some("番剧条目缺少 ep_id/season_id，无法定位（不猜）".to_owned()),
            )
        }
    } else if bvid.is_some() || aid.is_some() {
        (ListItemKind::Video, None)
    } else {
        (
            ListItemKind::Unsupported,
            Some("条目缺少 bvid/aid（可能已失效或为特殊占位条目）".to_owned()),
        )
    };
    ListItem {
        kind,
        bvid,
        aid,
        ep_id,
        season_id,
        page: None,
        title,
        owner,
        duration,
        pubdate,
        unsupported_reason,
    }
}

/// 多P 投稿元数据 → 批量列表（每页一条 Video，携带 `page` 序号，供批量预览勾选）。
pub fn media_list_from_view(view: &parse::ViewInfo) -> MediaList {
    let base_title = view.title.clone().unwrap_or_default();
    let owner = view
        .owner
        .as_ref()
        .and_then(|o| o.name.clone())
        .unwrap_or_default();
    let pubdate = view.pubdate.filter(|t| *t > 0);
    let items: Vec<ListItem> = view
        .pages
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            let page_no = p.page.unwrap_or(idx as u32 + 1);
            let part = p.part.as_deref().unwrap_or("").trim();
            let title = if part.is_empty() {
                format!("{base_title} - P{page_no}")
            } else {
                format!("{base_title} - P{page_no} {part}")
            };
            ListItem {
                kind: ListItemKind::Video,
                bvid: view.bvid.clone(),
                aid: view.aid,
                ep_id: None,
                season_id: None,
                page: Some(page_no),
                title,
                owner: owner.clone(),
                duration: p.duration,
                pubdate,
                unsupported_reason: None,
            }
        })
        .collect();
    MediaList {
        title: (!base_title.trim().is_empty()).then_some(base_title),
        total: Some(items.len() as u64),
        items,
        warnings: Vec::new(),
    }
}

/// 番剧整季元数据 → 批量列表（正片 `episodes` 优先，附加分区 `section` 随后）。
pub fn media_list_from_season(season: &parse::SeasonInfo) -> MediaList {
    let season_title = season.title.clone().unwrap_or_default();
    let owner = season
        .up_info
        .as_ref()
        .and_then(|o| o.name.clone())
        .unwrap_or_default();
    let mut items = Vec::new();
    let mut seen_ep = HashSet::new();
    for ep in season.all_episodes() {
        if ep.ep_id == 0 || !seen_ep.insert(ep.ep_id) {
            continue;
        }
        let ep_title = ep.display_title();
        let title = match (season_title.trim().is_empty(), ep_title.is_empty()) {
            (true, true) => format!("ep{}", ep.ep_id),
            (true, false) => ep_title,
            (false, true) => season_title.trim().to_owned(),
            (false, false) => format!("{} - {ep_title}", season_title.trim()),
        };
        items.push(ListItem {
            kind: ListItemKind::Bangumi,
            bvid: ep.bvid.clone(),
            aid: ep.aid,
            ep_id: Some(ep.ep_id),
            season_id: Some(season.season_id),
            page: None,
            title,
            owner: owner.clone(),
            duration: ep.duration.map(|ms| ms / 1000),
            pubdate: ep.pub_time.filter(|t| *t > 0),
            unsupported_reason: None,
        });
    }
    MediaList {
        title: (!season_title.trim().is_empty()).then_some(season_title),
        total: Some(items.len() as u64),
        items,
        warnings: Vec::new(),
    }
}

/// 条目里的番剧身份：(ep_id, season_id)。从条目自身 / ogv / bangumi 子对象取。
///
/// 只认明确字段（ep_id/epid、season_id/ss_id），绝不把通用 id 当 ep（不猜）。
fn bangumi_ids(raw: &Value) -> (Option<u64>, Option<u64>) {
    let mut ep_id = None;
    let mut season_id = None;
    let nodes = [
        Some(raw),
        raw.get("ogv"),
        raw.get("bangumi"),
        raw.get("ogv").and_then(|ogv| ogv.get("ep")),
        raw.get("bangumi").and_then(|bangumi| bangumi.get("ep")),
    ];
    for node in nodes.iter().flatten() {
        ep_id = ep_id
            .or_else(|| u64_field(node, "ep_id"))
            .or_else(|| u64_field(node, "epid"));
        season_id = season_id
            .or_else(|| u64_field(node, "season_id"))
            .or_else(|| u64_field(node, "ss_id"));
    }
    (ep_id.filter(|id| *id > 0), season_id.filter(|id| *id > 0))
}

/// medialist 游标：本页末条 id（yt-dlp bilibili.py:1771）。
fn entry_oid(raw: &Value) -> Option<u64> {
    u64_field(raw, "id").filter(|id| *id > 0)
}

fn str_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// 数值字段（容忍数字与数字字符串）。
fn u64_field(value: &Value, key: &str) -> Option<u64> {
    match value.get(key)? {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// 条目作者：upper.name（收藏夹/medialist）> owner.name（稍后再看）> author（空间）。
fn owner_of(value: &Value) -> String {
    for pointer in ["/upper/name", "/owner/name"] {
        if let Some(name) = value.pointer(pointer).and_then(Value::as_str) {
            let name = name.trim();
            if !name.is_empty() {
                return name.to_owned();
            }
        }
    }
    str_field(value, "author").unwrap_or_default()
}

/// 条目时长：duration（秒）> arc.duration > length（"MM:SS"/"HH:MM:SS" 文本）。
fn duration_of(value: &Value) -> Option<u64> {
    u64_field(value, "duration")
        .or_else(|| value.pointer("/arc/duration").and_then(Value::as_u64))
        .or_else(|| {
            value
                .get("length")
                .and_then(Value::as_str)
                .and_then(parse_clock)
        })
}

/// 发布时间：pubdate > pubtime > created > ctime。
fn pubdate_of(value: &Value) -> Option<u64> {
    ["pubdate", "pubtime", "created", "ctime"]
        .iter()
        .find_map(|key| u64_field(value, key))
        .filter(|timestamp| *timestamp > 0)
}

/// "MM:SS" / "HH:MM:SS" / "SS" -> 秒（space vlist 的 length 字段）。
fn parse_clock(text: &str) -> Option<u64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let nums = parts
        .iter()
        .map(|part| part.trim().parse::<u64>().ok())
        .collect::<Option<Vec<u64>>>()?;
    match nums.as_slice() {
        [seconds] => Some(*seconds),
        [minutes, seconds] => Some(minutes * 60 + seconds),
        [hours, minutes, seconds] => Some(hours * 3600 + minutes * 60 + seconds),
        _ => None,
    }
}

// ===========================================================================
// 参数构造（纯函数，离线可断言）
// ===========================================================================

fn kv(key: &str, value: impl ToString) -> (String, String) {
    (key.to_owned(), value.to_string())
}

/// 收藏夹分页参数（order=mtime 与 stanzhai 一致；keyword 留空=全量）。
pub fn fav_list_params(media_id: u64, pn: u32) -> Vec<(String, String)> {
    vec![
        kv("media_id", media_id),
        kv("pn", pn),
        kv("ps", FAV_PS),
        kv("keyword", ""),
        kv("order", "mtime"),
        kv("type", 0),
        kv("tid", 0),
        kv("platform", "web"),
        kv("web_location", WEB_LOCATION_SPACE),
    ]
}

/// 合集分页参数。
pub fn season_archives_params(mid: u64, season_id: u64, page_num: u32) -> Vec<(String, String)> {
    vec![
        kv("mid", mid),
        kv("season_id", season_id),
        kv("sort_reverse", "false"),
        kv("page_size", SEASON_PS),
        kv("page_num", page_num),
        kv("web_location", WEB_LOCATION_SPACE),
    ]
}

/// 系列分页参数。
pub fn series_archives_params(mid: u64, series_id: u64, pn: u32) -> Vec<(String, String)> {
    vec![
        kv("mid", mid),
        kv("current_mid", 0),
        kv("series_id", series_id),
        kv("only_normal", "true"),
        kv("sort", "desc"),
        kv("ps", SERIES_PS),
        kv("pn", pn),
        kv("web_location", WEB_LOCATION_SPACE),
    ]
}

/// 空间投稿分页参数：WBI 签名 + dm_img 四件套（dm_seed 固定则输出可复算）。
pub fn space_arc_search_params(
    mid: u64,
    keyword: Option<&str>,
    pn: u32,
    dm_seed: u64,
) -> Vec<(String, String)> {
    let mut out = vec![
        kv("keyword", keyword.unwrap_or("")),
        kv("mid", mid),
        kv("order", "pubdate"),
        kv("order_avoided", "true"),
        kv("platform", "web"),
        kv("pn", pn),
        kv("ps", SPACE_PS),
        kv("tid", 0),
        kv("web_location", WEB_LOCATION_SPACE),
        kv("special_type", ""),
        kv("index", 0),
    ];
    out.extend(crate::params::dm_img_params(dm_seed));
    out
}

/// 稍后再看参数（全量单次；key 支持服务端关键词过滤）。
pub fn toview_params() -> Vec<(String, String)> {
    vec![
        kv("pn", 1),
        kv("ps", TOVIEW_PS),
        kv("viewed", 0),
        kv("key", ""),
        kv("asc", "false"),
        kv("need_split", "true"),
        kv("web_location", WEB_LOCATION_TOVIEW),
    ]
}

/// medialist 参数：type 固定 3（收藏夹播放列表）+ biz_id；oid 为翻页游标（首页不传）。
pub fn medialist_params(biz_id: u64, cursor: Option<u64>) -> Vec<(String, String)> {
    let mut out = vec![
        kv("type", MEDIALIST_TYPE_FAV),
        kv("biz_id", biz_id),
        kv("ps", MEDIALIST_PS),
        kv("with_current", "false"),
    ];
    if let Some(oid) = cursor {
        out.push(kv("oid", oid));
    }
    out
}

// ===========================================================================
// 列表 API 接缝（独立于 BiliApi，既有 BiliApi 桩零改动）
// ===========================================================================

/// 列表分页只读接缝：生产实现 = HttpApi（见 api 模块），测试 = 脚本化桩。
///
/// 与 BiliApi 拆开是为了不破坏既有单内容解析的桩（driver/resolver 现有测试
/// 实现的是 BiliApi）；列表能力只被 M3-2 driver 消费。
pub trait ListApi: Send + Sync {
    /// 收藏夹分页（pn 从 1 起）。
    fn fav_page(&self, media_id: u64, pn: u32) -> BoxFuture<'_, Result<ListPage>>;
    /// 合集分页（page_num 从 1 起）。
    fn season_page(
        &self,
        mid: u64,
        season_id: u64,
        page_num: u32,
    ) -> BoxFuture<'_, Result<ListPage>>;
    /// 系列分页（pn 从 1 起）。
    fn series_page(&self, mid: u64, series_id: u64, pn: u32) -> BoxFuture<'_, Result<ListPage>>;
    /// 空间投稿分页（pn 从 1 起；dm_seed 决定 dm_img 指纹）。
    fn space_page(
        &self,
        mid: u64,
        keyword: Option<String>,
        pn: u32,
        dm_seed: u64,
    ) -> BoxFuture<'_, Result<ListPage>>;
    /// 稍后再看（全量单次）。
    fn toview_page(&self) -> BoxFuture<'_, Result<ListPage>>;
    /// medialist 分页（首页 cursor=None；后续页 = 上页末条 id）。
    fn medialist_page(&self, biz_id: u64, cursor: Option<u64>) -> BoxFuture<'_, Result<ListPage>>;
}

// ===========================================================================
// 页间节流（可注入时钟；测试置 0）
// ===========================================================================

/// 可注入的页间 sleeper：生产用线程计时器，测试用 Noop/记录型。
pub trait Sleeper: Send + Sync {
    /// 睡眠指定时长（异步，不阻塞执行器线程）。
    fn sleep<'a>(&'a self, duration: Duration) -> BoxFuture<'a, ()>;
}

/// 无操作 sleeper（测试/关闭节流）。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopSleeper;

impl Sleeper for NoopSleeper {
    fn sleep<'a>(&'a self, _duration: Duration) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

/// 生产默认 sleeper：独立线程计时 + waker，不把 tokio runtime 绑进 resolver。
///
/// 为什么不用 tokio::time::sleep：resolver 的生产依赖里没有 tokio（只有 dev-deps），
/// 而节流是列表编排的必需能力；线程计时器是最小依赖且不阻塞执行器线程的方案。
#[derive(Debug, Default, Clone, Copy)]
pub struct ThreadSleeper;

impl Sleeper for ThreadSleeper {
    fn sleep<'a>(&'a self, duration: Duration) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if duration.is_zero() {
                return;
            }
            let state = Arc::new(SleepSignal::default());
            let thread_state = Arc::clone(&state);
            std::thread::spawn(move || {
                std::thread::sleep(duration);
                let waker = {
                    let mut signal = thread_state
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    signal.done = true;
                    signal.waker.take()
                };
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
            ThreadSleep { state }.await;
        })
    }
}

#[derive(Default)]
struct SleepSignal {
    state: Mutex<SleepSignalState>,
}

#[derive(Default)]
struct SleepSignalState {
    done: bool,
    waker: Option<Waker>,
}

struct ThreadSleep {
    state: Arc<SleepSignal>,
}

impl Future for ThreadSleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut signal = self
            .state
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if signal.done {
            return Poll::Ready(());
        }
        signal.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

// ===========================================================================
// 编排：分页循环 + 失败隔离 + 跨页去重
// ===========================================================================

/// 列表编排选项。
pub struct ListOptions {
    /// 页间节流间隔（默认 2s；测试置 0）。
    pub page_interval: Duration,
    /// 分页防御上限（默认 1000 页）。
    pub max_pages: u32,
    /// 空间 dm_img 随机种子（None = 每次系统熵；测试固定值）。
    pub dm_seed: Option<u64>,
    /// 页间 sleeper（默认 ThreadSleeper）。
    pub sleeper: Arc<dyn Sleeper>,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self {
            page_interval: DEFAULT_PAGE_INTERVAL,
            max_pages: DEFAULT_MAX_PAGES,
            dm_seed: None,
            sleeper: Arc::new(ThreadSleeper),
        }
    }
}

impl Clone for ListOptions {
    fn clone(&self) -> Self {
        Self {
            page_interval: self.page_interval,
            max_pages: self.max_pages,
            dm_seed: self.dm_seed,
            sleeper: self.sleeper.clone(),
        }
    }
}

impl std::fmt::Debug for ListOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListOptions")
            .field("page_interval", &self.page_interval)
            .field("max_pages", &self.max_pages)
            .field("dm_seed", &self.dm_seed)
            .finish_non_exhaustive()
    }
}

impl ListOptions {
    /// 测试/离线：关闭节流（间隔 0 + NoopSleeper）。
    pub fn no_throttle() -> Self {
        Self {
            page_interval: Duration::ZERO,
            sleeper: Arc::new(NoopSleeper),
            ..Self::default()
        }
    }

    /// 替换 sleeper（记录型注入等）。
    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = sleeper;
        self
    }
}

/// 列表编排器：分类 -> 分页拉取 -> 去重 -> MediaList。
pub struct ListResolver<A: ListApi> {
    api: A,
    options: ListOptions,
}

impl<A: ListApi> ListResolver<A> {
    /// 默认选项（2s 节流、系统熵 dm_seed）。
    pub fn new(api: A) -> Self {
        Self::with_options(api, ListOptions::default())
    }

    /// 自定义选项。
    pub fn with_options(api: A, options: ListOptions) -> Self {
        Self { api, options }
    }

    /// API 接缝只读访问（测试断言用）。
    pub fn api(&self) -> &A {
        &self.api
    }

    /// 当前选项（测试断言用）。
    pub fn options(&self) -> &ListOptions {
        &self.options
    }

    /// 列表链接/裸 ID -> MediaList。
    pub async fn collect(&self, input: &str) -> Result<MediaList> {
        let target = classify_list(input)?;
        self.collect_target(target).await
    }

    /// 已分类目标 -> MediaList。
    pub async fn collect_target(&self, target: ListTarget) -> Result<MediaList> {
        match &target {
            ListTarget::ToView => self.collect_toview().await,
            ListTarget::MediaList { oid } => self.collect_medialist(*oid).await,
            _ => self.collect_paged(&target).await,
        }
    }

    fn dm_seed(&self) -> u64 {
        if let Some(seed) = self.options.dm_seed {
            return seed;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);
        nanos ^ ((std::process::id() as u64) << 32)
    }

    async fn throttle(&self) {
        let interval = self.options.page_interval;
        if interval.is_zero() {
            return;
        }
        self.options.sleeper.sleep(interval).await;
    }

    async fn fetch_page(&self, target: &ListTarget, page: u32, dm_seed: u64) -> Result<ListPage> {
        match target {
            ListTarget::Fav { media_id } => self.api.fav_page(*media_id, page).await,
            ListTarget::Season { mid, season_id } => {
                self.api.season_page(*mid, *season_id, page).await
            }
            ListTarget::Series { mid, series_id } => {
                self.api.series_page(*mid, *series_id, page).await
            }
            ListTarget::Space { mid, keyword } => {
                self.api
                    .space_page(*mid, keyword.clone(), page, dm_seed)
                    .await
            }
            ListTarget::ToView => self.api.toview_page().await,
            ListTarget::MediaList { oid } => self.api.medialist_page(*oid, None).await,
        }
    }

    /// 页码分页（收藏夹/合集/系列/空间共用）：首错误上抛，后续页错误降级为警告。
    async fn collect_paged(&self, target: &ListTarget) -> Result<MediaList> {
        let dm_seed = self.dm_seed();
        let mut collector = Collector::default();
        let mut warnings: Vec<String> = Vec::new();
        let mut title: Option<String> = None;
        let mut total: Option<u64> = None;
        let mut page_no: u32 = 1;
        let mut fetched: u32 = 0;
        loop {
            if fetched >= self.options.max_pages {
                warnings.push(format!(
                    "分页超过上限 {} 页，已提前截断（用 ListOptions::max_pages 调整）",
                    self.options.max_pages
                ));
                break;
            }
            let page = match self.fetch_page(target, page_no, dm_seed).await {
                Ok(page) => page,
                // 第一页失败：原样上抛（保留 contract 三分类）。
                Err(error) if fetched == 0 => return Err(error),
                // 后续页失败：失败隔离——返回已得条目 + 警告（不吞错、不静默）。
                Err(error) => {
                    warnings.push(format!(
                        "{}第 {page_no} 页获取失败，已返回前 {} 条（错误原样保留：{error}）",
                        target.kind_name(),
                        collector.len()
                    ));
                    break;
                }
            };
            fetched += 1;
            if title.is_none() {
                title = page.title.clone();
            }
            if total.is_none() {
                total = page.total;
            }
            let page_size = page.page_size.unwrap_or_else(|| default_page_size(target));
            let empty = page.items.is_empty();
            collector.push_page(page.items);
            let more = match page.has_more {
                Some(more) => more,
                None => match page.total {
                    Some(total) if page_size > 0 => (page_no as u64) * (page_size as u64) < total,
                    Some(_) => false,
                    None => {
                        warnings.push(format!(
                            "{}第 {page_no} 页缺少 has_more/total，无法确认是否还有下一页，提前终止",
                            target.kind_name()
                        ));
                        false
                    }
                },
            };
            if !more {
                break;
            }
            if empty {
                warnings.push(format!(
                    "{}第 {page_no} 页为空但服务端标记还有下一页，提前终止（防死循环）",
                    target.kind_name()
                ));
                break;
            }
            page_no += 1;
            self.throttle().await;
        }
        Ok(finish_list(collector, title, total, warnings))
    }

    /// 稍后再看：全量单次（yt-dlp bilibili.py:1680-1685 同款）。
    async fn collect_toview(&self) -> Result<MediaList> {
        let page = self.api.toview_page().await?;
        let total = page.total;
        let mut collector = Collector::default();
        collector.push_page(page.items);
        let mut warnings: Vec<String> = Vec::new();
        if let Some(reported) = total {
            let fetched = collector.len() as u64;
            if fetched < reported {
                warnings.push(format!(
                    "稍后再看接口单次返回 {fetched}/{reported} 条（服务端单次上限），未取到的条目不在本次结果中"
                ));
            }
        }
        Ok(finish_list(
            collector,
            Some("稍后再看".to_owned()),
            total,
            warnings,
        ))
    }

    /// medialist：oid 游标（上页末条 id）+ has_more；不前进即止。
    async fn collect_medialist(&self, biz_id: u64) -> Result<MediaList> {
        let mut collector = Collector::default();
        let mut warnings: Vec<String> = Vec::new();
        let mut cursor: Option<u64> = None;
        let mut fetched: u32 = 0;
        loop {
            if fetched >= self.options.max_pages {
                warnings.push(format!(
                    "播放列表分页超过上限 {} 页，已提前截断",
                    self.options.max_pages
                ));
                break;
            }
            let page = match self.api.medialist_page(biz_id, cursor).await {
                Ok(page) => page,
                Err(error) if fetched == 0 => return Err(error),
                Err(error) => {
                    warnings.push(format!(
                        "播放列表第 {} 页获取失败，已返回前 {} 条（错误原样保留：{error}）",
                        fetched + 1,
                        collector.len()
                    ));
                    break;
                }
            };
            fetched += 1;
            let empty = page.items.is_empty();
            collector.push_page(page.items);
            let next = page.next_cursor;
            let more = page.has_more.unwrap_or(false);
            if !more {
                break;
            }
            match next {
                Some(next) if Some(next) == cursor => {
                    warnings.push(format!(
                        "播放列表第 {fetched} 页游标未前进（oid={next}），提前终止（防死循环）"
                    ));
                    break;
                }
                Some(next) => {
                    if empty {
                        warnings.push(format!(
                            "播放列表第 {fetched} 页为空但服务端标记还有下一页，提前终止（防死循环）"
                        ));
                        break;
                    }
                    cursor = Some(next);
                    self.throttle().await;
                }
                None => {
                    warnings.push(format!(
                        "播放列表第 {fetched} 页 has_more=true 但缺少游标 id，提前终止"
                    ));
                    break;
                }
            }
        }
        Ok(finish_list(collector, None, None, warnings))
    }
}

fn default_page_size(target: &ListTarget) -> u32 {
    match target {
        ListTarget::Fav { .. } => FAV_PS,
        ListTarget::Season { .. } => SEASON_PS,
        ListTarget::Series { .. } => SERIES_PS,
        ListTarget::Space { .. } => SPACE_PS,
        ListTarget::ToView => TOVIEW_PS,
        ListTarget::MediaList { .. } => MEDIALIST_PS,
    }
}

fn finish_list(
    collector: Collector,
    title: Option<String>,
    total: Option<u64>,
    mut warnings: Vec<String>,
) -> MediaList {
    if collector.duplicates > 0 {
        warnings.push(format!(
            "已按 bvid/aid 跨页去重 {} 条重复条目",
            collector.duplicates
        ));
    }
    MediaList {
        title,
        total,
        items: collector.items,
        warnings,
    }
}

/// 跨页去重收集器：bvid 优先，其次 aid。
#[derive(Default)]
struct Collector {
    items: Vec<ListItem>,
    seen_bvid: HashSet<String>,
    seen_aid: HashSet<u64>,
    duplicates: usize,
}

impl Collector {
    fn push_page(&mut self, items: Vec<ListItem>) {
        for item in items {
            self.push(item);
        }
    }

    fn push(&mut self, item: ListItem) {
        if let Some(bvid) = &item.bvid {
            if !self.seen_bvid.insert(bvid.clone()) {
                self.duplicates += 1;
                return;
            }
        }
        if let Some(aid) = item.aid {
            if !self.seen_aid.insert(aid) {
                self.duplicates += 1;
                return;
            }
        }
        self.items.push(item);
    }

    fn len(&self) -> usize {
        self.items.len()
    }
}

// ===========================================================================
// 单元测试（纯函数 + 夹具；零真实网络）
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ErrorKind;
    use serde_json::json;

    fn fixture(name: &str) -> Value {
        let text = match name {
            "list_fav_page1" => include_str!("../tests/fixtures/list_fav_page1.json"),
            "list_season_page" => include_str!("../tests/fixtures/list_season_page.json"),
            "list_series_page" => include_str!("../tests/fixtures/list_series_page.json"),
            "list_space_page" => include_str!("../tests/fixtures/list_space_page.json"),
            "list_toview" => include_str!("../tests/fixtures/list_toview.json"),
            "list_medialist_page1" => {
                include_str!("../tests/fixtures/list_medialist_page1.json")
            }
            "list_medialist_page2" => {
                include_str!("../tests/fixtures/list_medialist_page2.json")
            }
            other => panic!("unknown fixture {other}"),
        };
        serde_json::from_str(text).unwrap()
    }

    fn find<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
        params
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value.as_str())
    }

    // ---------- classify_list（表驱动） ----------

    #[test]
    fn classify_favorites_forms() {
        for url in [
            "https://space.bilibili.com/84912/favlist?fid=1103407912",
            "space.bilibili.com/84912/favlist?fid=1103407912&ftype=create",
            "https://www.bilibili.com/medialist/detail/ml1103407912",
            "fav1103407912",
        ] {
            assert_eq!(
                classify_list(url).unwrap(),
                ListTarget::Fav {
                    media_id: 1103407912
                },
                "url {url}"
            );
        }
    }

    #[test]
    fn classify_season_and_series_forms() {
        assert_eq!(
            classify_list("https://space.bilibili.com/2142762/lists/3662502?type=season").unwrap(),
            ListTarget::Season {
                mid: 2142762,
                season_id: 3662502
            }
        );
        // 缺省 type 按合集（yt-dlp 的互斥规则）。
        assert_eq!(
            classify_list("https://space.bilibili.com/2142762/lists/3662502").unwrap(),
            ListTarget::Season {
                mid: 2142762,
                season_id: 3662502
            }
        );
        assert_eq!(
            classify_list("https://space.bilibili.com/2142762/channel/collectiondetail?sid=57445")
                .unwrap(),
            ListTarget::Season {
                mid: 2142762,
                season_id: 57445
            }
        );
        assert_eq!(
            classify_list("https://space.bilibili.com/1958703906/lists/547718?type=series")
                .unwrap(),
            ListTarget::Series {
                mid: 1958703906,
                series_id: 547718
            }
        );
        assert_eq!(
            classify_list("https://space.bilibili.com/1958703906/channel/seriesdetail?sid=547718")
                .unwrap(),
            ListTarget::Series {
                mid: 1958703906,
                series_id: 547718
            }
        );
    }

    #[test]
    fn classify_space_forms_with_keyword() {
        for url in [
            "https://space.bilibili.com/3985676",
            "https://space.bilibili.com/3985676/video",
            "https://space.bilibili.com/3985676/upload/video",
            "space.bilibili.com/3985676/video",
        ] {
            assert_eq!(
                classify_list(url).unwrap(),
                ListTarget::Space {
                    mid: 3985676,
                    keyword: None
                },
                "url {url}"
            );
        }
        assert_eq!(
            classify_list("https://space.bilibili.com/3985676/video?keyword=%E5%8E%9F%E7%A5%9E")
                .unwrap(),
            ListTarget::Space {
                mid: 3985676,
                keyword: Some("原神".to_owned())
            }
        );
        assert_eq!(
            classify_list("https://space.bilibili.com/3985676/video?keyword=").unwrap(),
            ListTarget::Space {
                mid: 3985676,
                keyword: None
            }
        );
    }

    #[test]
    fn classify_watchlater_and_medialist_forms() {
        for url in [
            "https://www.bilibili.com/watchlater/#/list",
            "https://www.bilibili.com/watchlater",
            "https://www.bilibili.com/list/watchlater",
            "https://www.bilibili.com/medialist/play/watchlater",
        ] {
            assert_eq!(classify_list(url).unwrap(), ListTarget::ToView, "url {url}");
        }
        for url in [
            "https://www.bilibili.com/list/ml1103407912",
            "https://www.bilibili.com/medialist/play/ml1103407912",
            "ml1103407912",
        ] {
            assert_eq!(
                classify_list(url).unwrap(),
                ListTarget::MediaList { oid: 1103407912 },
                "url {url}"
            );
        }
    }

    #[test]
    fn share_text_list_url_extracts() {
        let share = "【收藏夹分享】 https://www.bilibili.com/list/ml123456?share_source=copy_web";
        assert_eq!(
            classify_list(share).unwrap(),
            ListTarget::MediaList { oid: 123456 }
        );
        // 空间分享文案同样容错。
        let space = "UP主空间 https://space.bilibili.com/670463432/video";
        assert!(matches!(
            classify_list(space).unwrap(),
            ListTarget::Space { .. }
        ));
    }

    #[test]
    fn classify_rejects_unrecognized_inputs() {
        for (input, needle) in [
            ("https://example.com/lists/1", "域名"),
            ("https://b23.tv/abc123", "短链"),
            ("https://www.bilibili.com/video/BV1xx411c7mD", "单内容"),
            ("https://space.bilibili.com/84912/favlist", "fid"),
            ("https://space.bilibili.com/84912/lists/", "列表 id"),
            (
                "https://space.bilibili.com/84912/channel/collectiondetail",
                "sid",
            ),
            // 播放页（非 ml）无法从 URL 判定 type/biz_id。
            (
                "https://www.bilibili.com/list/1958703906?sid=547718",
                "播放页",
            ),
            ("不是链接", "无法识别"),
            ("fav0", "无法识别"),
        ] {
            let error = classify_list(input).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Fatal, "input {input}");
            assert!(
                error.message.contains(needle),
                "input {input} message {} 应含 {needle}",
                error.message
            );
        }
    }

    // ---------- 参数构造 ----------

    #[test]
    fn param_builders_match_reference_projects() {
        let fav = fav_list_params(1103407912, 2);
        assert_eq!(find(&fav, "media_id"), Some("1103407912"));
        assert_eq!(find(&fav, "pn"), Some("2"));
        assert_eq!(find(&fav, "ps"), Some("40"));
        assert_eq!(find(&fav, "order"), Some("mtime"));
        assert_eq!(find(&fav, "platform"), Some("web"));
        assert_eq!(find(&fav, "web_location"), Some(WEB_LOCATION_SPACE));

        let season = season_archives_params(2142762, 3662502, 3);
        assert_eq!(find(&season, "mid"), Some("2142762"));
        assert_eq!(find(&season, "season_id"), Some("3662502"));
        assert_eq!(find(&season, "page_num"), Some("3"));
        assert_eq!(find(&season, "page_size"), Some("30"));

        let series = series_archives_params(1958703906, 547718, 2);
        assert_eq!(find(&series, "mid"), Some("1958703906"));
        assert_eq!(find(&series, "series_id"), Some("547718"));
        assert_eq!(find(&series, "ps"), Some("30"));
        assert_eq!(find(&series, "pn"), Some("2"));
        assert_eq!(find(&series, "only_normal"), Some("true"));

        let toview = toview_params();
        assert_eq!(find(&toview, "viewed"), Some("0"));
        assert_eq!(find(&toview, "need_split"), Some("true"));
        assert_eq!(find(&toview, "web_location"), Some(WEB_LOCATION_TOVIEW));

        let medialist = medialist_params(1103407912, None);
        assert_eq!(find(&medialist, "type"), Some("3"));
        assert_eq!(find(&medialist, "biz_id"), Some("1103407912"));
        assert_eq!(find(&medialist, "ps"), Some("20"));
        assert!(find(&medialist, "oid").is_none(), "首页不带游标");
        let next = medialist_params(1103407912, Some(170002));
        assert_eq!(find(&next, "oid"), Some("170002"));
    }

    #[test]
    fn space_params_carry_dm_img_four_pieces() {
        let params = space_arc_search_params(2142762, Some("黑神话"), 2, 42);
        assert_eq!(find(&params, "mid"), Some("2142762"));
        assert_eq!(find(&params, "keyword"), Some("黑神话"));
        assert_eq!(find(&params, "pn"), Some("2"));
        assert_eq!(find(&params, "ps"), Some("40"));
        assert_eq!(find(&params, "order"), Some("pubdate"));
        assert_eq!(find(&params, "order_avoided"), Some("true"));
        assert_eq!(find(&params, "platform"), Some("web"));
        assert_eq!(find(&params, "web_location"), Some(WEB_LOCATION_SPACE));
        for key in [
            "dm_img_list",
            "dm_img_str",
            "dm_cover_img_str",
            "dm_img_inter",
        ] {
            assert!(find(&params, key).is_some(), "missing {key}");
        }
        // dm_img 随 seed 可复算（与 params::dm_img_params 同一实现）。
        assert_eq!(
            space_arc_search_params(1, None, 1, 7),
            space_arc_search_params(1, None, 1, 7)
        );
        assert_ne!(
            space_arc_search_params(1, None, 1, 7),
            space_arc_search_params(1, None, 1, 8)
        );
    }

    // ---------- 收藏夹解析 ----------

    #[test]
    fn parse_fav_page_shapes_and_kinds() {
        let page = parse_fav_page(&fixture("list_fav_page1")).unwrap();
        assert_eq!(page.title.as_deref(), Some("我的收藏夹"));
        assert_eq!(page.total, Some(3));
        assert_eq!(page.has_more, Some(true));
        assert_eq!(page.items.len(), 3);

        let video = &page.items[0];
        assert_eq!(video.kind, ListItemKind::Video);
        assert_eq!(video.bvid.as_deref(), Some("BV1xx411c7mD"));
        assert_eq!(video.aid, Some(170001));
        assert_eq!(video.title, "收藏的视频");
        assert_eq!(video.owner, "视频UP");
        assert_eq!(video.duration, Some(100));
        assert_eq!(video.pubdate, Some(1690000000));
        assert!(video.unsupported_reason.is_none());

        // 多P 条目仍是可下载投稿（page>1 只是提示）。
        assert_eq!(page.items[1].kind, ListItemKind::Video);

        // 番剧条目：资料给出 ogv.ep_id/season_id -> Bangumi（不是 Unsupported）。
        let bangumi = &page.items[2];
        assert_eq!(bangumi.kind, ListItemKind::Bangumi);
        assert_eq!(bangumi.ep_id, Some(1113720));
        assert_eq!(bangumi.season_id, Some(48831));
        assert!(bangumi.bvid.is_none());
        assert_eq!(bangumi.owner, "番剧UP");
        assert_eq!(bangumi.title, "某番剧 - 第一季");
    }

    #[test]
    fn parse_fav_bangumi_without_ids_is_unsupported() {
        let raw = json!({
            "code": 0,
            "data": {
                "info": {"title": "t", "media_count": 1},
                "medias": [
                    {"id": 11, "title": "无身份番剧", "duration": 60,
                     "ogv": {"title": "某番剧", "intro": "第一季", "type_name": "番剧"}},
                    {"id": 0, "title": "失效条目", "duration": 0}
                ],
                "has_more": false
            }
        });
        let page = parse_fav_page(&raw).unwrap();
        assert_eq!(page.items[0].kind, ListItemKind::Unsupported);
        let reason = page.items[0].unsupported_reason.as_deref().unwrap();
        assert!(reason.contains("ep_id/season_id"), "reason={reason}");
        assert_eq!(page.items[1].kind, ListItemKind::Unsupported);
        assert!(page.items[1]
            .unsupported_reason
            .as_deref()
            .unwrap()
            .contains("bvid/aid"));
        assert_eq!(
            page.items.iter().filter(|item| item.is_supported()).count(),
            0
        );
    }

    #[test]
    fn parse_fav_empty_medias_ok() {
        let raw = json!({
            "code": 0,
            "data": {"info": {"title": "空收藏夹", "media_count": 0}, "medias": null, "has_more": false}
        });
        let page = parse_fav_page(&raw).unwrap();
        assert!(page.items.is_empty());
        assert_eq!(page.total, Some(0));
        assert_eq!(page.has_more, Some(false));
    }

    #[test]
    fn parse_business_error_maps_three_kinds() {
        // 需要登录（稍后再看/收藏夹私有）-> ReResolve。
        let error = parse_toview_page(&json!({"code": -101, "message": "账号未登录"})).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ReResolve);
        assert_eq!(error.code, -101);
        // 不存在 -> Fatal。
        let error = parse_fav_page(&json!({"code": -404, "message": "啥都木有"})).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Fatal);
        // 风控族 -> ReResolve。
        let error =
            parse_season_page(&json!({"code": -352, "message": "风控校验失败"})).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ReResolve);
        // code=0 但带 v_voucher 的隐性风控 -> ReResolve。
        let error = parse_space_page(&json!({"code": 0, "data": {"v_voucher": "v1"}})).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ReResolve);
    }

    #[test]
    fn parse_malformed_body_is_retry_block() {
        for (name, raw) in [
            ("fav", json!({"code": 0, "data": {"weird": 1}})),
            ("season", json!({"code": 0, "data": null})),
            ("series", json!({"code": 0, "data": {"unknown": 1}})),
            ("space", json!({"code": 0, "data": {"page": {"count": 0}}})),
            ("toview", json!({"code": 0, "data": {"unexpected": 1}})),
            ("medialist", json!({"code": 0, "data": {"unexpected": 1}})),
        ] {
            let error = match name {
                "fav" => parse_fav_page(&raw),
                "season" => parse_season_page(&raw),
                "series" => parse_series_page(&raw),
                "space" => parse_space_page(&raw),
                "toview" => parse_toview_page(&raw),
                _ => parse_medialist_page(&raw),
            }
            .unwrap_err();
            assert_eq!(error.kind, ErrorKind::RetryBlock, "name {name}");
        }
    }

    // ---------- 合集/系列解析 ----------

    #[test]
    fn parse_season_page_shapes() {
        let page = parse_season_page(&fixture("list_season_page")).unwrap();
        assert_eq!(page.title.as_deref(), Some("合集·黑神话悟空流程解说"));
        assert_eq!(page.total, Some(2));
        assert_eq!(page.page_size, Some(30));
        assert_eq!(page.has_more, None);
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].kind, ListItemKind::Video);
        assert_eq!(page.items[0].bvid.as_deref(), Some("BV1ss411c7mG"));
        assert_eq!(page.items[0].duration, Some(1800));
        assert_eq!(page.items[0].pubdate, Some(1690000000));
        // 合集 archives 条目不带 UP 名：owner 为空，不额外补请求。
        assert_eq!(page.items[0].owner, "");
    }

    #[test]
    fn parse_series_page_shapes() {
        let page = parse_series_page(&fixture("list_series_page")).unwrap();
        assert_eq!(page.total, Some(2));
        assert_eq!(page.page_size, Some(30));
        assert!(page.title.is_none());
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[1].bvid.as_deref(), Some("BV1vv411c7mK"));
        assert_eq!(page.items[1].duration, Some(7200));
    }

    // ---------- 空间解析 ----------

    #[test]
    fn parse_space_page_shapes_and_hidden_collection() {
        let page = parse_space_page(&fixture("list_space_page")).unwrap();
        assert_eq!(page.total, Some(2));
        assert_eq!(page.page_size, Some(40));
        assert_eq!(page.items.len(), 2);

        let video = &page.items[0];
        assert_eq!(video.kind, ListItemKind::Video);
        assert_eq!(video.bvid.as_deref(), Some("BV1ww411c7mL"));
        assert_eq!(video.owner, "老戴在此");
        // length "03:21" -> 201 秒。
        assert_eq!(video.duration, Some(201));
        assert_eq!(video.pubdate, Some(1690000000));

        // meta.attribute=156 的隐藏合集占位：Unsupported + 明确原因。
        let hidden = &page.items[1];
        assert_eq!(hidden.kind, ListItemKind::Unsupported);
        assert_eq!(hidden.season_id, Some(3662502));
        assert!(hidden
            .unsupported_reason
            .as_deref()
            .unwrap()
            .contains("隐藏合集"));
    }

    // ---------- 稍后再看解析 ----------

    #[test]
    fn parse_toview_shapes() {
        let page = parse_toview_page(&fixture("list_toview")).unwrap();
        assert_eq!(page.title.as_deref(), Some("稍后再看"));
        assert_eq!(page.total, Some(2));
        assert_eq!(page.has_more, Some(false));
        assert_eq!(page.items.len(), 2);

        let video = &page.items[0];
        assert_eq!(video.kind, ListItemKind::Video);
        assert_eq!(video.owner, "视频UP");
        assert_eq!(video.duration, Some(300));
        assert_eq!(video.pubdate, Some(1690000000));

        let bangumi = &page.items[1];
        assert_eq!(bangumi.kind, ListItemKind::Bangumi);
        assert_eq!(bangumi.ep_id, Some(1113720));
        assert_eq!(bangumi.season_id, Some(48831));
        assert!(bangumi.title.contains("番剧"));
    }

    #[test]
    fn parse_toview_null_list_is_empty() {
        let raw = json!({"code": 0, "data": {"count": 0, "list": null}});
        let page = parse_toview_page(&raw).unwrap();
        assert!(page.items.is_empty());
        assert_eq!(page.total, Some(0));
    }

    // ---------- medialist 解析 ----------

    #[test]
    fn parse_medialist_cursor_and_bv_id() {
        let page = parse_medialist_page(&fixture("list_medialist_page1")).unwrap();
        assert_eq!(page.has_more, Some(true));
        assert_eq!(page.next_cursor, Some(170002));
        assert_eq!(page.items.len(), 2);
        // 字段名是 bv_id（B站历史拼写），要归一成 bvid。
        assert_eq!(page.items[0].bvid.as_deref(), Some("BV1bb411c7mN"));
        assert_eq!(page.items[0].aid, Some(170001));
        assert_eq!(page.items[0].owner, "视频UP");
        assert_eq!(page.items[0].kind, ListItemKind::Video);

        let last = parse_medialist_page(&fixture("list_medialist_page2")).unwrap();
        assert_eq!(last.has_more, Some(false));
        assert_eq!(last.next_cursor, Some(170003));
        assert_eq!(last.items.len(), 1);
    }

    // ---------- 小工具 ----------

    #[test]
    fn parse_clock_vectors() {
        assert_eq!(parse_clock("03:21"), Some(201));
        assert_eq!(parse_clock("1:02:03"), Some(3723));
        assert_eq!(parse_clock("59"), Some(59));
        assert_eq!(parse_clock(""), None);
        assert_eq!(parse_clock("1:2:3:4"), None);
        assert_eq!(parse_clock("ab:cd"), None);
    }

    #[test]
    fn target_kind_names() {
        assert_eq!(ListTarget::Fav { media_id: 1 }.kind_name(), "收藏夹");
        assert_eq!(ListTarget::ToView.kind_name(), "稍后再看");
        assert_eq!(ListTarget::MediaList { oid: 1 }.kind_name(), "播放列表");
        assert_eq!(ListItemKind::Video.name(), "投稿视频");
        assert_eq!(ListItemKind::Unsupported.name(), "不支持");
    }

    #[test]
    fn options_defaults_and_no_throttle() {
        let options = ListOptions::default();
        assert_eq!(options.page_interval, Duration::from_secs(2));
        assert_eq!(options.max_pages, DEFAULT_MAX_PAGES);
        let no_throttle = ListOptions::no_throttle();
        assert!(no_throttle.page_interval.is_zero());
    }

    #[tokio::test]
    async fn thread_sleeper_completes_without_runtime_timer() {
        // resolver 生产依赖没有 tokio time；线程计时器必须能被任意执行器驱动。
        ThreadSleeper.sleep(Duration::from_millis(5)).await;
        NoopSleeper.sleep(Duration::from_secs(3600)).await;
    }
}
