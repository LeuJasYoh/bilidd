//! 列表解析离线集成测试：脚本化 ListApi 桩 + 记录型 sleeper，零真实网络。
//!
//! 覆盖：六类端点的分页循环与终止（has_more / total / 游标）、失败隔离
//! （首页错误上抛、后续页降级为 warning）、跨页去重、节流注入（默认 2s 可置 0）、
//! 不支持条目保留、classify 错误不触网、以及空间端点的 WBI 签名 + dm_img 参数存在性
//! （用 net 的请求构造器离线断言，不发送请求）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use contract::{Error, ErrorKind};
use resolver::list::{self, ListApi, ListItemKind, ListOptions, ListPage, ListResolver, Sleeper};
use resolver::BoxFuture;
use serde_json::{json, Value};

const FAV_PAGE1: &str = include_str!("fixtures/list_fav_page1.json");
const FAV_PAGE2: &str = include_str!("fixtures/list_fav_page2.json");
const TOVIEW: &str = include_str!("fixtures/list_toview.json");
const MEDIALIST_PAGE1: &str = include_str!("fixtures/list_medialist_page1.json");
const MEDIALIST_PAGE2: &str = include_str!("fixtures/list_medialist_page2.json");

fn value(text: &str) -> Value {
    serde_json::from_str(text).expect("fixture JSON")
}

/// 记录型 sleeper：断言编排层注入的页间间隔（不真的睡）。
struct RecordingSleeper {
    durations: Mutex<Vec<Duration>>,
}

impl RecordingSleeper {
    fn new() -> Self {
        Self {
            durations: Mutex::new(Vec::new()),
        }
    }

    fn durations(&self) -> Vec<Duration> {
        self.durations.lock().unwrap().clone()
    }
}

impl Sleeper for RecordingSleeper {
    fn sleep<'a>(&'a self, duration: Duration) -> BoxFuture<'a, ()> {
        self.durations.lock().unwrap().push(duration);
        Box::pin(async {})
    }
}

type Parser = fn(&Value) -> contract::Result<ListPage>;

/// 一个端点的脚本：页号/游标 -> 原始响应 JSON 或脚本化错误。
#[derive(Default)]
struct Script {
    pages: HashMap<u32, Value>,
    failures: HashMap<u32, Error>,
}

impl Script {
    fn new() -> Self {
        Self::default()
    }

    fn page(mut self, key: u32, text: &str) -> Self {
        self.pages.insert(key, value(text));
        self
    }

    fn page_json(mut self, key: u32, raw: Value) -> Self {
        self.pages.insert(key, raw);
        self
    }

    fn fail(mut self, key: u32, error: Error) -> Self {
        self.failures.insert(key, error);
        self
    }

    fn response(&self, key: u32, parse: Parser, call: &str) -> contract::Result<ListPage> {
        if let Some(error) = self.failures.get(&key) {
            return Err(error.clone());
        }
        match self.pages.get(&key) {
            Some(raw) => parse(raw),
            None => Err(Error::fatal(0, format!("stub 未脚本化：{call}"))),
        }
    }
}

/// 脚本化 ListApi 桩：记录调用参数，按脚本返回响应（用生产纯解析函数解析）。
#[derive(Default)]
struct StubListApi {
    fav: Script,
    season: Script,
    series: Script,
    space: Script,
    toview: Script,
    medialist: Script,
    calls: Mutex<Vec<String>>,
}

impl StubListApi {
    fn new() -> Self {
        Self::default()
    }

    fn with_fav(mut self, script: Script) -> Self {
        self.fav = script;
        self
    }

    fn with_season(mut self, script: Script) -> Self {
        self.season = script;
        self
    }

    fn with_series(mut self, script: Script) -> Self {
        self.series = script;
        self
    }

    fn with_space(mut self, script: Script) -> Self {
        self.space = script;
        self
    }

    fn with_toview(mut self, script: Script) -> Self {
        self.toview = script;
        self
    }

    fn with_medialist(mut self, script: Script) -> Self {
        self.medialist = script;
        self
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, call: String) -> String {
        self.calls.lock().unwrap().push(call.clone());
        call
    }
}

impl ListApi for StubListApi {
    fn fav_page(&self, media_id: u64, pn: u32) -> BoxFuture<'_, contract::Result<ListPage>> {
        let call = self.record(format!("fav:{media_id}:{pn}"));
        let result = self.fav.response(pn, list::parse_fav_page, &call);
        Box::pin(async move { result })
    }

    fn season_page(
        &self,
        mid: u64,
        season_id: u64,
        page_num: u32,
    ) -> BoxFuture<'_, contract::Result<ListPage>> {
        let call = self.record(format!("season:{mid}:{season_id}:{page_num}"));
        let result = self
            .season
            .response(page_num, list::parse_season_page, &call);
        Box::pin(async move { result })
    }

    fn series_page(
        &self,
        mid: u64,
        series_id: u64,
        pn: u32,
    ) -> BoxFuture<'_, contract::Result<ListPage>> {
        let call = self.record(format!("series:{mid}:{series_id}:{pn}"));
        let result = self.series.response(pn, list::parse_series_page, &call);
        Box::pin(async move { result })
    }

    fn space_page(
        &self,
        mid: u64,
        keyword: Option<String>,
        pn: u32,
        dm_seed: u64,
    ) -> BoxFuture<'_, contract::Result<ListPage>> {
        let call = self.record(format!("space:{mid}:{keyword:?}:{pn}:{dm_seed}"));
        let result = self.space.response(pn, list::parse_space_page, &call);
        Box::pin(async move { result })
    }

    fn toview_page(&self) -> BoxFuture<'_, contract::Result<ListPage>> {
        let call = self.record("toview".to_owned());
        let result = self.toview.response(0, list::parse_toview_page, &call);
        Box::pin(async move { result })
    }

    fn medialist_page(
        &self,
        biz_id: u64,
        cursor: Option<u64>,
    ) -> BoxFuture<'_, contract::Result<ListPage>> {
        let call = self.record(format!("medialist:{biz_id}:{cursor:?}"));
        // 首页游标 None 记为 key 0（测试里的条目 id 都 > 0）。
        let key = cursor.unwrap_or(0) as u32;
        let result = self
            .medialist
            .response(key, list::parse_medialist_page, &call);
        Box::pin(async move { result })
    }
}

/// 组装编排器 + 记录型 sleeper。
fn make_resolver(
    api: StubListApi,
    interval: Duration,
) -> (ListResolver<StubListApi>, Arc<RecordingSleeper>) {
    let sleeper = Arc::new(RecordingSleeper::new());
    let options = ListOptions {
        page_interval: interval,
        dm_seed: Some(42),
        sleeper: sleeper.clone(),
        ..ListOptions::default()
    };
    (ListResolver::with_options(api, options), sleeper)
}

// ---------- 合成响应（多页循环用；字段结构按资料） ----------

fn fav_response(entries: &[(u64, String)], has_more: bool, total: u64) -> Value {
    let medias: Vec<Value> = entries
        .iter()
        .map(|(aid, bvid)| {
            json!({
                "id": aid, "bvid": bvid, "title": format!("收藏{aid}"),
                "duration": 30, "pubtime": 1690000000,
                "upper": {"mid": 1, "name": "生成UP"}
            })
        })
        .collect();
    json!({
        "code": 0,
        "data": {
            "info": {"title": "生成收藏夹", "media_count": total},
            "medias": medias,
            "has_more": has_more
        }
    })
}

fn season_response(aids: &[u64], total: u64) -> Value {
    let archives: Vec<Value> = aids
        .iter()
        .map(|aid| {
            json!({"aid": aid, "bvid": format!("BV1se{aid:07}"), "title": format!("第{aid}集"),
                   "duration": 60, "pubdate": 1690000000})
        })
        .collect();
    json!({
        "code": 0,
        "data": {
            "meta": {"name": "生成合集"},
            "archives": archives,
            "page": {"page_size": 30, "total": total}
        }
    })
}

fn series_response(aids: &[u64], total: u64) -> Value {
    let archives: Vec<Value> = aids
        .iter()
        .map(|aid| {
            json!({"aid": aid, "bvid": format!("BV1sr{aid:07}"), "title": format!("系列{aid}"),
                   "duration": 60, "pubdate": 1690000000})
        })
        .collect();
    json!({
        "code": 0,
        "data": {
            "archives": archives,
            "page": {"size": 30, "total": total}
        }
    })
}

fn space_response(aids: &[u64], total: u64) -> Value {
    let vlist: Vec<Value> = aids
        .iter()
        .map(|aid| {
            json!({"aid": aid, "bvid": format!("BV1sp{aid:07}"), "title": format!("空间{aid}"),
                   "author": "空间UP", "length": "01:00", "created": 1690000000})
        })
        .collect();
    json!({
        "code": 0,
        "data": {
            "list": {"vlist": vlist},
            "page": {"ps": 40, "count": total}
        }
    })
}

// ---------- 收藏夹 ----------

#[tokio::test]
async fn fav_paginates_throttles_and_dedupes_across_pages() {
    let api = StubListApi::new().with_fav(Script::new().page(1, FAV_PAGE1).page(2, FAV_PAGE2));
    let (resolver, sleeper) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1103407912")
        .await
        .unwrap();

    assert_eq!(list.title.as_deref(), Some("我的收藏夹"));
    assert_eq!(list.total, Some(3));
    // 3 + 2 条，跨页重复 1 条被去重。
    assert_eq!(list.items.len(), 4);
    assert_eq!(
        resolver.api().calls(),
        vec!["fav:1103407912:1", "fav:1103407912:2"]
    );
    // 注入的节流：只有进入下一页前睡 2s。
    assert_eq!(sleeper.durations(), vec![Duration::from_secs(2)]);
    assert_eq!(list.warnings.len(), 1, "warnings={:?}", list.warnings);
    assert!(
        list.warnings[0].contains("去重 1 条"),
        "warnings={:?}",
        list.warnings
    );
    // 条目类型（含番剧）。
    assert_eq!(list.items[0].kind, ListItemKind::Video);
    assert_eq!(list.items[2].kind, ListItemKind::Bangumi);
    assert_eq!(list.items[2].ep_id, Some(1113720));
    assert_eq!(list.items[3].bvid.as_deref(), Some("BV1zz411c7mF"));
}

#[tokio::test]
async fn fav_first_page_error_propagates_three_way_classification() {
    let api =
        StubListApi::new().with_fav(Script::new().fail(1, Error::re_resolve(-352, "风控校验失败")));
    let (resolver, sleeper) = make_resolver(api, Duration::from_secs(2));
    let error = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1103407912")
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ReResolve);
    assert_eq!(error.code, -352);
    assert_eq!(resolver.api().calls().len(), 1);
    assert!(sleeper.durations().is_empty(), "首页失败不进入节流");

    // HTTP 后端口错误（RetryBlock）同样原样上抛。
    let api =
        StubListApi::new().with_fav(Script::new().fail(1, Error::retry_block(502, "网关错误")));
    let (resolver, _) = make_resolver(api, Duration::from_secs(2));
    let error = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1")
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::RetryBlock);
}

#[tokio::test]
async fn fav_business_error_body_is_classified_by_parser() {
    // 收藏夹私有 -403 属风控/鉴权族 -> ReResolve（net 门禁与 parser 都不吞）。
    let api = StubListApi::new()
        .with_fav(Script::new().page_json(1, json!({"code": -403, "message": "私密收藏夹"})));
    let (resolver, _) = make_resolver(api, Duration::from_secs(2));
    let error = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1")
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ReResolve);

    // -404 -> Fatal。
    let api = StubListApi::new()
        .with_fav(Script::new().page_json(1, json!({"code": -404, "message": "啥都木有"})));
    let (resolver, _) = make_resolver(api, Duration::from_secs(2));
    let error = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1")
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Fatal);
}

#[tokio::test]
async fn fav_later_page_error_is_isolated_not_swallowed() {
    let api = StubListApi::new().with_fav(
        Script::new()
            .page(1, FAV_PAGE1)
            .fail(2, Error::retry_block(503, "服务暂不可用")),
    );
    let (resolver, sleeper) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1103407912")
        .await
        .unwrap();
    // 已得条目保留。
    assert_eq!(list.items.len(), 3);
    // 错误内容出现在 warning（不静默），且只请求了两页。
    assert_eq!(list.warnings.len(), 1, "warnings={:?}", list.warnings);
    assert!(list.warnings[0].contains("第 2 页"), "{}", list.warnings[0]);
    assert!(list.warnings[0].contains("503"), "{}", list.warnings[0]);
    assert!(
        list.warnings[0].contains("服务暂不可用"),
        "{}",
        list.warnings[0]
    );
    assert_eq!(resolver.api().calls().len(), 2);
    assert_eq!(sleeper.durations(), vec![Duration::from_secs(2)]);
}

#[tokio::test]
async fn fav_max_pages_guard_stops_runaway_has_more() {
    let mut script = Script::new();
    for pn in 1..=5u32 {
        script = script.page_json(
            pn,
            fav_response(&[(u64::from(pn), format!("BV1guard{pn:04}"))], true, 999),
        );
    }
    let api = StubListApi::new().with_fav(script);
    let sleeper = Arc::new(RecordingSleeper::new());
    let options = ListOptions {
        page_interval: Duration::from_secs(2),
        max_pages: 3,
        dm_seed: Some(42),
        sleeper: sleeper.clone(),
    };
    let resolver = ListResolver::with_options(api, options);
    let list = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1")
        .await
        .unwrap();
    assert_eq!(list.items.len(), 3);
    assert_eq!(resolver.api().calls().len(), 3);
    assert!(list
        .warnings
        .iter()
        .any(|warning| warning.contains("上限 3")));
}

#[tokio::test]
async fn empty_first_page_is_ok() {
    let api = StubListApi::new().with_fav(
        Script::new().page_json(
            1,
            json!({"code": 0, "data": {"info": {"title": "空", "media_count": 0}, "medias": [], "has_more": false}}),
        ),
    );
    let (resolver, sleeper) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1")
        .await
        .unwrap();
    assert!(list.items.is_empty());
    assert!(list.warnings.is_empty());
    assert!(sleeper.durations().is_empty());
}

#[tokio::test]
async fn unsupported_items_survive_and_are_filtered() {
    let page = json!({
        "code": 0,
        "data": {
            "info": {"title": "含不支持条目", "media_count": 2},
            "medias": [
                {"id": 11, "title": "无身份番剧", "duration": 60,
                 "ogv": {"title": "某番剧", "intro": "第一季"}},
                {"id": 0, "title": "失效条目", "duration": 0}
            ],
            "has_more": false
        }
    });
    let api = StubListApi::new().with_fav(Script::new().page_json(1, page));
    let (resolver, _) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1")
        .await
        .unwrap();
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.supported().count(), 0);
    assert_eq!(list.unsupported().count(), 2);
    assert!(list
        .items
        .iter()
        .all(|item| item.unsupported_reason.is_some()));
}

// ---------- 合集 / 系列：按 total 分页 ----------

#[tokio::test]
async fn season_paginates_until_page_total_reached() {
    let api = StubListApi::new().with_season(
        Script::new()
            .page_json(1, season_response(&(1..=30).collect::<Vec<u64>>(), 65))
            .page_json(2, season_response(&(31..=60).collect::<Vec<u64>>(), 65))
            .page_json(3, season_response(&(61..=65).collect::<Vec<u64>>(), 65)),
    );
    let (resolver, sleeper) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://space.bilibili.com/2142762/lists/3662502?type=season")
        .await
        .unwrap();
    assert_eq!(list.title.as_deref(), Some("生成合集"));
    assert_eq!(list.total, Some(65));
    assert_eq!(list.items.len(), 65);
    assert_eq!(resolver.api().calls().len(), 3);
    assert_eq!(
        sleeper.durations(),
        vec![Duration::from_secs(2), Duration::from_secs(2)]
    );
    assert!(list.warnings.is_empty(), "warnings={:?}", list.warnings);
}

#[tokio::test]
async fn series_paginates_using_page_size_and_total() {
    let api = StubListApi::new().with_series(
        Script::new()
            .page_json(1, series_response(&(1..=30).collect::<Vec<u64>>(), 31))
            .page_json(2, series_response(&[31], 31)),
    );
    let (resolver, sleeper) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://space.bilibili.com/1958703906/lists/547718?type=series")
        .await
        .unwrap();
    assert_eq!(list.items.len(), 31);
    assert_eq!(list.total, Some(31));
    assert_eq!(resolver.api().calls().len(), 2);
    assert_eq!(sleeper.durations(), vec![Duration::from_secs(2)]);
}

// ---------- 空间投稿：count 分页 + dm_seed 透传 ----------

#[tokio::test]
async fn space_paginates_by_count_and_forwards_keyword_and_dm_seed() {
    let api = StubListApi::new().with_space(
        Script::new()
            .page_json(1, space_response(&(1..=40).collect::<Vec<u64>>(), 41))
            .page_json(2, space_response(&[41], 41)),
    );
    let (resolver, sleeper) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://space.bilibili.com/2142762/video?keyword=%E9%BB%91%E7%A5%9E%E8%AF%9D")
        .await
        .unwrap();
    assert_eq!(list.items.len(), 41);
    assert_eq!(list.total, Some(41));
    let calls = resolver.api().calls();
    assert_eq!(
        calls,
        vec![
            "space:2142762:Some(\"黑神话\"):1:42",
            "space:2142762:Some(\"黑神话\"):2:42"
        ]
    );
    assert_eq!(sleeper.durations(), vec![Duration::from_secs(2)]);
}

// ---------- 稍后再看：全量单次 ----------

#[tokio::test]
async fn toview_is_single_request_and_keeps_bangumi_entries() {
    let api = StubListApi::new().with_toview(Script::new().page(0, TOVIEW));
    let (resolver, sleeper) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://www.bilibili.com/watchlater/#/list")
        .await
        .unwrap();
    assert_eq!(list.title.as_deref(), Some("稍后再看"));
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.items[0].kind, ListItemKind::Video);
    assert_eq!(list.items[0].owner, "视频UP");
    assert_eq!(list.items[1].kind, ListItemKind::Bangumi);
    assert_eq!(list.items[1].ep_id, Some(1113720));
    assert_eq!(resolver.api().calls(), vec!["toview"]);
    assert!(sleeper.durations().is_empty());
    assert!(list.warnings.is_empty());
}

#[tokio::test]
async fn toview_count_mismatch_warns_instead_of_silent_truncation() {
    let page = json!({
        "code": 0,
        "data": {
            "count": 3,
            "list": [{"aid": 1, "bvid": "BV1aa", "title": "a", "duration": 1, "pubdate": 1,
                      "owner": {"mid": 1, "name": "UP"}}]
        }
    });
    let api = StubListApi::new().with_toview(Script::new().page_json(0, page));
    let (resolver, _) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://www.bilibili.com/watchlater")
        .await
        .unwrap();
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.warnings.len(), 1, "warnings={:?}", list.warnings);
    assert!(
        list.warnings[0].contains("单次返回 1/3"),
        "{}",
        list.warnings[0]
    );
}

// ---------- medialist：oid 游标 ----------

#[tokio::test]
async fn medialist_uses_last_entry_id_as_cursor() {
    let api = StubListApi::new().with_medialist(
        Script::new()
            .page(0, MEDIALIST_PAGE1)
            .page(170002, MEDIALIST_PAGE2),
    );
    let (resolver, sleeper) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://www.bilibili.com/list/ml1103407912")
        .await
        .unwrap();
    assert_eq!(list.items.len(), 3);
    assert_eq!(
        resolver.api().calls(),
        vec![
            "medialist:1103407912:None",
            "medialist:1103407912:Some(170002)"
        ]
    );
    assert_eq!(sleeper.durations(), vec![Duration::from_secs(2)]);
    assert_eq!(list.items[0].bvid.as_deref(), Some("BV1bb411c7mN"));
    assert!(list.warnings.is_empty());
}

#[tokio::test]
async fn medialist_later_page_error_is_isolated() {
    let api = StubListApi::new().with_medialist(
        Script::new()
            .page(0, MEDIALIST_PAGE1)
            .fail(170002, Error::retry_block(500, "列表接口 500")),
    );
    let (resolver, _) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://www.bilibili.com/list/ml1103407912")
        .await
        .unwrap();
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.warnings.len(), 1, "warnings={:?}", list.warnings);
    assert!(list.warnings[0].contains("第 2 页"));
    assert!(list.warnings[0].contains("列表接口 500"));
}

#[tokio::test]
async fn medialist_cursor_not_advancing_stops_with_warning() {
    // 两页的条目 id 相同（游标不前进），但 aid/bvid 不同（去重不会误杀）。
    let page = |bvid: &str, aid: u64| {
        json!({
            "code": 0,
            "data": {
                "media_list": [{"id": 5, "aid": aid, "title": "t", "bv_id": bvid, "duration": 1, "pubdate": 1}],
                "has_more": true
            }
        })
    };
    let api = StubListApi::new().with_medialist(
        Script::new()
            .page_json(0, page("BV1cursorA", 100))
            .page_json(5, page("BV1cursorB", 101)),
    );
    let (resolver, _) = make_resolver(api, Duration::from_secs(2));
    let list = resolver
        .collect("https://www.bilibili.com/list/ml1")
        .await
        .unwrap();
    assert_eq!(list.items.len(), 2);
    assert_eq!(resolver.api().calls().len(), 2);
    assert!(list
        .warnings
        .iter()
        .any(|warning| warning.contains("游标未前进")));
}

// ---------- 分类/节流/接缝 ----------

#[tokio::test]
async fn classify_error_never_touches_api() {
    let (resolver, _) = make_resolver(StubListApi::new(), Duration::from_secs(2));
    let error = resolver
        .collect("https://example.com/lists/1")
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Fatal);
    assert!(resolver.api().calls().is_empty());

    let error = resolver.collect("https://b23.tv/abc").await.unwrap_err();
    assert!(error.message.contains("短链"));
    assert!(resolver.api().calls().is_empty());
}

#[tokio::test]
async fn zero_interval_disables_sleeper_injection() {
    let api = StubListApi::new().with_fav(Script::new().page(1, FAV_PAGE1).page(2, FAV_PAGE2));
    let (resolver, sleeper) = make_resolver(api, Duration::ZERO);
    let list = resolver
        .collect("https://space.bilibili.com/84912/favlist?fid=1")
        .await
        .unwrap();
    assert_eq!(list.items.len(), 4);
    assert!(sleeper.durations().is_empty(), "间隔 0 不应调用 sleeper");
}

#[test]
fn space_request_is_wbi_signed_with_dm_img_and_others_unsigned() {
    // 用 net 的请求构造器离线断言签名与参数（build 不联网）。
    let img_key = "a".repeat(32);
    let sub_key = "b".repeat(32);
    let signer =
        net::WbiSigner::with_clock(net::WbiKeyStore::with_keys(&img_key, &sub_key), || {
            1_700_000_000
        });
    let client = net::HttpClient::new(net::ClientOptions {
        signer: Some(Arc::new(signer)),
        ..Default::default()
    })
    .unwrap();

    let params = list::space_arc_search_params(2142762, Some("黑神话"), 1, 42);
    let request = client
        .get_builder(list::SPACE_ARC_SEARCH_API, &params)
        .build()
        .unwrap();
    let query = request.url().query().unwrap();
    // host 门禁命中 -> 追加 WBI 签名。
    assert!(query.contains("wts=1700000000"), "query={query}");
    assert!(query.contains("w_rid="), "query={query}");
    // dm_img 四件套随请求发出。
    for key in [
        "dm_img_list",
        "dm_img_str",
        "dm_cover_img_str",
        "dm_img_inter",
    ] {
        assert!(query.contains(key), "missing {key}: {query}");
    }

    // 其余五端点走 unsigned 入口：同一签名客户端也不带 w_rid。
    let fav = list::fav_list_params(1103407912, 1);
    let request = client
        .unsigned_builder(list::FAV_RESOURCE_LIST_API, &fav)
        .build()
        .unwrap();
    let query = request.url().query().unwrap();
    assert!(!query.contains("w_rid"), "query={query}");
    assert!(!query.contains("wts"), "query={query}");
}

#[test]
fn http_api_implements_list_api() {
    fn assert_list_api<T: ListApi + Send + Sync>(_: &T) {}
    let client = net::HttpClient::new(net::ClientOptions::default()).unwrap();
    let api = resolver::HttpApi::new(client, None);
    assert_list_api(&api);
}

#[test]
fn list_api_is_object_safe() {
    // 列表接缝可装箱（driver 后续可持有 dyn ListApi）。
    let api = StubListApi::new();
    let boxed: Box<dyn ListApi> = Box::new(api);
    let _ = boxed;
}
