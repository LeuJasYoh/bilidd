//! bili_ticket 签名 —— Web 端风控票据的 hexsign 字段。
//!
//! 规格：HMAC-SHA256(key = "XgwSnGZ1p", msg = "ts{ts}")，输出小写 hex。
//! ts 为秒级时间戳。纯计算，票据的获取/续期（网络行为）不在本 crate。

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// bili_ticket hexsign 的固定 HMAC 密钥（公开协议事实）。
pub const TICKET_HMAC_KEY: &[u8] = b"XgwSnGZ1p";

/// 计算 bili_ticket 的 hexsign：HMAC-SHA256("ts{ts}") 小写 hex（64 字符）。
pub fn hexsign(ts: u64) -> String {
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(TICKET_HMAC_KEY).expect("固定长度密钥必然合法");
    mac.update(format!("ts{ts}").as_bytes());
    crate::hex_lower(&mac.finalize().into_bytes())
}
