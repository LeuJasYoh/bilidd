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
//! - fixture.rs：--fixture 离线夹具内核 + 事件泵（R10/G5；数据来自 fixtures/*.json）；
//! - test_bridge.rs：test-bridge feature 的后端测试桥（R10/G5）；
//! - isolation.rs：测试实例隔离（单实例锁/不抢焦点最底层窗口，G5a）。
//!
//! ## 测试隔离（D3/R10/G5a）
//!
//! identifier 编译期固定（com.bilidd.gui），隔离靠启动参数覆盖数据根：
//! --data-dir <path> > --data-dir=<path> > BILIDD_DATA_DIR > 默认数据根（安装目录旁 data/）。
//! --fixture 用离线夹具内核（不登录、不发真实请求）；--test 配合 test-bridge
//! feature 打开后端测试桥。业务动作仍走真实 command/状态机，bridge 只驱动状态+读取。
//!
//! G5a 测试窗口：tauri.conf.json 里窗口 create=false，由 setup 用 from_config 构建；
//! `--test` 时 WebView2 用户数据目录指到 data-root/webview2（不污染真实缓存/不抢文件）、
//! 窗口 visible(false)+focused(false) 后显示在最底层（见 isolation.rs）、禁单实例锁。

pub mod args;
pub mod backend;
pub mod commands;
pub mod config;
pub mod dto;
pub mod error;
pub mod events;
pub mod fixture;
pub mod isolation;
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
use crate::fixture::{spawn_pump, FixtureBackend, FixtureSpec};
use crate::state::{AppState, ModeFlags, Runtime};

pub use args::{
    DataRoot, LaunchOptions, DATA_DIR_ENV, DATA_DIR_FLAG, FIXTURES_DIR_ENV, FIXTURES_DIR_FLAG,
    FIXTURE_FLAG, PUMP_PAUSED_FLAG, TEST_FLAG,
};
pub use error::{CmdResult, CommandError};

/// 启动 Tauri 应用（main.rs 薄壳调用）。
pub fn run() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let data_dir_env = std::env::var(DATA_DIR_ENV).ok();
    let fixtures_dir_env = std::env::var(FIXTURES_DIR_ENV).ok();
    let launch = LaunchOptions::resolve_with_env(
        &raw_args,
        data_dir_env.as_deref(),
        fixtures_dir_env.as_deref(),
    );

    // G5a：正常启动拿单实例锁（第二实例唤醒已有窗口后退出）；--test 不拿，并行测试不互相转交。
    if !launch.test && !isolation::acquire_single_instance() {
        eprintln!("[gui] 已有 bilidd 实例在运行（单实例锁），已尝试唤醒主窗口并退出");
        isolation::focus_existing_instance();
        return;
    }

    #[cfg(not(feature = "test-bridge"))]
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // 夹具事件泵暂停时，页面加载完成后补发一次批量事件（首帧前发的会丢）。
        .on_page_load(|webview, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                announce_fixture_events(webview.app_handle());
            }
        })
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

    // 测试构建（test-bridge）：额外的测试桥命令 + 嵌入式 WebDriver 插件（G5a）。
    // 插件只在 --test 时注册：正常启动的 test 构建不监听 WebDriver 端口。
    #[cfg(feature = "test-bridge")]
    let builder = {
        let mut builder = tauri::Builder::default()
            .plugin(tauri_plugin_opener::init())
            .plugin(tauri_plugin_dialog::init())
            .on_page_load(|webview, payload| {
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                    announce_fixture_events(webview.app_handle());
                }
            })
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
                test_bridge::test_info,
                test_bridge::test_page,
                test_bridge::test_theme,
                test_bridge::test_motion,
                test_bridge::test_data,
                test_bridge::test_pref,
                test_bridge::test_inspect,
                test_bridge::test_settle,
                test_bridge::test_pump,
                test_bridge::test_announce,
            ]);
        if launch.test {
            builder = builder.plugin(tauri_plugin_wdio_webdriver::init());
            eprintln!("[gui] 测试模式：嵌入式 WebDriver 已启用（TAURI_WEBDRIVER_PORT）");
        }
        builder
    };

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

/// setup：建窗口/数据根/配置/内核/事件出口/AppState；夹具模式启动事件泵。
fn setup(app: &mut tauri::App, launch: LaunchOptions) -> Result<(), Box<dyn std::error::Error>> {
    let data_root = launch.data_root.clone();
    std::fs::create_dir_all(&data_root)?;
    eprintln!(
        "[gui] 数据根: {}（夹具模式: {}，测试模式: {}）",
        data_root.display(),
        launch.fixture,
        launch.test
    );

    // G5a：窗口由本函数构建（tauri.conf.json 的窗口 create=false）。
    create_main_window(app, &launch)?;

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

    let mut fixture_metas = Vec::new();
    let mut fixture_batch = None;
    let (core, startup_error): (Option<Arc<dyn Backend>>, Option<String>) = if launch.fixture {
        // G5a：夹具数据来自 fixtures/tasks.json + batch.json（--fixtures-dir 可覆盖），
        // 字段严格按 ui-logic 视图模型类型解码；写错直接拒绝启动（测试夹具错误必须响亮）。
        let spec: FixtureSpec = match fixture::load_fixtures(launch.fixtures_dir.as_deref()) {
            Ok(spec) => spec,
            Err(error) => {
                eprintln!("[gui] 夹具数据非法，拒绝启动：{error}");
                return Err(std::io::Error::other(error).into());
            }
        };
        eprintln!(
            "[gui] 夹具模式：{}（{} 个任务；批量 {} 项；不登录/不发真实请求）",
            spec.about,
            spec.tasks.len(),
            spec.batch.items.len()
        );
        fixture_metas = spec.task_metas();
        fixture_batch = Some(spec.batch.clone());
        (
            Some(
                Arc::new(FixtureBackend::from_fixtures(data_root.clone(), spec))
                    as Arc<dyn Backend>,
            ),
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
    // 夹具里的展示上下文（容器/列表名/失败原因/封面/交付路径）落到 Runtime（G3 缓存语义）。
    for (task_id, meta) in fixture_metas {
        state.runtime.merge_task_meta(&task_id, meta);
    }
    let bridge = state.bridge();
    app.manage(state);

    if launch.fixture {
        spawn_pump(bridge, 800, launch.pump_paused, fixture_batch);
    }
    Ok(())
}

/// 页面加载完成后补发夹具批量事件（WebView 监听器此时才就绪）。
fn announce_fixture_events(app: &tauri::AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        if state.is_fixture() {
            for batch_id in state.runtime.batch_ids() {
                crate::fixture::announce_batch(&state.bridge(), &batch_id);
            }
        }
    }
}

/// 构建主窗口：配置仍以 tauri.conf.json 为唯一源（from_config），测试模式加隔离。
fn create_main_window(
    app: &tauri::App,
    launch: &LaunchOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    let window_config = app
        .config()
        .app
        .windows
        .first()
        .cloned()
        .ok_or_else(|| std::io::Error::other("tauri.conf.json 至少需要一个窗口配置"))?;
    let mut builder = tauri::WebviewWindowBuilder::from_config(app.handle(), &window_config)
        .map_err(|error| std::io::Error::other(format!("窗口构建器初始化失败：{error}")))?;
    if launch.test {
        // WebView2 用户数据目录隔离：localStorage/缓存/Cookie 全在测试目录，不污染真实实例。
        let user_data_dir = launch.data_root.join("webview2");
        std::fs::create_dir_all(&user_data_dir)?;
        builder = builder
            .data_directory(user_data_dir)
            // 先不可见/不聚焦创建；随后 apply_test_window 以 SWP_SHOWWINDOW 显示在最底层。
            .visible(false)
            .focused(false);
    }
    let window = builder
        .build()
        .map_err(|error| std::io::Error::other(format!("创建主窗口失败：{error}")))?;
    if launch.test {
        isolation::apply_test_window(&window);
    }
    Ok(())
}
