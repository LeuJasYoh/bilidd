//! bilidd Tauri 2 后端骨架（G1）。
//!
//! 布局（设计 §1）：`crates/gui` 即 Tauri 的 `src-tauri`（tauri.conf.json/build.rs/src/），
//! 前端在 `frontend/`，设计令牌在 `resources/`。
//!
//! G1 范围：窗口可跑通 + `--data-dir`/`BILIDD_DATA_DIR` 测试隔离骨架 + 一个 `ping` 命令。
//! G3 在此接 driver 门面命令与事件桥接、test bridge、夹具事件泵。
//!
//! 测试隔离（D3/R10）：identifier 编译期固定，隔离靠启动参数覆盖数据根——
//! 优先级：`--data-dir <path>` > `--data-dir=<path>` > `BILIDD_DATA_DIR` > 平台默认目录。

use std::path::PathBuf;

/// 数据根环境变量（与 CLI 参数等价，便于测试/便携部署）。
pub const DATA_DIR_ENV: &str = "BILIDD_DATA_DIR";
/// 数据根命令行开关。
pub const DATA_DIR_FLAG: &str = "--data-dir";

/// 应用数据根：config/任务库/日志都挂在这里（G3 用它初始化 store/config）。
#[derive(Debug, Clone)]
pub struct DataRoot(pub PathBuf);

impl DataRoot {
    /// 解析优先级：命令行 > 环境变量 > 平台默认（纯函数，便于离线单测）。
    pub fn resolve(args: &[String], env: Option<&str>) -> PathBuf {
        parse_data_dir_flag(args)
            .or_else(|| env.filter(|v| !v.trim().is_empty()).map(PathBuf::from))
            .unwrap_or_else(default_data_root)
    }
}

/// 解析 `--data-dir <path>` 或 `--data-dir=<path>`（无值视为未提供）。
fn parse_data_dir_flag(args: &[String]) -> Option<PathBuf> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix("--data-dir=") {
            if !value.trim().is_empty() {
                return Some(PathBuf::from(value));
            }
        } else if arg == DATA_DIR_FLAG {
            if let Some(value) = iter.next() {
                if !value.trim().is_empty() {
                    return Some(PathBuf::from(value));
                }
            }
        }
    }
    None
}

/// 平台默认数据根（不依赖 tauri 的路径 API，Builder 之前也能用）。
fn default_data_root() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("bilidd");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/bilidd");
    }
    PathBuf::from(".bilidd")
}

/// `ping`：G1 的唯一命令，用于确认前端 ↔ 后端 IPC 通路。
#[tauri::command]
fn ping() -> String {
    format!("pong ({})", env!("CARGO_PKG_VERSION"))
}

/// 启动 Tauri 应用（main.rs 薄壳调用）。
pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env = std::env::var(DATA_DIR_ENV).ok();
    let data_root = DataRoot::resolve(&args, env.as_deref());

    tauri::Builder::default()
        // 数据根先落成 state，G3 的命令/事件桥接直接取用。
        .manage(DataRoot(data_root.clone()))
        .invoke_handler(tauri::generate_handler![ping])
        .setup(move |_app| {
            // G1：只确保目录存在并打日志；G3 在此初始化 store/config/凭证。
            if let Err(error) = std::fs::create_dir_all(&data_root) {
                eprintln!("[gui] 无法创建数据根 {}: {error}", data_root.display());
            } else {
                eprintln!("[gui] 数据根: {}", data_root.display());
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("启动 bilidd GUI 失败");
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
}
