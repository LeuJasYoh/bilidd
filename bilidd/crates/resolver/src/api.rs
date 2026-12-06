//! B站 API 注入接缝：BiliApi trait（供 resolve 依赖）+ HttpApi（net 生产实现）。
//!
//! 为什么要这一层：resolver 的核心是"链接 -> 身份 -> 选流"的编排，若直接绑死
//! reqwest，单元测试就只能打真实B站（违反"不发真实请求"的纪律）。trait 隔离后：
//! - 生产：HttpApi 用 net::HttpClient（共享连接池/cookie jar/WBI 签名门禁）+
//!   net::WbiSigner（会话级密钥单飞懒加载）；
//! - 测试：resolve 集成测试用脚本化 StubApi，零网络、确定性。
//!
//! ## 签名策略（D2 显式表，见 params 模块文档）
//!
//! - wbi 系（view / 投稿 playurl）：走 HttpClient 的 host 门禁签名器，请求前
//!   ensure_keys 预热（失败 fail-open：unsigned 照发，M0 结论当前不强制校验）；
//! - pgc 系（season / pgc playurl / review）：**显式不签名**。它们同样落在
//!   api.bilibili.com，会被 net 的 host 门禁误签，因此统一走 net 的
//!   HttpClient::get_with_meta + GetMetaOptions::unsigned()（显式不签选项），
//!   仍然经过限速令牌桶 + 四信号熔断门禁（不再用 inner() 裸请求绕门禁）。
//!   番剧取流的 Referer 覆盖由同一个入口的 with_referer 表达。
//!
//! ## 短链展开
//!
//! b23.tv 必须 HEAD 取 Location 且**不跟随重定向**；net::HttpClient 固定
//! redirect(limited(10))，但另有一个共享同 jar/UA/代理配置的 no-redirect 客户端，
//! 经 [`HttpClient::head_location`] 暴露。短链展开统一走它，**不再自建 reqwest
//! 客户端**——否则 --proxy 对短链不生效（默认直连时反而会走环境代理），代理语义
//! 被绕过（CLI 收尾 E2E 审阅发现）。

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use contract::{Error, Result};
use net::{GetMetaOptions, HttpClient, WbiSigner};
use serde_json::Value;

use crate::list::{self, ListApi, ListPage};
use crate::params::{self, PgcRoute};
use crate::parse::{self, PlayurlInfo, SeasonInfo, ViewInfo};

/// 可 Send 的装箱 future（trait 异步方法的公共返回类型）。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// resolver 依赖的B站只读 API 集合（全部离线可桩）。
pub trait BiliApi: Send + Sync {
    /// 短链展开：HEAD 取 Location，不跟随重定向；返回绝对 URL。
    fn expand_short(&self, url: String) -> BoxFuture<'_, Result<String>>;
    /// 投稿元数据（wbi/view，data 信封）。
    fn view(&self, bvid: Option<String>, aid: Option<u64>) -> BoxFuture<'_, Result<ViewInfo>>;
    /// 番剧季信息（pgc/view/web/season，result 信封；ep_id 或 season_id 二选一）。
    fn season(
        &self,
        ep_id: Option<u64>,
        season_id: Option<u64>,
    ) -> BoxFuture<'_, Result<SeasonInfo>>;
    /// 影评号 md -> season_id（pgc/review/user，result 信封）。
    fn media_season(&self, media_id: u64) -> BoxFuture<'_, Result<u64>>;
    /// 投稿取流（wbi/playurl，fnval=4048，WBI 签名 + dm_img 四件套）。
    fn playurl_video(
        &self,
        bvid: Option<String>,
        aid: Option<u64>,
        cid: u64,
        dm_seed: u64,
    ) -> BoxFuture<'_, Result<PlayurlInfo>>;
    /// 番剧取流（pgc playurl，不签名、Referer 必须；旧版/v2 双路线）。
    fn playurl_pgc(
        &self,
        ep_id: u64,
        cid: u64,
        bvid: Option<String>,
        route: PgcRoute,
    ) -> BoxFuture<'_, Result<PlayurlInfo>>;
}

/// 生产实现：net 共享客户端 + 可选 WBI 签名器。
pub struct HttpApi {
    client: HttpClient,
    signer: Option<Arc<WbiSigner>>,
}

impl HttpApi {
    /// 组装：client 决定 cookie/UA/代理；signer 决定 wbi 系能否签名
    /// （None = 匿名裸调，M0 实测当前可用，防收紧时可注入）。
    pub fn new(client: HttpClient, signer: Option<Arc<WbiSigner>>) -> Self {
        Self { client, signer }
    }

    /// 底层客户端（engine 复用同一 cookie jar 时取用）。
    pub fn client(&self) -> &HttpClient {
        &self.client
    }

    /// 签名前预热 WBI 密钥；失败 fail-open（unsigned 照发，服务端自己报错）。
    async fn ensure_signed(&self) {
        if let Some(signer) = &self.signer {
            let _ = signer.ensure_keys(&self.client).await;
        }
    }
}

/// 显式不签名 GET -> JSON（pgc/review 系专用，**不**绕 net 门禁）。
///
/// net 的签名门禁只看 host，pgc 与 wbi 同落在 api.bilibili.com——"不签"必须由
/// 调用方显式选择：这里用 GetMetaOptions::unsigned() 表达 D2 的"不签"，
/// 但仍经 net 的限速令牌桶 + 四信号熔断/风控记账（不再用 inner() 裸发）。
/// referer 显式覆盖时使用（番剧取流 M0 实测 Referer 必须）；None 时沿用
/// HttpClient 构造期默认 Referer。非 2xx 分类由 net 的同一入口委托
/// classify::status_error（与旧 check_status 语义一致），JSON 解析留在本层。
async fn get_unsigned_json(
    client: &HttpClient,
    url: &str,
    params: &[(String, String)],
    referer: Option<&str>,
) -> Result<Value> {
    let mut options = GetMetaOptions::unsigned();
    if let Some(referer) = referer {
        options = options.with_referer(referer);
    }
    let meta = client.get_with_meta(url, params, options).await?;
    serde_json::from_str(&meta.body)
        .map_err(|e| Error::retry_block(0, format!("JSON 解码失败（{url}）: {e}")))
}

/// 短链 Location -> 绝对 URL（纯函数，测试可离线覆盖）。
fn resolve_location(base: &str, location: &str) -> Option<String> {
    let base = reqwest::Url::parse(base).ok()?;
    let joined = base.join(location).ok()?;
    Some(joined.to_string())
}

impl BiliApi for HttpApi {
    fn expand_short(&self, url: String) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move {
            // 共享 HttpClient 的 no-redirect 客户端：与主客户端同一 UA/jar/代理配置，
            // 保证 --proxy 对 b23.tv 展开同样生效（勿再自建 reqwest 客户端）。
            let location = self.client.head_location(&url).await?;
            let Some(location) = location else {
                return Err(Error::fatal(
                    0,
                    format!("短链未重定向：{url}（可能已失效）"),
                ));
            };
            resolve_location(&url, &location).ok_or_else(|| {
                Error::retry_block(0, format!("短链 Location 无法解析：{location}（{url}）"))
            })
        })
    }

    fn view(&self, bvid: Option<String>, aid: Option<u64>) -> BoxFuture<'_, Result<ViewInfo>> {
        Box::pin(async move {
            self.ensure_signed().await;
            let params = params::view_params(bvid.as_deref(), aid);
            let raw: Value = self.client.get_json(params::VIEW_API, &params).await?;
            parse::parse_view(&raw)
        })
    }

    fn season(
        &self,
        ep_id: Option<u64>,
        season_id: Option<u64>,
    ) -> BoxFuture<'_, Result<SeasonInfo>> {
        Box::pin(async move {
            let params = params::season_params(ep_id, season_id);
            let raw = get_unsigned_json(&self.client, params::SEASON_API, &params, None).await?;
            parse::parse_season(&raw)
        })
    }

    fn media_season(&self, media_id: u64) -> BoxFuture<'_, Result<u64>> {
        Box::pin(async move {
            let params = params::review_params(media_id);
            let raw =
                get_unsigned_json(&self.client, params::REVIEW_USER_API, &params, None).await?;
            parse::parse_review_season(&raw)
        })
    }

    fn playurl_video(
        &self,
        bvid: Option<String>,
        aid: Option<u64>,
        cid: u64,
        dm_seed: u64,
    ) -> BoxFuture<'_, Result<PlayurlInfo>> {
        Box::pin(async move {
            self.ensure_signed().await;
            let params = params::video_playurl_params(bvid.as_deref(), aid, cid, dm_seed);
            let raw: Value = self
                .client
                .get_json(params::VIDEO_PLAYURL_API, &params)
                .await?;
            parse::parse_playurl(&raw)
        })
    }

    fn playurl_pgc(
        &self,
        ep_id: u64,
        cid: u64,
        bvid: Option<String>,
        route: PgcRoute,
    ) -> BoxFuture<'_, Result<PlayurlInfo>> {
        Box::pin(async move {
            // 不签名（D2）：GetMetaOptions::unsigned()；Referer 强制番剧页（M0 实测必须）。
            let params = params::pgc_playurl_params(ep_id, Some(cid), bvid.as_deref(), route);
            let referer = params::pgc_referer(ep_id);
            let raw = get_unsigned_json(&self.client, route.url(), &params, Some(&referer)).await?;
            parse::parse_playurl(&raw)
        })
    }
}

/// 列表能力（M3-1）：HttpApi 的 ListApi 实现。
///
/// 签名策略见 list 模块文档：空间投稿走 net 的 host 门禁（WBI + dm_img 四件套）；
/// 其余五个端点用 get_unsigned_json（GetMetaOptions::unsigned 显式不签，仍经限速
/// 令牌桶 + 四信号熔断记账），**不再用 inner() 裸发**。错误分类复用同一门禁入口。
impl ListApi for HttpApi {
    fn fav_page(&self, media_id: u64, pn: u32) -> BoxFuture<'_, Result<ListPage>> {
        Box::pin(async move {
            let params = list::fav_list_params(media_id, pn);
            let raw =
                get_unsigned_json(&self.client, list::FAV_RESOURCE_LIST_API, &params, None).await?;
            list::parse_fav_page(&raw)
        })
    }

    fn season_page(
        &self,
        mid: u64,
        season_id: u64,
        page_num: u32,
    ) -> BoxFuture<'_, Result<ListPage>> {
        Box::pin(async move {
            let params = list::season_archives_params(mid, season_id, page_num);
            let raw =
                get_unsigned_json(&self.client, list::SEASONS_ARCHIVES_API, &params, None).await?;
            list::parse_season_page(&raw)
        })
    }

    fn series_page(&self, mid: u64, series_id: u64, pn: u32) -> BoxFuture<'_, Result<ListPage>> {
        Box::pin(async move {
            let params = list::series_archives_params(mid, series_id, pn);
            let raw =
                get_unsigned_json(&self.client, list::SERIES_ARCHIVES_API, &params, None).await?;
            list::parse_series_page(&raw)
        })
    }

    fn space_page(
        &self,
        mid: u64,
        keyword: Option<String>,
        pn: u32,
        dm_seed: u64,
    ) -> BoxFuture<'_, Result<ListPage>> {
        Box::pin(async move {
            // WBI 系：先预热密钥（失败 fail-open，unsigned 照发，M0 结论当前不强制）。
            self.ensure_signed().await;
            let params = list::space_arc_search_params(mid, keyword.as_deref(), pn, dm_seed);
            // 走签名门禁（host 命中 api.bilibili.com 时追加 wts/w_rid）。
            let raw: Value = self
                .client
                .get_json(list::SPACE_ARC_SEARCH_API, &params)
                .await?;
            list::parse_space_page(&raw)
        })
    }

    fn toview_page(&self) -> BoxFuture<'_, Result<ListPage>> {
        Box::pin(async move {
            let params = list::toview_params();
            let raw = get_unsigned_json(&self.client, list::TOVIEW_API, &params, None).await?;
            list::parse_toview_page(&raw)
        })
    }

    fn medialist_page(&self, biz_id: u64, cursor: Option<u64>) -> BoxFuture<'_, Result<ListPage>> {
        Box::pin(async move {
            let params = list::medialist_params(biz_id, cursor);
            let raw = get_unsigned_json(&self.client, list::MEDIALIST_RESOURCE_API, &params, None)
                .await?;
            list::parse_medialist_page(&raw)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use net::{ClientOptions, HttpClient};

    #[test]
    fn resolve_location_absolute_and_relative() {
        assert_eq!(
            resolve_location(
                "https://b23.tv/abc",
                "https://www.bilibili.com/video/BV1xx411c7mD"
            ),
            Some("https://www.bilibili.com/video/BV1xx411c7mD".to_owned())
        );
        // 协议相对 Location。
        assert_eq!(
            resolve_location(
                "https://b23.tv/abc",
                "//www.bilibili.com/video/BV1xx411c7mD"
            ),
            Some("https://www.bilibili.com/video/BV1xx411c7mD".to_owned())
        );
        // 相对路径。
        assert_eq!(
            resolve_location("https://www.bilibili.com/a/b", "/video/BV1xx411c7mD"),
            Some("https://www.bilibili.com/video/BV1xx411c7mD".to_owned())
        );
        assert_eq!(resolve_location("::bad::", "/x"), None);
    }

    #[test]
    fn http_api_constructs_without_network() {
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let api = HttpApi::new(client, None);
        // 只构造，不发请求。
        assert!(api.client().cookie_snapshot().is_empty());
    }

    #[test]
    fn http_api_implements_list_api() {
        fn assert_list_api<T: ListApi + Send + Sync>(_: &T) {}
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let api = HttpApi::new(client, None);
        assert_list_api(&api);
    }

    #[test]
    fn http_api_is_object_safe_and_send_sync() {
        fn assert_api<T: BiliApi + Send + Sync>(_: &T) {}
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let api = HttpApi::new(client, None);
        assert_api(&api);
    }

    #[test]
    fn endpoints_are_the_expected_hosts() {
        // 契约：wbi 系在 api.bilibili.com（被签名门禁覆盖）；pgc 系同 host 但显式不签。
        assert!(params::VIEW_API.starts_with("https://api.bilibili.com/"));
        assert!(params::VIDEO_PLAYURL_API.contains("/x/player/wbi/playurl"));
        assert!(PgcRoute::Legacy.url().contains("/pgc/player/web/playurl"));
        assert!(PgcRoute::V2.url().contains("/pgc/player/web/v2/playurl"));
        assert!(params::SEASON_API.contains("/pgc/view/web/season"));
        assert!(params::REVIEW_USER_API.contains("/pgc/review/user"));
    }
}
