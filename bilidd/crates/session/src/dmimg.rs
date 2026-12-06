//! dm_img 空壳四件套生成器（纯函数，随机有熵）。
//!
//! ## 来源与许可证
//!
//! 思路借鉴 yt-dlp `yt_dlp/extractor/bilibili.py:169-211`（**Unlicense 公有领域**）
//! 的 `_dm_params`：B站前端 `bili-user-fingerprint.min.js` 的
//! `window.__biliUserFp__.queryUserLog` 会读取这些字段，鼠标/点击事件难以伪造，
//! 所以“行为列表留空 + 其余字段随机填充”的空壳即可放行播放。本项目**借鉴思路后
//! 自研实现**（不复制 Python 代码），并做两点强化：
//!
//! 1. 屏幕分辨率**每次调用重新加权随机**（yt-dlp 用 functools.cache 每进程固定）——
//!    更契合设计草案 D4“每次随机有熵”，规避 stanzhai 全体用户同一台 RTX4060 的
//!    无熵聚类坑；
//! 2. 随机源通过 `rand::Rng` 注入：核心是纯函数，可离线钉死取值范围/分布/确定性。
//!
//! M0 实测（A3/A4、B2）：匿名/登录态 playurl **都不强制** dm_img，但 yt-dlp 实践
//! 是“低成本恒带防收紧”。设计草案 D4 修订因此把 dm_img 从“强风控备用件”升级为
//! **playurl 默认携带**；resolver 通过 [`DmImgParams::query_pairs`] 直接拼进参数表。
//!
//! ## 四件套
//!
//! | 参数 | 形态 |
//! | --- | --- |
//! | `dm_img_list` | 固定 `[]`（行为事件留空） |
//! | `dm_img_str` | 16–64 个可打印字符 → base64 → **去尾 2 字符** |
//! | `dm_cover_img_str` | 32–128 个可打印字符 → base64 → **去尾 2 字符** |
//! | `dm_img_inter` | 紧凑 JSON：`{"ds":[],"wh":[w,h,r],"of":[x,y,r]}`（无空格） |
//!
//! 去尾 2 字符：原 JS 指纹串形态就是截断的 base64；对 16..=64 / 32..=128 字节的
//! 输入，base64 末尾至多 2 个 `=` padding，去尾恰好剥掉 padding（也可能连带 1–2
//! 个数据字符）——与 yt-dlp `b64[:-2]` 行为一致。

use base64::Engine;
use rand::Rng;

/// Python `string.printable` 的等价表：数字+小写+大写+32 标点+6 空白 = 100 字节。
///
/// 注意标点里含反引号与反斜杠，按 Python 原序排列；用 `\x60` 写反引号避免
/// 文档/源码工具误读。
pub const PRINTABLE: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!\"#$%&'()*+,-./:;<=>?@[\\]^_\x60{|}~ \t\n\r\x0b\x0c";

/// 加权屏幕分辨率表（来自 yt-dlp 的 7 档权重；事实数据/算法参数）。
///
/// 每项 =(宽, 高, 权重)。权重总和 78：1920×1080 与 1366×768 各 18 最主流。
pub const SCREEN_RESOLUTIONS: [(u32, u32, u32); 7] = [
    (1920, 1080, 18),
    (1366, 768, 18),
    (1536, 864, 17),
    (1280, 720, 8),
    (2560, 1440, 7),
    (1440, 900, 5),
    (1600, 900, 5),
];

/// 权重总和（加权抽样上界；测试钉死，防改表漏改）。
pub const SCREEN_WEIGHT_TOTAL: u32 = 78;

/// 屏幕分辨率档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenResolution {
    /// 宽（像素）。
    pub width: u32,
    /// 高（像素）。
    pub height: u32,
}

/// 按权重随机抽一档分辨率（纯函数，Rng 注入）。
pub fn pick_screen_resolution<R: Rng + ?Sized>(rng: &mut R) -> ScreenResolution {
    pick_screen_resolution_by_roll(rng.gen_range(0..SCREEN_WEIGHT_TOTAL))
}

/// 纯映射：权重区间序号 → 分辨率（[0,18)→1920×1080、[18,36)→1366×768 …）。
///
/// 越界 roll 取最后一档兜底（调用方只会传 0..78；纯函数不 panic）。
pub fn pick_screen_resolution_by_roll(roll: u32) -> ScreenResolution {
    let mut accumulated = 0u32;
    for (width, height, weight) in SCREEN_RESOLUTIONS {
        accumulated += weight;
        if roll < accumulated {
            return ScreenResolution { width, height };
        }
    }
    let (width, height, _) = SCREEN_RESOLUTIONS[SCREEN_RESOLUTIONS.len() - 1];
    ScreenResolution { width, height }
}

/// wh 线性变换（yt-dlp get_wh 公式）：`[2w+2h+3r, 4w-h+r, r]`。
pub fn wh_from_roll(width: u32, height: u32, roll: u64) -> [u64; 3] {
    let (w, h) = (u64::from(width), u64::from(height));
    [2 * w + 2 * h + 3 * roll, 4 * w - h + roll, roll]
}

/// of 线性变换（yt-dlp get_of 公式）：`[3top+2left+r, 4top-4left+2r, r]`。
pub fn of_from_roll(scroll_top: u64, scroll_left: u64, roll: u64) -> [u64; 3] {
    [
        3 * scroll_top + 2 * scroll_left + roll,
        4 * scroll_top - 4 * scroll_left + 2 * roll,
        roll,
    ]
}

/// 随机可打印字符 → base64 → 去尾 2 字符。
///
/// 输出只含 base64 字母表（`A-Za-z0-9+/`），无 `=` padding（去尾恰好剥掉）。
/// `min_bytes`/`max_bytes` 为随机输入字节数区间（含端点）。
pub fn random_printable_base64<R: Rng + ?Sized>(
    rng: &mut R,
    min_bytes: usize,
    max_bytes: usize,
) -> String {
    let lo = min_bytes.min(max_bytes);
    let hi = max_bytes.max(min_bytes);
    let count = rng.gen_range(lo..=hi);
    let mut bytes = Vec::with_capacity(count);
    for _ in 0..count {
        bytes.push(PRINTABLE[rng.gen_range(0..PRINTABLE.len())]);
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let keep = encoded.len().saturating_sub(2);
    encoded[..keep].to_owned()
}

/// 生成 dm_img_inter 紧凑 JSON（ds 空、wh/of 随机；无空格）。
pub fn dm_img_inter<R: Rng + ?Sized>(rng: &mut R) -> String {
    let resolution = pick_screen_resolution(rng);
    let wh = wh_from_roll(
        resolution.width,
        resolution.height,
        rng.gen_range(0..114u64),
    );
    let of = of_from_roll(rng.gen_range(0..=100u64), 0, rng.gen_range(0..514u64));
    format!(
        "{{\"ds\":[],\"wh\":[{},{},{}],\"of\":[{},{},{}]}}",
        wh[0], wh[1], wh[2], of[0], of[1], of[2]
    )
}

/// dm_img 四件套取值（playurl 查询参数）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmImgParams {
    /// dm_img_list：固定 `[]`。
    pub list: String,
    /// dm_img_str：16–64 字节随机 printable 的 base64 去尾。
    pub img_str: String,
    /// dm_cover_img_str：32–128 字节随机 printable 的 base64 去尾。
    pub cover_img_str: String,
    /// dm_img_inter：紧凑 JSON。
    pub inter: String,
}

impl DmImgParams {
    /// dm_img_list 的固定值（行为事件留空；原 JS 允许无鼠标操作播放）。
    pub const EMPTY_LIST: &'static str = "[]";

    /// 生成一份四件套（Rng 注入，纯函数）。
    pub fn generate<R: Rng + ?Sized>(rng: &mut R) -> Self {
        Self {
            list: Self::EMPTY_LIST.to_owned(),
            img_str: random_printable_base64(rng, 16, 64),
            cover_img_str: random_printable_base64(rng, 32, 128),
            inter: dm_img_inter(rng),
        }
    }

    /// 用 OS 熵生成一份四件套（生产入口，每次随机有熵）。
    pub fn generate_random() -> Self {
        Self::generate(&mut rand::thread_rng())
    }

    /// 转 playurl 查询参数（resolver 直接拼进参数表；顺序固定便于测试）。
    pub fn query_pairs(&self) -> Vec<(String, String)> {
        vec![
            ("dm_img_list".to_owned(), self.list.clone()),
            ("dm_img_str".to_owned(), self.img_str.clone()),
            ("dm_cover_img_str".to_owned(), self.cover_img_str.clone()),
            ("dm_img_inter".to_owned(), self.inter.clone()),
        ]
    }
}

/// 生成一份四件套（自由函数入口，便于 resolver 不引类型名）。
pub fn dm_params<R: Rng + ?Sized>(rng: &mut R) -> DmImgParams {
    DmImgParams::generate(rng)
}

/// 用 OS 熵生成一份四件套。
pub fn dm_params_random() -> DmImgParams {
    DmImgParams::generate_random()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    const BASE64_ALPHABET: &[u8] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    fn rng(seed: u64) -> StdRng {
        StdRng::seed_from_u64(seed)
    }

    #[test]
    fn printable_table_matches_python_string_printable() {
        assert_eq!(PRINTABLE.len(), 100);
        let unique: std::collections::BTreeSet<u8> = PRINTABLE.iter().copied().collect();
        assert_eq!(unique.len(), 100, "可打印表不应有重复字节");
        assert_eq!(PRINTABLE.iter().filter(|b| b.is_ascii_digit()).count(), 10);
        assert_eq!(
            PRINTABLE.iter().filter(|b| b.is_ascii_alphabetic()).count(),
            52
        );
        assert_eq!(PRINTABLE[0], b'0');
        assert_eq!(PRINTABLE[10], b'a');
        assert_eq!(PRINTABLE[36], b'A');
        assert_eq!(*PRINTABLE.last().unwrap(), 0x0c);
    }

    #[test]
    fn screen_weights_sum_to_total() {
        let sum: u32 = SCREEN_RESOLUTIONS.iter().map(|(_, _, w)| w).sum();
        assert_eq!(sum, SCREEN_WEIGHT_TOTAL);
    }

    #[test]
    fn screen_resolution_by_roll_boundaries() {
        let expected = [
            (0u32, (1920u32, 1080u32)),
            (17, (1920, 1080)),
            (18, (1366, 768)),
            (35, (1366, 768)),
            (36, (1536, 864)),
            (52, (1536, 864)),
            (53, (1280, 720)),
            (60, (1280, 720)),
            (61, (2560, 1440)),
            (67, (2560, 1440)),
            (68, (1440, 900)),
            (72, (1440, 900)),
            (73, (1600, 900)),
            (77, (1600, 900)),
            (78, (1600, 900)),
        ];
        for (roll, (w, h)) in expected {
            let got = pick_screen_resolution_by_roll(roll);
            assert_eq!((got.width, got.height), (w, h), "roll={roll}");
        }
    }

    #[test]
    fn wh_and_of_formulas() {
        assert_eq!(wh_from_roll(1920, 1080, 0), [6000, 6600, 0]);
        assert_eq!(wh_from_roll(1920, 1080, 113), [6339, 6713, 113]);
        assert_eq!(of_from_roll(10, 10, 0), [50, 0, 0]);
        assert_eq!(of_from_roll(100, 0, 513), [813, 1426, 513]);
    }

    #[test]
    fn base64_output_charset_and_length_range() {
        let mut rng = rng(7);
        for _ in 0..300 {
            let img = random_printable_base64(&mut rng, 16, 64);
            assert!((22..=86).contains(&img.len()), "len={}", img.len());
            assert!(img.bytes().all(|b| BASE64_ALPHABET.contains(&b)));
            assert!(!img.contains('='), "去尾应剥掉 padding：{img}");

            let cover = random_printable_base64(&mut rng, 32, 128);
            assert!((42..=170).contains(&cover.len()), "len={}", cover.len());
            assert!(cover.bytes().all(|b| BASE64_ALPHABET.contains(&b)));
        }
    }

    #[test]
    fn base64_is_deterministic_per_seed_and_differs_across_seeds() {
        let a = random_printable_base64(&mut rng(1), 16, 64);
        let b = random_printable_base64(&mut rng(1), 16, 64);
        assert_eq!(a, b, "同种子必须可复现");
        let c = random_printable_base64(&mut rng(2), 16, 64);
        assert_ne!(a, c, "不同种子应不同（随机有熵）");
    }

    #[test]
    fn dm_img_inter_is_compact_json_with_empty_ds() {
        let inter = dm_img_inter(&mut rng(3));
        assert!(!inter.contains(' '), "紧凑 JSON 不应有空格: {inter}");
        assert!(inter.starts_with("{\"ds\":[]"), "字段顺序 ds 开头: {inter}");
        let value: serde_json::Value = serde_json::from_str(&inter).unwrap();
        assert_eq!(value["ds"], serde_json::json!([]));
        assert_eq!(value["wh"].as_array().unwrap().len(), 3);
        assert_eq!(value["of"].as_array().unwrap().len(), 3);
        assert!(value["wh"][2].as_u64().unwrap() < 114);
        assert!(value["of"][2].as_u64().unwrap() < 514);
    }

    #[test]
    fn dm_img_inter_values_within_expected_bounds() {
        let mut rng = rng(11);
        for _ in 0..500 {
            let inter = dm_img_inter(&mut rng);
            let value: serde_json::Value = serde_json::from_str(&inter).unwrap();
            let wh: Vec<u64> = value["wh"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            let of: Vec<u64> = value["of"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            assert!((4000..=8339).contains(&wh[0]), "wh[0]={}", wh[0]);
            assert!((4400..=8913).contains(&wh[1]), "wh[1]={}", wh[1]);
            assert!((0..=813).contains(&of[0]), "of[0]={}", of[0]);
            assert!((0..=1426).contains(&of[1]), "of[1]={}", of[1]);
        }
    }

    #[test]
    fn dm_params_shape_and_query_pairs() {
        let params = DmImgParams::generate(&mut rng(5));
        assert_eq!(params.list, "[]");
        assert!(!params.img_str.is_empty());
        assert!(!params.cover_img_str.is_empty());
        assert!(!params.inter.is_empty());
        let pairs = params.query_pairs();
        assert_eq!(pairs.len(), 4);
        assert_eq!(pairs[0].0, "dm_img_list");
        assert_eq!(pairs[1].0, "dm_img_str");
        assert_eq!(pairs[2].0, "dm_cover_img_str");
        assert_eq!(pairs[3].0, "dm_img_inter");
        assert_eq!(pairs[1].1, params.img_str);
        assert_eq!(pairs[3].1, params.inter);
    }

    #[test]
    fn two_generations_have_different_entropy() {
        let a = DmImgParams::generate(&mut rng(100));
        let b = DmImgParams::generate(&mut rng(200));
        assert_ne!(a, b);
        assert_ne!(a.img_str, b.img_str);
    }

    #[test]
    fn random_generation_is_usable() {
        let params = dm_params_random();
        assert_eq!(params.list, "[]");
        assert!(!params.img_str.is_empty());
        let _ = dm_params(&mut rng(9));
    }
}
