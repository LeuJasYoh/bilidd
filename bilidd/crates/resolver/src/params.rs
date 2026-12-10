//! 取流/元数据接口的参数构造（纯函数）：端点常量、fnval 位掩码、
//! 番剧双路线（旧版 143312 / v2 12240）、dm_img 指纹空壳四件套。
//!
//! 参数基准（docs/画质与内容类型参数.md §4 + M0 报告）：
//! - 投稿全格式 fnval=4048 = 16(DASH)+64(HDR)+128(4K)+256(杜比音频)
//!   +512(杜比视界)+1024(8K)+2048(AV1)；配 fourk=1、qn=127 让账号上限浮出，
//!   DASH 模式下 qn 不参与选流（由 dash 实际流决定，见 select）。
//! - 番剧旧版 fnval=143312 = 131072+12240（M0 实测可拿 4K/HDR，默认）；
//!   v2 路线 fnval=12240 = 4048+8192（yt-dlp 路线，131072 位非必需）。
//! - 签名策略（D2 显式表）：wbi 系（view/投稿 playurl）经 net 签名门禁；
//!   pgc/review 系显式不签名（同样在 api.bilibili.com，不能靠 host 门禁区分，
//!   由 api::HttpApi 经 net::GetMetaOptions::unsigned() 显式表达，仍走限速/熔断门禁）。
//! - dm_img 四件套（D4 修订）：playurl 默认携带，每次随机有熵，
//!   借 yt-dlp extractor/bilibili.py:169-211（Unlicense）的"空壳但随机"思路；
//!   随机源以 seed 注入，保证纯函数可离线复算（生产用系统熵）。

/// 投稿元数据（wbi 版，D2 签名表内）。
pub const VIEW_API: &str = "https://api.bilibili.com/x/web-interface/wbi/view";
/// 投稿取流（wbi 版，D2 签名表内）。
pub const VIDEO_PLAYURL_API: &str = "https://api.bilibili.com/x/player/wbi/playurl";
/// 番剧季信息（result 信封，不签名）。
pub const SEASON_API: &str = "https://api.bilibili.com/pgc/view/web/season";
/// 番剧取流·旧版（M0 实测可用，默认路线；不签名，Referer 必须）。
pub const PGC_LEGACY_PLAYURL_API: &str = "https://api.bilibili.com/pgc/player/web/playurl";
/// 番剧取流·v2（yt-dlp 路线；不签名，Referer 必须）。
pub const PGC_V2_PLAYURL_API: &str = "https://api.bilibili.com/pgc/player/web/v2/playurl";
/// 影评号 md -> 媒体信息（含 season_id；不签名）。
pub const REVIEW_USER_API: &str = "https://api.bilibili.com/pgc/review/user";

/// 投稿全格式 fnval（M0/设计文档实测组合）。
pub const FNVAL_VIDEO: u32 = 4048;
/// 番剧旧版 fnval。
pub const FNVAL_PGC: u32 = 143312;
/// 番剧 v2 fnval。
pub const FNVAL_PGC_V2: u32 = 12240;
/// 请求用最高 qn（让账号画质上限浮出；DASH 下不参与选流）。
pub const QN_REQUEST_MAX: u32 = 127;

/// 番剧取流路线（可配；默认旧版——M0 大会员实测可拿 4K/HDR）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PgcRoute {
    /// /pgc/player/web/playurl，fnval=143312（默认）。
    #[default]
    Legacy,
    /// /pgc/player/web/v2/playurl，fnval=12240（yt-dlp 路线）。
    V2,
}

impl PgcRoute {
    /// 端点 URL。
    pub fn url(self) -> &'static str {
        match self {
            PgcRoute::Legacy => PGC_LEGACY_PLAYURL_API,
            PgcRoute::V2 => PGC_V2_PLAYURL_API,
        }
    }

    /// fnval 能力位掩码。
    pub fn fnval(self) -> u32 {
        match self {
            PgcRoute::Legacy => FNVAL_PGC,
            PgcRoute::V2 => FNVAL_PGC_V2,
        }
    }

    /// 路线名（日志/错误消息）。
    pub fn name(self) -> &'static str {
        match self {
            PgcRoute::Legacy => "pgc-legacy",
            PgcRoute::V2 => "pgc-v2",
        }
    }
}

fn kv(key: &str, value: impl ToString) -> (String, String) {
    (key.to_owned(), value.to_string())
}

/// view 参数：bvid/aid 二选一（至少一个）。
pub fn view_params(bvid: Option<&str>, aid: Option<u64>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(bvid) = bvid {
        out.push(kv("bvid", bvid));
    }
    if let Some(aid) = aid {
        out.push(kv("aid", aid));
    }
    out
}

/// 投稿 playurl 参数：bvid/aid + cid + fnval/fnver/fourk/qn + dm_img 四件套。
pub fn video_playurl_params(
    bvid: Option<&str>,
    aid: Option<u64>,
    cid: u64,
    dm_seed: u64,
) -> Vec<(String, String)> {
    let mut out = view_params(bvid, aid);
    out.push(kv("cid", cid));
    out.push(kv("fnval", FNVAL_VIDEO));
    out.push(kv("fnver", 0));
    out.push(kv("fourk", 1));
    out.push(kv("qn", QN_REQUEST_MAX));
    out.extend(dm_img_params(dm_seed));
    out
}

/// 番剧 playurl 参数：ep_id + cid/bvid（冗余但无害）+ fnval/fnver/fourk/qn。
/// 不签名的原因见模块文档（D2 显式表）。
pub fn pgc_playurl_params(
    ep_id: u64,
    cid: Option<u64>,
    bvid: Option<&str>,
    route: PgcRoute,
) -> Vec<(String, String)> {
    let mut out = vec![kv("ep_id", ep_id)];
    if let Some(cid) = cid {
        out.push(kv("cid", cid));
    }
    if let Some(bvid) = bvid {
        out.push(kv("bvid", bvid));
    }
    out.push(kv("fnval", route.fnval()));
    out.push(kv("fnver", 0));
    out.push(kv("fourk", 1));
    out.push(kv("qn", QN_REQUEST_MAX));
    out
}

/// season 参数：ep_id / season_id 二选一。
pub fn season_params(ep_id: Option<u64>, season_id: Option<u64>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(ep_id) = ep_id {
        out.push(kv("ep_id", ep_id));
    }
    if let Some(season_id) = season_id {
        out.push(kv("season_id", season_id));
    }
    out
}

/// 影评号 md -> 媒体信息参数。
pub fn review_params(media_id: u64) -> Vec<(String, String)> {
    vec![kv("media_id", media_id)]
}

/// 番剧取流 Referer：M0 实测"Referer 必须"，否则拿不到 1080P+。
pub fn pgc_referer(ep_id: u64) -> String {
    format!("https://www.bilibili.com/bangumi/play/ep{ep_id}")
}

/// dm_img 空壳四件套（随机有熵；seed 固定则输出可复算）。
///
/// 与 yt-dlp 同构：dm_img_list 留空 []；dm_img_str / dm_cover_img_str 是
/// "随机 printable 串的 base64 去掉末尾 2 字符"；dm_img_inter 是紧凑 JSON，
/// 含 ds=[]、wh（屏幕分辨率加权随机后的三元素）、of（滚动偏移三元素）。
pub fn dm_img_params(seed: u64) -> Vec<(String, String)> {
    let mut rng = XorShift64::new(seed);
    let dm_img_str = random_b64(&mut rng, 16, 64);
    let cover_img_str = random_b64(&mut rng, 32, 128);
    let (w, h) = screen_dimensions(&mut rng);
    let rnd = rng.below(114) as i64;
    let wh = [
        2 * w as i64 + 2 * h as i64 + 3 * rnd,
        4 * w as i64 - h as i64 + rnd,
        rnd,
    ];
    let ornd = rng.below(514) as i64;
    // yt-dlp: scroll_top=10, scroll_left=10（get_of 默认参数）。
    // 命名常量避免 clippy eq_op（4*10 - 4*10 字面量相减），语义与 yt-dlp 一致。
    const SCROLL_TOP: i64 = 10;
    const SCROLL_LEFT: i64 = 10;
    let of = [
        3 * SCROLL_TOP + 2 * SCROLL_LEFT + ornd,
        4 * SCROLL_TOP - 4 * SCROLL_LEFT + 2 * ornd,
        ornd,
    ];
    let inter = format!(
        "{{\"ds\":[],\"wh\":[{},{},{}],\"of\":[{},{},{}]}}",
        wh[0], wh[1], wh[2], of[0], of[1], of[2]
    );
    vec![
        kv("dm_img_list", "[]"),
        kv("dm_img_str", dm_img_str),
        kv("dm_cover_img_str", cover_img_str),
        kv("dm_img_inter", inter),
    ]
}

/// Python string.printable 的字节集（dm_img 随机串来源，与 yt-dlp 同表）。
const PRINTABLE: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~ \t\n\r\x0b\x0c";

/// 屏幕分辨率加权表（同 yt-dlp __screen_dimensions，Unlicense）。
const SCREEN_DIMS: &[(u32, u32, u64)] = &[
    (1920, 1080, 18),
    (1366, 768, 18),
    (1536, 864, 17),
    (1280, 720, 8),
    (2560, 1440, 7),
    (1440, 900, 5),
    (1600, 900, 5),
];

/// 加权随机屏幕分辨率。
fn screen_dimensions(rng: &mut XorShift64) -> (u32, u32) {
    let total: u64 = SCREEN_DIMS.iter().map(|(_, _, w)| *w).sum();
    let mut roll = rng.below(total);
    for (w, h, weight) in SCREEN_DIMS {
        if roll < *weight {
            return (*w, *h);
        }
        roll -= *weight;
    }
    // 理论不可达：权重和覆盖 total；兜底取最后一项。
    let (w, h, _) = SCREEN_DIMS[SCREEN_DIMS.len() - 1];
    (w, h)
}

/// 随机 printable 串 -> base64 -> 去掉末尾 2 字符（yt-dlp 同款形状）。
fn random_b64(rng: &mut XorShift64, lo: u64, hi: u64) -> String {
    let n = lo + rng.below(hi - lo + 1);
    let mut raw = Vec::with_capacity(n as usize);
    for _ in 0..n {
        raw.push(PRINTABLE[rng.below(PRINTABLE.len() as u64) as usize]);
    }
    let mut encoded = base64_encode(&raw);
    let keep = encoded.len().saturating_sub(2);
    encoded.truncate(keep);
    encoded
}

/// 标准 base64（含 = 补齐）。自研小函数，避免为 4 个短串引入依赖。
fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// 极简 xorshift64 PRNG：仅为 dm_img 的"每次随机有熵"服务，
/// 非密码学用途；seed=0 时替换为非零常量（xorshift 不能从 0 出发）。
struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next_u64() % n
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
        params
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn fnval_constants_match_design_doc() {
        // 投稿 4048 = 16|64|128|256|512|1024|2048。
        assert_eq!(FNVAL_VIDEO, 16 | 64 | 128 | 256 | 512 | 1024 | 2048);
        // 番剧旧版 143312 = 131072|12240；v2 12240 = 4048|8192。
        assert_eq!(FNVAL_PGC, 131072 | FNVAL_PGC_V2);
        assert_eq!(FNVAL_PGC_V2, FNVAL_VIDEO | 8192);
        assert_eq!(crate::select::QN_AUTO, 200);
    }

    #[test]
    fn pgc_routes_have_distinct_url_and_fnval() {
        assert_eq!(PgcRoute::default(), PgcRoute::Legacy);
        assert_eq!(PgcRoute::Legacy.url(), PGC_LEGACY_PLAYURL_API);
        assert_eq!(PgcRoute::V2.url(), PGC_V2_PLAYURL_API);
        assert_eq!(PgcRoute::Legacy.fnval(), 143312);
        assert_eq!(PgcRoute::V2.fnval(), 12240);
        assert_ne!(PgcRoute::Legacy.url(), PgcRoute::V2.url());
    }

    #[test]
    fn video_playurl_params_carry_fnval_and_dm_img() {
        let ps = video_playurl_params(Some("BV1xx411c7mD"), None, 62131, 42);
        assert_eq!(find(&ps, "bvid"), Some("BV1xx411c7mD"));
        assert_eq!(find(&ps, "cid"), Some("62131"));
        assert_eq!(find(&ps, "fnval"), Some("4048"));
        assert_eq!(find(&ps, "fnver"), Some("0"));
        assert_eq!(find(&ps, "fourk"), Some("1"));
        assert_eq!(find(&ps, "qn"), Some("127"));
        // dm_img 四件套必须齐全（D4 修订：playurl 默认携带）。
        for key in [
            "dm_img_list",
            "dm_img_str",
            "dm_cover_img_str",
            "dm_img_inter",
        ] {
            assert!(find(&ps, key).is_some(), "missing {key}");
        }
        assert_eq!(find(&ps, "dm_img_list"), Some("[]"));
    }

    #[test]
    fn video_playurl_params_aid_only() {
        let ps = video_playurl_params(None, Some(170001), 62131, 7);
        assert_eq!(find(&ps, "aid"), Some("170001"));
        assert!(find(&ps, "bvid").is_none());
    }

    #[test]
    fn pgc_playurl_params_route_dependent() {
        let legacy = pgc_playurl_params(
            1113720,
            Some(27108771611),
            Some("BV1KPDmY5ExB"),
            PgcRoute::Legacy,
        );
        assert_eq!(find(&legacy, "ep_id"), Some("1113720"));
        assert_eq!(find(&legacy, "cid"), Some("27108771611"));
        assert_eq!(find(&legacy, "fnval"), Some("143312"));
        assert_eq!(find(&legacy, "fourk"), Some("1"));
        let v2 = pgc_playurl_params(1113720, None, None, PgcRoute::V2);
        assert_eq!(find(&v2, "fnval"), Some("12240"));
        // 番剧参数不带 dm_img（不签名、非强风控面，D4 最小指纹面）。
        assert!(find(&v2, "dm_img_str").is_none());
    }

    #[test]
    fn season_and_review_params() {
        let s = season_params(Some(1113720), None);
        assert_eq!(find(&s, "ep_id"), Some("1113720"));
        assert!(find(&s, "season_id").is_none());
        let s = season_params(None, Some(48831));
        assert_eq!(find(&s, "season_id"), Some("48831"));
        assert_eq!(find(&review_params(24097891), "media_id"), Some("24097891"));
        assert_eq!(
            pgc_referer(1113720),
            "https://www.bilibili.com/bangumi/play/ep1113720"
        );
    }

    #[test]
    fn dm_img_is_deterministic_per_seed() {
        assert_eq!(dm_img_params(12345), dm_img_params(12345));
        assert_ne!(dm_img_params(12345), dm_img_params(54321));
    }

    #[test]
    fn dm_img_shapes() {
        let ps = dm_img_params(99);
        let inter = find(&ps, "dm_img_inter").unwrap();
        // 紧凑 JSON（无空格），可解析，结构符合 yt-dlp 形状。
        assert!(!inter.contains(' '));
        let v: serde_json::Value = serde_json::from_str(inter).unwrap();
        assert_eq!(v["ds"], serde_json::json!([]));
        assert_eq!(v["wh"].as_array().unwrap().len(), 3);
        assert_eq!(v["of"].as_array().unwrap().len(), 3);
        // wh 第三项 = rnd(0..114)，of 第一项 = 50 + ornd，of 第二项 = 2*ornd。
        let wh: Vec<i64> = v["wh"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_i64().unwrap())
            .collect();
        let of: Vec<i64> = v["of"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_i64().unwrap())
            .collect();
        assert_eq!(of[0], 50 + of[2]);
        assert_eq!(of[1], 2 * of[2]);
        assert!((0..114).contains(&wh[2]));
        assert!((0..514).contains(&of[2]));
        // 两个 base64 串只含 base64 字母表且非空。
        for key in ["dm_img_str", "dm_cover_img_str"] {
            let s = find(&ps, key).unwrap();
            assert!(!s.is_empty());
            assert!(s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/'));
        }
    }

    #[test]
    fn base64_encode_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
