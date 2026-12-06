//! 命令业务逻辑（与 Tauri 解耦，便于离线单测）。
//!
//! commands.rs 里的 tauri 命令只做「解包参数 → 调 services → 返回」，本模块全部函数
//! 只依赖 &AppState（内含 Backend 接缝 + 事件桥 + 运行时上下文），因此测试可以注入
//! 脚本桩后端与录制事件出口（R10）。

pub mod config;
pub mod control;
pub mod download;
pub mod login;
pub mod misc;
pub mod naming;
pub mod resolve;
pub mod tasks;
