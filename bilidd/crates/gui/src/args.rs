//! 启动参数解析：数据根（D3/R10）+ 夹具/测试模式开关（纯函数，离线可测）。
//!
//! 测试隔离（D3/R10）：identifier 编译期固定（com.bilidd.gui），隔离靠启动参数
//! 覆盖数据根——优先级：--data-dir <path> > --data-dir=<path> > BILIDD_DATA_DIR
//! > 默认数据根（安装目录旁 data/；current_exe 失败回退旧平台目录）。
//!
//! 夹具模式（--fixture）：不登录、不发真实请求，内核换成 FixtureBackend + 定时
//! 夹具事件泵，前端仍走真实 command/事件路径（G5 自动化验收用）。
//! --test 与 test-bridge feature 配合打开后端测试桥（R10；G5 用）。

use std::path::{Path, PathBuf};

/// 数据根环境变量（与 CLI 参数等价，便于测试/便携部署）。
pub const DATA_DIR_ENV: &str = "BILIDD_DATA_DIR";
/// 数据根命令行开关。
pub const DATA_DIR_FLAG: &str = "--data-dir";
/// 夹具模式开关（不登录、不发真实请求，定时推夹具事件）。
pub const FIXTURE_FLAG: &str = "--fixture";
/// 测试模式开关（配合 test-bridge feature 打开测试桥）。
pub const TEST_FLAG: &str = "--test";
/// 夹具数据目录（G5a）：tasks.json/batch.json 所在目录；命令行 > 环境变量。
pub const FIXTURES_DIR_FLAG: &str = "--fixtures-dir";
/// 夹具数据目录环境变量（与命令行等价）。
pub const FIXTURES_DIR_ENV: &str = "BILIDD_FIXTURES_DIR";
/// 启动即暂停夹具事件泵（G5a 截图/像素对照用：数据与进度保持确定）。
pub const PUMP_PAUSED_FLAG: &str = "--pump-paused";

/// 应用数据根：config/任务库/日志都挂在这里（G3 用它初始化 store/config）。
#[derive(Debug, Clone)]
pub struct DataRoot(pub PathBuf);

impl DataRoot {
    /// 解析优先级：命令行 > 环境变量 > 默认数据根（纯函数，便于离线单测）。
    pub fn resolve(args: &[String], env: Option<&str>) -> PathBuf {
        parse_data_dir_flag(args)
            .or_else(|| env.filter(|v| !v.trim().is_empty()).map(PathBuf::from))
            .unwrap_or_else(default_data_root)
    }
}

/// 启动模式与数据根（run() 只解析一次，命令层从 state 读取）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOptions {
    /// 数据根（任务库/凭证/配置的父目录）。
    pub data_root: PathBuf,
    /// 夹具模式：内核换成离线夹具实现 + 事件泵。
    pub fixture: bool,
    /// 测试模式：允许 test bridge 命令（需编译期 feature 支持）。
    pub test: bool,
    /// 夹具数据目录（--fixtures-dir / BILIDD_FIXTURES_DIR；None = 内置夹具）。
    pub fixtures_dir: Option<PathBuf>,
    /// 夹具事件泵启动即暂停（保证截图/像素对照确定性；测试桥可再恢复）。
    pub pump_paused: bool,
}

impl LaunchOptions {
    /// 从命令行参数 + 环境变量解析（纯函数）。
    pub fn resolve(args: &[String], env: Option<&str>) -> Self {
        Self::resolve_with_env(args, env, std::env::var(FIXTURES_DIR_ENV).ok().as_deref())
    }

    /// 完整解析（夹具目录的 env 与数据根 env 分开注入，便于离线单测）。
    pub fn resolve_with_env(
        args: &[String],
        data_dir_env: Option<&str>,
        fixtures_dir_env: Option<&str>,
    ) -> Self {
        Self {
            data_root: DataRoot::resolve(args, data_dir_env),
            fixture: args.iter().any(|arg| arg == FIXTURE_FLAG),
            test: args.iter().any(|arg| arg == TEST_FLAG),
            fixtures_dir: parse_path_flag(args, FIXTURES_DIR_FLAG).or_else(|| {
                fixtures_dir_env
                    .filter(|v| !v.trim().is_empty())
                    .map(PathBuf::from)
            }),
            pump_paused: args.iter().any(|arg| arg == PUMP_PAUSED_FLAG),
        }
    }
}

/// 解析 --data-dir <path> 或 --data-dir=<path>（无值视为未提供）。
fn parse_data_dir_flag(args: &[String]) -> Option<PathBuf> {
    parse_path_flag(args, DATA_DIR_FLAG)
}

/// 通用路径开关解析：`<flag> <path>` 或 `<flag>=<path>`（空白值视为未提供）。
fn parse_path_flag(args: &[String], flag: &str) -> Option<PathBuf> {
    let mut iter = args.iter();
    let equals_prefix = format!("{flag}=");
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix(&equals_prefix) {
            if !value.trim().is_empty() {
                return Some(PathBuf::from(value));
            }
        } else if arg == flag {
            if let Some(value) = iter.next() {
                if !value.trim().is_empty() {
                    return Some(PathBuf::from(value));
                }
            }
        }
    }
    None
}

/// 默认数据根：安装目录（exe 所在目录）旁的 data/；卸载器默认保留该目录。
/// 开发期（cargo run/test）即 target/debug/data；验收/试用请显式 --data-dir。
/// 不依赖 tauri 的路径 API，Builder 之前也能用；current_exe 失败回退旧平台默认（不 panic）。
fn default_data_root() -> PathBuf {
    default_data_root_from_exe(std::env::current_exe().ok().as_deref())
}

/// 纯函数接缝：显式注入 exe 路径（离线单测不碰进程环境、不做 IO）。
/// None（current_exe 失败）或路径无父目录 → 回退旧平台默认。
fn default_data_root_from_exe(exe: Option<&Path>) -> PathBuf {
    match exe.and_then(Path::parent) {
        Some(dir) => dir.join("data"),
        None => legacy_default_data_root(),
    }
}

/// 旧平台默认（仅 current_exe 失败时兜底）：%LOCALAPPDATA%/bilidd → $HOME/.local/share/bilidd → .bilidd。
fn legacy_default_data_root() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("bilidd");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/bilidd");
    }
    PathBuf::from(".bilidd")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flag_with_separate_value_wins_over_env() {
        let root = DataRoot::resolve(
            &args(&["--data-dir", "D:\\tmp\\bilidd-test", "--other"]),
            Some("E:\\env-root"),
        );
        assert_eq!(root, PathBuf::from("D:\\tmp\\bilidd-test"));
    }

    #[test]
    fn flag_with_equals_value_is_accepted() {
        let root = DataRoot::resolve(&args(&["--data-dir=D:\\tmp\\bt"]), None);
        assert_eq!(root, PathBuf::from("D:\\tmp\\bt"));
    }

    #[test]
    fn env_is_used_when_flag_absent() {
        let root = DataRoot::resolve(&args(&[]), Some("E:\\env-root"));
        assert_eq!(root, PathBuf::from("E:\\env-root"));
    }

    #[test]
    fn blank_values_fall_back_to_default() {
        let fallback = DataRoot::resolve(&args(&[]), None);
        assert_eq!(
            DataRoot::resolve(&args(&["--data-dir", "  "]), Some("  ")),
            fallback
        );
        assert_eq!(DataRoot::resolve(&args(&["--data-dir"]), None), fallback);
    }

    #[test]
    fn fixture_and_test_flags_are_booleans() {
        let plain = LaunchOptions::resolve(&args(&["--data-dir", "D:\\x"]), None);
        assert!(!plain.fixture);
        assert!(!plain.test);

        let flags = LaunchOptions::resolve(&args(&["--fixture", "--test"]), None);
        assert!(flags.fixture);
        assert!(flags.test);

        // 非等值拼写不算打开。
        let near = LaunchOptions::resolve(&args(&["--fixtures", "--testing"]), None);
        assert!(!near.fixture);
        assert!(!near.test);
    }

    #[test]
    fn fixtures_dir_and_pump_pause_flags_parse() {
        let options = LaunchOptions::resolve_with_env(
            &args(&["--fixtures-dir", "D:\\fixtures", "--pump-paused"]),
            None,
            Some("E:\\env-fixtures"),
        );
        assert_eq!(options.fixtures_dir, Some(PathBuf::from("D:\\fixtures")));
        assert!(options.pump_paused);

        let env_only = LaunchOptions::resolve_with_env(&args(&[]), None, Some("E:\\env-fixtures"));
        assert_eq!(
            env_only.fixtures_dir,
            Some(PathBuf::from("E:\\env-fixtures"))
        );
        assert!(!env_only.pump_paused);

        let equals = LaunchOptions::resolve_with_env(&args(&["--fixtures-dir=D:\\f"]), None, None);
        assert_eq!(equals.fixtures_dir, Some(PathBuf::from("D:\\f")));
        // 未知/近形开关不生效。
        let near = LaunchOptions::resolve_with_env(&args(&["--fixtures", "--pump"]), None, None);
        assert!(near.fixtures_dir.is_none());
        assert!(!near.pump_paused);
    }

    #[test]
    fn launch_options_dedupes_flags_and_keeps_data_root() {
        let options = LaunchOptions::resolve(
            &args(&["--fixture", "--fixture", "--data-dir", "D:\\g3"]),
            None,
        );
        assert!(options.fixture);
        assert!(!options.test);
        assert_eq!(options.data_root, PathBuf::from("D:\\g3"));
    }

    // ---------- 默认数据根：安装目录旁 data/ ----------

    #[test]
    fn default_data_root_is_exe_sibling_data() {
        // tempdir + 显式 exe 路径注入（纯函数接缝，不读进程环境、不做 IO）。
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("bilidd.exe");
        assert_eq!(
            default_data_root_from_exe(Some(&exe)),
            dir.path().join("data")
        );
    }

    #[test]
    fn default_data_root_falls_back_when_exe_unavailable() {
        // current_exe 失败（None）或路径无父目录 → 旧平台默认，不 panic。
        assert_eq!(default_data_root_from_exe(None), legacy_default_data_root());
        assert_eq!(
            default_data_root_from_exe(Some(Path::new(""))),
            legacy_default_data_root()
        );
    }

    #[test]
    fn resolve_without_flag_or_env_uses_exe_sibling_data() {
        // 测试进程里 current_exe 必可用：默认 = exe 目录/data（开发期即 target/debug/data）。
        let expected = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join("data");
        assert_eq!(DataRoot::resolve(&args(&[]), None), expected);
    }
}
