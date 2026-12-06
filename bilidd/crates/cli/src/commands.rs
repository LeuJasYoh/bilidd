//! 子命令实现：只调用 driver 门面（CLI 薄壳不直接摸 net/resolver/store）。
//!
//! - login：二维码在终端渲染，2 秒轮询直到成功（过期自动重生成）；
//! - cookie：粘贴登录（nav 校验通过才落盘）；
//! - get：解析 -> 摘要 -> 下载/合并（indicatif 两阶段进度）-> 打印产物路径；
//! - list：任务列表（进行中 + 已完成）。
//!
//! 全局选项（数据目录/代理/限速）经 [`GlobalOptions::driver_config`] 落到 driver 配置，
//! 本模块不直接构造 net/engine 类型。

use std::path::Path;
use std::time::{Duration, Instant};

use contract::{Result, StreamPreference};
use driver::{Driver, QrPollOutcome, RefreshOutcome, Stage};

use crate::args::{preference, AudioChoice, CodecChoice, GlobalOptions};
use crate::ui;

/// 登录/列表等不涉及选流的命令用默认选流偏好。
fn default_preference() -> StreamPreference {
    StreamPreference::default()
}

/// 打印显式指定的网络设置（未指定时不打印，保持输出简洁）。
fn print_network_settings(global: &GlobalOptions) {
    if let Some(proxy) = &global.proxy {
        println!("代理: {}", proxy.describe());
    }
    if let Some(rate) = global.limit_rate {
        if rate >= 1024.0 {
            println!("限速: {}/s", ui::human_bytes(rate.round() as u64));
        } else if rate > 0.0 {
            // 低于 1 KiB/s 时保留小数（human_bytes 会把 1.5 显示成 2 B）。
            println!("限速: {rate:.1} B/s");
        } else {
            println!("限速: 不限");
        }
    }
}

/// 扫码登录。
pub async fn login(global: &GlobalOptions) -> Result<()> {
    let driver = Driver::new(global.driver_config(default_preference()))?;
    println!("bilidd 扫码登录");
    println!("数据目录: {}", driver.config().data_dir().display());
    println!("凭证后端: {:?}", driver.credential_backend());
    print_network_settings(global);
    if let Ok(Some(state)) = driver.login_status().await {
        if state.is_login() {
            println!(
                "当前已登录：{}（mid {:?}）；继续扫码会覆盖现有凭证。",
                state.nav.uname, state.nav.mid
            );
        }
    }

    loop {
        let flow = driver.login_qr().await?;
        ui::print_qr(flow.qrcode_url())?;
        println!(
            "请用B站手机 App 扫描上方二维码（{} 秒内有效）",
            driver::QR_TTL_SECONDS
        );
        let deadline = Instant::now() + Duration::from_secs(driver::QR_TTL_SECONDS);
        let mut confirmed = false;
        loop {
            if Instant::now() >= deadline {
                println!("二维码已过期，重新生成…");
                break;
            }
            tokio::time::sleep(Duration::from_millis(driver::QR_POLL_INTERVAL_MS)).await;
            match driver.login_poll_now(&flow).await? {
                QrPollOutcome::WaitingForScan => {}
                QrPollOutcome::WaitingForConfirmation => {
                    if !confirmed {
                        println!("已扫码，请在手机上确认登录…");
                        confirmed = true;
                    }
                }
                QrPollOutcome::Expired => {
                    println!("二维码已过期，重新生成…");
                    break;
                }
                QrPollOutcome::Success { .. } => {
                    let uname = driver
                        .login_status()
                        .await
                        .ok()
                        .flatten()
                        .map(|state| state.nav.uname)
                        .unwrap_or_default();
                    if uname.is_empty() {
                        println!("登录成功，凭证已加密保存。");
                    } else {
                        println!("登录成功：{uname}，凭证已加密保存。");
                    }
                    driver.shutdown()?;
                    return Ok(());
                }
            }
        }
    }
}

/// 粘贴 Cookie 登录。
pub async fn cookie(global: &GlobalOptions, raw: &str) -> Result<()> {
    let driver = Driver::new(global.driver_config(default_preference()))?;
    let state = driver.login_cookie(raw).await?;
    println!("登录成功：{}（mid {:?}）", state.nav.uname, state.nav.mid);
    println!("凭证后端: {:?}", driver.credential_backend());
    driver.shutdown()?;
    Ok(())
}

/// 解析并下载。
pub async fn get(
    global: &GlobalOptions,
    url: &str,
    output: Option<&Path>,
    qn: Option<u32>,
    codec: CodecChoice,
    audio: AudioChoice,
) -> Result<()> {
    let config = global.driver_config(preference(qn, codec, audio));
    let driver = Driver::new(config)?;
    print_network_settings(global);

    let spinner = ui::spinner("正在解析链接…");
    let media = driver.resolve(url).await;
    spinner.finish_and_clear();
    let media = media?;
    ui::print_summary(&media);

    let printer = ui::ProgressPrinter::new(&media.title);
    let callback = printer.callback();
    let result = driver.download(&media, output, Some(callback)).await;
    let path = match result {
        Ok(path) => {
            printer.finish_success();
            path
        }
        Err(error) => {
            printer.finish_failure();
            for warning in driver.take_store_errors() {
                eprintln!("警告（任务库写入）: {warning}");
            }
            driver.shutdown()?;
            return Err(error);
        }
    };
    println!("已保存: {}", path.display());
    for warning in driver.take_store_errors() {
        eprintln!("警告（任务库写入）: {warning}");
    }
    driver.shutdown()?;
    Ok(())
}

/// 导入凭证包 JSON（探测工具/其它客户端迁移用）。
pub async fn import(global: &GlobalOptions, path: &Path) -> Result<()> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        contract::Error::fatal(0, format!("读取凭证文件失败 {}: {e}", path.display()))
    })?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| contract::Error::fatal(0, format!("凭证 JSON 解析失败: {e}")))?;
    let cookies_obj = value
        .get("cookies")
        .and_then(|c| c.as_object())
        .ok_or_else(|| contract::Error::fatal(0, "凭证缺少 cookies 对象"))?;
    let mut cookies: Vec<(String, String)> = Vec::new();
    for (name, val) in cookies_obj {
        if let Some(val) = val.as_str() {
            cookies.push((name.clone(), val.to_string()));
        }
    }
    let refresh_token = value
        .get("refresh_token")
        .and_then(|t| t.as_str())
        .map(|s| s.to_string());
    let driver = Driver::new(global.driver_config(default_preference()))?;
    driver.import_credentials(&cookies, refresh_token)?;
    println!(
        "已导入 {} 个 cookie（refresh_token: {}）",
        cookies.len(),
        if value
            .get("refresh_token")
            .and_then(|t| t.as_str())
            .is_some_and(|s| !s.is_empty())
        {
            "有"
        } else {
            "无"
        }
    );
    driver.shutdown()?;
    Ok(())
}

/// 强制刷新 cookie 四步 + nav 心跳（维护/诊断用；下载认证失败时 driver 会自动刷新一次）。
pub async fn refresh(global: &GlobalOptions) -> Result<()> {
    let driver = Driver::new(global.driver_config(default_preference()))?;
    println!("数据目录: {}", driver.config().data_dir().display());
    print_network_settings(global);
    match driver.refresh().await? {
        RefreshOutcome::Refreshed { .. } => {
            println!("刷新成功：新凭证已原子落盘（旧 token 已进回滚槽）")
        }
        RefreshOutcome::NotNeeded => println!("服务端判定无需刷新"),
        RefreshOutcome::NeedRelogin { reason } => {
            eprintln!("需要重新登录: {reason}");
            driver.shutdown()?;
            return Err(contract::Error::re_resolve(0, reason));
        }
    }
    let nav = driver.check_health().await?;
    println!(
        "心跳: isLogin={} uname={} mid={:?}",
        nav.is_login, nav.uname, nav.mid
    );
    driver.shutdown()?;
    Ok(())
}

/// 任务列表。
pub async fn list(
    global: &GlobalOptions,
    completed_only: bool,
    limit: Option<usize>,
) -> Result<()> {
    let driver = Driver::new(global.driver_config(default_preference()))?;
    let limit = Some(limit.unwrap_or(50));
    if completed_only {
        ui::print_tasks("已完成任务", &driver.list_tasks(true, limit)?);
    } else {
        ui::print_tasks("进行中任务", &driver.list_tasks(false, limit)?);
        ui::print_tasks("已完成任务", &driver.list_tasks(true, limit)?);
    }
    for warning in driver.take_store_errors() {
        eprintln!("警告（任务库写入）: {warning}");
    }
    driver.shutdown()?;
    Ok(())
}

/// Stage 是否属于终态（供日志/诊断；当前 CLI 渲染不依赖）。
#[allow(dead_code)]
pub fn is_terminal_stage(stage: Stage) -> bool {
    matches!(
        stage,
        Stage::Completed | Stage::Failed | Stage::Cancelled | Stage::Paused
    )
}
