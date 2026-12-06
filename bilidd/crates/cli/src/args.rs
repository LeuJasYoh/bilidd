//! CLI 参数定义与 StreamPreference 映射（clap derive，薄壳只做参数 -> 配置）。
//!
//! 纪律：CLI 只调用 driver 门面；这里的映射只产出 contract::StreamPreference 与
//! driver 的公开配置类型，不碰 resolver/net 的内部选流/网络逻辑。
//!
//! 全局参数（可写在子命令前后）：
//! - `--data-dir`：数据目录；
//! - `--proxy`：代理三模式（none=直连 / system=跟随系统与环境 / 手动 URL）；
//! - `--limit-rate`：下载限速（字节/秒，0=不限）；
//! - `--vault`：凭证后端（file=本地加密文件 / keyring=系统密钥库）；
//! - `--ffmpeg`：自定义 ffmpeg 可执行文件（启动即校验存在）；
//! - `--on-conflict`：交付重名策略（rename=保留两者 / overwrite=覆盖）；
//! - `--json`：机器可读输出（get/list/list-resolve/tasks 支持）；
//! - `--quiet`：抑制进度条/spinner（保留最终结果行）。
//!
//! 优先级：命令行显式值 > 配置文件（<data-dir>/config.json，见 crate::config）> 内置默认。

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use contract::StreamPreference;
use driver::{ConflictResolution, ProxyMode, VaultBackend};

/// bilidd —— 自研B站下载器（Rust 内核）。
#[derive(Debug, Parser)]
#[command(
    name = "bilidd",
    version,
    about = "bilidd —— 自研B站下载器（Rust 内核：登录/解析/分块下载/无损合并）",
    long_about = None
)]
pub struct Cli {
    /// 数据目录（任务库/凭证/默认输出/config.json）；默认 Windows %APPDATA%/bilidd，其它 ~/.bilidd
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

    /// 凭证后端：file（本地加密文件，默认）/ keyring（系统密钥库）
    #[arg(long, global = true, value_enum, value_name = "BACKEND")]
    pub vault: Option<VaultChoice>,

    /// 自定义 ffmpeg 可执行文件路径（启动即校验文件存在；缺省按 bundled -> PATH 自动探测）
    #[arg(long, global = true, value_name = "PATH")]
    pub ffmpeg: Option<PathBuf>,

    /// 交付重名策略：rename（保留两者，新文件自动加 (n)，默认）/ overwrite（覆盖）
    #[arg(long = "on-conflict", global = true, value_enum, value_name = "MODE")]
    pub on_conflict: Option<OnConflictChoice>,

    /// 机器可读 JSON 输出到 stdout（get/list/list-resolve/tasks；形状见 README 的 --json 契约）
    #[arg(long, global = true)]
    pub json: bool,

    /// 抑制进度条/spinner，只保留最终结果行（错误仍打印）
    #[arg(long, global = true)]
    pub quiet: bool,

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
    /// 解析并下载视频/番剧（多个链接串行；列表链接自动走批量：预览 -> 确认 -> 限并发下载）
    Get {
        /// 链接或裸 ID（BV1xx.../av170001/ep1113720/ss48831/md24097891/b23.tv 短链）；可一次给多个
        #[arg(value_name = "URL", num_args = 1.., required_unless_present = "input")]
        urls: Vec<String>,
        /// 从文件读取链接（每行一个；空行与 # 注释行跳过）
        #[arg(long, value_name = "FILE")]
        input: Option<PathBuf>,
        /// 输出目录（默认 数据目录/downloads；配置文件 output_dir 次之）
        #[arg(short = 'o', long, value_name = "DIR")]
        output: Option<PathBuf>,
        /// 目标画质 qn（80=1080P，116=1080P60，120=4K；缺省自动最高可用）
        #[arg(long, value_name = "QN")]
        qn: Option<u32>,
        /// 视频编码偏好（缺省 auto：按 AV1 > HEVC > AVC 的默认序）
        #[arg(long, value_enum, value_name = "CODEC")]
        codec: Option<CodecChoice>,
        /// 音频偏好（缺省 auto：优先 Hi-Res 无损，其次杜比全景声）
        #[arg(long, value_enum, value_name = "AUDIO")]
        audio: Option<AudioChoice>,
        /// 批量下载开关（列表链接生效；单内容链接只做 --name-template 校验）
        #[command(flatten)]
        batch: BatchArgs,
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
    /// 只预览列表链接的清单（不下载）：收藏夹/合集/系列/UP空间/稍后再看/播放列表
    ListResolve {
        /// 列表链接或裸列表 ID（fav123 / ml456）；不是列表目标时提示改用 get
        #[arg(value_name = "URL")]
        url: String,
    },
    /// 任务管理（单进程语义）：list / clean / retry
    ///
    /// 暂停/恢复：批量下载中 Ctrl+C 暂停、重跑同命令续传；跨进程 pause/resume/cancel
    /// 明确后置（需要 SQLite 控制表 + 轮询，避免与下载写竞争）。
    Tasks {
        #[command(subcommand)]
        action: TasksAction,
    },
    /// 默认配置：show（生效值+来源）/ set <key>=<value>（校验后原子写）/ path（文件路径）
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
}

/// `config` 子命令的动作。
#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// 显示生效配置与来源（命令行 > 配置文件 > 内置默认）
    Show,
    /// 写入一项默认配置（key=value；先校验再原子写）
    Set {
        /// key=value，如 proxy=system / limit_rate=2M / codec=hevc / qn=80
        assignment: String,
    },
    /// 打印配置文件路径
    Path,
}

/// `tasks` 子命令的动作（单进程语义；跨进程 pause/resume/cancel 后置）。
#[derive(Debug, Subcommand)]
pub enum TasksAction {
    /// 任务列表（进行中 + 已完成；--json 输出任务数组，同 list 的契约）
    List {
        /// 只列已完成任务
        #[arg(long)]
        completed: bool,
        /// 最多显示条数（默认 50）
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
    /// 清理任务记录（先列后删；--all 必须配 --yes；--json 不做交互确认）
    Clean {
        /// 清空已完成任务表
        #[arg(long)]
        completed: bool,
        /// 删除失败任务记录（进行中表）
        #[arg(long)]
        failed: bool,
        /// 删除暂停任务记录（进行中表）
        #[arg(long)]
        paused: bool,
        /// 清空两个任务表（危险：含未完成记录，需配合 --yes）
        #[arg(long)]
        all: bool,
        /// 免确认（脚本化/危险操作）
        #[arg(short = 'y', long)]
        yes: bool,
    },
    /// 前台重下一个存储任务（已完成=重下，暂停/失败=按快照续传）
    Retry {
        /// 任务 id（bilidd tasks list 的「任务」列）
        #[arg(value_name = "TASK_ID")]
        task_id: String,
        /// 输出目录（默认 数据目录/downloads；配置文件 output_dir 次之）
        #[arg(short = 'o', long, value_name = "DIR")]
        output: Option<PathBuf>,
    },
}

impl Command {
    /// 子命令名（错误消息/JSON 诊断用）。
    pub fn name(&self) -> &'static str {
        match self {
            Command::Login => "login",
            Command::Cookie { .. } => "cookie",
            Command::Refresh => "refresh",
            Command::Import { .. } => "import",
            Command::Get { .. } => "get",
            Command::List { .. } => "list",
            Command::ListResolve { .. } => "list-resolve",
            Command::Tasks { .. } => "tasks",
            Command::Config { .. } => "config",
        }
    }

    /// 是否支持 `--json`（get/list/list-resolve/tasks 有机器可读契约）。
    pub fn supports_json(&self) -> bool {
        matches!(
            self,
            Command::Get { .. }
                | Command::List { .. }
                | Command::ListResolve { .. }
                | Command::Tasks { .. }
        )
    }
}

/// 批量下载开关（`get` 上；只对列表链接生效）。
///
/// 单内容链接（BV/av/ep/b23 短链）仍走既有串行路径，只做 `--name-template`
/// 的启动前校验（模板写错应尽早以退出码 2 报错）。
#[derive(Debug, Clone, Default, Args)]
pub struct BatchArgs {
    /// 免确认（--json/非 TTY 本来就不提示）
    #[arg(short = 'y', long)]
    pub yes: bool,
    /// 批量并发（默认 2；超过 3 会被 driver 夹到 3 并在报告里给警告）
    #[arg(long, value_name = "N")]
    pub concurrency: Option<usize>,
    /// 交付文件名模板（默认 {title}；占位符 {title}/{owner}/{qn}/{date}/{bvid}/{task_id}）
    #[arg(long, value_name = "TEMPLATE")]
    pub name_template: Option<String>,
    /// 在输出目录下按 UP 主再分一层
    #[arg(long)]
    pub owner_subdir: bool,
    /// 关闭「列表标题」子目录分层（默认开启）
    #[arg(long = "no-list-subdir")]
    pub no_list_subdir: bool,
    /// 重下已完成任务（默认跳过已完成）
    #[arg(long)]
    pub redownload: bool,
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

    /// 配置文件里的规范写法（config set/show 用）。
    pub fn config_value(&self) -> String {
        match self {
            ProxyChoice::None => "none".to_owned(),
            ProxyChoice::System => "system".to_owned(),
            ProxyChoice::Url(url) => url.clone(),
        }
    }
}

/// 解析 `--proxy`：none/direct/off、system/env，或完整代理 URL。
pub(crate) fn parse_proxy(raw: &str) -> Result<ProxyChoice, String> {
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

/// 解析 `--limit-rate`：纯数字按字节/秒，可带 K/M/G 或 KiB/MiB/GiB 后缀与 /s。
pub(crate) fn parse_limit_rate(raw: &str) -> Result<f64, String> {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum CodecChoice {
    /// 默认序：AV1(13) > HEVC(12) > AVC(7)
    #[default]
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

    /// 配置文件规范写法 / `--codec` 取值。
    pub fn name(self) -> &'static str {
        match self {
            CodecChoice::Auto => "auto",
            CodecChoice::Avc => "avc",
            CodecChoice::Hevc => "hevc",
            CodecChoice::Av1 => "av1",
        }
    }
}

/// 音频偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum AudioChoice {
    /// 默认：Hi-Res > 杜比 > 常规最高
    #[default]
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

    /// 配置文件规范写法 / `--audio` 取值。
    pub fn name(self) -> &'static str {
        match self {
            AudioChoice::Auto => "auto",
            AudioChoice::Hires => "hires",
            AudioChoice::Dolby => "dolby",
            AudioChoice::Highest => "highest",
        }
    }
}

/// 凭证后端选择（CLI 全局参数 / 配置文件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum VaultChoice {
    /// 本地加密文件（默认；密钥与密文同目录）
    #[default]
    File,
    /// 系统密钥库（Windows 凭据管理器 / Keychain / secret-service）
    Keyring,
}

impl VaultChoice {
    /// 映射到 driver 的凭证后端。
    pub fn to_backend(self) -> VaultBackend {
        match self {
            VaultChoice::File => VaultBackend::File,
            VaultChoice::Keyring => VaultBackend::Keyring,
        }
    }

    /// `--vault` 取值 / 配置文件规范写法。
    pub fn name(self) -> &'static str {
        match self {
            VaultChoice::File => "file",
            VaultChoice::Keyring => "keyring",
        }
    }
}

/// 交付重名策略（CLI 全局参数 / 配置文件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum OnConflictChoice {
    /// 保留两者：新文件自动改名 name (n).ext（默认）
    #[default]
    Rename,
    /// 覆盖已存在目标
    Overwrite,
}

impl OnConflictChoice {
    /// 映射到 mux 的重名策略。
    pub fn to_resolution(self) -> ConflictResolution {
        match self {
            OnConflictChoice::Rename => ConflictResolution::AutoRename,
            OnConflictChoice::Overwrite => ConflictResolution::Overwrite,
        }
    }

    /// `--on-conflict` 取值 / 配置文件规范写法。
    pub fn name(self) -> &'static str {
        match self {
            OnConflictChoice::Rename => "rename",
            OnConflictChoice::Overwrite => "overwrite",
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

/// 全局选项（所有子命令共用；原始 CLI 值，未与配置文件合并）。
///
/// 生效值由 crate::config::Settings::resolve 合并（命令行 > 配置文件 > 默认）。
#[derive(Debug, Clone, Default)]
pub struct GlobalOptions {
    /// 数据目录（None = 默认 %APPDATA%/bilidd）。
    pub data_dir: Option<PathBuf>,
    /// 代理（None = 不显式指定）。
    pub proxy: Option<ProxyChoice>,
    /// 下载限速（None = 不显式指定；Some(0) 表示不限）。
    pub limit_rate: Option<f64>,
    /// 凭证后端（None = 不显式指定）。
    pub vault: Option<VaultChoice>,
    /// 自定义 ffmpeg 路径（None = 不显式指定）。
    pub ffmpeg: Option<PathBuf>,
    /// 交付重名策略（None = 不显式指定）。
    pub on_conflict: Option<OnConflictChoice>,
    /// JSON 输出。
    pub json: bool,
    /// 静默进度。
    pub quiet: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use driver::DriverConfig;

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
                urls,
                input,
                output,
                qn,
                codec,
                audio,
                ..
            } => {
                assert_eq!(urls, vec!["BV1xx411c7mD"]);
                assert_eq!(input, None);
                assert_eq!(output, Some(PathBuf::from("D:/out")));
                assert_eq!(qn, Some(120));
                assert_eq!(codec, Some(CodecChoice::Hevc));
                assert_eq!(audio, Some(AudioChoice::Hires));
            }
            other => panic!("期望 Get，实际: {other:?}"),
        }
    }

    #[test]
    fn get_defaults_are_none_so_config_can_fill_in() {
        let cli = parse(&["bilidd", "get", "av170001"]);
        assert_eq!(cli.proxy, None);
        assert_eq!(cli.limit_rate, None);
        assert_eq!(cli.vault, None);
        assert_eq!(cli.ffmpeg, None);
        assert_eq!(cli.on_conflict, None);
        assert!(!cli.json);
        assert!(!cli.quiet);
        match cli.command {
            Command::Get {
                urls,
                input,
                output,
                qn,
                codec,
                audio,
                ..
            } => {
                assert_eq!(urls, vec!["av170001"]);
                assert_eq!(input, None);
                assert_eq!(output, None);
                assert_eq!(qn, None);
                // 关键：--codec/--audio 默认必须是 None（才能区分"用户没给"与"配置文件值"）。
                assert_eq!(codec, None);
                assert_eq!(audio, None);
            }
            other => panic!("期望 Get，实际: {other:?}"),
        }
    }

    #[test]
    fn get_accepts_multiple_urls_in_order() {
        let cli = parse(&["bilidd", "get", "BV1xx411c7mD", "av170001", "ep1113720"]);
        match cli.command {
            Command::Get { urls, .. } => {
                assert_eq!(urls, vec!["BV1xx411c7mD", "av170001", "ep1113720"])
            }
            other => panic!("期望 Get，实际: {other:?}"),
        }
    }

    #[test]
    fn get_accepts_input_file_without_positional() {
        let cli = parse(&["bilidd", "get", "--input", "urls.txt"]);
        match cli.command {
            Command::Get { urls, input, .. } => {
                assert!(urls.is_empty());
                assert_eq!(input, Some(PathBuf::from("urls.txt")));
            }
            other => panic!("期望 Get，实际: {other:?}"),
        }
    }

    #[test]
    fn get_accepts_input_file_plus_extra_urls() {
        let cli = parse(&["bilidd", "get", "BV1xx", "--input", "urls.txt"]);
        match cli.command {
            Command::Get { urls, input, .. } => {
                assert_eq!(urls, vec!["BV1xx"]);
                assert_eq!(input, Some(PathBuf::from("urls.txt")));
            }
            other => panic!("期望 Get，实际: {other:?}"),
        }
    }

    #[test]
    fn get_requires_url_or_input() {
        let err = parse_err(&["bilidd", "get"]);
        assert!(!err.is_empty());
        // --input 与位置参数至少给一个即可。
        assert!(Cli::try_parse_from(["bilidd", "get", "--input", "u.txt"]).is_ok());
    }

    #[test]
    fn global_new_switches_parse_before_or_after_subcommand() {
        let cli = parse(&[
            "bilidd",
            "--vault",
            "keyring",
            "--on-conflict",
            "overwrite",
            "list",
        ]);
        assert_eq!(cli.vault, Some(VaultChoice::Keyring));
        assert_eq!(cli.on_conflict, Some(OnConflictChoice::Overwrite));

        let cli = parse(&[
            "bilidd",
            "list",
            "--vault",
            "file",
            "--ffmpeg",
            "C:/ffmpeg.exe",
            "--json",
            "--quiet",
        ]);
        assert_eq!(cli.vault, Some(VaultChoice::File));
        assert_eq!(cli.ffmpeg, Some(PathBuf::from("C:/ffmpeg.exe")));
        assert!(cli.json);
        assert!(cli.quiet);
    }

    #[test]
    fn vault_choice_maps_to_backend() {
        assert_eq!(VaultChoice::File.to_backend(), VaultBackend::File);
        assert_eq!(VaultChoice::Keyring.to_backend(), VaultBackend::Keyring);
        assert_eq!(VaultChoice::File.name(), "file");
        assert_eq!(VaultChoice::Keyring.name(), "keyring");
    }

    #[test]
    fn on_conflict_choice_maps_to_resolution() {
        assert_eq!(
            OnConflictChoice::Rename.to_resolution(),
            ConflictResolution::AutoRename
        );
        assert_eq!(
            OnConflictChoice::Overwrite.to_resolution(),
            ConflictResolution::Overwrite
        );
        assert_eq!(OnConflictChoice::Rename.name(), "rename");
        assert_eq!(OnConflictChoice::Overwrite.name(), "overwrite");
    }

    #[test]
    fn invalid_global_switches_are_rejected() {
        let err = parse_err(&["bilidd", "--vault", "bogus", "list"]);
        assert!(
            err.contains("invalid value") || err.contains("possible values"),
            "实际: {err}"
        );
        let err = parse_err(&["bilidd", "--on-conflict", "bogus", "list"]);
        assert!(
            err.contains("invalid value") || err.contains("possible values"),
            "实际: {err}"
        );
    }

    #[test]
    fn config_subcommands_parse() {
        match parse(&["bilidd", "config", "show"]).command {
            Command::Config {
                action: ConfigAction::Show,
            } => {}
            other => panic!("期望 config show，实际: {other:?}"),
        }
        match parse(&["bilidd", "config", "path"]).command {
            Command::Config {
                action: ConfigAction::Path,
            } => {}
            other => panic!("期望 config path，实际: {other:?}"),
        }
        match parse(&["bilidd", "config", "set", "codec=hevc"]).command {
            Command::Config {
                action: ConfigAction::Set { assignment },
            } => assert_eq!(assignment, "codec=hevc"),
            other => panic!("期望 config set，实际: {other:?}"),
        }
    }

    #[test]
    fn batch_and_task_commands_support_json() {
        for (args, name) in [
            (vec!["bilidd", "get", "BV1xx"], "get"),
            (vec!["bilidd", "list"], "list"),
            (vec!["bilidd", "list-resolve", "fav1"], "list-resolve"),
            (vec!["bilidd", "tasks", "list"], "tasks"),
        ] {
            let cmd = parse(&args).command;
            assert!(cmd.supports_json(), "{name} 应支持 --json");
            assert_eq!(cmd.name(), name);
        }
        for args in [
            vec!["bilidd", "login"],
            vec!["bilidd", "refresh"],
            vec!["bilidd", "cookie", "x"],
            vec!["bilidd", "import", "x.json"],
            vec!["bilidd", "config", "show"],
        ] {
            let cmd = parse(&args).command;
            assert!(!cmd.supports_json(), "{} 不应支持 --json", cmd.name());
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
    fn proxy_config_value_is_canonical() {
        assert_eq!(ProxyChoice::None.config_value(), "none");
        assert_eq!(ProxyChoice::System.config_value(), "system");
        assert_eq!(
            ProxyChoice::Url("socks5://127.0.0.1:1080".into()).config_value(),
            "socks5://127.0.0.1:1080"
        );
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
        assert_eq!(CodecChoice::default(), CodecChoice::Auto);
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
        assert_eq!(AudioChoice::default(), AudioChoice::Auto);
    }

    #[test]
    fn choice_names_are_config_tokens() {
        assert_eq!(CodecChoice::Auto.name(), "auto");
        assert_eq!(CodecChoice::Avc.name(), "avc");
        assert_eq!(CodecChoice::Hevc.name(), "hevc");
        assert_eq!(CodecChoice::Av1.name(), "av1");
        assert_eq!(AudioChoice::Auto.name(), "auto");
        assert_eq!(AudioChoice::Hires.name(), "hires");
        assert_eq!(AudioChoice::Dolby.name(), "dolby");
        assert_eq!(AudioChoice::Highest.name(), "highest");
    }

    #[test]
    fn preference_maps_qn_codec_audio() {
        let pref = preference(Some(80), CodecChoice::Avc, AudioChoice::Dolby);
        assert_eq!(pref.qn, Some(80));
        assert_eq!(pref.codec_order, vec![7]);
        assert!(pref.prefer_dolby);
        assert!(!pref.prefer_hires);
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

    #[test]
    fn default_output_dir_follows_data_dir() {
        assert_eq!(
            DriverConfig::with_data_dir("D:/data").output_dir,
            PathBuf::from("D:/data/downloads")
        );
    }

    #[test]
    fn get_batch_flags_parse() {
        let cli = parse(&[
            "bilidd",
            "get",
            "https://space.bilibili.com/123/favlist?fid=456",
            "--yes",
            "--concurrency",
            "3",
            "--name-template",
            "{title}-{qn}",
            "--owner-subdir",
            "--no-list-subdir",
            "--redownload",
        ]);
        match cli.command {
            Command::Get { batch, .. } => {
                assert!(batch.yes);
                assert_eq!(batch.concurrency, Some(3));
                assert_eq!(batch.name_template.as_deref(), Some("{title}-{qn}"));
                assert!(batch.owner_subdir);
                assert!(batch.no_list_subdir);
                assert!(batch.redownload);
            }
            other => panic!("期望 Get，实际: {other:?}"),
        }
    }

    #[test]
    fn get_batch_flags_default_off() {
        match parse(&["bilidd", "get", "BV1xx411c7mD"]).command {
            Command::Get { batch, .. } => {
                assert!(!batch.yes);
                assert_eq!(batch.concurrency, None);
                assert_eq!(batch.name_template, None);
                assert!(!batch.owner_subdir && !batch.no_list_subdir && !batch.redownload);
            }
            other => panic!("期望 Get，实际: {other:?}"),
        }
    }

    #[test]
    fn list_resolve_parses_url() {
        let cli = parse(&["bilidd", "list-resolve", "fav123", "--json"]);
        assert!(cli.json);
        match cli.command {
            Command::ListResolve { url } => assert_eq!(url, "fav123"),
            other => panic!("期望 ListResolve，实际: {other:?}"),
        }
        // 缺 URL 是用法错误。
        assert!(Cli::try_parse_from(["bilidd", "list-resolve"]).is_err());
    }

    #[test]
    fn tasks_list_parses() {
        match parse(&["bilidd", "tasks", "list", "--completed", "--limit", "5"]).command {
            Command::Tasks {
                action: TasksAction::List { completed, limit },
            } => {
                assert!(completed);
                assert_eq!(limit, Some(5));
            }
            other => panic!("期望 tasks list，实际: {other:?}"),
        }
    }

    #[test]
    fn tasks_clean_parses_flags() {
        match parse(&["bilidd", "tasks", "clean", "--failed", "--paused", "--yes"]).command {
            Command::Tasks {
                action:
                    TasksAction::Clean {
                        completed,
                        failed,
                        paused,
                        all,
                        yes,
                    },
            } => {
                assert!(!completed && failed && paused && !all && yes);
            }
            other => panic!("期望 tasks clean，实际: {other:?}"),
        }
        match parse(&["bilidd", "tasks", "clean", "--all", "--yes"]).command {
            Command::Tasks {
                action: TasksAction::Clean { all, .. },
            } => assert!(all),
            other => panic!("期望 tasks clean --all，实际: {other:?}"),
        }
    }

    #[test]
    fn tasks_retry_parses_task_id_and_output() {
        match parse(&["bilidd", "tasks", "retry", "abc123", "-o", "D:/dl"]).command {
            Command::Tasks {
                action: TasksAction::Retry { task_id, output },
            } => {
                assert_eq!(task_id, "abc123");
                assert_eq!(output, Some(PathBuf::from("D:/dl")));
            }
            other => panic!("期望 tasks retry，实际: {other:?}"),
        }
        assert!(Cli::try_parse_from(["bilidd", "tasks", "retry"]).is_err());
    }

    #[test]
    fn tasks_accepts_global_json_after_subcommand() {
        let cli = parse(&["bilidd", "tasks", "list", "--json"]);
        assert!(cli.json);
        assert!(cli.command.supports_json());
        assert_eq!(cli.command.name(), "tasks");
    }

    #[test]
    fn negative_concurrency_is_rejected_by_clap() {
        let err = parse_err(&["bilidd", "get", "BV1xx", "--concurrency", "-1"]);
        assert!(!err.is_empty(), "负并发应被 clap 拒绝");
    }
}
