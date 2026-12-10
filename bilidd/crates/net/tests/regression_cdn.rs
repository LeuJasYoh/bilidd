//! net::cdn 候选工程回归：302 跳到死 PCDN / 单镜像 403。
//!
//! M1/M2 端到端实测：playurl 下发的正常 host 可能 302 到不可达 PCDN 节点，
//! 或只有单个镜像链接而该镜像 403。候选工程必须：
//! - 按 **host** 过滤 PCDN/mcdn 黑名单（query 里的同名字串不得误伤）；
//! - 默认启用镜像改写层（换 host 保留 path+query，鉴权参数随 URL 走）；
//! - 原始链接只作兜底层，排在镜像层之后（差链接胜过没链接）。
//!
//! 纯函数测试，零网络。

use net::{
    candidate_urls, filter_pcdn, host_of, is_blacklisted_host, rewrite_host, Area, CdnConfig,
    CdnServer,
};

/// 原始调度链接（正常 host，未命中黑名单）。
const ORIGIN: &str =
    "https://upos-origin.example.net/upgcxcode/v.m4s?e=ot5&upsig=abc&deadline=1796480981";

/// 真实响应里的 302 Location：落到 PCDN 节点（host 命中黑名单）。
const PCDN_LOCATION: &str =
    "https://xy.mcdn.hdslb.com/upgcxcode/v.m4s?e=ot5&upsig=abc&deadline=1796480981";

fn urls(list: &[&str]) -> Vec<String> {
    list.iter().map(|url| (*url).to_owned()).collect()
}

fn servers() -> Vec<CdnServer> {
    [
        "upos-sz-mirrorhw.bilivideo.com",
        "upos-sz-mirrorcos.bilivideo.com",
        "upos-sz-mirrorali.bilivideo.com",
    ]
    .iter()
    .map(|host| CdnServer::new(host, "TEST"))
    .collect()
}

/// 302 Location 的 host 命中 PCDN 黑名单 → 该链接必须被过滤掉。
#[test]
fn redirect_location_to_dead_pcdn_host_is_filtered() {
    let list = urls(&[ORIGIN, PCDN_LOCATION]);
    let filtered = filter_pcdn(&list);
    assert_eq!(
        filtered,
        urls(&[ORIGIN]),
        "302 跳转到 mcdn 的 Location 必须按 host 过滤"
    );
    assert!(
        filtered
            .iter()
            .all(|url| !is_blacklisted_host(&host_of(url))),
        "过滤后不得残留黑名单 host"
    );
    // 黑名单只按 host 判定：query 里出现 pcdn 子串不得误伤。
    assert!(!is_blacklisted_host(&host_of(
        "https://upos-origin.example.net/v.m4s?from=pcdn"
    )));
}

/// 镜像改写必须保留 path+query（鉴权参数随 URL 走，M0 D9 实测 206）。
#[test]
fn mirror_rewrite_preserves_path_and_query() {
    let rewritten = rewrite_host(PCDN_LOCATION, "upos-sz-mirrorcos.bilivideo.com")
        .expect("合法 URL 应能改写 host");
    assert_eq!(host_of(&rewritten), "upos-sz-mirrorcos.bilivideo.com");
    assert!(
        rewritten.contains("/upgcxcode/v.m4s?e=ot5&upsig=abc&deadline=1796480981"),
        "必须保留 path+query；实际: {rewritten}"
    );
    assert!(!is_blacklisted_host(&host_of(&rewritten)));
}

/// 候选工程：过滤 PCDN → 镜像层在前 → 原始链接兜底；镜像层默认启用。
#[test]
fn candidate_layer_filters_pcdn_and_enables_mirror_rewrites() {
    // 生产 Driver 默认按国内直连启用镜像层（area=None 时补 Area::Cn）。
    let config = CdnConfig {
        area: Some(Area::Cn),
        ..CdnConfig::default()
    };
    let candidates = config.candidate_urls(&urls(&[ORIGIN, PCDN_LOCATION]));

    assert!(!candidates.is_empty());
    // PCDN 链接绝不进入候选。
    assert!(
        candidates.iter().all(|url| !url.contains("mcdn.hdslb.com")),
        "候选不得含 PCDN 链接: {candidates:?}"
    );
    assert!(
        candidates
            .iter()
            .all(|url| !is_blacklisted_host(&host_of(url))),
        "候选不得含黑名单 host: {candidates:?}"
    );
    // 镜像层启用：正常链接被改写到镜像 host，且 path+query 保持不变。
    assert!(
        candidates
            .iter()
            .any(|url| host_of(url) == "upos-sz-mirrorcos.bilivideo.com"),
        "镜像改写真层应存在: {candidates:?}"
    );
    let mirror = candidates
        .iter()
        .find(|url| host_of(url) == "upos-sz-mirrorcos.bilivideo.com")
        .expect("应有 cos 镜像候选");
    assert!(
        mirror.contains("/upgcxcode/v.m4s?e=ot5&upsig=abc&deadline=1796480981"),
        "镜像候选必须保留 path+query: {mirror}"
    );
    // 原始链接只作兜底层：排在所有镜像候选之后。
    let last = candidates.last().expect("候选非空");
    assert_eq!(last, ORIGIN, "原始链接应是兜底层最后一条");
}

/// 自定义镜像列表等价路径（单镜像坏掉的场景由探测层回退，见 regression_http.rs）。
#[test]
fn candidate_with_explicit_servers_keeps_fallback_origin() {
    let candidates = candidate_urls(&urls(&[ORIGIN]), &servers(), true);
    assert_eq!(candidates.len(), 4, "3 镜像 + 1 原始兜底");
    assert_eq!(candidates.last().unwrap(), ORIGIN);
    assert!(candidates[..3]
        .iter()
        .all(|url| !is_blacklisted_host(&host_of(url))));
}
