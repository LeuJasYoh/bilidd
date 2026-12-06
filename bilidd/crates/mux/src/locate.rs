//! ffmpeg 三级定位：bundled（安装目录）→ 系统 PATH → 自定义。
//!
//! 设计参考 stanzhai ffmpeg/locate.rs（GPL，只借设计）：配置指定期望来源，
//! 期望来源缺失时沿固定链回退；决策核心 resolve_with 是纯函数
//! （输入 = 各候选的存在性结论），文件系统探测留在 locate 边缘。

use std::path::{Path, PathBuf};

use contract::{Error, Result};

/// 配置期望的 ffmpeg 来源（config.json 的 ffmpeg_source 字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FFmpegSource {
    /// 安装目录捆绑（默认）。
    Bundled,
    /// 系统 PATH。
    System,
    /// 用户自定义路径。
    Custom,
}

impl FFmpegSource {
    /// 从配置串解析；未知值返回 None（调用方回退默认 Bundled）。
    pub fn from_config(value: &str) -> Option<Self> {
        match value {
            "bundled" => Some(Self::Bundled),
            "system" => Some(Self::System),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// 平台相关的可执行文件名。
pub fn ffmpeg_executable() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// 捆绑位置约定：安装目录/bundle/ffmpeg(.exe)。
pub fn bundled_path(install_root: &Path) -> PathBuf {
    install_root.join("bundle").join(ffmpeg_executable())
}

/// 定位输入：期望来源 + 自定义路径 + 安装目录。
#[derive(Debug, Clone)]
pub struct FFmpegSelection {
    pub source: FFmpegSource,
    /// 仅 Custom 来源使用。
    pub custom_path: PathBuf,
    /// 应用自身目录（bundle/ 所在处）。
    pub install_root: PathBuf,
}

impl Default for FFmpegSelection {
    fn default() -> Self {
        Self {
            source: FFmpegSource::Bundled,
            custom_path: PathBuf::new(),
            install_root: PathBuf::new(),
        }
    }
}

/// 定位结果：实际可用的可执行文件 + 实际命中的来源（回退后可能不同于期望）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFFmpeg {
    pub path: PathBuf,
    pub source: FFmpegSource,
}

/// 纯决策：候选均已通过存在性检查（None = 不存在）。
///
/// 回退链（借 stanzhai 设计）：
/// - Bundled：bundled → system；
/// - System：system → bundled；
/// - Custom：custom → bundled → system。
pub fn resolve_with(
    source: FFmpegSource,
    bundled: Option<PathBuf>,
    system: Option<PathBuf>,
    custom: Option<PathBuf>,
) -> Option<ResolvedFFmpeg> {
    let pick = |path: Option<PathBuf>, src: FFmpegSource| {
        path.map(|p| ResolvedFFmpeg {
            path: p,
            source: src,
        })
    };
    match source {
        FFmpegSource::Bundled => {
            pick(bundled, FFmpegSource::Bundled).or_else(|| pick(system, FFmpegSource::System))
        }
        FFmpegSource::System => {
            pick(system, FFmpegSource::System).or_else(|| pick(bundled, FFmpegSource::Bundled))
        }
        FFmpegSource::Custom => pick(custom, FFmpegSource::Custom)
            .or_else(|| pick(bundled, FFmpegSource::Bundled))
            .or_else(|| pick(system, FFmpegSource::System)),
    }
}

/// 三级都落空时的人话错误（Fatal：环境问题，重试无意义）。
pub const MISSING_MESSAGE: &str = "未找到可用的 ffmpeg：安装目录未捆绑、系统 PATH 中没有、自定义路径也无效。请安装 ffmpeg 或在设置中指定路径。";

/// IO 边缘：探测候选存在性后走纯决策。
pub fn locate(selection: &FFmpegSelection) -> Result<ResolvedFFmpeg> {
    let bundled = bundled_path(&selection.install_root);
    let bundled_ok = bundled.is_file().then_some(bundled);
    let system = which_ffmpeg();
    let custom_ok = selection
        .custom_path
        .is_file()
        .then(|| selection.custom_path.clone());
    resolve_with(selection.source, bundled_ok, system, custom_ok)
        .ok_or_else(|| Error::fatal(0, MISSING_MESSAGE))
}

/// 在系统 PATH 中查找 ffmpeg（模拟新 shell 的查找语义）。
pub fn which_ffmpeg() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(ffmpeg_executable());
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// 是否为可执行文件（unix 还要查执行位）。
fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn config_source_parsing() {
        assert_eq!(
            FFmpegSource::from_config("bundled"),
            Some(FFmpegSource::Bundled)
        );
        assert_eq!(
            FFmpegSource::from_config("system"),
            Some(FFmpegSource::System)
        );
        assert_eq!(
            FFmpegSource::from_config("custom"),
            Some(FFmpegSource::Custom)
        );
        assert_eq!(FFmpegSource::from_config("Whatever"), None);
    }

    #[test]
    fn bundled_path_shape() {
        let path = bundled_path(Path::new("C:/app"));
        assert!(path.starts_with("C:/app"));
        assert!(path.ends_with(Path::new("bundle").join(ffmpeg_executable())));
    }

    #[test]
    fn bundled_preferred_then_system_fallback() {
        let r = resolve_with(FFmpegSource::Bundled, Some(p("b")), Some(p("s")), None).unwrap();
        assert_eq!((r.path.clone(), r.source), (p("b"), FFmpegSource::Bundled));
        // bundled 缺失 → 回退 system
        let r = resolve_with(FFmpegSource::Bundled, None, Some(p("s")), None).unwrap();
        assert_eq!((r.path.clone(), r.source), (p("s"), FFmpegSource::System));
    }

    #[test]
    fn system_preferred_then_bundled_fallback() {
        let r = resolve_with(FFmpegSource::System, Some(p("b")), Some(p("s")), None).unwrap();
        assert_eq!(r.source, FFmpegSource::System);
        let r = resolve_with(FFmpegSource::System, Some(p("b")), None, None).unwrap();
        assert_eq!((r.path.clone(), r.source), (p("b"), FFmpegSource::Bundled));
    }

    #[test]
    fn custom_chain_custom_bundled_system() {
        let r = resolve_with(
            FFmpegSource::Custom,
            Some(p("b")),
            Some(p("s")),
            Some(p("c")),
        )
        .unwrap();
        assert_eq!((r.path.clone(), r.source), (p("c"), FFmpegSource::Custom));
        let r = resolve_with(FFmpegSource::Custom, Some(p("b")), Some(p("s")), None).unwrap();
        assert_eq!(r.source, FFmpegSource::Bundled);
        let r = resolve_with(FFmpegSource::Custom, None, Some(p("s")), None).unwrap();
        assert_eq!(r.source, FFmpegSource::System);
    }

    #[test]
    fn all_missing_is_none() {
        assert!(resolve_with(FFmpegSource::Bundled, None, None, None).is_none());
        assert!(resolve_with(FFmpegSource::Custom, None, None, None).is_none());
    }

    #[test]
    fn locate_missing_is_fatal() {
        // 安装目录与自定义路径都指向不存在处；PATH 里可能有 ffmpeg，
        // 所以只断言：要么成功、要么是 Fatal 人话错误（不 panic）。
        let sel = FFmpegSelection {
            source: FFmpegSource::Custom,
            custom_path: p("Z:/definitely/missing/ffmpeg.exe"),
            install_root: p("Z:/definitely/missing"),
        };
        if let Err(e) = locate(&sel) {
            assert_eq!(e.kind, contract::ErrorKind::Fatal);
            assert!(e.message.contains("ffmpeg"));
        }
    }
}
