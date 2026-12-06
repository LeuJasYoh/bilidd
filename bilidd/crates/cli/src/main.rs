//! # cli —— bilidd 命令行薄壳
//!
//! 只做三件事：解析参数（clap）、渲染进度（indicatif/二维码）、调用 driver 门面。
//! **不直接依赖 net/resolver/engine/store 的内部能力**——下载管线全在 driver 里。
//!
//! 命令：
//! - bilidd login            扫码登录（终端二维码，轮询到确认）
//! - bilidd cookie <raw>     粘贴 Cookie 登录
//! - bilidd get <url> ...    解析并下载（-o 输出目录 / --qn / --codec / --audio）
//! - bilidd list             任务列表（--completed 只看已完成，--limit N）
//!
//! 全局选项（可写在子命令前后）：
//! - bilidd --data-dir <dir>         数据目录（任务库/凭证/默认输出）
//! - bilidd --proxy <mode>           代理：none / system / http(s)://... / socks5://...
//! - bilidd --limit-rate <rate>      下载限速：500K / 2M / 1.5MiB / 0（不限）

mod args;
mod commands;
mod ui;

use clap::Parser;

use args::{Cli, Command, GlobalOptions};

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(error) = run(cli).await {
        eprintln!("错误: {error}");
        std::process::exit(1);
    }
}

/// 分发子命令（薄壳：参数 -> driver 调用）。
async fn run(cli: Cli) -> contract::Result<()> {
    let Cli {
        data_dir,
        proxy,
        limit_rate,
        command,
    } = cli;
    let global = GlobalOptions {
        data_dir,
        proxy,
        limit_rate,
    };
    match command {
        Command::Login => commands::login(&global).await,
        Command::Cookie { raw } => commands::cookie(&global, &raw).await,
        Command::Refresh => commands::refresh(&global).await,
        Command::Import { path } => commands::import(&global, &path).await,
        Command::Get {
            url,
            output,
            qn,
            codec,
            audio,
        } => commands::get(&global, &url, output.as_deref(), qn, codec, audio).await,
        Command::List { completed, limit } => commands::list(&global, completed, limit).await,
    }
}
