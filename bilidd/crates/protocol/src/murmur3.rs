//! MurmurHash3 x64 128 —— 哈希本体按公开算法规格自研实现（非抄录任何 GPL 源码）。
//!
//! ## buvid_fp 置信度标注（低置信度假设，非已确认事实）
//!
//! 公开 bilibili-API-collect 文档未收录 murmur3/buvid_fp 规格（调研全文检索
//! 0 命中）。“buvid_fp = murmur3_x64_128(UA, seed=31)，输出 hex(h1)+hex(h2)、
//! 各段不补零（Python hex()[2:] 语义，低 64 位 h1 在前，结果可短于 32 字符）”
//! 这一生成方式仅来自 stanzhai 参考项目的代码级观察，属**低置信度假设**，
//! 待真实浏览器抓包交叉验证后方可视为确认事实。哈希算法本身（MurmurHash3
//! x64 128）是公开标准规格，置信度不受此影响。

/// 算法常量 c1。
const C1: u64 = 0x87c3_7b91_1142_53d5;
/// 算法常量 c2。
const C2: u64 = 0x4cf5_ad43_2745_937f;

/// 块混合：k1 *= c1; rotl 31; k1 *= c2。
#[inline]
fn mix_k1(mut k: u64) -> u64 {
    k = k.wrapping_mul(C1);
    k = k.rotate_left(31);
    k.wrapping_mul(C2)
}

/// 块混合：k2 *= c2; rotl 33; k2 *= c1。
#[inline]
fn mix_k2(mut k: u64) -> u64 {
    k = k.wrapping_mul(C2);
    k = k.rotate_left(33);
    k.wrapping_mul(C1)
}

/// 终态混淆 fmix64。
#[inline]
fn fmix64(mut k: u64) -> u64 {
    k ^= k >> 33;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^= k >> 33;
    k
}

/// MurmurHash3 x64 128：返回 (h1, h2)，h1 为低 64 位。
///
/// 全程 wrapping 运算（模 2^64），块内按小端读取 u64；
/// 尾部不足 16 字节按公开规格分别填入 k1/k2 后混合。
pub fn murmur3_x64_128(data: &[u8], seed: u64) -> (u64, u64) {
    let mut h1 = seed;
    let mut h2 = seed;

    let mut chunks = data.chunks_exact(16);
    for block in &mut chunks {
        let k1 = u64::from_le_bytes(block[0..8].try_into().unwrap());
        let k2 = u64::from_le_bytes(block[8..16].try_into().unwrap());

        h1 ^= mix_k1(k1);
        h1 = h1.rotate_left(27).wrapping_add(h2);
        h1 = h1.wrapping_mul(5).wrapping_add(0x52dc_e729);

        h2 ^= mix_k2(k2);
        h2 = h2.rotate_left(31).wrapping_add(h1);
        h2 = h2.wrapping_mul(5).wrapping_add(0x3849_5ab5);
    }

    // 尾部（0..15 字节）：前 8 字节小端填入 k1，其余填入 k2。
    let tail = chunks.remainder();
    let mut k1: u64 = 0;
    let mut k2: u64 = 0;
    for (i, &b) in tail.iter().enumerate().take(8) {
        k1 |= (b as u64) << (8 * i);
    }
    for (i, &b) in tail.iter().enumerate().skip(8) {
        k2 |= (b as u64) << (8 * (i - 8));
    }
    if tail.len() > 8 {
        h2 ^= mix_k2(k2);
    }
    if !tail.is_empty() {
        h1 ^= mix_k1(k1);
    }

    // 终态：异或长度、交叉相加、fmix64、再交叉相加。
    h1 ^= data.len() as u64;
    h2 ^= data.len() as u64;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    h1 = fmix64(h1);
    h2 = fmix64(h2);
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    (h1, h2)
}

/// buvid_fp 指纹：hex(h1) + hex(h2)，各段不补零，seed 由调用方给定。
pub fn buvid_fp_hex(ua: &str, seed: u64) -> String {
    let (h1, h2) = murmur3_x64_128(ua.as_bytes(), seed);
    // Rust 的 {:x} 与 Python hex()[2:] 一致：不补前导零。
    format!("{:x}{:x}", h1, h2)
}

/// buvid_fp 指纹（B站默认 seed = 31）。
pub fn buvid_fp(ua: &str) -> String {
    buvid_fp_hex(ua, 31)
}
