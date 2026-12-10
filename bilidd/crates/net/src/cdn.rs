//! CDN 候选工程（纯函数）—— PCDN 黑名单、镜像改写、两层偏好排序、区域判定。
//!
//! 设计来源（许可证纪律）：stanzhai-bilidown network/cdn.rs（GPL-3.0）
//! **只借设计不抄代码**；镜像列表/黑名单/区域码为事实数据。
//! M0 报告 D9 确认：换 host 保留 path+query 实测 206 有效（鉴权参数随 URL 走）。
//!
//! host 健康表（HostHealth trait）：M2 落实现 [`HostHealthTable`]——
//! "连败 2 次冷却 180s、成功清零、冷却到期自动复位、降级不剔除、跨任务共享"（D9）。
//! [`NoopHealth`] 保留为无操作占位（单测/不关心健康的调用方）。
//! 候选排序对健康表只做**层内沉底**：冷却 host 绝不越过层边界
//! （否则偏好序被静默改写，stanzhai 教训）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::Url;
use serde_json::Value;

use crate::clock::{Clock, SystemClock};

/// 归入 CN 镜像列表的国家/地区码：港澳台按实测 CDN 可达性归 CN，不按行政区划。
pub const CHINA_COUNTRY_CODES: [i64; 4] = [86, 852, 853, 886];
/// 区域判定接口（resolver/session 调用，net 只提供纯解析）。
pub const AREA_ZONE_API: &str = "https://api.bilibili.com/x/web-interface/zone";

/// PCDN/P2P host 黑名单（子串匹配，**只匹配 host**——query 带相同子串不得误伤）。
/// 登录态取流会被调度到 PCDN 节点（M0 D6 实测），黑名单必须实现（D9）。
pub const HOST_BLACKLIST: [&str; 7] = [
    "mcdn",
    "pcdn",
    "szbdyd.com",
    "mountaintoys.cn",
    // mirror14b 对 HEAD 回 404、直连 GET 丢弃：探测只能得出失败，永不作候选。
    "upos-sz-mirror14b.bilivideo.com",
    // 预防性 P2P 域名（bilibili-accelerator 实测清单）。
    "nexusedgeio.com",
    "ahdohpiechei.com",
];

/// URL 的 host（小写规范化由 Url 完成）；不可解析 → 空串（不 panic）。
pub fn host_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default()
}

/// host 是否命中黑名单（子串匹配，大小写不敏感——host 已由 Url 规范化为小写，
/// 此处对输入再兜底一次）。
pub fn is_blacklisted_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    HOST_BLACKLIST.iter().any(|b| lower.contains(b))
}

/// 过滤 PCDN/P2P 与空 URL（只按 host 判定）。
pub fn filter_pcdn(urls: &[String]) -> Vec<String> {
    urls.iter()
        .filter(|u| !u.is_empty() && !is_blacklisted_host(&host_of(u)))
        .cloned()
        .collect()
}

/// CDN 出口区域：决定用哪套镜像列表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    /// 中国大陆（含港澳台，按实测可达性）。
    Cn,
    /// 海外。
    Ov,
}

/// 一个 CDN 镜像节点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdnServer {
    /// 可带端口（host:port）。
    pub host: String,
    /// 供应商标签（HUAWEI/TENCENT/ALIYUN…，诊断用）。
    pub provider: String,
}

impl CdnServer {
    pub fn new(host: &str, provider: &str) -> Self {
        Self {
            host: host.to_owned(),
            provider: provider.to_owned(),
        }
    }
}

/// 国内默认镜像列表（事实数据，与参考项目 defaults 一致）。
pub fn default_cn_servers() -> Vec<CdnServer> {
    [
        ("upos-sz-mirror08c.bilivideo.com", "HUAWEI"),
        ("upos-sz-mirrorhw.bilivideo.com", "HUAWEI"),
        ("upos-sz-mirrorhwb.bilivideo.com", "HUAWEI"),
        ("upos-sz-mirrorcos.bilivideo.com", "TENCENT"),
        ("upos-sz-mirrorcosb.bilivideo.com", "TENCENT"),
        ("upos-sz-mirrorcoso1.bilivideo.com", "TENCENT"),
        ("upos-sz-mirrorali.bilivideo.com", "ALIYUN"),
        ("upos-sz-mirroralib.bilivideo.com", "ALIYUN"),
    ]
    .into_iter()
    .map(|(h, p)| CdnServer::new(h, p))
    .collect()
}

/// 海外默认镜像列表。Akamai 刻意缺席：改写链接到它恒 403，只浪费探测位。
pub fn default_ov_servers() -> Vec<CdnServer> {
    [
        ("upos-sz-mirroraliov.bilivideo.com", "ALIYUN"),
        ("upos-sz-mirrorcosov.bilivideo.com", "TENCENT"),
    ]
    .into_iter()
    .map(|(h, p)| CdnServer::new(h, p))
    .collect()
}

/// CDN 配置：区域 + 两层偏好 + 可编辑镜像列表。
/// area=None 表示不做镜像改写（只过滤+排序原始链接）。
#[derive(Debug, Clone)]
pub struct CdnConfig {
    pub area: Option<Area>,
    /// true（默认）= 镜像层在前、原始调度链接兜底；false = 反之。
    pub prefer_provider: bool,
    pub cn_servers: Vec<CdnServer>,
    pub ov_servers: Vec<CdnServer>,
}

impl Default for CdnConfig {
    fn default() -> Self {
        Self {
            area: None,
            prefer_provider: true,
            cn_servers: default_cn_servers(),
            ov_servers: default_ov_servers(),
        }
    }
}

impl CdnConfig {
    /// 当前区域的镜像列表（None → 空，不改写）。
    pub fn server_list(&self) -> &[CdnServer] {
        match self.area {
            Some(Area::Cn) => &self.cn_servers,
            Some(Area::Ov) => &self.ov_servers,
            None => &[],
        }
    }

    /// 候选生成（NoopHealth：Wave1 无冷却逻辑）。
    pub fn candidate_urls(&self, urls: &[String]) -> Vec<String> {
        candidate_urls(urls, self.server_list(), self.prefer_provider)
    }

    /// 候选生成（注入健康表：冷却 host 层内沉底，M2 接线）。
    pub fn candidate_urls_with_health(
        &self,
        urls: &[String],
        health: &dyn HostHealth,
    ) -> Vec<String> {
        candidate_urls_with_health(urls, self.server_list(), self.prefer_provider, health)
    }
}

/// **M2 接口位**：host 健康表——连败 2 次冷却 180s、降级不剔除、跨任务共享
/// （批量下载多路 resolve 不得各自重新发现同一个死节点，D9）。
pub trait HostHealth: Send + Sync {
    /// 探测成功：清零连败与冷却。
    fn report_success(&self, host: &str);
    /// 探测失败：连败计数，达阈值进入冷却。
    fn report_failure(&self, host: &str);
    /// 是否冷却中（到期自动复位，给 host 重新机会）。
    fn is_cooling(&self, host: &str) -> bool;
}

/// 无操作占位：永远健康（单测/不关心健康的调用方用）。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopHealth;

impl HostHealth for NoopHealth {
    fn report_success(&self, _host: &str) {}
    fn report_failure(&self, _host: &str) {}
    fn is_cooling(&self, _host: &str) -> bool {
        false
    }
}

/// host 健康表参数（D9：连败 2 次冷却 180s）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostHealthConfig {
    /// 连续失败达到该次数即进入冷却（默认 2）。
    pub failure_threshold: u32,
    /// 冷却时长（默认 180s）；到期自动复位，给 host 重新机会。
    pub cooldown: Duration,
}

impl Default for HostHealthConfig {
    fn default() -> Self {
        Self {
            failure_threshold: 2,
            cooldown: Duration::from_secs(180),
        }
    }
}

/// 单个 host 的健康状态。
#[derive(Debug, Clone, Copy, Default)]
struct HostState {
    /// 当前连败计数（成功或冷却到期清零）。
    failures: u32,
    /// 冷却截止时刻（毫秒）；None = 未冷却。
    cooling_until_ms: Option<u64>,
}

/// 真实 host 健康表：连败达阈值 → 冷却；成功清零；冷却到期自动复位；
/// **降级不剔除**——候选排序只把它沉到本层尾部，仍保留探测机会（D9）。
///
/// 时钟注入 + Mutex：可跨任务/线程共享（[`crate::client::HttpClient`] 内置一份，
/// Clone 共享，批量任务不会各自重新发现同一个死节点）。
pub struct HostHealthTable {
    config: HostHealthConfig,
    clock: Arc<dyn Clock>,
    hosts: Mutex<HashMap<String, HostState>>,
}

impl HostHealthTable {
    /// 默认参数（连败 2 次冷却 180s）+ 系统时钟。
    pub fn new() -> Self {
        Self::with_clock(HostHealthConfig::default(), Arc::new(SystemClock::new()))
    }

    /// 指定参数 + 系统时钟。
    pub fn with_config(config: HostHealthConfig) -> Self {
        Self::with_clock(config, Arc::new(SystemClock::new()))
    }

    /// 指定参数 + 注入时钟（测试用 [`crate::clock::ManualClock`]）。
    pub fn with_clock(config: HostHealthConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            config,
            clock,
            hosts: Mutex::new(HashMap::new()),
        }
    }

    /// 生效参数。
    pub fn config(&self) -> HostHealthConfig {
        self.config
    }

    /// 当前连败次数（诊断/测试）。
    pub fn failure_count(&self, host: &str) -> u32 {
        self.lock()
            .get(host)
            .map(|state| state.failures)
            .unwrap_or_default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, HostState>> {
        self.hosts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn cooldown_ms(&self) -> u64 {
        u64::try_from(self.config.cooldown.as_millis()).unwrap_or(u64::MAX)
    }
}

impl Default for HostHealthTable {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for HostHealthTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostHealthTable")
            .field("config", &self.config)
            .field("hosts", &self.lock().len())
            .finish_non_exhaustive()
    }
}

impl HostHealth for HostHealthTable {
    fn report_success(&self, host: &str) {
        // 成功清零：连败与冷却一起移除（host 恢复健康）。
        self.lock().remove(host);
    }

    fn report_failure(&self, host: &str) {
        let now_ms = self.clock.now_ms();
        let threshold = self.config.failure_threshold.max(1);
        let mut hosts = self.lock();
        let state = hosts.entry(host.to_owned()).or_default();
        // 冷却已到期：先自动复位，再累计本次失败（旧连败不跨冷却累积）。
        if let Some(until_ms) = state.cooling_until_ms {
            if now_ms >= until_ms {
                *state = HostState::default();
            }
        }
        if state.cooling_until_ms.is_none() {
            state.failures = state.failures.saturating_add(1);
            if state.failures >= threshold {
                // 进入冷却：冷却期间不再累计，到期后从零开始。
                state.failures = 0;
                state.cooling_until_ms = Some(now_ms.saturating_add(self.cooldown_ms()));
            }
        }
    }

    fn is_cooling(&self, host: &str) -> bool {
        let now_ms = self.clock.now_ms();
        let mut hosts = self.lock();
        match hosts.get(host).copied() {
            Some(state) => match state.cooling_until_ms {
                Some(until_ms) if now_ms < until_ms => true,
                // 冷却到期自动复位（惰性清理，不留陈旧状态）。
                Some(_) => {
                    hosts.remove(host);
                    false
                }
                None => false,
            },
            None => false,
        }
    }
}

/// 镜像改写：换 host **保留 path+query+fragment**（鉴权参数随 URL 走，M0 D9 实测 206）。
/// new_host 可带端口；不带端口时保留原 URL 的显式端口。
/// 同 host 同端口 → 原样返回（字节不变，供两层去重）。不可解析 → None。
pub fn rewrite_host(url: &str, new_host: &str) -> Option<String> {
    let mut parsed = Url::parse(url).ok()?;
    let old_host = parsed.host_str()?.to_owned();
    let (h, port) = match new_host.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()),
        None => (new_host, None),
    };
    if h.is_empty() {
        return None;
    }
    if old_host == h && parsed.port() == port {
        return Some(url.to_owned());
    }
    parsed.set_host(Some(h)).ok()?;
    if let Some(p) = port {
        let _ = parsed.set_port(Some(p));
    }
    Some(parsed.to_string())
}

/// 商城课程视频在独立 bucket，多数镜像没有——跳过镜像改写（事实设计）。
fn is_mall_course_url(url: &str) -> bool {
    url.contains("/mallxcodeboss/") || url.contains("gen=playurlv2_itemsvideo")
}

/// 层内排序：去重保首现，冷却 host 沉底（只在本层内），exclude 剔除另一层已有。
fn arrange(
    urls: &[String],
    exclude: &HashSet<String>,
    is_cooling: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut healthy = Vec::new();
    let mut cooling = Vec::new();
    for u in urls {
        if u.is_empty() || !seen.insert(u.clone()) || exclude.contains(u) {
            continue;
        }
        if is_cooling(&host_of(u)) {
            cooling.push(u.clone());
        } else {
            healthy.push(u.clone());
        }
    }
    healthy.extend(cooling);
    healthy
}

/// 有序候选列表（NoopHealth 版）：过滤 PCDN → 镜像改写 → 偏好层在前、另一层兜底。
/// 全被过滤时回退原始非空链接——差链接胜过没链接。
pub fn candidate_urls(
    urls: &[String],
    servers: &[CdnServer],
    prefer_provider: bool,
) -> Vec<String> {
    candidate_urls_with_health(urls, servers, prefer_provider, &NoopHealth)
}

/// 有序候选列表（注入健康表版）。两层**分别**排序：联合排序会让冷却的偏好层
/// 链接落到健康的兜底层之后，静默改写偏好序（stanzhai 教训）。
pub fn candidate_urls_with_health(
    urls: &[String],
    servers: &[CdnServer],
    prefer_provider: bool,
    health: &dyn HostHealth,
) -> Vec<String> {
    let mut filtered = filter_pcdn(urls);
    if filtered.is_empty() {
        filtered = urls.iter().filter(|u| !u.is_empty()).cloned().collect();
    }

    // 每条链接 × 每个镜像（链接外层、节点内层，保持偏好序）。
    let mut replaced = Vec::new();
    for u in &filtered {
        if is_mall_course_url(u) {
            continue;
        }
        for s in servers {
            if s.host.is_empty() {
                continue;
            }
            if let Some(nu) = rewrite_host(u, &s.host) {
                replaced.push(nu);
            }
        }
    }

    let (primary, fallback) = if prefer_provider {
        (&replaced, &filtered)
    } else {
        (&filtered, &replaced)
    };
    let mut primary = arrange(primary, &HashSet::new(), |h| health.is_cooling(h));
    let primary_set: HashSet<String> = primary.iter().cloned().collect();
    primary.extend(arrange(fallback, &primary_set, |h| health.is_cooling(h)));
    primary
}

/// 解析 zone 响应 → 区域（纯函数）。任何不可解析形状 → None（网络响应缺字段/
/// 错类型是常态，调用方决定兜底）。country_code 必须是真整数：布尔/字符串/浮点不算。
pub fn parse_area(body: &Value) -> Option<Area> {
    if body.get("code")?.as_i64()? != 0 {
        return None;
    }
    let zone = body.get("data")?;
    if !zone.is_object() {
        return None;
    }
    let cc = zone.get("country_code")?;
    if cc.is_boolean() || !cc.is_i64() {
        return None;
    }
    let code = cc.as_i64()?;
    Some(if CHINA_COUNTRY_CODES.contains(&code) {
        Area::Cn
    } else {
        Area::Ov
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn urls(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).to_owned()).collect()
    }

    fn hosts_of(list: &[String]) -> Vec<String> {
        list.iter().map(|u| host_of(u)).collect()
    }

    fn servers() -> Vec<CdnServer> {
        [
            "node-a.example.com",
            "node-b.example.com",
            "node-c.example.com",
        ]
        .iter()
        .map(|h| CdnServer::new(h, "TEST"))
        .collect()
    }

    /// 测试用健康表：可脚本化冷却集 + 记录上报。
    #[derive(Default)]
    struct FakeHealth {
        cooling: Mutex<HashSet<String>>,
        failures: Mutex<Vec<String>>,
        successes: Mutex<Vec<String>>,
    }

    impl HostHealth for FakeHealth {
        fn report_success(&self, host: &str) {
            self.successes.lock().unwrap().push(host.to_owned());
        }
        fn report_failure(&self, host: &str) {
            self.failures.lock().unwrap().push(host.to_owned());
        }
        fn is_cooling(&self, host: &str) -> bool {
            self.cooling.lock().unwrap().contains(host)
        }
    }

    // ---------- host 提取与黑名单 ----------

    #[test]
    fn host_of_basic_and_malformed() {
        assert_eq!(
            host_of("https://upos-sz-mirrorhw.bilivideo.com/v.m4s?x=1"),
            "upos-sz-mirrorhw.bilivideo.com"
        );
        assert_eq!(
            host_of("https://USER:pass@Example.COM:8443/p"),
            "example.com"
        );
        assert_eq!(host_of("::bad::"), "");
        assert_eq!(host_of(""), "");
    }

    #[test]
    fn blacklist_matches_host_only_not_query() {
        // query 带 pcdn 子串不误伤。
        let list = urls(&[
            "https://upos-origin.example.net/video.m4s?from=pcdn",
            "https://x.mcdn.example.net/video.m4s",
        ]);
        assert_eq!(
            hosts_of(&filter_pcdn(&list)),
            vec!["upos-origin.example.net"]
        );
    }

    #[test]
    fn blacklist_entries_all_hit() {
        for host in [
            "a.pcdn.bilibili.com",
            "xy.mcdn.hdslb.com",
            "node.szbdyd.com",
            "p.mountaintoys.cn",
            "upos-sz-mirror14b.bilivideo.com",
            "q.nexusedgeio.com",
            "r.ahdohpiechei.com",
        ] {
            assert!(is_blacklisted_host(host), "{host}");
            assert!(filter_pcdn(&urls(&[&format!("https://{host}/v.m4s")])).is_empty());
        }
        // 正常镜像不误伤。
        assert!(!is_blacklisted_host("upos-sz-mirrorhw.bilivideo.com"));
        assert!(!is_blacklisted_host("upos-sz-mirror08c.bilivideo.com"));
    }

    #[test]
    fn filter_drops_empty_urls() {
        let list = urls(&["", "https://ok.example.com/v.m4s"]);
        assert_eq!(filter_pcdn(&list), urls(&["https://ok.example.com/v.m4s"]));
    }

    // ---------- 镜像改写 ----------

    #[test]
    fn rewrite_preserves_path_query_fragment() {
        let url =
            "https://upos-origin.example.net/upgcxcode/v.m4s?e=ot5&upsig=abc&deadline=123#frag";
        let out = rewrite_host(url, "node-a.example.com").unwrap();
        assert_eq!(host_of(&out), "node-a.example.com");
        assert!(out.contains("/upgcxcode/v.m4s?e=ot5&upsig=abc&deadline=123"));
        assert!(out.ends_with("#frag"));
    }

    #[test]
    fn rewrite_port_handling() {
        // 新 host 带端口 → 用新端口。
        let out = rewrite_host("https://a.example.net/v.m4s", "b.example.net:8443").unwrap();
        assert!(out.starts_with("https://b.example.net:8443/"));
        // 原 URL 显式端口、新 host 不带 → 保留原端口。
        let out2 = rewrite_host("https://a.example.net:8443/v.m4s", "b.example.net").unwrap();
        assert!(out2.starts_with("https://b.example.net:8443/"));
    }

    #[test]
    fn rewrite_same_host_returns_original_bytes() {
        let url = "https://node-a.example.com/v.m4s?x=1";
        assert_eq!(rewrite_host(url, "node-a.example.com").unwrap(), url);
        // https 默认端口 443 被 Url 规范化省略 → 字节仍与原 URL 一致（去重友好）。
        assert_eq!(rewrite_host(url, "node-a.example.com:443").unwrap(), url);
        // 非默认端口 → 真实改写。
        let out = rewrite_host(url, "node-a.example.com:8443").unwrap();
        assert_ne!(out, url);
        assert!(out.starts_with("https://node-a.example.com:8443/"));
    }

    #[test]
    fn rewrite_invalid_inputs() {
        assert!(rewrite_host("::bad::", "node-a.example.com").is_none());
        assert!(rewrite_host("https://a.example.net/v.m4s", "").is_none());
    }

    // ---------- 候选排序 ----------

    #[test]
    fn prefer_provider_puts_mirrors_first() {
        let originals = urls(&[
            "https://upos-origin.example.net/video.m4s",
            "https://upos-backup.example.net/audio.m4s",
        ]);
        let candidates = candidate_urls(&originals, &servers(), true);
        // 镜像层：每链接 × 每节点（链接外层节点内层）；兜底层：原始链接。
        let mut expected: Vec<String> = Vec::new();
        for _ in &originals {
            expected.extend(
                [
                    "node-a.example.com",
                    "node-b.example.com",
                    "node-c.example.com",
                ]
                .map(str::to_owned),
            );
        }
        expected.extend(hosts_of(&originals));
        assert_eq!(hosts_of(&candidates), expected);
    }

    #[test]
    fn prefer_false_puts_originals_first() {
        let originals = urls(&["https://upos-origin.example.net/video.m4s"]);
        let candidates = candidate_urls(&originals, &servers(), false);
        let mut expected = hosts_of(&originals);
        expected.extend(
            [
                "node-a.example.com",
                "node-b.example.com",
                "node-c.example.com",
            ]
            .map(str::to_owned),
        );
        assert_eq!(hosts_of(&candidates), expected);
    }

    #[test]
    fn dedup_same_host_in_both_layers() {
        let original = "https://node-a.example.com/video.m4s".to_owned();
        let candidates = candidate_urls(std::slice::from_ref(&original), &servers(), true);
        assert_eq!(candidates.iter().filter(|u| **u == original).count(), 1);
        assert_eq!(candidates.len(), 3);
    }

    #[test]
    fn backup_links_collapse_per_node() {
        // 同资源主备链接 → 每节点一份（path+query 相同，改写后去重）。
        let originals = urls(&[
            "https://upos-origin.example.net/upgcxcode/video.m4s?upsig=abc",
            "https://upos-backup.example.net/upgcxcode/video.m4s?upsig=abc",
        ]);
        let candidates = candidate_urls(&originals, &servers(), true);
        assert_eq!(candidates.len(), 3 + 2);
    }

    #[test]
    fn all_filtered_falls_back_to_raw() {
        let pcdn = "https://x.pcdn.example.net/video.m4s".to_owned();
        let candidates = candidate_urls(std::slice::from_ref(&pcdn), &servers(), true);
        // 差链接胜过没链接：回退原始，且仍生成镜像层。
        assert!(candidates.contains(&pcdn));
        assert_eq!(candidates.len(), 4);
    }

    #[test]
    fn mall_course_skips_replacement() {
        for path in ["/mallxcodeboss/v.m4s", "/v.m4s?gen=playurlv2_itemsvideo"] {
            let url = format!("https://upos-origin.example.net{path}");
            let candidates = candidate_urls(std::slice::from_ref(&url), &servers(), true);
            assert_eq!(candidates, vec![url]);
        }
    }

    #[test]
    fn empty_input_and_no_servers() {
        assert!(candidate_urls(&[], &servers(), true).is_empty());
        let originals = urls(&["https://upos-origin.example.net/v.m4s"]);
        assert_eq!(candidate_urls(&originals, &[], true), originals);
    }

    #[test]
    fn cooling_host_sinks_within_own_layer_only() {
        let health = FakeHealth::default();
        health
            .cooling
            .lock()
            .unwrap()
            .insert("node-a.example.com".to_owned());
        let originals = urls(&["https://upos-origin.example.net/video.m4s"]);
        let candidates = candidate_urls_with_health(&originals, &servers(), true, &health);
        // node-a 沉到镜像层尾，但仍在兜底层（原始链接）之前——层边界不可越过。
        assert_eq!(
            hosts_of(&candidates),
            vec![
                "node-b.example.com",
                "node-c.example.com",
                "node-a.example.com",
                "upos-origin.example.net",
            ]
        );
    }

    // ---------- 真实 host 健康表（注入时钟，D9） ----------

    fn health_table() -> (HostHealthTable, std::sync::Arc<crate::clock::ManualClock>) {
        let clock = std::sync::Arc::new(crate::clock::ManualClock::new());
        let table = HostHealthTable::with_clock(HostHealthConfig::default(), clock.clone());
        (table, clock)
    }

    #[test]
    fn health_needs_two_consecutive_failures_to_cool() {
        let (table, _clock) = health_table();
        table.report_failure("node-a.example.com");
        assert!(!table.is_cooling("node-a.example.com"), "1 连败不冷却");
        table.report_failure("node-a.example.com");
        assert!(table.is_cooling("node-a.example.com"), "连败 2 次进入冷却");
        // 其它 host 不误伤。
        assert!(!table.is_cooling("node-b.example.com"));
    }

    #[test]
    fn health_success_clears_failures_and_cooling() {
        let (table, _clock) = health_table();
        table.report_failure("node-a.example.com");
        table.report_failure("node-a.example.com");
        assert!(table.is_cooling("node-a.example.com"));
        table.report_success("node-a.example.com");
        assert!(!table.is_cooling("node-a.example.com"));
        assert_eq!(table.failure_count("node-a.example.com"), 0);
        // 清零后要重新连败 2 次才冷却（成功打断连败）。
        table.report_failure("node-a.example.com");
        assert!(!table.is_cooling("node-a.example.com"));
        table.report_failure("node-a.example.com");
        assert!(table.is_cooling("node-a.example.com"));
    }

    #[test]
    fn health_cooldown_expires_and_resets_counter() {
        let (table, clock) = health_table();
        table.report_failure("node-a.example.com");
        table.report_failure("node-a.example.com");
        assert!(table.is_cooling("node-a.example.com"));
        clock.advance_ms(179_999);
        assert!(table.is_cooling("node-a.example.com"), "179.999s 仍在冷却");
        clock.advance_ms(1);
        assert!(!table.is_cooling("node-a.example.com"), "180s 到期自动复位");
        // 到期后旧连败不累积：再失败 1 次不冷却。
        table.report_failure("node-a.example.com");
        assert!(!table.is_cooling("node-a.example.com"));
        table.report_failure("node-a.example.com");
        assert!(table.is_cooling("node-a.example.com"));
    }

    #[test]
    fn health_custom_threshold_and_cooldown() {
        let clock = std::sync::Arc::new(crate::clock::ManualClock::new());
        let table = HostHealthTable::with_clock(
            HostHealthConfig {
                failure_threshold: 3,
                cooldown: Duration::from_secs(10),
            },
            clock.clone(),
        );
        table.report_failure("h");
        table.report_failure("h");
        assert!(!table.is_cooling("h"));
        table.report_failure("h");
        assert!(table.is_cooling("h"));
        clock.advance_ms(10_000);
        assert!(!table.is_cooling("h"));
    }

    #[test]
    fn health_table_degrades_candidate_order_without_dropping() {
        // 真健康表 + 真候选排序：冷却 host 沉到本层尾部，但**仍在列表里**。
        let (table, _clock) = health_table();
        table.report_failure("node-a.example.com");
        table.report_failure("node-a.example.com");
        assert!(table.is_cooling("node-a.example.com"));
        let originals = urls(&["https://upos-origin.example.net/video.m4s"]);
        let candidates = candidate_urls_with_health(&originals, &servers(), true, &table);
        assert_eq!(
            hosts_of(&candidates),
            vec![
                "node-b.example.com",
                "node-c.example.com",
                "node-a.example.com",
                "upos-origin.example.net",
            ]
        );
    }

    #[test]
    fn health_table_success_restores_priority() {
        let (table, _clock) = health_table();
        table.report_failure("node-a.example.com");
        table.report_failure("node-a.example.com");
        table.report_success("node-a.example.com");
        let originals = urls(&["https://upos-origin.example.net/video.m4s"]);
        let candidates = candidate_urls_with_health(&originals, &servers(), true, &table);
        // 恢复后回到偏好序首位。
        assert_eq!(hosts_of(&candidates)[0], "node-a.example.com");
    }

    #[test]
    fn config_area_selects_list() {
        let mut config = CdnConfig::default();
        assert_eq!(config.cn_servers.len(), 8);
        assert_eq!(config.ov_servers.len(), 2);
        assert!(config.prefer_provider);
        config.area = Some(Area::Cn);
        assert_eq!(config.server_list().len(), 8);
        config.area = Some(Area::Ov);
        assert_eq!(config.server_list().len(), 2);
        config.area = None;
        assert!(config.server_list().is_empty());
        // 海外列表刻意不含 Akamai（恒 403）。
        assert!(!default_ov_servers()
            .iter()
            .any(|s| s.host.contains("akamai")));
    }

    // ---------- 区域判定 ----------

    fn zone_response(country_code: Value) -> Value {
        serde_json::json!({"code": 0, "message": "OK", "data": {"addr": "1.2.3.4", "country_code": country_code}})
    }

    #[test]
    fn mainland_and_hmt_are_cn() {
        for code in [86, 852, 853, 886] {
            assert_eq!(
                parse_area(&zone_response(code.into())),
                Some(Area::Cn),
                "code {code}"
            );
        }
    }

    #[test]
    fn overseas_is_ov() {
        for code in [1, 44, 81] {
            assert_eq!(
                parse_area(&zone_response(code.into())),
                Some(Area::Ov),
                "code {code}"
            );
        }
    }

    #[test]
    fn malformed_zone_is_none() {
        // 非零 code / 缺字段 / 错类型一律 None。
        assert_eq!(
            parse_area(&serde_json::json!({"code": -352, "data": {"country_code": 86}})),
            None
        );
        assert_eq!(parse_area(&serde_json::json!({"code": 0})), None);
        assert_eq!(
            parse_area(&serde_json::json!({"code": 0, "data": null})),
            None
        );
        assert_eq!(
            parse_area(&serde_json::json!({"code": 0, "data": "1.2.3.4"})),
            None
        );
        for bad in [
            serde_json::json!("86"),
            serde_json::json!(86.0),
            serde_json::json!(true),
            serde_json::json!([86]),
        ] {
            assert_eq!(parse_area(&zone_response(bad.clone())), None, "{bad:?}");
        }
        for bad in [
            serde_json::json!(null),
            serde_json::json!([]),
            serde_json::json!("ok"),
        ] {
            assert_eq!(parse_area(&bad), None);
        }
    }
}
