//! # session —— bilidd 登录态与凭证（M1 登录版）
//!
//! 负责“成为登录用户”和“把登录态安全地留在本机”这一整条链：
//!
//! - [`cookie`]：Cookie 粘贴三形态解析（Cookie 头 / `k=v; …` / JSON 对象）+ 登录
//!   Set-Cookie **收割**（M0 B1 实测 6 键：SESSDATA / bili_jct / DedeUserID /
//!   DedeUserID__ckMd5 / sid / default_sites）——**纯函数**；
//! - [`qrcode`]：扫码登录协议（generate / poll）响应解析与状态映射。**状态在内层
//!   `data.code`**（86101 未扫 / 86090 已扫 / 86038 过期 / 0 成功），不是根 code——
//!   只判根 code 会把“未扫码”误判成成功（M0 文档调研 §1.3 的坑）——**纯函数**；
//! - [`nav`]：登录校验（`x/web-interface/nav` 的 `isLogin` / `uname`）——**纯解析**；
//! - [`dmimg`]：dm_img 四件套空壳生成器（**纯函数**，加权随机屏幕分辨率 + 随机
//!   printable base64 去尾 + 紧凑 JSON + ds/list 留空；yt-dlp bilibili.py:169-211
//!   （Unlicense）借思路、自研实现），**每次随机有熵**，供 resolver 的 playurl 携带，
//!   规避 stanzhai“全体用户同一台 RTX4060”的指纹无熵聚类坑（设计草案 D4 修订）；
//! - [`credentials`]：凭证包（cookies + refresh_token + obtained_at）序列化与校验；
//! - [`vault`]：加密存储。默认 **keyring**（Windows DPAPI / macOS Keychain / Linux
//!   secret-service）；系统密钥库不可用时**降级为本地加密文件**（ChaCha20-Poly1305，
//!   密钥文件与密文同目录——安全边界见 [`vault`] 模块文档，这是明确的降级形态）。
//!   两种后端都是**临时文件 + rename 原子写**（复用 store::write_atomic）；
//! - [`transport`]：会话层 HTTP 注入点（trait [`transport::SessionHttp`]），生产实现
//!   包 net::HttpClient；**测试用脚本桩，绝不发真实 B站请求**；
//! - [`login`]：登录编排（扫码 begin/poll、Cookie 粘贴 + nav 校验、凭证落盘、
//!   启动恢复），时序由调用方驱动（库内不 sleep，便于离线测试）；
//! - [`refresh`]：**M2 已实现**——cookie 刷新四步（cookie/info → RSA-OAEP-SHA256
//!   correspondPath → div#1-name 取 refresh_csrf → cookie/refresh → confirm/refresh，
//!   M0 B3 实测流程）+ 单飞锁 + 原子轮换落盘 + 失败降级重登（-101/-111/86095）+
//!   强制刷新（refresh=false 仅建议不门禁）+ nav 心跳（[`refresh::RefreshService::check_health`]）。
//!   HTTP 经 [`transport::SessionHttp`] 注入、时钟经 [`refresh::RefreshClock`] 注入，
//!   全部可离线测试。
//!
//! ## 设计依据
//!
//! - 设计草案 D4（指纹随机有熵）、D5（凭证加密 + 原子写 + 最小权限）、D6（登录态
//!   主动刷新，M2）、D12（凭证面最小化：下载主链路只需要 SESSDATA 集）；
//! - `design/M0-协议验证报告.md` §6 B1/B3/B4 实测（6 键 Set-Cookie、refresh_token
//!   在响应体、刷新四步走通、confirm 后旧 SESSDATA 即时仍有效）；
//! - `design/M0-协议文档调研.md` §1/§2（二维码 data.code 语义、刷新四步与错误码）。
//!
//! ## 凭证最小面与安全边界
//!
//! - Cookie 粘贴**必须有 SESSDATA**；bili_jct 仅在 M2 刷新/注销等必要 POST 使用。
//! - vault 只持有敏感凭证；config.json 只存非敏感配置（D5）。
//! - 降级文件后端的密钥文件与密文同目录：**只防明文被顺手读到/随备份泄露，不防
//!   同机恶意进程**。生产环境应使用系统密钥库（keyring 可用时自动选择）。
//!
//! ## 许可证纪律
//!
//! stanzhai-bilidown 为 GPL-3.0，本项目**只借设计不抄代码**（扫码状态机、Cookie
//! 收割思路、四步刷新事实均来自公开协议文档与 M0 实测）；yt-dlp 为 Unlicense
//! 公有领域，dm_img 空壳算法借鉴其思路后自研实现（见 [`dmimg`] 文档）。全部实现
//! 为 bilidd 自研。
//!
//! ## 离线测试纪律
//!
//! 网络路径一律通过 [`transport::SessionHttp`] 注入；单元测试使用脚本桩，**不向
//! B站发任何真实请求**；核心逻辑（解析/状态映射/指纹生成/序列化/加密）均为纯函数
//! 或临时目录文件操作。

pub mod cookie;
pub mod credentials;
pub mod dmimg;
pub mod login;
pub mod nav;
pub mod qrcode;
pub mod refresh;
pub mod transport;
pub mod vault;

pub use cookie::{
    parse_cookie_input, parse_set_cookie, CookieHarvest, CookieSet, SetCookie, BILI_JCT,
    DEDE_USER_ID, DEDE_USER_ID_CK_MD5, DEFAULT_COOKIE_DOMAIN, DEFAULT_COOKIE_PATH,
    HARVEST_COOKIE_KEYS, LOGIN_COOKIE_KEYS, SESSDATA,
};
pub use credentials::{CredentialBundle, CREDENTIAL_BUNDLE_VERSION};
pub use dmimg::{dm_params, dm_params_random, DmImgParams, ScreenResolution};
pub use login::{check_health, validate_nav, LoginService, LoginState, QrLoginFlow, QrPollOutcome};
pub use nav::{NavInfo, NAV_URL};
pub use qrcode::{
    parse_qr_generate, parse_qr_poll, qr_generate_params, qr_poll_params, QrCodeInfo, QrPollData,
    QrPollStatus, QR_GENERATE_URL, QR_POLL_URL,
};
pub use refresh::{
    classify_refresh_failure, confirm_refresh_form, cookie_info_params, cookie_refresh_form,
    correspond_path_from_pem, correspond_path_input, correspond_path_with_key, hex_lower,
    parse_bili_public_key, parse_confirm_response, parse_cookie_info, parse_refresh_csrf,
    parse_refresh_response, CookieInfo, CredentialRefresher, PendingRefresher, RefreshClock,
    RefreshFailureKind, RefreshOutcome, RefreshResult, RefreshService, RefreshState, SystemClock,
    BILI_RSA_PUBLIC_KEY_PEM, CODE_CSRF_INVALID, CODE_NOT_LOGGED_IN, CODE_REFRESH_TOKEN_EXPIRED,
    CODE_REFRESH_TOKEN_ROTATED, CONFIRM_REFRESH_URL, COOKIE_INFO_URL, COOKIE_REFRESH_URL,
    CORRESPOND_PATH_HEX_LEN, CORRESPOND_URL_PREFIX,
};
pub use transport::{BoxFuture, HttpReply, NetSessionHttp, SessionHttp};
pub use vault::{
    select_backend, BackendKind, CredentialStore, EncryptedFileVault, KeyringVault, Vault,
    KEYRING_ACCOUNT, KEYRING_SERVICE,
};

use contract::Error;

/// B站业务码 → contract::Error（分类委托契约层；消息空时补默认文案）。
///
/// session 的失败语义：登录过期（-101）/风控（-352/-403/-412）→ ReResolve，
/// 由上层决定“重登”或“暂停任务”；参数/协议畸形 → Fatal；传输/畸形响应 → RetryBlock。
pub(crate) fn bili_error(code: i64, message: &str) -> Error {
    let message = if message.trim().is_empty() {
        format!("B站业务错误 code={code}")
    } else {
        message.to_owned()
    };
    Error::from_bili_code(code, message)
}

/// JSON 载荷解析失败（畸形响应可能是风控页/传输截断）→ RetryBlock。
///
/// 与 net::HttpClient::get_json 的缺省策略一致：原地重试一次比直接失败合理，
/// 持续畸形由上层配额兜底。
pub(crate) fn json_decode_error(context: &str, err: &serde_json::Error) -> Error {
    Error::retry_block(0, format!("{context} 响应 JSON 解析失败: {err}"))
}
