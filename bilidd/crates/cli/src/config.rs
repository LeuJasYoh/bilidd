//! 默认配置落盘：<data-dir>/config.json（store::ConfigStore 原子写 + 优先级合并）。
//!
//! 优先级：**命令行显式 > 配置文件 > 内置默认**。配置文件只存非敏感项（D5）：
//! proxy / limit_rate / qn / codec / audio / output_dir / ffmpeg_path / vault /
//! on_conflict；凭证永远走 session 的加密保险库，这里不碰 SESSDATA。
//!
//! 损坏容错：ConfigStore 打开时会把无法解析的文件备份为 config.json.corrupt 并从
//! 空配置起步（下次 save 自愈）；本模块在打开前先探测一次，把警告交给调用方打印，
//! 保证**配置损坏不崩、不静默**。
//!
//! 本模块的合并逻辑是纯函数（不碰 IO），IO 只在 resolve/set 两个入口。

use std::fs;
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use contract::StreamPreference;
use driver::{ConfigStore, ConflictResolution, DriverConfig, VaultBackend};
use serde_json::{json, Map, Value};

use crate::args::{
    parse_limit_rate, parse_proxy, preference, AudioChoice, CodecChoice, GlobalOptions,
    OnConflictChoice, ProxyChoice, VaultChoice,
};
use crate::error::CliError;

/// 配置文件名（放在数据目录下，与任务库/凭证同级）。
pub const CONFIG_FILE_NAME: &str = "config.json";

/// 配置文件允许的键（config set/show 的顺序即此表）。
pub const CONFIG_KEYS: [&str; 9] = [
    "proxy",
    "limit_rate",
    "qn",
    "codec",
    "audio",
    "output_dir",
    "ffmpeg_path",
    "vault",
    "on_conflict",
];

/// 生效值来源（config show 标注优先级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// 命令行显式给出。
    Cli,
    /// 配置文件给出。
    File,
    /// 内置默认。
    Default,
}

impl Source {
    /// 中文标签。
    pub fn label(self) -> &'static str {
        match self {
            Source::Cli => "命令行",
            Source::File => "配置文件",
            Source::Default => "默认",
        }
    }
}

/// 带来源的生效值。
#[derive(Debug, Clone, PartialEq)]
pub struct Sourced<T> {
    /// 生效值。
    pub value: T,
    /// 值来自哪里。
    pub source: Source,
}

impl<T> Sourced<T> {
    fn new(value: T, source: Source) -> Self {
        Self { value, source }
    }
}

/// 优先级选择：命令行 > 配置文件 > 默认（纯函数）。
fn pick<T>(cli: Option<T>, file: Option<T>, default: T) -> Sourced<T> {
    match (cli, file) {
        (Some(value), _) => Sourced::new(value, Source::Cli),
        (None, Some(value)) => Sourced::new(value, Source::File),
        (None, None) => Sourced::new(default, Source::Default),
    }
}

/// 值本身是 Option（如"未设置"）时的优先级选择：来源仍然可区分。
fn pick_opt<T>(cli: Option<T>, file: Option<T>) -> Sourced<Option<T>> {
    match (cli, file) {
        (Some(value), _) => Sourced::new(Some(value), Source::Cli),
        (None, Some(value)) => Sourced::new(Some(value), Source::File),
        (None, None) => Sourced::new(None, Source::Default),
    }
}

/// 配置文件内容（全部可选：缺省 = 不覆盖内置默认）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileConfig {
    /// 代理。
    pub proxy: Option<ProxyChoice>,
    /// 下载限速（字节/秒，0=不限）。
    pub limit_rate: Option<f64>,
    /// 目标画质。
    pub qn: Option<u32>,
    /// 视频编码偏好。
    pub codec: Option<CodecChoice>,
    /// 音频偏好。
    pub audio: Option<AudioChoice>,
    /// 默认输出目录。
    pub output_dir: Option<PathBuf>,
    /// 自定义 ffmpeg 路径。
    pub ffmpeg_path: Option<PathBuf>,
    /// 凭证后端。
    pub vault: Option<VaultBackend>,
    /// 交付重名策略。
    pub on_conflict: Option<ConflictResolution>,
}

impl FileConfig {
    /// 从 JSON 对象解析（容错：非法值/未知键跳过并收集警告，绝不因坏配置崩）。
    pub fn from_map(map: &Map<String, Value>) -> (Self, Vec<String>) {
        let mut config = FileConfig::default();
        let mut warnings = Vec::new();
        for (key, value) in map {
            if !CONFIG_KEYS.contains(&key.as_str()) {
                warnings.push(format!("配置文件含未知键 {key}（已忽略）"));
                continue;
            }
            match config.parse_one(key, value) {
                Ok(()) => {}
                Err(reason) => warnings.push(format!("配置文件项 {key} 非法（{reason}），已忽略")),
            }
        }
        (config, warnings)
    }

    /// 解析单个键；返回错误原因（调用方转警告）。
    fn parse_one(&mut self, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "proxy" => {
                let raw = as_str(key, value)?;
                self.proxy = Some(parse_proxy(raw)?);
            }
            "limit_rate" => {
                // 允许数字（字节/秒）或带单位的字符串（如 "2M"）。
                let rate = match value {
                    Value::Number(number) => {
                        number.as_f64().ok_or_else(|| "不是有效数字".to_owned())?
                    }
                    Value::String(raw) => parse_limit_rate(raw)?,
                    _ => return Err("应为数字或字符串".to_owned()),
                };
                if !rate.is_finite() || rate < 0.0 {
                    return Err("限速必须是非负有限数".to_owned());
                }
                if rate > 0.0 && rate < 1.0 {
                    return Err("限速最小 1 B/s（0 = 不限）".to_owned());
                }
                self.limit_rate = Some(rate);
            }
            "qn" => {
                let raw = value.as_u64().ok_or_else(|| "应为正整数".to_owned())?;
                self.qn = Some(valid_qn(raw)?);
            }
            "codec" => {
                let raw = as_str(key, value)?;
                self.codec = Some(parse_choice::<CodecChoice>(
                    raw,
                    "codec",
                    "auto/avc/hevc/av1",
                )?);
            }
            "audio" => {
                let raw = as_str(key, value)?;
                self.audio = Some(parse_choice::<AudioChoice>(
                    raw,
                    "audio",
                    "auto/hires/dolby/highest",
                )?);
            }
            "output_dir" => {
                let raw = as_str(key, value)?.trim();
                if raw.is_empty() {
                    return Err("输出目录不能为空".to_owned());
                }
                self.output_dir = Some(PathBuf::from(raw));
            }
            "ffmpeg_path" => {
                let raw = as_str(key, value)?.trim();
                if raw.is_empty() {
                    return Err("ffmpeg 路径不能为空".to_owned());
                }
                self.ffmpeg_path = Some(PathBuf::from(raw));
            }
            "vault" => {
                let raw = as_str(key, value)?;
                self.vault =
                    Some(parse_choice::<VaultChoice>(raw, "vault", "file/keyring")?.to_backend());
            }
            "on_conflict" => {
                let raw = as_str(key, value)?;
                self.on_conflict = Some(
                    parse_choice::<OnConflictChoice>(raw, "on_conflict", "rename/overwrite")?
                        .to_resolution(),
                );
            }
            other => return Err(format!("未知配置键 {other}")),
        }
        Ok(())
    }
}

/// 取字符串（配置文件里的标量一律用字符串/数字表示）。
fn as_str<'a>(key: &str, value: &'a Value) -> Result<&'a str, String> {
    value.as_str().ok_or_else(|| format!("{key} 应为字符串"))
}

/// 按 clap 的 ValueEnum 解析枚举（忽略大小写），错误消息中文化。
fn parse_choice<T: ValueEnum>(raw: &str, key: &str, possible: &str) -> Result<T, String> {
    T::from_str(raw, true).map_err(|_| format!("{key} 取值非法“{raw}”：可用 {possible}"))
}

/// qn 合法范围（B站画质编号不会超过三位数；拒绝 0/负数/离谱值）。
fn valid_qn(raw: u64) -> Result<u32, String> {
    if !(1..=100_000).contains(&raw) {
        return Err(format!("qn 超出范围（1..=100000）：{raw}"));
    }
    Ok(raw as u32)
}

/// 配置文件路径（<data-dir>/config.json）。
pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CONFIG_FILE_NAME)
}

/// 打开配置存储（原子写句柄）；IO 错误归为运行错误。
fn open_store(path: &Path) -> Result<ConfigStore, CliError> {
    ConfigStore::open(path).map_err(CliError::Runtime)
}

/// 合并后的生效配置（纯数据，无 IO）。
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    /// 代理。
    pub proxy: Sourced<Option<ProxyChoice>>,
    /// 下载限速。
    pub limit_rate: Sourced<Option<f64>>,
    /// 目标画质（无全局 CLI 参数，命令行级覆盖在 get 的 --qn 上）。
    pub qn: Sourced<Option<u32>>,
    /// 视频编码偏好。
    pub codec: Sourced<CodecChoice>,
    /// 音频偏好。
    pub audio: Sourced<AudioChoice>,
    /// 默认输出目录（None = <data-dir>/downloads）。
    pub output_dir: Sourced<Option<PathBuf>>,
    /// 自定义 ffmpeg 路径（None = 自动探测）。
    pub ffmpeg_path: Sourced<Option<PathBuf>>,
    /// 凭证后端。
    pub vault: Sourced<VaultBackend>,
    /// 交付重名策略。
    pub on_conflict: Sourced<ConflictResolution>,
}

/// 纯合并：命令行 > 配置文件 > 内置默认（可单测，不碰 IO）。
pub fn merge(global: &GlobalOptions, file: &FileConfig) -> Effective {
    Effective {
        proxy: pick_opt(global.proxy.clone(), file.proxy.clone()),
        limit_rate: pick_opt(global.limit_rate, file.limit_rate),
        qn: pick_opt(None, file.qn),
        codec: pick(None, file.codec, CodecChoice::Auto),
        audio: pick(None, file.audio, AudioChoice::Auto),
        output_dir: pick_opt(None, file.output_dir.clone()),
        ffmpeg_path: pick_opt(global.ffmpeg.clone(), file.ffmpeg_path.clone()),
        vault: pick(
            global.vault.map(VaultChoice::to_backend),
            file.vault,
            VaultBackend::File,
        ),
        on_conflict: pick(
            global.on_conflict.map(OnConflictChoice::to_resolution),
            file.on_conflict,
            ConflictResolution::AutoRename,
        ),
    }
}

impl Effective {
    /// get 的选流偏好：显式参数 > 配置文件 > 内置默认。
    pub fn preference(
        &self,
        qn: Option<u32>,
        codec: Option<CodecChoice>,
        audio: Option<AudioChoice>,
    ) -> StreamPreference {
        preference(
            qn.or(self.qn.value),
            codec.unwrap_or(self.codec.value),
            audio.unwrap_or(self.audio.value),
        )
    }

    /// 输出目录：CLI -o > 配置文件 output_dir > None（driver 用 data_dir/downloads）。
    pub fn output(&self, cli_output: Option<&Path>) -> Option<PathBuf> {
        cli_output
            .map(Path::to_path_buf)
            .or_else(|| self.output_dir.value.clone())
    }

    /// 组装 driver 配置（所有入口的公共落点）。
    pub fn driver_config(
        &self,
        data_dir: &Path,
        pref: StreamPreference,
        output: Option<&Path>,
    ) -> DriverConfig {
        let mut config = DriverConfig::with_data_dir(data_dir).with_preference(pref);
        if let Some(proxy) = &self.proxy.value {
            config = config.with_proxy(proxy.to_mode());
        }
        if let Some(rate) = self.limit_rate.value {
            config = config.with_rate_limit(rate);
        }
        config = config
            .with_vault_backend(self.vault.value)
            .with_conflict(self.on_conflict.value);
        if let Some(path) = &self.ffmpeg_path.value {
            config = config.with_ffmpeg_path(path);
        }
        if let Some(dir) = self.output(output) {
            config = config.with_output_dir(dir);
        }
        config
    }

    /// config show 的一行（键 / 生效值 / 来源）。
    pub fn show_rows(&self, data_dir: &Path) -> Vec<ShowRow> {
        let default_output = data_dir.join("downloads");
        vec![
            ShowRow::new(
                "proxy",
                match &self.proxy.value {
                    None | Some(ProxyChoice::None) => "none（直连）".to_owned(),
                    Some(ProxyChoice::System) => "system（跟随系统）".to_owned(),
                    Some(ProxyChoice::Url(url)) => url.clone(),
                },
                self.proxy.source,
            ),
            ShowRow::new(
                "limit_rate",
                format_rate(self.limit_rate.value),
                self.limit_rate.source,
            ),
            ShowRow::new(
                "qn",
                match self.qn.value {
                    Some(qn) => qn.to_string(),
                    None => "自动（最高可用）".to_owned(),
                },
                self.qn.source,
            ),
            ShowRow::new(
                "codec",
                self.codec.value.name().to_owned(),
                self.codec.source,
            ),
            ShowRow::new(
                "audio",
                self.audio.value.name().to_owned(),
                self.audio.source,
            ),
            ShowRow::new(
                "output_dir",
                match &self.output_dir.value {
                    Some(path) => path.display().to_string(),
                    None => default_output.display().to_string(),
                },
                self.output_dir.source,
            ),
            ShowRow::new(
                "ffmpeg_path",
                match &self.ffmpeg_path.value {
                    Some(path) => path.display().to_string(),
                    None => "自动探测（bundled -> 系统 PATH）".to_owned(),
                },
                self.ffmpeg_path.source,
            ),
            ShowRow::new(
                "vault",
                match self.vault.value {
                    VaultBackend::File => "file（本地加密文件）".to_owned(),
                    VaultBackend::Keyring => "keyring（系统密钥库）".to_owned(),
                },
                self.vault.source,
            ),
            ShowRow::new(
                "on_conflict",
                match self.on_conflict.value {
                    ConflictResolution::AutoRename => "rename（保留两者，自动加 (n)）".to_owned(),
                    ConflictResolution::Overwrite => "overwrite（覆盖）".to_owned(),
                },
                self.on_conflict.source,
            ),
        ]
    }
}

/// config show 的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowRow {
    /// 配置键。
    pub key: &'static str,
    /// 生效值（人话）。
    pub value: String,
    /// 来源。
    pub source: Source,
}

impl ShowRow {
    fn new(key: &'static str, value: String, source: Source) -> Self {
        Self { key, value, source }
    }

    /// 渲染成一行（键对齐，来源在末尾）。
    pub fn render(&self) -> String {
        format!(
            "{:<13} = {:<32} 来源: {}",
            self.key,
            self.value,
            self.source.label()
        )
    }
}

/// 生效配置 + 数据目录 + 加载警告（每个命令启动时解析一次）。
#[derive(Debug, Clone)]
pub struct Settings {
    /// 数据目录。
    pub data_dir: PathBuf,
    /// config.json 路径。
    pub config_path: PathBuf,
    /// 合并后的生效配置。
    pub effective: Effective,
    /// 加载警告（配置损坏/非法项/ffmpeg 失效等，调用方打印）。
    pub warnings: Vec<String>,
    /// --json。
    pub json: bool,
    /// --quiet。
    pub quiet: bool,
}

impl Settings {
    /// 解析数据目录、加载配置文件、合并并校验（启动阶段唯一的配置入口）。
    ///
    /// - 配置损坏：备份 + 警告 + 回退默认（不崩）；
    /// - `--ffmpeg` 显式值：文件不存在 → 参数错误（退出码 2）；
    /// - 配置文件里的 ffmpeg 失效：警告并回退自动探测（不让过期配置锁死所有命令）。
    pub fn resolve(global: &GlobalOptions) -> Result<Self, CliError> {
        let data_dir = global
            .data_dir
            .clone()
            .unwrap_or_else(driver::default_data_dir);
        let config_path = config_path(&data_dir);

        let mut warnings = Vec::new();
        // 损坏预检：ConfigStore 会静默备份并回退，这里先探测以便给用户明确警告。
        if let Ok(bytes) = fs::read(&config_path) {
            if serde_json::from_slice::<Value>(&bytes).is_err() {
                warnings.push(format!(
                    "配置文件 {} 已损坏，已备份为 {} 并回退默认配置（可用 bilidd config set ... 重建）",
                    config_path.display(),
                    config_path.with_extension("json.corrupt").display()
                ));
            }
        }
        let store = open_store(&config_path)?;
        let (file, parse_warnings) = FileConfig::from_map(&store.snapshot());
        warnings.extend(parse_warnings);
        drop(store);

        let mut effective = merge(global, &file);
        if effective.ffmpeg_path.source == Source::Cli {
            if let Some(path) = &effective.ffmpeg_path.value {
                if !path.is_file() {
                    return Err(CliError::Usage(format!(
                        "--ffmpeg 指定的文件不存在或不是文件: {}",
                        path.display()
                    )));
                }
            }
        }
        if effective.ffmpeg_path.source == Source::File {
            if let Some(path) = &effective.ffmpeg_path.value {
                if !path.is_file() {
                    warnings.push(format!(
                        "配置文件中的 ffmpeg_path 不存在（{}），已回退自动探测",
                        path.display()
                    ));
                    effective.ffmpeg_path = Sourced::new(None, Source::Default);
                }
            }
        }

        Ok(Self {
            data_dir,
            config_path,
            effective,
            warnings,
            json: global.json,
            quiet: global.quiet,
        })
    }

    /// driver 配置（全部命令的唯一构造点）。
    pub fn driver_config(&self, pref: StreamPreference, output: Option<&Path>) -> DriverConfig {
        self.effective.driver_config(&self.data_dir, pref, output)
    }

    /// get 的选流偏好。
    pub fn preference(
        &self,
        qn: Option<u32>,
        codec: Option<CodecChoice>,
        audio: Option<AudioChoice>,
    ) -> StreamPreference {
        self.effective.preference(qn, codec, audio)
    }

    /// config show 的行。
    pub fn show_rows(&self) -> Vec<ShowRow> {
        self.effective.show_rows(&self.data_dir)
    }

    /// config set：校验后原子写入（返回键与归一化展示值）。
    pub fn set(&self, assignment: &str) -> Result<(String, String), CliError> {
        let parsed = parse_assignment(assignment).map_err(CliError::Usage)?;
        let store = open_store(&self.config_path)?;
        store.set(&parsed.key, parsed.value);
        store.save().map_err(CliError::Runtime)?;
        Ok((parsed.key, parsed.display))
    }
}

/// config set 的解析结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Assignment {
    /// 配置键（已校验属于 CONFIG_KEYS）。
    pub key: String,
    /// 落盘的 JSON 值（数字保持数字，其余为规范字符串）。
    pub value: Value,
    /// 给用户看的归一化值。
    pub display: String,
}

/// 解析并校验 `key=value`（config set 的核心，纯函数可单测）。
pub fn parse_assignment(assignment: &str) -> Result<Assignment, String> {
    let Some((key, raw)) = assignment.split_once('=') else {
        return Err(format!(
            "配置项应写成 key=value（例：proxy=system / limit_rate=2M / codec=hevc），实际: {assignment}"
        ));
    };
    let key = key.trim();
    let raw = raw.trim();
    if key.is_empty() {
        return Err("配置键不能为空".to_owned());
    }
    if raw.is_empty() {
        return Err(format!("配置项 {key} 的值不能为空"));
    }
    if !CONFIG_KEYS.contains(&key) {
        return Err(format!(
            "未知配置键 {key}；可用键: {}",
            CONFIG_KEYS.join(" / ")
        ));
    }
    let (value, display) = match key {
        "proxy" => {
            let choice = parse_proxy(raw)?;
            let canonical = choice.config_value();
            (json!(canonical), canonical)
        }
        "limit_rate" => {
            let rate = parse_limit_rate(raw)?;
            (json!(rate), format_rate(Some(rate)))
        }
        "qn" => {
            let number: u64 = raw
                .parse()
                .map_err(|_| format!("qn 必须是正整数（如 80/116/120），实际: {raw}"))?;
            let qn = valid_qn(number)?;
            (json!(qn), qn.to_string())
        }
        "codec" => {
            let codec = parse_choice::<CodecChoice>(raw, "codec", "auto/avc/hevc/av1")?;
            (json!(codec.name()), codec.name().to_owned())
        }
        "audio" => {
            let audio = parse_choice::<AudioChoice>(raw, "audio", "auto/hires/dolby/highest")?;
            (json!(audio.name()), audio.name().to_owned())
        }
        "output_dir" => {
            let path = PathBuf::from(raw);
            (json!(raw), path.display().to_string())
        }
        "ffmpeg_path" => {
            let path = PathBuf::from(raw);
            if !path.is_file() {
                return Err(format!(
                    "ffmpeg 路径不存在或不是文件: {}（请先确认 ffmpeg 安装位置）",
                    path.display()
                ));
            }
            (json!(raw), path.display().to_string())
        }
        "vault" => {
            let vault = parse_choice::<VaultChoice>(raw, "vault", "file/keyring")?;
            (json!(vault.name()), vault.name().to_owned())
        }
        "on_conflict" => {
            let conflict =
                parse_choice::<OnConflictChoice>(raw, "on_conflict", "rename/overwrite")?;
            (json!(conflict.name()), conflict.name().to_owned())
        }
        other => return Err(format!("未知配置键 {other}")),
    };
    Ok(Assignment {
        key: key.to_owned(),
        value,
        display,
    })
}

/// 限速的人话格式（config show / 网络回显共用）。
pub fn format_rate(rate: Option<f64>) -> String {
    match rate {
        None => "0（不限）".to_owned(),
        Some(rate) if rate <= 0.0 => "0（不限）".to_owned(),
        Some(rate) if rate >= 1024.0 => {
            format!("{}/s", crate::ui::human_bytes(rate.round() as u64))
        }
        Some(rate) => format!("{rate:.1} B/s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// 测试用临时目录（唯一名，Drop 清理；避免 ConfigStore 进程级注册表串味）。
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "bilidd_cli_cfg_{}_{}_{}",
                tag,
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let dir = std::env::temp_dir().join(unique);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn global_with(data_dir: &Path) -> GlobalOptions {
        GlobalOptions {
            data_dir: Some(data_dir.to_path_buf()),
            ..Default::default()
        }
    }

    // ---------- 优先级合并（纯函数） ----------

    #[test]
    fn pick_prefers_cli_then_file_then_default() {
        let from_cli = pick(Some(1), Some(2), 3);
        assert_eq!(from_cli.value, 1);
        assert_eq!(from_cli.source, Source::Cli);
        let from_file = pick(None, Some(2), 3);
        assert_eq!(from_file.value, 2);
        assert_eq!(from_file.source, Source::File);
        let default = pick(None, None, 3);
        assert_eq!(default.value, 3);
        assert_eq!(default.source, Source::Default);
    }

    #[test]
    fn merge_uses_cli_over_file_over_default() {
        let global = GlobalOptions {
            proxy: Some(ProxyChoice::System),
            limit_rate: Some(2048.0),
            vault: Some(VaultChoice::Keyring),
            on_conflict: Some(OnConflictChoice::Overwrite),
            ..Default::default()
        };
        let file = FileConfig {
            proxy: Some(ProxyChoice::Url("http://127.0.0.1:7890".into())),
            limit_rate: Some(1024.0),
            qn: Some(80),
            codec: Some(CodecChoice::Hevc),
            audio: Some(AudioChoice::Hires),
            output_dir: Some(PathBuf::from("D:/out")),
            ffmpeg_path: Some(PathBuf::from("C:/ffmpeg.exe")),
            vault: Some(VaultBackend::File),
            on_conflict: Some(ConflictResolution::AutoRename),
        };
        let effective = merge(&global, &file);
        // 命令行赢。
        assert_eq!(effective.proxy.value, Some(ProxyChoice::System));
        assert_eq!(effective.proxy.source, Source::Cli);
        assert_eq!(effective.limit_rate.value, Some(2048.0));
        assert_eq!(effective.limit_rate.source, Source::Cli);
        assert_eq!(effective.vault.value, VaultBackend::Keyring);
        assert_eq!(effective.vault.source, Source::Cli);
        assert_eq!(effective.on_conflict.value, ConflictResolution::Overwrite);
        // 只有配置文件给的（qn/codec/audio/output_dir/ffmpeg）。
        assert_eq!(effective.qn.value, Some(80));
        assert_eq!(effective.qn.source, Source::File);
        assert_eq!(effective.codec.value, CodecChoice::Hevc);
        assert_eq!(effective.codec.source, Source::File);
        assert_eq!(effective.audio.value, AudioChoice::Hires);
        assert_eq!(effective.output_dir.value, Some(PathBuf::from("D:/out")));
        assert_eq!(effective.ffmpeg_path.source, Source::File);
    }

    #[test]
    fn merge_defaults_when_both_absent() {
        let effective = merge(&GlobalOptions::default(), &FileConfig::default());
        assert_eq!(effective.proxy.source, Source::Default);
        assert_eq!(effective.proxy.value, None);
        assert_eq!(effective.limit_rate.value, None);
        assert_eq!(effective.qn.value, None);
        assert_eq!(effective.codec.value, CodecChoice::Auto);
        assert_eq!(effective.audio.value, AudioChoice::Auto);
        assert_eq!(effective.vault.value, VaultBackend::File);
        assert_eq!(effective.on_conflict.value, ConflictResolution::AutoRename);
        assert_eq!(effective.ffmpeg_path.value, None);
        assert_eq!(effective.output_dir.value, None);
    }

    #[test]
    fn effective_preference_merges_get_flags_over_file() {
        let file = FileConfig {
            qn: Some(64),
            codec: Some(CodecChoice::Avc),
            audio: Some(AudioChoice::Dolby),
            ..Default::default()
        };
        let effective = merge(&GlobalOptions::default(), &file);
        // 命令行没给 → 用配置文件。
        let pref = effective.preference(None, None, None);
        assert_eq!(pref.qn, Some(64));
        assert_eq!(pref.codec_order, vec![7]);
        assert!(pref.prefer_dolby);
        assert!(!pref.prefer_hires);
        // 命令行给了 → 赢。
        let pref = effective.preference(
            Some(120),
            Some(CodecChoice::Av1),
            Some(AudioChoice::Highest),
        );
        assert_eq!(pref.qn, Some(120));
        assert_eq!(pref.codec_order, vec![13]);
        assert!(!pref.prefer_dolby && !pref.prefer_hires);
    }

    // ---------- 配置文件解析 ----------

    #[test]
    fn file_config_parses_all_keys() {
        let map: Map<String, Value> = serde_json::from_value(json!({
            "proxy": "system",
            "limit_rate": 2097152.0,
            "qn": 80,
            "codec": "hevc",
            "audio": "hires",
            "output_dir": "D:/out",
            "ffmpeg_path": "C:/ffmpeg.exe",
            "vault": "keyring",
            "on_conflict": "overwrite",
        }))
        .unwrap();
        let (config, warnings) = FileConfig::from_map(&map);
        assert!(warnings.is_empty(), "实际: {warnings:?}");
        assert_eq!(config.proxy, Some(ProxyChoice::System));
        assert_eq!(config.limit_rate, Some(2097152.0));
        assert_eq!(config.qn, Some(80));
        assert_eq!(config.codec, Some(CodecChoice::Hevc));
        assert_eq!(config.audio, Some(AudioChoice::Hires));
        assert_eq!(config.output_dir, Some(PathBuf::from("D:/out")));
        assert_eq!(config.ffmpeg_path, Some(PathBuf::from("C:/ffmpeg.exe")));
        assert_eq!(config.vault, Some(VaultBackend::Keyring));
        assert_eq!(config.on_conflict, Some(ConflictResolution::Overwrite));
    }

    #[test]
    fn file_config_accepts_unit_strings_for_rate() {
        let map: Map<String, Value> = serde_json::from_value(json!({
            "limit_rate": "2M",
            "qn": 116,
            "proxy": "none",
        }))
        .unwrap();
        let (config, warnings) = FileConfig::from_map(&map);
        assert!(warnings.is_empty());
        assert_eq!(config.limit_rate, Some(2.0 * 1024.0 * 1024.0));
        assert_eq!(config.qn, Some(116));
    }

    #[test]
    fn file_config_tolerates_bad_values_and_unknown_keys() {
        let map: Map<String, Value> = serde_json::from_value(json!({
            "proxy": 42,
            "limit_rate": -1,
            "qn": 0,
            "codec": "bogus",
            "unknown_key": true,
        }))
        .unwrap();
        let (config, warnings) = FileConfig::from_map(&map);
        // 坏值全部跳过，不崩；每一项都有警告。
        assert_eq!(config, FileConfig::default());
        assert_eq!(warnings.len(), 5, "实际: {warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("未知键")));
        assert!(warnings.iter().any(|w| w.contains("proxy")));
        assert!(warnings.iter().any(|w| w.contains("codec")));
    }

    // ---------- config set 校验 ----------

    #[test]
    fn parse_assignment_accepts_every_key() {
        let (key, value, display) = {
            let a = parse_assignment("proxy=socks5://127.0.0.1:1080").unwrap();
            (a.key, a.value, a.display)
        };
        assert_eq!(key, "proxy");
        assert_eq!(value, json!("socks5://127.0.0.1:1080"));
        assert_eq!(display, "socks5://127.0.0.1:1080");

        let a = parse_assignment("limit_rate=2M").unwrap();
        assert_eq!(a.value, json!(2.0 * 1024.0 * 1024.0));
        assert_eq!(a.display, "2.0 MiB/s");

        let a = parse_assignment("qn=80").unwrap();
        assert_eq!(a.value, json!(80));

        let a = parse_assignment("codec=hevc").unwrap();
        assert_eq!(a.value, json!("hevc"));
        let a = parse_assignment("audio=dolby").unwrap();
        assert_eq!(a.value, json!("dolby"));
        let a = parse_assignment("output_dir=D:/downloads").unwrap();
        assert_eq!(a.value, json!("D:/downloads"));
        let a = parse_assignment("vault=keyring").unwrap();
        assert_eq!(a.value, json!("keyring"));
        let a = parse_assignment("on_conflict=overwrite").unwrap();
        assert_eq!(a.value, json!("overwrite"));
    }

    #[test]
    fn parse_assignment_ffmpeg_requires_existing_file() {
        let dir = TempDir::new("ffmpeg");
        let missing = dir.path().join("nope.exe");
        let err = parse_assignment(&format!("ffmpeg_path={}", missing.display())).unwrap_err();
        assert!(err.contains("不存在"), "实际: {err}");
        // 真实存在的文件可以写入。
        let exe = dir.path().join("ffmpeg.exe");
        fs::write(&exe, b"fake").unwrap();
        let a = parse_assignment(&format!("ffmpeg_path={}", exe.display())).unwrap();
        assert_eq!(a.value, json!(exe.display().to_string()));
    }

    #[test]
    fn parse_assignment_rejects_bad_input() {
        assert!(parse_assignment("codec").unwrap_err().contains("key=value"));
        assert!(parse_assignment("=x").unwrap_err().contains("键不能为空"));
        assert!(parse_assignment("codec=").unwrap_err().contains("不能为空"));
        assert!(parse_assignment("bogus=1")
            .unwrap_err()
            .contains("未知配置键"));
        assert!(parse_assignment("qn=0").unwrap_err().contains("qn"));
        assert!(parse_assignment("qn=abc").unwrap_err().contains("qn"));
        assert!(parse_assignment("limit_rate=abc")
            .unwrap_err()
            .contains("限速"));
        assert!(parse_assignment("proxy=bogus")
            .unwrap_err()
            .contains("代理"));
        assert!(parse_assignment("vault=bogus")
            .unwrap_err()
            .contains("vault"));
        assert!(parse_assignment("on_conflict=bogus")
            .unwrap_err()
            .contains("on_conflict"));
    }

    // ---------- show ----------

    #[test]
    fn show_rows_cover_all_keys_in_order() {
        let effective = merge(&GlobalOptions::default(), &FileConfig::default());
        let rows = effective.show_rows(Path::new("D:/data"));
        let keys: Vec<&str> = rows.iter().map(|row| row.key).collect();
        assert_eq!(keys, CONFIG_KEYS.to_vec());
        for row in &rows {
            assert_eq!(row.source, Source::Default);
        }
        let output = rows.iter().find(|row| row.key == "output_dir").unwrap();
        assert!(output.value.contains("downloads"));
        assert!(rows.iter().all(|row| row.render().contains("来源: 默认")));
    }

    #[test]
    fn show_rows_mark_file_sources() {
        let file = FileConfig {
            codec: Some(CodecChoice::Av1),
            limit_rate: Some(1024.0),
            ..Default::default()
        };
        let rows = merge(&GlobalOptions::default(), &file).show_rows(Path::new("x"));
        let codec = rows.iter().find(|row| row.key == "codec").unwrap();
        assert_eq!(codec.value, "av1");
        assert_eq!(codec.source, Source::File);
        let rate = rows.iter().find(|row| row.key == "limit_rate").unwrap();
        assert_eq!(rate.value, "1.0 KiB/s");
        assert_eq!(rate.source, Source::File);
    }

    #[test]
    fn format_rate_is_human() {
        assert_eq!(format_rate(None), "0（不限）");
        assert_eq!(format_rate(Some(0.0)), "0（不限）");
        assert_eq!(format_rate(Some(1.5)), "1.5 B/s");
        assert_eq!(format_rate(Some(2.0 * 1024.0 * 1024.0)), "2.0 MiB/s");
    }

    #[test]
    fn config_path_is_under_data_dir() {
        assert_eq!(
            config_path(Path::new("D:/data")),
            PathBuf::from("D:/data/config.json")
        );
    }

    // ---------- IO 入口 ----------

    #[test]
    fn resolve_reads_config_file_and_merges() {
        let dir = TempDir::new("resolve");
        fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            br#"{"proxy":"system","limit_rate":1024.0,"qn":80,"codec":"avc"}"#,
        )
        .unwrap();
        let settings = Settings::resolve(&global_with(dir.path())).unwrap();
        assert!(
            settings.warnings.is_empty(),
            "实际: {:?}",
            settings.warnings
        );
        assert_eq!(settings.config_path, dir.path().join(CONFIG_FILE_NAME));
        assert_eq!(settings.effective.proxy.value, Some(ProxyChoice::System));
        assert_eq!(settings.effective.proxy.source, Source::File);
        assert_eq!(settings.effective.qn.value, Some(80));
        let pref = settings.preference(None, None, None);
        assert_eq!(pref.qn, Some(80));
        assert_eq!(pref.codec_order, vec![7]);
    }

    #[test]
    fn resolve_corrupt_config_backs_up_warns_and_self_heals() {
        let dir = TempDir::new("corrupt");
        let file = dir.path().join(CONFIG_FILE_NAME);
        fs::write(&file, b"{not json").unwrap();
        let settings = Settings::resolve(&global_with(dir.path())).unwrap();
        assert!(
            settings.warnings.iter().any(|w| w.contains("已损坏")),
            "实际: {:?}",
            settings.warnings
        );
        // ConfigStore 已把损坏证据备份成 .corrupt。
        assert!(dir.path().join("config.json.corrupt").exists());
        // 回退默认，不崩。
        assert_eq!(settings.effective.codec.source, Source::Default);
        // config set 自愈：写入后文件是合法 JSON 且新值生效。
        settings.set("codec=hevc").unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["codec"], json!("hevc"));
        let again = Settings::resolve(&global_with(dir.path())).unwrap();
        assert_eq!(again.effective.codec.value, CodecChoice::Hevc);
    }

    #[test]
    fn resolve_rejects_missing_cli_ffmpeg() {
        let dir = TempDir::new("ffmpeg_cli");
        let global = GlobalOptions {
            data_dir: Some(dir.path().to_path_buf()),
            ffmpeg: Some(dir.path().join("missing.exe")),
            ..Default::default()
        };
        let err = Settings::resolve(&global).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("--ffmpeg"), "实际: {err}");
    }

    #[test]
    fn resolve_warns_and_downgrades_stale_file_ffmpeg() {
        let dir = TempDir::new("ffmpeg_file");
        let stale = dir.path().join("gone.exe");
        fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            format!(
                r#"{{"ffmpeg_path":{}}}"#,
                json!(stale.display().to_string())
            ),
        )
        .unwrap();
        let settings = Settings::resolve(&global_with(dir.path())).unwrap();
        assert_eq!(settings.effective.ffmpeg_path.source, Source::Default);
        assert_eq!(settings.effective.ffmpeg_path.value, None);
        assert!(
            settings.warnings.iter().any(|w| w.contains("ffmpeg_path")),
            "实际: {:?}",
            settings.warnings
        );
        // 过期配置不影响其它命令构建 driver。
        let config = settings.driver_config(StreamPreference::default(), None);
        assert_eq!(config.ffmpeg_path, None);
    }

    #[test]
    fn set_writes_atomically_and_is_visible_next_resolve() {
        let dir = TempDir::new("set");
        let settings = Settings::resolve(&global_with(dir.path())).unwrap();
        let (key, display) = settings.set("codec=av1").unwrap();
        assert_eq!(key, "codec");
        assert_eq!(display, "av1");
        settings.set("vault=keyring").unwrap();
        settings.set("qn=120").unwrap();
        let again = Settings::resolve(&global_with(dir.path())).unwrap();
        assert_eq!(again.effective.codec.value, CodecChoice::Av1);
        assert_eq!(again.effective.vault.value, VaultBackend::Keyring);
        assert_eq!(again.effective.qn.value, Some(120));
        // 原子写不留临时文件。
        let leftovers = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .map(|ext| ext == "tmp")
                    .unwrap_or(false)
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn driver_config_maps_new_switches() {
        let dir = TempDir::new("driver_cfg");
        let exe = dir.path().join("ffmpeg.exe");
        fs::write(&exe, b"fake").unwrap();
        let global = GlobalOptions {
            data_dir: Some(dir.path().to_path_buf()),
            vault: Some(VaultChoice::Keyring),
            ffmpeg: Some(exe.clone()),
            on_conflict: Some(OnConflictChoice::Overwrite),
            proxy: Some(ProxyChoice::System),
            limit_rate: Some(4096.0),
            ..Default::default()
        };
        let settings = Settings::resolve(&global).unwrap();
        let config = settings.driver_config(StreamPreference::default(), None);
        assert_eq!(config.vault_backend, VaultBackend::Keyring);
        assert_eq!(config.ffmpeg_path, Some(exe));
        assert_eq!(config.conflict, ConflictResolution::Overwrite);
        assert_eq!(config.proxy, driver::ProxyMode::System);
        assert_eq!(config.engine.rate_bps, 4096.0);
        // 斜杠：driver 默认输出目录仍是 data_dir/downloads。
        assert_eq!(
            config.output_dir,
            dir.path().join("downloads"),
            "未配置 output_dir 时应保持 driver 默认"
        );
    }

    #[test]
    fn driver_config_uses_file_output_dir_and_cli_override() {
        let dir = TempDir::new("output");
        fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            r#"{"output_dir":"D:/from-config"}"#,
        )
        .unwrap();
        let settings = Settings::resolve(&global_with(dir.path())).unwrap();
        let config = settings.driver_config(StreamPreference::default(), None);
        assert_eq!(config.output_dir, PathBuf::from("D:/from-config"));
        // CLI -o 优先。
        let config =
            settings.driver_config(StreamPreference::default(), Some(Path::new("D:/from-cli")));
        assert_eq!(config.output_dir, PathBuf::from("D:/from-cli"));
    }
}
