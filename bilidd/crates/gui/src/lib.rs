//! # bilidd GUI 后端（G3：Tauri commands + 事件桥接 + ui-logic 投影）
//!
//! 布局（设计 §1）：crates/gui 即 Tauri 的 src-tauri（tauri.conf.json/build.rs/src/），
//! 前端在 frontend/，设计令牌在 resources/。
//!
//! 分层（依赖方向 frontend → IPC → gui → driver/ui-logic）：
//! - commands.rs：tauri 命令（只解包 → services → 返回；错误 {kind,code,message}）；
//! - services/：命令业务逻辑（只依赖 &AppState，离线可测）；
//! - backend.rs：内核接缝（生产 = Driver，测试 = 脚本桩，夹具 = FixtureBackend）；
//! - events.rs：driver 事件 + ui-logic 投影 → Tauri 全局事件 progress/batch/tasks/login；
//! - mapping.rs：StoredTask → TaskSeed（D1 映射在本层）+ 各类视图映射；
//! - state.rs：AppState（Backend/事件出口/配置/运行时上下文）；
//! - fixture.rs：--fixture 离线夹具内核 + 事件泵（R10/G5）；
//! - test_bridge.rs：test-bridge feature 的后端测试桥（R10/G5）。
//!
//! ## 测试隔离（D3/R10）
//!
//! identifier 编译期固定（com.bilidd.gui），隔离靠启动参数覆盖数据根：
//! --data-dir <path> > --data-dir=<path> > BILIDD_DATA_DIR > 平台默认。
//! --fixture 用离线夹具内核（不登录、不发真实请求）；--test 配合 test-bridge
//! feature 打开后端测试桥。业务动作仍走真实 command/状态机，bridge 只驱动状态+读取。

pub mod args;
pub mod backend;
pub mod commands;
pub mod config;
pub mod dto;
pub mod error;
pub mod events;
pub mod fixture;
pub mod mapping;
pub mod qr;
pub mod services;
pub mod state;

#[cfg(feature = "test-bridge")]
pub mod test_bridge;
#[cfg(test)]
mod testing;

use std::sync::Arc;

use tauri::Manager;

use crate::backend::{Backend, DriverBackend};
use crate::config::ConfigService;
use crate::events::{EventSink, TauriSink};
use crate::fixture::{spawn_pump, FixtureBackend};
use crate::state::{AppState, ModeFlags, Runtime};

pub use args::{DataRoot, LaunchOptions, DATA_DIR_ENV, DATA_DIR_FLAG, FIXTURE_FLAG, TEST_FLAG};
pub use error::{CmdResult, CommandError};

/// 启动 Tauri 应用（main.rs 薄壳调用）。
pub fn run() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let env = std::env::var(DATA_DIR_ENV).ok();
    let launch = LaunchOptions::resolve(&raw_args, env.as_deref());

    #[cfg(not(feature = "test-bridge"))]
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // 数据根先落成 state（setup 里再构造完整 AppState）。
        .manage(DataRoot(launch.data_root.clone()))
        .setup({
            let launch = launch.clone();
            move |app| setup(app, launch.clone())
        })
        .invoke_handler(tauri::generate_handler![
            commands::ping,
            commands::login_status,
            commands::login_qr_start,
            commands::login_qr_poll,
            commands::login_cookie,
            commands::refresh,
            commands::import_credentials,
            commands::logout,
            commands::resolve_preview,
            commands::resolve_list,
            commands::download_start,
            commands::download_many_start,
            commands::naming_preview,
            commands::pause,
            commands::resume,
            commands::cancel,
            commands::tasks_list,
            commands::tasks_clean,
            commands::tasks_retry,
            commands::config_show,
            commands::config_set,
            commands::config_path,
            commands::open_path,
            commands::pick_dir,
        ]);

    #[cfg(feature = "test-bridge")]
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(DataRoot(launch.data_root.clone()))
        .setup({
            let launch = launch.clone();
            move |app| setup(app, launch.clone())
        })
        .invoke_handler(tauri::generate_handler![
            commands::ping,
            commands::login_status,
            commands::login_qr_start,
            commands::login_qr_poll,
            commands::login_cookie,
            commands::refresh,
            commands::import_credentials,
            commands::logout,
            commands::resolve_preview,
            commands::resolve_list,
            commands::download_start,
            commands::download_many_start,
            commands::naming_preview,
            commands::pause,
            commands::resume,
            commands::cancel,
            commands::tasks_list,
            commands::tasks_clean,
            commands::tasks_retry,
            commands::config_show,
            commands::config_set,
            commands::config_path,
            commands::open_path,
            commands::pick_dir,
            test_bridge::test_page,
            test_bridge::test_theme,
            test_bridge::test_motion,
            test_bridge::test_data,
            test_bridge::test_pref,
            test_bridge::test_inspect,
            test_bridge::test_settle,
        ]);

    let app = builder
        .build(tauri::generate_context!())
        .expect("构建 bilidd GUI 失败");
    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.shutdown();
            }
        }
    });
}

/// setup：建数据根/配置/内核/事件出口/AppState；夹具模式启动事件泵。
///
/// G5 hook（暂留接口语义，不改窗口配置）：
/// - WebView2 data_directory 隔离与测试窗口 visible:false 在 tauri.conf/G5 处理；
/// - 单实例锁当前未启用（无 single-instance 插件），G5 按需加。
fn setup(app: &mut tauri::App, launch: LaunchOptions) -> Result<(), Box<dyn std::error::Error>> {
    let data_root = launch.data_root.clone();
    std::fs::create_dir_all(&data_root)?;
    eprintln!(
        "[gui] 数据根: {}（夹具模式: {}，测试模式: {}）",
        data_root.display(),
        launch.fixture,
        launch.test
    );

    let config = Arc::new(ConfigService::open(&data_root)?);
    for warning in config.warnings() {
        eprintln!("[gui] 配置警告: {warning}");
    }

    let modes = ModeFlags {
        fixture: launch.fixture,
        test: launch.test,
    };
    let runtime = Arc::new(Runtime::new(modes));
    let events: Arc<dyn EventSink> = Arc::new(TauriSink::new(app.handle().clone()));

    let (core, startup_error): (Option<Arc<dyn Backend>>, Option<String>) = if launch.fixture {
        eprintln!("[gui] 夹具模式：不登录、不发真实请求（事件泵驱动界面）");
        (
            Some(Arc::new(FixtureBackend::new(data_root.clone())) as Arc<dyn Backend>),
            None,
        )
    } else {
        match driver::Driver::new(config.driver_config()) {
            Ok(driver) => (
                Some(Arc::new(DriverBackend::new(driver)) as Arc<dyn Backend>),
                None,
            ),
            Err(error) => {
                // 内核初始化失败不 panic：界面可跑，命令返回带原因的错误。
                let message = format!("内核初始化失败：{}", error.message);
                (None, Some(message))
            }
        }
    };
    if let Some(error) = &startup_error {
        eprintln!("[gui] {error}");
    }

    let state = AppState::new(
        data_root,
        core,
        startup_error,
        events,
        config,
        runtime,
        modes,
    );
    let bridge = state.bridge();
    app.manage(state);

    if launch.fixture {
        spawn_pump(bridge, 800);
    }
    Ok(())
}
