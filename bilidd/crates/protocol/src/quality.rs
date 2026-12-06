//! qn / codecid 常量表与查询函数（数值来自公开 bilibili-API-collect 资料）。
//!
//! - 视频清晰度 qn：auto=200 为本项目约定的“自动”哨兵值，其余为B站接口取值；
//! - 音频清晰度 qn：auto=30300 同为约定哨兵值；
//! - 编码 codecid：auto=20 为约定哨兵值；
//! - DASH codecs 串（如 avc1.640032）按前缀映射到 codecid。

/// 视频清晰度表：(标签, qn)，按清晰度从高到低排列（auto 除外）。
pub const VIDEO_QN_TABLE: &[(&str, u32)] = &[
    ("auto", 200),
    ("8K", 127),
    ("杜比视界", 126),
    ("HDR", 125),
    ("4K_SDR", 122),
    ("4K", 120),
    ("1080P60", 116),
    ("1080P+", 112),
    ("AI", 100),
    ("1080P", 80),
    ("720P", 64),
    ("480P", 32),
    ("360P", 16),
    ("240P", 6),
];

/// 音频清晰度表：(标签, qn)。
pub const AUDIO_QN_TABLE: &[(&str, u32)] = &[
    ("auto", 30300),
    ("HiRes", 30251),
    ("杜比全景声", 30250),
    ("192K", 30280),
    ("132K", 30232),
    ("64K", 30216),
];

/// 视频编码表：(名称, codecid)。
pub const CODECID_TABLE: &[(&str, u32)] = &[("auto", 20), ("AVC", 7), ("HEVC", 12), ("AV1", 13)];

/// 标签 → 视频 qn（ASCII 大小写不敏感）。
pub fn video_qn(label: &str) -> Option<u32> {
    lookup(VIDEO_QN_TABLE, label)
}

/// 视频 qn → 标签。
pub fn video_label(qn: u32) -> Option<&'static str> {
    rlookup(VIDEO_QN_TABLE, qn)
}

/// 标签 → 音频 qn（ASCII 大小写不敏感）。
pub fn audio_qn(label: &str) -> Option<u32> {
    lookup(AUDIO_QN_TABLE, label)
}

/// 音频 qn → 标签。
pub fn audio_label(qn: u32) -> Option<&'static str> {
    rlookup(AUDIO_QN_TABLE, qn)
}

/// 名称 → codecid（ASCII 大小写不敏感）。
pub fn codecid(name: &str) -> Option<u32> {
    lookup(CODECID_TABLE, name)
}

/// codecid → 名称。
pub fn codec_name(id: u32) -> Option<&'static str> {
    rlookup(CODECID_TABLE, id)
}

/// 从 DASH codecs 串前缀映射 codecid：
/// avc1 → 7；hev1 / hvc1 / dvh1 → 12；av01 → 13；未知前缀 → None。
///
/// 串形如 avc1.640032、hev1.1.6.L93.B0、av01.0.04M.08；比较忽略大小写与首尾空白。
pub fn codecid_from_codecs(codecs: &str) -> Option<u32> {
    let c = codecs.trim().to_ascii_lowercase();
    if c.starts_with("avc1") {
        Some(7)
    } else if c.starts_with("hev1") || c.starts_with("hvc1") || c.starts_with("dvh1") {
        Some(12)
    } else if c.starts_with("av01") {
        Some(13)
    } else {
        None
    }
}

fn lookup(table: &[(&'static str, u32)], label: &str) -> Option<u32> {
    table
        .iter()
        .find(|(l, _)| l.eq_ignore_ascii_case(label))
        .map(|(_, q)| *q)
}

fn rlookup(table: &[(&'static str, u32)], q: u32) -> Option<&'static str> {
    table.iter().find(|(_, v)| *v == q).map(|(l, _)| *l)
}
