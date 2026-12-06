//! CLI 参数定义与 StreamPreference 映射（clap derive，薄壳只做参数 -> 配置）。
//!
//! 纪律：CLI 只调用 driver 门面；这里的映射只产出 contract::StreamPreference 与
//! driver 的公开配置类型，不碰 resolver/net 的内部选流/网络逻辑。
//!
//! 全局参数（可写在子命令前后）：
//! - `--data-dir`：数据目录；
//! - `--proxy`：代理三模式（none=直连 / system=跟随系统与环境 / 手动 URL）；
//! - `--limit-rate`：下载限速（字节/秒，0=不限）。

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use contract::StreamPreference;
use driver::{DriverConfig, ProxyMode};

/// bilidd —— 自研 B站下载器（Rust 内核）。
#[derive(Debug, Parser)]
#[command(
    name = "bilidd",
    version,
    about = "bilidd —— 自研 B站下载器（Rust 内核：登录/解析/分块下载/无损合并）",
    long_about = None
)]
pub struct Cli {
    /// 数据目录（任务库/凭证/默认输出）；默认 Windows %APPDATA%/bilidd，其它 ~/.bilidd
    #[arg(long, global = true, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,

    /// 代理模式：none（直连并忽略环境代理，默认）/ system（跟随系统与环境变量）/ 手动 URL
    #[arg(long, global = true, value_name = "MODE", value_parser = parse_proxy)]
    pub proxy: Option<ProxyChoice>,

    /// 下载限速（字节/秒；可写 500K、2M、1.5MiB，K/M/G 按 1024 进位，0=不限；仅影响下载，不影响 API 请求）
    #[arg(
        long,
        global = true,
        value_name = "RATE",
        value_parser = parse_limit_rate,
        allow_hyphen_values = true
    )]
    pub limit_rate: Option<f64>,

    #[command(subcommand)]
    pub command: Command,
}

/// 子命令。
#[derive(Debug, Subcommand)]
pub enum Command {
    /// 扫码登录（终端渲染二维码，2 秒轮询直到确认）
    Login,
    /// 粘贴 Cookie 登录（Cookie 头 / k=v; 形式 / JSON 对象）
    Cookie {
        /// Cookie 原文
        raw: String,
    },
    /// 强制刷新 cookie 四步并做 nav 心跳（维护/诊断用；下载失败时会自动刷新一次）
    Refresh,
    /// 导入凭证包 JSON（{cookies:{name:value}, refresh_token}），加密落盘
    Import {
        /// 凭证包 JSON 路径（如探测工具产出的 creds.json）
        path: PathBuf,
    },
    /// 解析并下载一个视频/番剧（解析 -> 选流 -> CDN 探测 -> 分块下载 -> 合并落盘）
    Get {
        /// 链接或裸 ID（BV1xx.../av170001/ep1113720/ss48831/md24097891/b23.tv 短链）
        url: String,
        /// 输出目录（默认 数据目录/downloads）
        #[arg(short = 'o', long, value_name = "DIR")]
        output: Option<PathBuf>,
        /// 目标画质 qn（80=1080P，116=1080P60，120=4K；缺省自动最高可用）
        #[arg(long, value_name = "QN")]
        qn: Option<u32>,
        /// 视频编码偏好（auto 按 AV1 > HEVC > AVC 的默认序）
        #[arg(long, value_enum, default_value_t = CodecChoice::Auto)]
        codec: CodecChoice,
        /// 音频偏好（auto 优先 Hi-Res 无损，其次杜比全景声）
        #[arg(long, value_enum, default_value_t = AudioChoice::Auto)]
        audio: AudioChoice,
    },
    /// 任务列表（进行中 + 已完成）
    List {
        /// 只列已完成任务
        #[arg(long)]
        completed: bool,
        /// 最多显示条数（默认 50）
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
}

/// 代理选择（CLI 侧解析结果，映射到 driver::ProxyMode）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyChoice {
    /// 直连：不用代理，且忽略环境变量代理。
    None,
    /// 跟随系统/环境变量代理。
    System,
    /// 手动代理完整 URL（http/https/socks4/socks5）。
    Url(String),
}

impl ProxyChoice {
    /// 映射到内核代理模式。
    pub fn to_mode(&self) -> ProxyMode {
        match self {
            ProxyChoice::None => ProxyMode::None,
            ProxyChoice::System => ProxyMode::System,
            ProxyChoice::Url(url) => ProxyMode::Manual(url.clone()),
        }
    }

    /// 人话描述（get 启动时打印生效设置）。
    pub fn describe(&self) -> String {
        match self {
            ProxyChoice::None => "直连".to_owned(),
            ProxyChoice::System => "跟随系统".to_owned(),
            ProxyChoice::Url(url) => url.clone(),
        }
    }
}

/// 解析 --proxy：none/direct/off、system/env，或完整代理 URL。
fn parse_proxy(raw: &str) -> Result<ProxyChoice, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("代理不能为空：none / system / http://host:port / socks5://host:port".into());
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "none" | "direct" | "off" | "no" => return Ok(ProxyChoice::None),
        "system" | "auto" | "env" => return Ok(ProxyChoice::System),
        _ => {}
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(format!(
            "无法识别代理“{trimmed}”：请写 none、system 或完整 URL（如 http://127.0.0.1:7890、socks5://127.0.0.1:1080）"
        ));
    };
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h" => {}
        other => {
            return Err(format!(
                "不支持的代理协议“{other}”：可用 http/https/socks4/socks4a/socks5/socks5h"
            ));
        }
    }
    if rest.is_empty() {
        return Err(format!("代理 URL 缺少主机: {trimmed}"));
    }
    Ok(ProxyChoice::Url(trimmed.to_owned()))
}

/// 限速单位后缀 → 倍率（1024 进位；K/KiB 等价，符合二进制速率的常用写法）。
const RATE_UNITS: [(&str, f64); 13] = [
    ("gib", 1024.0 * 1024.0 * 1024.0),
    ("mib", 1024.0 * 1024.0),
    ("kib", 1024.0),
    ("gb", 1024.0 * 1024.0 * 1024.0),
    ("mb", 1024.0 * 1024.0),
    ("kb", 1024.0),
    ("gi", 1024.0 * 1024.0 * 1024.0),
    ("mi", 1024.0 * 1024.0),
    ("ki", 1024.0),
    ("g", 1024.0 * 1024.0 * 1024.0),
    ("m", 1024.0 * 1024.0),
    ("k", 1024.0),
    ("b", 1.0),
];

/// 解析 --limit-rate：纯数字按字节/秒，可带 K/M/G 或 KiB/MiB/GiB 后缀与 /s。
fn parse_limit_rate(raw: &str) -> Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("限速值不能为空（0 = 不限，示例：500K、2M、1.5MiB）".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "0" | "off" | "none" | "unlimited" | "nolimit" | "no-limit"
    ) {
        return Ok(0.0);
    }
    let body = lower.strip_suffix("/s").unwrap_or(lower.as_str()).trim();
    if body.is_empty() {
        return Err(format!("限速值缺少数字: {trimmed}"));
    }
    let (number, multiplier) = match RATE_UNITS
        .iter()
        .find_map(|(suffix, multiplier)| body.strip_suffix(suffix).map(|rest| (rest, *multiplier)))
    {
        Some(pair) => pair,
        None => (body, 1.0),
    };
    let value: f64 = number.trim().parse().map_err(|_| {
        format!("无法解析限速值“{raw}”：按字节/秒，可写 500K、2M、1.5MiB（0=不限）")
    })?;
    if !value.is_finite() {
        return Err(format!("限速值必须是有限数字: {raw}"));
    }
    if value < 0.0 {
        return Err("限速不能为负数（0 = 不限）".into());
    }
    let bytes_per_second = value * multiplier;
    if !bytes_per_second.is_finite() {
        return Err(format!("限速值过大: {raw}"));
    }
    if bytes_per_second < 1.0 {
        // 显式 0（如 0.0）仍表示不限；其余过小值/下溢（1e-400 → 0）拒绝，
        // 否则 4MiB 首块要等成百上千天，表现为 CLI 卡死。
        let has_nonzero_digit = lower.chars().any(|c| matches!(c, '1'..='9'));
        if bytes_per_second == 0.0 && !has_nonzero_digit {
            return Ok(0.0);
        }
        return Err(format!(
            "限速过小“{raw}”：最小 1 B/s（0 = 不限；常用写法 500K、2M）"
        ));
    }
    Ok(bytes_per_second)
}

/// 视频编码偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CodecChoice {
    /// 默认序：AV1(13) > HEVC(12) > AVC(7)
    Auto,
    /// 只选 AVC/H.264（兼容性最好）
    Avc,
    /// 只选 HEVC/H.265
    Hevc,
    /// 只选 AV1
    Av1,
}

impl CodecChoice {
    /// codecid 偏好序（contract::StreamPreference.codec_order）。
    pub fn codec_order(self) -> Vec<u32> {
        match self {
            CodecChoice::Auto => vec![13, 12, 7],
            CodecChoice::Avc => vec![7],
            CodecChoice::Hevc => vec![12],
            CodecChoice::Av1 => vec![13],
        }
    }
}

/// 音频偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AudioChoice {
    /// 默认：Hi-Res > 杜比 > 常规最高
    Auto,
    /// 优先 Hi-Res 无损（30251）
    Hires,
    /// 优先杜比全景声（30250）
    Dolby,
    /// 常规音频里取最高（30280 等）
    Highest,
}

impl AudioChoice {
    /// 应用到选流偏好（audio_id 保持 None = 自动按优先序选）。
    pub fn apply(self, pref: &mut StreamPreference) {
        match self {
            AudioChoice::Auto => {
                pref.prefer_hires = true;
                pref.prefer_dolby = true;
            }
            AudioChoice::Hires => {
                pref.prefer_hires = true;
                pref.prefer_dolby = false;
            }
            AudioChoice::Dolby => {
                pref.prefer_hires = false;
                pref.prefer_dolby = true;
            }
            AudioChoice::Highest => {
                pref.prefer_hires = false;
                pref.prefer_dolby = false;
            }
        }
    }
}

/// 参数 -> StreamPreference（纯函数，可单测）。
pub fn preference(qn: Option<u32>, codec: CodecChoice, audio: AudioChoice) -> StreamPreference {
    let mut pref = StreamPreference {
        qn,
        codec_order: codec.codec_order(),
        ..Default::default()
    };
    audio.apply(&mut pref);
    pref
}

/// 全局选项（所有子命令共用；已解析成 driver 可直接消费的值）。
#[derive(Debug, Clone, Default)]
pub struct GlobalOptions {
    /// 数据目录（None = 默认 %APPDATA%/bilidd）。
    pub data_dir: Option<PathBuf>,
    /// 代理（None = 不动内核默认值，即直连）。
    pub proxy: Option<ProxyChoice>,
    /// 下载限速（None = 不限；Some(0) 同样表示不限）。
    pub limit_rate: Option<f64>,
}

impl GlobalOptions {
    /// 参数 -> driver 配置（数据目录 + 选流偏好 + 代理/限速）。
    pub fn driver_config(&self, pref: StreamPreference) -> DriverConfig {
        let config = match &self.data_dir {
            Some(dir) => DriverConfig::with_data_dir(dir),
            None => DriverConfig::default(),
        }
        .with_preference(pref);
        let config = match &self.proxy {
            Some(proxy) => config.with_proxy(proxy.to_mode()),
            None => config,
        };
        match self.limit_rate {
            Some(rate) => config.with_rate_limit(rate),
            None => config,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).expect("参数应可解析")
    }

    fn parse_err(args: &[&str]) -> String {
        Cli::try_parse_from(args)
            .expect_err("参数应被拒绝")
            .to_string()
    }

    #[test]
    fn parses_get_with_all_flags() {
        let cli = parse(&[
            "bilidd",
            "get",
            "BV1xx411c7mD",
            "-o",
            "D:/out",
            "--qn",
            "120",
            "--codec",
            "hevc",
            "--audio",
            "hires",
        ]);
        match cli.command {
            Command::Get {
                url,
                output,
                qn,
                codec,
                audio,
            } => {
                assert_eq!(url, "BV1xx411c7mD");
                assert_eq!(output, Some(PathBuf::from("D:/out")));
                assert_eq!(qn, Some(120));
                assert_eq!(codec, CodecChoice::Hevc);
                assert_eq!(audio, AudioChoice::Hires);
            }
            other => panic!("期望 Get，实际: {other:?}"),
        }
    }

    #[test]
    fn get_defaults_are_auto() {
        let cli = parse(&["bilidd", "get", "av170001"]);
        assert_eq!(cli.proxy, None);
        assert_eq!(cli.limit_rate, None);
        match cli.command {
            Command::Get {
                url,
                output,
                qn,
                codec,
                audio,
            } => {
                assert_eq!(url, "av170001");
                assert_eq!(output, None);
                assert_eq!(qn, None);
                assert_eq!(codec, CodecChoice::Auto);
                assert_eq!(audio, AudioChoice::Auto);
            }
            other => panic!("期望 Get，实际: {other:?}"),
        }
    }

    #[test]
    fn global_data_dir_works_before_or_after_subcommand() {
        let cli = parse(&["bilidd", "--data-dir", "D:/data", "list"]);
        assert_eq!(cli.data_dir, Some(PathBuf::from("D:/data")));
        let cli = parse(&["bilidd", "list", "--data-dir", "D:/data2"]);
        assert_eq!(cli.data_dir, Some(PathBuf::from("D:/data2")));
    }

    #[test]
    fn global_proxy_and_rate_work_before_or_after_subcommand() {
        let cli = parse(&["bilidd", "--proxy", "system", "--limit-rate", "2M", "list"]);
        assert_eq!(cli.proxy, Some(ProxyChoice::System));
        assert_eq!(cli.limit_rate, Some(2.0 * 1024.0 * 1024.0));

        let cli = parse(&[
            "bilidd",
            "get",
            "av170001",
            "--proxy",
            "http://127.0.0.1:7890",
            "--limit-rate",
            "500K",
        ]);
        assert_eq!(
            cli.proxy,
            Some(ProxyChoice::Url("http://127.0.0.1:7890".into()))
        );
        assert_eq!(cli.limit_rate, Some(500.0 * 1024.0));
    }

    #[test]
    fn proxy_keywords_are_case_insensitive() {
        assert_eq!(parse_proxy("NONE"), Ok(ProxyChoice::None));
        assert_eq!(parse_proxy("Direct"), Ok(ProxyChoice::None));
        assert_eq!(parse_proxy("off"), Ok(ProxyChoice::None));
        assert_eq!(parse_proxy("SYSTEM"), Ok(ProxyChoice::System));
        assert_eq!(parse_proxy(" env "), Ok(ProxyChoice::System));
    }

    #[test]
    fn proxy_url_schemes_are_validated() {
        assert_eq!(
            parse_proxy("http://user:pass@127.0.0.1:7890"),
            Ok(ProxyChoice::Url("http://user:pass@127.0.0.1:7890".into()))
        );
        assert_eq!(
            parse_proxy("HTTPS://127.0.0.1:7890"),
            Ok(ProxyChoice::Url("HTTPS://127.0.0.1:7890".into()))
        );
        assert_eq!(
            parse_proxy("socks5://127.0.0.1:1080"),
            Ok(ProxyChoice::Url("socks5://127.0.0.1:1080".into()))
        );
        assert_eq!(
            parse_proxy("socks5h://127.0.0.1:1080"),
            Ok(ProxyChoice::Url("socks5h://127.0.0.1:1080".into()))
        );
        assert!(parse_proxy("").is_err());
        assert!(parse_proxy("bogus").is_err());
        assert!(parse_proxy("ftp://127.0.0.1:21").is_err());
        assert!(parse_proxy("http://").is_err());
    }

    #[test]
    fn invalid_proxy_is_rejected_by_clap_with_guidance() {
        let err = parse_err(&["bilidd", "--proxy", "bogus", "list"]);
        assert!(err.contains("无法识别代理"), "实际: {err}");
        let err = parse_err(&["bilidd", "--proxy", "ftp://x:1", "list"]);
        assert!(err.contains("不支持的代理协议"), "实际: {err}");
    }

    #[test]
    fn limit_rate_units_parse() {
        assert_eq!(parse_limit_rate("0"), Ok(0.0));
        assert_eq!(parse_limit_rate("off"), Ok(0.0));
        assert_eq!(parse_limit_rate("unlimited"), Ok(0.0));
        assert_eq!(parse_limit_rate("1024"), Ok(1024.0));
        assert_eq!(parse_limit_rate("1024/s"), Ok(1024.0));
        assert_eq!(parse_limit_rate("500K"), Ok(500.0 * 1024.0));
        assert_eq!(parse_limit_rate("500kb"), Ok(500.0 * 1024.0));
        assert_eq!(parse_limit_rate("500KiB"), Ok(500.0 * 1024.0));
        assert_eq!(parse_limit_rate("2M"), Ok(2.0 * 1024.0 * 1024.0));
        assert_eq!(parse_limit_rate("1.5MiB"), Ok(1.5 * 1024.0 * 1024.0));
        assert_eq!(parse_limit_rate("1G"), Ok(1024.0 * 1024.0 * 1024.0));
        assert_eq!(parse_limit_rate("800B"), Ok(800.0));
        assert_eq!(parse_limit_rate("0.0"), Ok(0.0));
        assert_eq!(parse_limit_rate("1"), Ok(1.0));
    }

    #[test]
    fn limit_rate_rejects_garbage() {
        assert!(parse_limit_rate("").is_err());
        assert!(parse_limit_rate("abc").is_err());
        assert!(parse_limit_rate("1X").is_err());
        assert!(parse_limit_rate("-1").is_err());
        assert!(parse_limit_rate("nan").is_err());
        assert!(parse_limit_rate("inf").is_err());
        assert!(parse_limit_rate("1kbps").is_err());
        // 过小值/下溢会表现为"永远下不完"，拒绝（0 = 不限）。
        assert!(parse_limit_rate("0.5").is_err());
        assert!(parse_limit_rate("1e-400").is_err());
    }

    #[test]
    fn clap_reports_negative_limit_rate() {
        // allow_hyphen_values 让 -1 进入 value_parser，得到"负数"的明确提示。
        let err = parse_err(&["bilidd", "list", "--limit-rate", "-1"]);
        assert!(err.contains("负数"), "实际: {err}");
    }

    #[test]
    fn clap_reports_bad_limit_rate() {
        let err = parse_err(&["bilidd", "list", "--limit-rate", "nope"]);
        assert!(err.contains("无法解析限速值"), "实际: {err}");
    }

    #[test]
    fn codec_choices_map_to_codecid_order() {
        assert_eq!(CodecChoice::Auto.codec_order(), vec![13, 12, 7]);
        assert_eq!(CodecChoice::Avc.codec_order(), vec![7]);
        assert_eq!(CodecChoice::Hevc.codec_order(), vec![12]);
        assert_eq!(CodecChoice::Av1.codec_order(), vec![13]);
    }

    #[test]
    fn audio_choices_map_to_preference_flags() {
        let mut pref = StreamPreference::default();
        AudioChoice::Highest.apply(&mut pref);
        assert!(!pref.prefer_hires && !pref.prefer_dolby);
        AudioChoice::Hires.apply(&mut pref);
        assert!(pref.prefer_hires && !pref.prefer_dolby);
        AudioChoice::Dolby.apply(&mut pref);
        assert!(!pref.prefer_hires && pref.prefer_dolby);
        AudioChoice::Auto.apply(&mut pref);
        assert!(pref.prefer_hires && pref.prefer_dolby);
        // 显式 audio_id 不由 CLI 设置（自动优先序）。
        assert_eq!(pref.audio_id, None);
    }

    #[test]
    fn global_options_map_to_driver_config() {
        let global = GlobalOptions {
            data_dir: Some(PathBuf::from("D:/data")),
            proxy: Some(ProxyChoice::Url("socks5://127.0.0.1:1080".into())),
            limit_rate: Some(1024.0 * 1024.0),
        };
        let config =
            global.driver_config(preference(Some(80), CodecChoice::Avc, AudioChoice::Dolby));
        assert_eq!(config.data_dir, PathBuf::from("D:/data"));
        assert_eq!(
            config.task_db_path,
            PathBuf::from("D:/data").join("tasks.db")
        );
        assert_eq!(config.pref.qn, Some(80));
        assert_eq!(config.pref.codec_order, vec![7]);
        assert!(config.pref.prefer_dolby);
        assert!(!config.pref.prefer_hires);
        assert_eq!(
            config.proxy,
            ProxyMode::Manual("socks5://127.0.0.1:1080".into())
        );
        assert_eq!(config.engine.rate_bps, 1024.0 * 1024.0);
    }

    #[test]
    fn default_global_options_keep_driver_defaults() {
        let config = GlobalOptions::default().driver_config(StreamPreference::default());
        assert_eq!(config.proxy, ProxyMode::None);
        assert_eq!(config.engine.rate_bps, 0.0);
    }

    #[test]
    fn list_flags_parse() {
        let cli = parse(&["bilidd", "list", "--completed", "--limit", "10"]);
        match cli.command {
            Command::List { completed, limit } => {
                assert!(completed);
                assert_eq!(limit, Some(10));
            }
            other => panic!("期望 List，实际: {other:?}"),
        }
    }
}
