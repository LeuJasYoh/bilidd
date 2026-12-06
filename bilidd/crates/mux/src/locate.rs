//! ffmpeg 定位：永远优先安装目录捆绑，缺失回退系统 PATH（开发期便利）；
//! 产品永远自带 ffmpeg（用户决策），无来源选择/自定义路径面。
//!
//! 设计参考 stanzhai ffmpeg/locate.rs（GPL，只借设计）：决策核心 resolve_with
//! 是纯函数（输入 = 各候选的存在性结论），文件系统探测留在 locate 边缘。

use std::path::{Path, PathBuf};

use contract::{Error, Result};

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

/// 定位输入：安装目录（bundle/ 所在处）。
#[derive(Debug, Clone, Default)]
pub struct FFmpegSelection {
    /// 应用自身目录（bundle/ 所在处）；空 = 取当前可执行文件所在目录。
    pub install_root: PathBuf,
}

/// 纯决策：候选均已通过存在性检查（None = 不存在）。
///
/// 产品纪律（用户决策：程序永远自带 ffmpeg）：安装目录捆绑优先，
/// 捆绑缺失才回退系统 PATH（仅开发期便利，不是产品面）。
pub fn resolve_with(bundled: Option<PathBuf>, system: Option<PathBuf>) -> Option<PathBuf> {
    bundled.or(system)
}

/// 捆绑与系统 PATH 都落空时的人话错误（Fatal：环境问题，重试无意义）。
pub const MISSING_MESSAGE: &str = "未找到可用的 ffmpeg：安装目录未捆绑，系统 PATH 中也没有。";

/// 生效的安装目录：显式值优先，空则取当前可执行文件所在目录（IO 边缘）。
fn effective_install_root(selection: &FFmpegSelection) -> PathBuf {
    if !selection.install_root.as_os_str().is_empty() {
        return selection.install_root.clone();
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default()
}

/// IO 边缘：探测候选存在性后走纯决策。
pub fn locate(selection: &FFmpegSelection) -> Result<PathBuf> {
    let bundled = bundled_path(&effective_install_root(selection));
    let bundled_ok = bundled.is_file().then_some(bundled);
    resolve_with(bundled_ok, which_ffmpeg()).ok_or_else(|| Error::fatal(0, MISSING_MESSAGE))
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
    fn bundled_path_shape() {
        let path = bundled_path(Path::new("C:/app"));
        assert!(path.starts_with("C:/app"));
        assert!(path.ends_with(Path::new("bundle").join(ffmpeg_executable())));
    }

    #[test]
    fn bundled_preferred_over_system() {
        assert_eq!(resolve_with(Some(p("b")), Some(p("s"))), Some(p("b")));
    }

    #[test]
    fn falls_back_to_system_when_bundled_missing() {
        assert_eq!(resolve_with(None, Some(p("s"))), Some(p("s")));
    }

    #[test]
    fn all_missing_is_none() {
        assert!(resolve_with(None, None).is_none());
    }

    #[test]
    fn empty_install_root_defaults_to_exe_dir() {
        // 生产调用方不显式设 install_root（默认空串），必须自动落到 exe 同目录。
        let exe_dir = std::env::current_exe()
            .expect("测试进程有 current_exe")
            .parent()
            .expect("exe 必有父目录")
            .to_path_buf();
        assert_eq!(
            effective_install_root(&FFmpegSelection::default()),
            exe_dir,
            "空 install_root 必须取 current_exe 的父目录"
        );
        let explicit = p("C:/app");
        assert_eq!(
            effective_install_root(&FFmpegSelection {
                install_root: explicit.clone(),
            }),
            explicit,
            "显式 install_root 原样使用"
        );
    }

    #[test]
    fn locate_missing_is_fatal() {
        // 安装目录指向不存在处；PATH 里可能有 ffmpeg，
        // 所以只断言：要么成功、要么是 Fatal 人话错误（不 panic）。
        let sel = FFmpegSelection {
            install_root: p("Z:/definitely/missing"),
        };
        if let Err(e) = locate(&sel) {
            assert_eq!(e.kind, contract::ErrorKind::Fatal);
            assert!(e.message.contains("ffmpeg"));
        }
    }
}
