//! 元数据/取流载荷解析（纯函数）：响应 JSON -> 强类型领域结构。
//!
//! 覆盖 M1 三条解析链（docs/画质与内容类型参数.md §5）：
//! 1. 投稿 view（wbi/view，data 信封）-> ViewInfo + pages（p 参数取 cid）；
//! 2. 番剧 season（pgc/view/web/season，result 信封）-> SeasonInfo + episodes
//!    （主 episodes + section 附加集，ep 查找走 all_episodes）；
//! 3. 取流 playurl（投稿 data / 番剧 result / v2 video_info 包装）-> PlayurlInfo + Dash。
//!
//! 纪律：
//! - 信封剥壳统一走 envelope::peel（三变体），业务码用 errors::map_api_code
//!   映射三分类；code=0 但带 v_voucher 的隐性风控同样在这里拦下；
//! - **DRM 守卫在解析层提供纯函数 reject_drm**（is_drm=true -> Fatal，
//!   合规决策：不绕过、不尝试解密）；
//! - JSON 结构漂移一律按 RetryBlock（畸形响应可能是截断/风控页）；
//!   缺关键字段（bvid/cid/season_id）按 Fatal（参数/内容错误）；
//! - 只解析 M1 需要的字段。durl（MP4 降级）保留解析但不支持选流，
//!   由上层明确报错而不是悄悄下载无音轨的混流。

use contract::{Error, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::envelope;
use crate::errors;

/// 投稿作者信息（view.owner / season.up_info 同形）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct Owner {
    /// mid（UP 主 id）。
    #[serde(default)]
    pub mid: Option<u64>,
    /// 昵称（view 用 name，season 用 uname）。
    #[serde(default, alias = "uname")]
    pub name: Option<String>,
}

/// 投稿分P。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct PageInfo {
    /// 分P cid（取流必填）。
    #[serde(default)]
    pub cid: u64,
    /// 分P 序号（1 起）。
    #[serde(default)]
    pub page: Option<u32>,
    /// 分P 标题。
    #[serde(default)]
    pub part: Option<String>,
    /// 分P 时长（秒）。
    #[serde(default)]
    pub duration: Option<u64>,
}

/// 投稿元数据（view 接口 data 节点）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ViewInfo {
    /// BV 号。
    #[serde(default)]
    pub bvid: Option<String>,
    /// av 号。
    #[serde(default)]
    pub aid: Option<u64>,
    /// 标题。
    #[serde(default)]
    pub title: Option<String>,
    /// 封面。
    #[serde(default)]
    pub pic: Option<String>,
    /// 总时长（秒）。
    #[serde(default)]
    pub duration: Option<u64>,
    /// 发布时间（unix 秒）。
    #[serde(default)]
    pub pubdate: Option<u64>,
    /// 作者。
    #[serde(default)]
    pub owner: Option<Owner>,
    /// 当前（第一）分P 的 cid。
    #[serde(default)]
    pub cid: Option<u64>,
    /// 全部分P。
    #[serde(default)]
    pub pages: Vec<PageInfo>,
}

impl ViewInfo {
    /// 按分P 序号取分P：先按 page 字段精确匹配，再按下标兜底（1 起）。
    pub fn page(&self, page_no: u32) -> Option<&PageInfo> {
        if page_no == 0 {
            return None;
        }
        self.pages
            .iter()
            .find(|p| p.page.unwrap_or(0) == page_no)
            .or_else(|| self.pages.get(page_no as usize - 1))
    }
}

/// 番剧剧集（season.result.episodes[] / section[].episodes[]）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct Episode {
    /// ep 号（JSON 字段名是 id）。
    #[serde(rename = "id", default)]
    pub ep_id: u64,
    /// av 号。
    #[serde(default)]
    pub aid: Option<u64>,
    /// BV 号。
    #[serde(default)]
    pub bvid: Option<String>,
    /// cid（取流必填）。
    #[serde(default)]
    pub cid: u64,
    /// 集标题（通常是序号）。
    #[serde(default)]
    pub title: Option<String>,
    /// 长标题（副标题）。
    #[serde(default)]
    pub long_title: Option<String>,
    /// 角标（"会员"/"预告"等，M1 只展示不参与判定）。
    #[serde(default)]
    pub badge: Option<String>,
    /// 时长（毫秒，pgc 接口口径）。
    #[serde(default)]
    pub duration: Option<u64>,
    /// 封面。
    #[serde(default)]
    pub cover: Option<String>,
    /// 发布时间（unix 秒）。
    #[serde(default)]
    pub pub_time: Option<u64>,
}

impl Episode {
    /// 展示标题：title + long_title（yt-dlp 同款拼接语义）。
    pub fn display_title(&self) -> String {
        match (
            self.title.as_deref().unwrap_or("").trim(),
            self.long_title.as_deref().unwrap_or("").trim(),
        ) {
            ("", "") => String::new(),
            (t, "") => t.to_owned(),
            ("", l) => l.to_owned(),
            (t, l) => format!("{t} {l}"),
        }
    }
}

/// 番剧附加分区（预告/PV 等不在主 episodes 里的集）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SeasonSection {
    /// 分区 id。
    #[serde(default)]
    pub id: Option<u64>,
    /// 分区标题。
    #[serde(default)]
    pub title: Option<String>,
    /// 分区内的剧集。
    #[serde(default)]
    pub episodes: Vec<Episode>,
}

/// 番剧季信息（season 接口 result 节点）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SeasonInfo {
    /// ss 号（season_id）。
    #[serde(default)]
    pub season_id: u64,
    /// md 号（media_id）。
    #[serde(default)]
    pub media_id: Option<u64>,
    /// 季标题。
    #[serde(default)]
    pub title: Option<String>,
    /// 横版封面。
    #[serde(default)]
    pub cover: Option<String>,
    /// 方版封面。
    #[serde(default)]
    pub square_cover: Option<String>,
    /// 出品方信息（部分番剧有）。
    #[serde(default)]
    pub up_info: Option<Owner>,
    /// 主剧集列表。
    #[serde(default)]
    pub episodes: Vec<Episode>,
    /// 附加分区（预告/PV 等）。
    #[serde(default)]
    pub section: Vec<SeasonSection>,
}

impl SeasonInfo {
    /// 全部剧集（主列表优先，附加分区随后）。
    pub fn all_episodes(&self) -> impl Iterator<Item = &Episode> {
        self.episodes
            .iter()
            .chain(self.section.iter().flat_map(|s| s.episodes.iter()))
    }

    /// 按 ep 号查找（含附加分区）。
    pub fn episode(&self, ep_id: u64) -> Option<&Episode> {
        self.all_episodes().find(|e| e.ep_id == ep_id)
    }

    /// 首集（主列表第一条；M1 整季链接解析为首集，整季展开属 M3）。
    pub fn first_episode(&self) -> Option<&Episode> {
        self.all_episodes().next()
    }
}

/// 取流 DASH 流条目（视频/音频同构；音频的 codecid 恒 0）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct DashStream {
    /// 流 id：视频是 qn（16/32/.../125），音频是音质 id（30216/30232/30280/30250/30251）。
    /// qn 与音质 id 都远小于 u32 上限，用 u32 与 contract::FileSpec.qn 对齐。
    #[serde(default)]
    pub id: u32,
    /// 主 CDN URL（服务端字段名 baseUrl）。
    #[serde(default, alias = "baseUrl")]
    pub base_url: String,
    /// 备用 CDN URL 列表（服务端字段名 backupUrl）。
    #[serde(default, alias = "backupUrl")]
    pub backup_url: Vec<String>,
    /// 带宽（bps）。
    #[serde(default)]
    pub bandwidth: Option<u64>,
    /// 编码串（avc1.640033 / hvc1.1.6.L150.90 / av01... / mp4a.40.2 / fLaC）。
    #[serde(default)]
    pub codecs: String,
    /// 视频编码 id（7 AVC / 12 HEVC / 13 AV1；音频 0）。
    #[serde(default)]
    pub codecid: u32,
    /// 视频宽。
    #[serde(default)]
    pub width: Option<u32>,
    /// 视频高。
    #[serde(default)]
    pub height: Option<u32>,
    /// 帧率串（"60.000"）。
    #[serde(default, alias = "frameRate")]
    pub frame_rate: Option<String>,
    /// MIME（音频 mp4a 等）。
    #[serde(default)]
    pub mime_type: Option<String>,
}

/// Hi-Res 无损节点：dash.flac（可能 display=true 但 audio=null，M0 实测常见）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct FlacNode {
    /// 是否展示。
    #[serde(default)]
    pub display: Option<bool>,
    /// 无损流（结构上单条）。
    #[serde(default)]
    pub audio: Option<DashStream>,
}

/// 杜比全景声节点：dash.dolby（audio 可能为 null 或空数组，M0 实测常见）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct DolbyNode {
    /// 类型（B站字段名 type）。
    #[serde(rename = "type", default)]
    pub kind: Option<u32>,
    /// 杜比音频流列表（结构上是数组，但常为空）。
    #[serde(default)]
    pub audio: Option<Vec<DashStream>>,
}

/// DASH 载荷。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct Dash {
    /// 时长（秒）。
    #[serde(default)]
    pub duration: Option<u64>,
    /// 视频流（含全部可用 qn）。
    #[serde(default)]
    pub video: Vec<DashStream>,
    /// 常规音频流（30216/30232/30280）。
    #[serde(default)]
    pub audio: Vec<DashStream>,
    /// Hi-Res 无损独立节点。
    #[serde(default)]
    pub flac: Option<FlacNode>,
    /// 杜比全景声独立节点。
    #[serde(default)]
    pub dolby: Option<DolbyNode>,
}

/// MP4 降级混流（durl）。M1 不支持（无独立音轨，且 fnval 明确要 DASH）；
/// 解析保留用于"明确报错 + 诊断"。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct Durl {
    /// 序号。
    #[serde(default)]
    pub order: Option<u32>,
    /// 文件 URL。
    #[serde(default)]
    pub url: String,
    /// 时长（毫秒）。
    #[serde(default)]
    pub length: Option<u64>,
    /// 字节数。
    #[serde(default)]
    pub size: Option<u64>,
    /// 备用 URL。
    #[serde(default, alias = "backupUrl")]
    pub backup_url: Vec<String>,
}

/// support_formats 条目（**声明表，不可信**，仅作诊断/展示）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SupportFormat {
    /// 声明 qn。
    #[serde(default)]
    pub quality: u32,
    /// 描述。
    #[serde(default)]
    pub new_description: String,
    /// 声明支持的编码串列表。
    #[serde(default)]
    pub codecs: Vec<String>,
}

/// 取流载荷（投稿 data / 番剧 result / v2 video_info 统一后）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayurlInfo {
    /// 当前 qn（DASH 下不参与选流）。
    pub quality: Option<u32>,
    /// 总时长（毫秒）。
    pub timelength: Option<u64>,
    /// 账号+源可用的 qn 列表（UI 展示用；选流仍以 dash 为准）。
    pub accept_quality: Vec<u32>,
    /// 画质描述。
    pub accept_description: Vec<String>,
    /// 声明表（不可信，仅诊断）。
    pub support_formats: Vec<SupportFormat>,
    /// DASH 载荷；None 表示降级为 MP4/durl。
    pub dash: Option<Dash>,
    /// MP4 降级混流。
    pub durl: Vec<Durl>,
    /// DRM 保护标志（合规守卫输入）。
    pub is_drm: bool,
    /// DRM 技术类型（非 0 亦视为受保护，防御性）。
    pub drm_tech_type: Option<u32>,
    /// 试看片段标志（PGC 非会员 / 充电专属试看；兼容 bool 与 0/1）。
    pub is_preview: bool,
}

impl PlayurlInfo {
    /// 取 DASH 载荷；缺失 -> Fatal（降级 MP4 无法满足"分轨下载+无损合并"）。
    pub fn dash_required(&self) -> Result<&Dash> {
        self.dash.as_ref().ok_or_else(|| {
            Error::fatal(
                0,
                format!(
                    "playurl 无 DASH 流（durl 条目 {} 条，可能被降级为 MP4），拒绝下载",
                    self.durl.len()
                ),
            )
        })
    }

    /// 时长（秒）；timelength 是毫秒口径。
    pub fn duration_secs(&self) -> Option<u64> {
        self.timelength.map(|ms| ms / 1000)
    }
}

/// 内部反序列化影子结构（is_drm 单独从 Value 取，容忍 null/缺省）。
#[derive(Deserialize, Default)]
struct RawPlayurl {
    #[serde(default)]
    quality: Option<u32>,
    #[serde(default)]
    timelength: Option<u64>,
    #[serde(default)]
    accept_quality: Vec<u32>,
    #[serde(default)]
    accept_description: Vec<String>,
    #[serde(default)]
    support_formats: Vec<SupportFormat>,
    #[serde(default)]
    dash: Option<Dash>,
    #[serde(default)]
    durl: Vec<Durl>,
}

/// 剥壳 + 业务码/风控校验，返回载荷节点。
///
/// pub(crate)：列表解析（list 模块）复用同一套三变体剥壳 + 三分类 + voucher 检查，
/// 避免各端点各写一遍信封逻辑。
pub(crate) fn checked_body(raw: &Value) -> Result<Value> {
    let peeled = envelope::peel(raw);
    if let Some(code) = peeled.code {
        if code != 0 {
            return Err(errors::map_api_code(code, &peeled.message));
        }
    }
    // code=0 但 data/result 带 v_voucher：隐性风控（M0 D7 四信号之一）。
    if let Some(voucher) = protocol::voucher_from_data(&peeled.body) {
        return Err(errors::voucher_error(&voucher));
    }
    Ok(peeled.body)
}

fn malformed(what: &str, e: serde_json::Error) -> Error {
    Error::retry_block(0, format!("{what} 载荷解析失败（可能截断/风控页）: {e}"))
}

/// camelCase -> snake_case（纯函数）。
fn camel_to_snake(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    for (i, ch) in key.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// 服务端字段双拼写归一（幂等）。
///
/// 现实 playurl 响应**同时返回** baseUrl 与 base_url（backupUrl/backup_url 同理），
/// serde 的 alias 会把同一逻辑字段匹配两次并报 duplicate field。这里在反序列化前
/// 把所有含大写的键统一转成 snake_case 并删掉原键，保证每个字段只出现一次。
/// 未知字段本来就被 serde 忽略，转换无害。
fn normalize_dual_keys(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let camel: Vec<String> = map
                .keys()
                .filter(|k| k.chars().any(|c| c.is_ascii_uppercase()))
                .cloned()
                .collect();
            for key in camel {
                let snake = camel_to_snake(&key);
                if let Some(v) = map.remove(&key) {
                    map.entry(snake).or_insert(v);
                }
            }
            for v in map.values_mut() {
                normalize_dual_keys(v);
            }
        }
        Value::Array(arr) => {
            for v in arr.iter_mut() {
                normalize_dual_keys(v);
            }
        }
        _ => {}
    }
}

/// 解析投稿 view 响应。
pub fn parse_view(raw: &Value) -> Result<ViewInfo> {
    let mut body = checked_body(raw)?;
    normalize_dual_keys(&mut body);
    let mut view: ViewInfo = serde_json::from_value(body).map_err(|e| malformed("view", e))?;
    if view.bvid.is_none() && view.aid.is_none() {
        return Err(Error::fatal(-1, "view 响应缺 bvid/aid"));
    }
    // 防御：pages 缺失但 cid 存在时合成单页，保证取流链路可用。
    if view.pages.is_empty() {
        if let Some(cid) = view.cid.filter(|c| *c > 0) {
            view.pages.push(PageInfo {
                cid,
                page: Some(1),
                part: None,
                duration: None,
            });
        }
    }
    Ok(view)
}

/// 解析番剧 season 响应（result 信封）。
pub fn parse_season(raw: &Value) -> Result<SeasonInfo> {
    let mut body = checked_body(raw)?;
    normalize_dual_keys(&mut body);
    let season: SeasonInfo = serde_json::from_value(body).map_err(|e| malformed("season", e))?;
    if season.season_id == 0 {
        return Err(Error::fatal(-1, "season 响应缺 season_id"));
    }
    Ok(season)
}

/// 解析影评号 md -> season_id（pgc/review/user 的 result.media.season_id）。
pub fn parse_review_season(raw: &Value) -> Result<u64> {
    let body = checked_body(raw)?;
    body.pointer("/media/season_id")
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)
        .ok_or_else(|| Error::fatal(-1, "review 响应缺 media.season_id"))
}

/// 解析取流载荷（三种信封 + video_info 包装统一后）。
pub fn parse_playurl(raw: &Value) -> Result<PlayurlInfo> {
    let outer = checked_body(raw)?;
    // playinfo_body 返回借用；克隆成自有值后归一（playurl 载荷不大）。
    let mut body = envelope::playinfo_body(&outer).clone();
    normalize_dual_keys(&mut body);
    let raw_info: RawPlayurl =
        serde_json::from_value(body.clone()).map_err(|e| malformed("playurl", e))?;
    let is_drm = body.get("is_drm").and_then(Value::as_bool).unwrap_or(false);
    let drm_tech_type = body
        .get("drm_tech_type")
        .and_then(Value::as_u64)
        .filter(|t| *t > 0)
        .map(|t| t as u32);
    let is_preview = json_flag_true(body.get("is_preview"))
        || json_flag_true(outer.get("is_preview"))
        || json_flag_true(outer.get("isPreview"));
    Ok(PlayurlInfo {
        quality: raw_info.quality,
        timelength: raw_info.timelength,
        accept_quality: raw_info.accept_quality,
        accept_description: raw_info.accept_description,
        support_formats: raw_info.support_formats,
        dash: raw_info.dash,
        durl: raw_info.durl,
        is_drm,
        drm_tech_type,
        is_preview,
    })
}

/// 兼容 bool 与整数 0/1 的标志字段读取（B站 PGC 常用整数 1 表示 true）。
fn json_flag_true(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_u64().is_some_and(|v| v != 0),
        _ => false,
    }
}

/// DRM 守卫（纯函数）：受保护内容一律 Fatal 拒绝，不尝试绕过/解密。
pub fn reject_drm(info: &PlayurlInfo) -> Result<()> {
    if info.is_drm {
        return Err(Error::fatal(
            0,
            "内容受 DRM 保护（is_drm=true），按合规要求拒绝下载",
        ));
    }
    if let Some(tech) = info.drm_tech_type {
        return Err(Error::fatal(
            0,
            format!("内容受 DRM 保护（drm_tech_type={tech}），按合规要求拒绝下载"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ErrorKind;

    fn fixture(name: &str) -> Value {
        let text = match name {
            "view_video" => include_str!("../tests/fixtures/view_video.json"),
            "view_music" => include_str!("../tests/fixtures/view_music.json"),
            "playurl_video" => include_str!("../tests/fixtures/playurl_video.json"),
            "playurl_flac" => include_str!("../tests/fixtures/playurl_flac.json"),
            "playurl_hdr_pgc" => include_str!("../tests/fixtures/playurl_hdr_pgc.json"),
            "playurl_drm_pgc" => include_str!("../tests/fixtures/playurl_drm_pgc.json"),
            "playurl_v2" => include_str!("../tests/fixtures/playurl_v2.json"),
            "season_pgc" => include_str!("../tests/fixtures/season_pgc.json"),
            "review_user" => include_str!("../tests/fixtures/review_user.json"),
            other => panic!("unknown fixture {other}"),
        };
        serde_json::from_str(text).unwrap()
    }

    // ---------- view ----------

    #[test]
    fn parse_view_fields_and_pages() {
        let v = parse_view(&fixture("view_video")).unwrap();
        assert_eq!(v.bvid.as_deref(), Some("BV1Mr1ezGEva"));
        assert_eq!(v.aid, Some(113456789012345));
        assert_eq!(
            v.title.as_deref(),
            Some("《我乘着风飞过来》素不相识的网友一人一句")
        );
        assert_eq!(v.owner.as_ref().unwrap().name.as_deref(), Some("端粒酶劫"));
        assert_eq!(v.duration, Some(213));
        assert_eq!(v.pages.len(), 2);
        assert_eq!(v.page(1).unwrap().cid, 44077418578);
        assert_eq!(v.page(2).unwrap().cid, 44077418579);
        assert_eq!(v.page(2).unwrap().part.as_deref(), Some("P2 分镜版"));
        assert!(v.page(3).is_none());
        assert!(v.page(0).is_none());
    }

    #[test]
    fn parse_view_business_error_maps() {
        let raw = serde_json::json!({"code": -404, "message": "啥都木有"});
        let e = parse_view(&raw).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Fatal);
        // 风控族 -> ReResolve。
        let raw = serde_json::json!({"code": -352, "message": "风控校验失败"});
        assert_eq!(parse_view(&raw).unwrap_err().kind, ErrorKind::ReResolve);
    }

    #[test]
    fn parse_view_voucher_is_re_resolve() {
        let raw = serde_json::json!({"code": 0, "data": {"v_voucher": "voucher_x", "title": "t"}});
        let e = parse_view(&raw).unwrap_err();
        assert_eq!(e.kind, ErrorKind::ReResolve);
        assert!(e.message.contains("voucher_x"));
    }

    #[test]
    fn parse_view_synthesizes_page_from_cid() {
        let raw = serde_json::json!({
            "code": 0,
            "data": {"bvid": "BV1xx411c7mD", "cid": 62131, "title": "t", "pages": []}
        });
        let v = parse_view(&raw).unwrap();
        assert_eq!(v.pages.len(), 1);
        assert_eq!(v.pages[0].cid, 62131);
    }

    #[test]
    fn parse_view_missing_identity_is_fatal() {
        let raw = serde_json::json!({"code": 0, "data": {"title": "t"}});
        let e = parse_view(&raw).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Fatal);
    }

    // ---------- season ----------

    #[test]
    fn parse_season_and_episode_lookup() {
        let s = parse_season(&fixture("season_pgc")).unwrap();
        assert_eq!(s.season_id, 48831);
        assert_eq!(s.title.as_deref(), Some("英雄联盟：双城之战 第二季"));
        assert_eq!(
            s.up_info.as_ref().unwrap().name.as_deref(),
            Some("哔哩哔哩番剧")
        );
        assert_eq!(s.episodes.len(), 2);
        assert_eq!(s.section.len(), 1);
        // ep 查找包含主列表与附加分区。
        let ep = s.episode(1113720).unwrap();
        assert_eq!(ep.bvid.as_deref(), Some("BV1KPDmY5ExB"));
        assert_eq!(ep.cid, 27108771611);
        assert_eq!(ep.badge.as_deref(), Some("会员"));
        assert_eq!(ep.display_title(), "1 欢迎来到新世界");
        assert!(s.episode(1113000).is_some(), "附加分区剧集也应可查");
        assert_eq!(s.all_episodes().count(), 3);
        assert_eq!(s.first_episode().unwrap().ep_id, 1113720);
        assert!(s.episode(42).is_none());
    }

    #[test]
    fn parse_season_missing_id_is_fatal() {
        let raw = serde_json::json!({"code": 0, "result": {"title": "x"}});
        let e = parse_season(&raw).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Fatal);
    }

    #[test]
    fn parse_review_season_id() {
        assert_eq!(parse_review_season(&fixture("review_user")).unwrap(), 48831);
        let raw = serde_json::json!({"code": 0, "result": {"media": {}}});
        assert_eq!(
            parse_review_season(&raw).unwrap_err().kind,
            ErrorKind::Fatal
        );
    }

    // ---------- playurl / dash ----------

    #[test]
    fn parse_video_playurl_dash_shapes() {
        let info = parse_playurl(&fixture("playurl_video")).unwrap();
        assert_eq!(info.accept_quality, vec![116, 80, 64, 32, 16]);
        assert_eq!(info.timelength, Some(213000));
        assert_eq!(info.duration_secs(), Some(213));
        assert!(!info.is_drm);
        assert_eq!(info.drm_tech_type, None);
        let dash = info.dash_required().unwrap();
        assert_eq!(dash.video.len(), 11);
        assert_eq!(dash.audio.len(), 3);
        // flac=null / dolby.audio=null 的结构可解析（M0 实测形状）。
        assert!(dash.flac.is_none());
        assert_eq!(dash.dolby.as_ref().unwrap().audio, None);
        // 视频字段解析：baseUrl -> base_url、frameRate -> frame_rate。
        let avc = dash.video.iter().find(|v| v.codecid == 7).unwrap();
        assert!(avc.base_url.starts_with("https://upos-sz-mirrorhw"));
        assert_eq!(avc.frame_rate.as_deref(), Some("60.000"));
        assert_eq!(avc.width, Some(1080));
        // 音频 codecs 解析。
        assert_eq!(dash.audio[0].codecs, "mp4a.40.2");
    }

    #[test]
    fn parse_flac_node_and_empty_dolby_array() {
        let info = parse_playurl(&fixture("playurl_flac")).unwrap();
        let dash = info.dash_required().unwrap();
        let flac = dash.flac.as_ref().unwrap().audio.as_ref().unwrap();
        assert_eq!(flac.id, 30251);
        assert_eq!(flac.codecs, "fLaC");
        assert_eq!(flac.bandwidth, Some(1680705));
        // dolby.audio=[] 空数组可解析为空。
        assert_eq!(
            dash.dolby
                .as_ref()
                .unwrap()
                .audio
                .as_deref()
                .map(|a| a.len()),
            Some(0)
        );
    }

    #[test]
    fn parse_pgc_legacy_result_envelope() {
        let info = parse_playurl(&fixture("playurl_hdr_pgc")).unwrap();
        assert_eq!(info.accept_quality[0], 125);
        assert!(!info.is_drm);
        let dash = info.dash_required().unwrap();
        // 125 HDR 只有 HEVC。
        let hdr: Vec<&DashStream> = dash.video.iter().filter(|v| v.id == 125).collect();
        assert_eq!(hdr.len(), 1);
        assert_eq!(hdr[0].codecid, 12);
        assert!(hdr[0].codecs.starts_with("hvc1.2.4.H150"));
    }

    #[test]
    fn parse_v2_video_info_nested_envelope() {
        // 变体 3：{data: {code, result: {video_info: …}}}，剥壳后还要下钻 video_info。
        let info = parse_playurl(&fixture("playurl_v2")).unwrap();
        let dash = info.dash_required().unwrap();
        assert_eq!(dash.video.len(), 3);
        assert_eq!(dash.audio[0].id, 30280);
        assert!(!info.is_drm);
    }

    #[test]
    fn parse_playurl_risk_code_and_voucher() {
        let raw = serde_json::json!({"code": -412, "message": "请求被拦截"});
        let e = parse_playurl(&raw).unwrap_err();
        assert_eq!(e.kind, ErrorKind::ReResolve);
        let raw = serde_json::json!({"code": 0, "data": {"v_voucher": "v1", "dash": {}}});
        assert_eq!(parse_playurl(&raw).unwrap_err().kind, ErrorKind::ReResolve);
    }

    #[test]
    fn parse_playurl_missing_dash_reports_mp4_fallback() {
        let raw = serde_json::json!({
            "code": 0,
            "data": {"durl": [{"order": 1, "url": "https://upos.example.com/mp4", "size": 100}]}
        });
        let info = parse_playurl(&raw).unwrap();
        assert!(info.dash.is_none());
        assert_eq!(info.durl.len(), 1);
        let e = info.dash_required().unwrap_err();
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert!(e.message.contains("MP4"));
    }

    // ---------- DRM 守卫 ----------

    #[test]
    fn reject_drm_from_fixture() {
        let info = parse_playurl(&fixture("playurl_drm_pgc")).unwrap();
        assert!(info.is_drm);
        assert_eq!(info.drm_tech_type, Some(2));
        let e = reject_drm(&info).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Fatal);
        assert!(e.message.contains("DRM"));
        assert!(e.message.contains("拒绝下载"));
    }

    #[test]
    fn reject_drm_tech_type_alone_also_rejected() {
        // is_drm 缺失但 drm_tech_type>0：也算受保护（防御性）。
        let info = PlayurlInfo {
            drm_tech_type: Some(1),
            ..PlayurlInfo::default()
        };
        assert_eq!(reject_drm(&info).unwrap_err().kind, ErrorKind::Fatal);
        let ok = PlayurlInfo::default();
        assert!(reject_drm(&ok).is_ok());
    }
}
