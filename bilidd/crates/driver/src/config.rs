//! Driver 配置：数据目录 / 任务库 / 凭证 / 输出 / 选流偏好 / 引擎与 CDN 参数。
//!
//! 设计纪律（D1/D5）：
//! - 任务身份与 URL 分离——配置里没有任何 URL，只有目录与偏好；
//! - 凭证只落 session 的加密保险库，config 不碰 SESSDATA；
//! - 所有路径都可由调用方（CLI/GUI）显式指定，默认值只作兜底。

use std::path::{Path, PathBuf};

use contract::StreamPreference;
use engine::EngineConfig;
use mux::{ConflictResolution, FFmpegSelection};
use net::{CdnConfig, ProxyMode};

/// M1 默认重解析上限：初始一次 + 最多 2 次重新取流（URL 时效 120min，重取有意义）。
pub const DEFAULT_MAX_RE_RESOLVE: u32 = 2;

/// 凭证后端选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VaultBackend {
    /// 本地加密文件（M1 默认：确定、可测试；密钥与密文同目录，见 session::vault）。
    #[default]
    File,
    /// 系统密钥库（Windows 凭据管理器 / Keychain / secret-service）。
    Keyring,
}

/// 门面配置（可整包注入，测试只改需要改的字段）。
#[derive(Debug, Clone)]
pub struct DriverConfig {
    /// 数据根目录（任务库/凭证/默认输出的父目录）。
    pub data_dir: PathBuf,
    /// 任务库路径（SQLite WAL）。
    pub task_db_path: PathBuf,
    /// 凭证目录（本地加密文件后端使用）。
    pub credentials_dir: PathBuf,
    /// 默认输出目录（download 的 out_dir 参数可覆盖）。
    pub output_dir: PathBuf,
    /// 选流偏好（qn/codec_order/音频优先级）。
    pub pref: StreamPreference,
    /// 引擎参数（分块/退避/限速；测试注入毫秒级退避）。
    pub engine: EngineConfig,
    /// CDN 探测配置（区域镜像/偏好序）。
    pub cdn: CdnConfig,
    /// 探测可用链接的最小字节数（小于它视为错误页/空壳）。
    pub probe_min_size: u64,
    /// 重新取流上限（不含首次；0 = 不重解析，遇 ReResolve 直接失败）。
    pub max_re_resolve: u32,
    /// ffmpeg 三级定位参数（bundled → 系统 PATH → 自定义）。
    pub ffmpeg: FFmpegSelection,
    /// 显式 ffmpeg 路径（Some 时优先；测试/自定义安装用）。
    pub ffmpeg_path: Option<PathBuf>,
    /// 交付重名策略。
    pub conflict: ConflictResolution,
    /// 凭证后端。
    pub vault_backend: VaultBackend,
    /// 代理模式（默认 None = 直连并忽略环境代理；CLI --proxy 可改）。
    pub proxy: ProxyMode,
}

impl Default for DriverConfig {
    fn default() -> Self {
        Self::with_data_dir(default_data_dir())
    }
}

impl DriverConfig {
    /// 以数据目录为准推导任务库/凭证/输出路径（其余取默认）。
    pub fn with_data_dir(dir: impl Into<PathBuf>) -> Self {
        let data_dir = dir.into();
        Self {
            task_db_path: data_dir.join("tasks.db"),
            credentials_dir: data_dir.join("credentials"),
            output_dir: data_dir.join("downloads"),
            data_dir,
            pref: StreamPreference::default(),
            engine: EngineConfig::default(),
            cdn: CdnConfig::default(),
            probe_min_size: net::probe::DEFAULT_MIN_FILE_SIZE,
            max_re_resolve: DEFAULT_MAX_RE_RESOLVE,
            ffmpeg: FFmpegSelection::default(),
            ffmpeg_path: None,
            conflict: ConflictResolution::default(),
            vault_backend: VaultBackend::default(),
            proxy: ProxyMode::default(),
        }
    }

    /// 覆盖输出目录（builder 风格，便于 CLI -o）。
    pub fn with_output_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.output_dir = dir.into();
        self
    }

    /// 覆盖选流偏好。
    pub fn with_preference(mut self, pref: StreamPreference) -> Self {
        self.pref = pref;
        self
    }

    /// 覆盖代理模式（CLI --proxy：直连/系统/手动 URL）。
    pub fn with_proxy(mut self, proxy: ProxyMode) -> Self {
        self.proxy = proxy;
        self
    }

    /// 覆盖下载限速（字节/秒；0 = 不限）。
    /// 限速桶由 engine 持有，一次任务的全部文件共享同一速率上限。
    pub fn with_rate_limit(mut self, rate_bps: f64) -> Self {
        self.engine.rate_bps = rate_bps;
        self
    }

    /// 覆盖凭证后端（CLI --vault：file/keyring）。
    pub fn with_vault_backend(mut self, backend: VaultBackend) -> Self {
        self.vault_backend = backend;
        self
    }

    /// 覆盖显式 ffmpeg 路径（CLI --ffmpeg/配置文件；存在性由调用方提前校验）。
    pub fn with_ffmpeg_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.ffmpeg_path = Some(path.into());
        self
    }

    /// 覆盖交付重名策略（CLI --on-conflict：rename/overwrite）。
    pub fn with_conflict(mut self, conflict: ConflictResolution) -> Self {
        self.conflict = conflict;
        self
    }

    /// 数据目录（只读）。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

/// 默认数据目录（无 CLI 覆盖时）：
/// Windows 用 %APPDATA%/bilidd，其它平台 $HOME/.bilidd，兜底当前目录 .bilidd。
pub fn default_data_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("bilidd");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".bilidd");
        }
    }
    PathBuf::from(".bilidd")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_data_dir_derives_all_paths() {
        let config = DriverConfig::with_data_dir(PathBuf::from("data").join("bilidd"));
        assert_eq!(
            config.task_db_path,
            PathBuf::from("data").join("bilidd").join("tasks.db")
        );
        assert_eq!(
            config.credentials_dir,
            PathBuf::from("data").join("bilidd").join("credentials")
        );
        assert_eq!(
            config.output_dir,
            PathBuf::from("data").join("bilidd").join("downloads")
        );
        assert_eq!(
            config.data_dir(),
            Path::new("data").join("bilidd").as_path()
        );
    }

    #[test]
    fn builder_overrides_do_not_touch_derived_paths() {
        let config = DriverConfig::with_data_dir("x")
            .with_output_dir("out")
            .with_preference(StreamPreference {
                qn: Some(80),
                ..Default::default()
            });
        assert_eq!(config.output_dir, PathBuf::from("out"));
        assert_eq!(config.pref.qn, Some(80));
        assert_eq!(config.task_db_path, PathBuf::from("x").join("tasks.db"));
    }

    #[test]
    fn defaults_are_production_sane() {
        let config = DriverConfig::with_data_dir("x");
        assert_eq!(config.max_re_resolve, DEFAULT_MAX_RE_RESOLVE);
        assert_eq!(config.engine.flush_interval, engine::FLUSH_INTERVAL);
        assert_eq!(config.probe_min_size, net::probe::DEFAULT_MIN_FILE_SIZE);
        assert_eq!(config.vault_backend, VaultBackend::File);
        assert_eq!(config.proxy, ProxyMode::None);
        assert_eq!(config.engine.rate_bps, 0.0);
    }

    /// CLI 暴露的三个现成开关：vault/ffmpeg/on-conflict 落到配置字段。
    #[test]
    fn cli_builders_set_vault_ffmpeg_and_conflict() {
        let config = DriverConfig::with_data_dir("x")
            .with_vault_backend(VaultBackend::Keyring)
            .with_ffmpeg_path("C:/tools/ffmpeg.exe")
            .with_conflict(ConflictResolution::Overwrite);
        assert_eq!(config.vault_backend, VaultBackend::Keyring);
        assert_eq!(
            config.ffmpeg_path,
            Some(PathBuf::from("C:/tools/ffmpeg.exe"))
        );
        assert_eq!(config.conflict, ConflictResolution::Overwrite);
        // 不显式指定 ffmpeg 时保持自动探测（三级定位）。
        assert_eq!(
            DriverConfig::with_data_dir("x").ffmpeg_path,
            None,
            "默认应为自动探测"
        );
    }

    #[test]
    fn cli_builders_set_proxy_and_rate() {
        let config = DriverConfig::with_data_dir("x")
            .with_proxy(ProxyMode::Manual("socks5://127.0.0.1:1080".into()))
            .with_rate_limit(2.0 * 1024.0 * 1024.0);
        assert_eq!(
            config.proxy,
            ProxyMode::Manual("socks5://127.0.0.1:1080".into())
        );
        assert_eq!(config.engine.rate_bps, 2.0 * 1024.0 * 1024.0);
        // 限速为 0 表示不限（engine 的桶语义）。
        assert_eq!(config.with_rate_limit(0.0).engine.rate_bps, 0.0);
    }
}
