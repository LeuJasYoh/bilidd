//! # protocol —— bilidd 协议核心（M0）
//!
//! 纯函数 crate：**零 IO、零网络、零全局状态**，只做协议层的计算与类型定义：
//!
//! - wbi：WBI 请求签名（mixin key 推导 + enc_wbi）；
//! - murmur3：MurmurHash3 x64 128 与 buvid_fp 指纹；
//! - ticket：bili_ticket 的 HMAC-SHA256 hexsign；
//! - quality：qn / codecid 常量表与查询函数；
//! - envelope：API 响应信封（普通 data 与 PGC result 两种变体）。
//!
//! ## 来源与许可证纪律
//!
//! WBI、bili_ticket、qn/codecid、响应信封等协议知识来自公开的
//! bilibili-API-collect 文档；设计参考 stanzhai/bilidown（GPL-3.0），但本
//! crate 为**自研实现**，不复制其源码，仅以公开测试向量校验“输入 → 输出”
//! 的行为一致性。例外：buvid_fp = murmur3(UA, seed=31) 未被公开文档收录，
//! 仅为参考项目代码级观察得出的低置信度假设，待抓包交叉验证（见 murmur3 模块）。

pub mod envelope;
pub mod murmur3;
pub mod quality;
pub mod ticket;
pub mod wbi;

pub use envelope::{voucher_from_data, ApiError, PgcResponse, Response};
pub use murmur3::{buvid_fp, buvid_fp_hex, murmur3_x64_128};
pub use ticket::hexsign;
pub use wbi::{enc_wbi, mixin_key, wbi_keys_from_nav, SignedQuery, WbiError};

/// 小写 hex 编码（自研小函数，避免引入 hex crate）。
pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
