//! # resolver —— bilidd 解析层：链接 -> 任务身份 + 文件规格
//!
//! 职责（设计草案 §3 resolver / M1 双通道）：
//! 1. 链接分类（纯函数）：BV/av/b23.tv 短链/ep 番剧单集/ss 整季/md 影评号/带 p 参数；
//!    短链展开走 HEAD 取 Location（不跟随重定向）。
//! 2. 元数据解析：投稿 wbi/view（D2 默认签名）；番剧 pgc/view/web/season（result 信封）；
//!    md -> /pgc/review/user 取 season_id。**三种信封变体防御性剥壳**
//!    （result / raw.data / data.result 嵌套，借 yt-dlp bilibili.py:1007-1020 思路，
//!    Unlicense）。
//! 3. 取流：投稿 /x/player/wbi/playurl（fnval=4048，WBI 签名，dm_img四件套默认携带）；
//!    番剧 /pgc/player/web/playurl（fnval=143312，不签名，Referer 必须）
//!    或 v2 端点（fnval=12240，yt-dlp 路线）——两路线可配，默认旧版。
//! 4. 会员感知选流 -> TaskIdentity + FileSpec：qn/codecid 优先级可配
//!    （StreamPreference 默认 codec_order=[13,12,7]）；flac/dolby 节点存在但 audio
//!    为空必须跳过（M0 实测常见）；HDR(125)/杜比视界(126) 仅 HEVC；
//!    support_formats 声明表不可信，以 dash 实际流为准；
//!    音频优先 flac(30251) > dolby(30250) > 常规 id 降序。
//! 5. DRM 守卫：is_drm=true -> contract::Error::fatal 拒绝（合规决策，不绕过）。
//! 6. 错误码映射：-352/-412/401/403 -> ReResolve，-404 -> Fatal，其余按 contract。
//!
//! ## 纪律
//!
//! - 核心逻辑纯函数化、离线可测试（学 protocol 范式）：link/envelope/errors/
//!   params/parse/select 零 IO；IO 留在 api/resolve 边缘，经 BiliApi trait 注入，
//!   **单元测试不向B站发任何真实网络请求**（脚本化响应 + 固定熵种子）。
//! - D1：输出稳定任务身份（TaskIdentity 不含 URL）；URL 只出现在易变的 FileSpec，
//!   deadline 从 URL query 提取，size 留给下载时探测。
//! - D2 签名显式表：wbi 系（view/投稿 playurl）走 net 签名门禁；pgc/nav/review 系
//!   显式不签（net 门禁只看 host，pgc 同在 api.bilibili.com，必须绕开）。
//! - 许可证：stanzhai-bilidown 为 GPL-3.0，**只借设计不抄代码**；
//!   yt-dlp 为 Unlicense 公有领域，可借鉴复用（信封剥壳/双路线设计）。
//!
//! ## 模块地图
//!
//! - link / envelope / errors / params / parse / select：纯函数核心；
//! - api：BiliApi 注入接缝 + HttpApi（net::HttpClient 生产实现）；
//! - resolve：Resolver 编排（分类 -> 展开 -> 元数据 -> 取流 -> 守卫 -> 选流 -> 身份）。

pub mod api;
pub mod envelope;
pub mod errors;
pub mod link;
pub mod list;
pub mod params;
pub mod parse;
pub mod resolve;
pub mod select;

pub use api::{BiliApi, BoxFuture, HttpApi};
pub use envelope::{peel, playinfo_body, Peeled};
pub use errors::{map_api_code, voucher_error};
pub use link::{classify, LinkTarget};
pub use list::{
    classify_list, media_list_from_season, media_list_from_view, ListApi, ListItem, ListItemKind,
    ListOptions, ListPage, ListResolver, ListTarget, MediaList, NoopSleeper, Sleeper,
    ThreadSleeper,
};
pub use params::PgcRoute;
pub use parse::{
    reject_drm, Dash, DashStream, DolbyNode, Durl, Episode, FlacNode, Owner, PageInfo, PlayurlInfo,
    SeasonInfo, SeasonSection, SupportFormat, ViewInfo,
};
pub use resolve::{MediaSummary, ResolveOptions, Resolver};
pub use select::{select_audio, select_streams, select_video, SelectedStreams};
