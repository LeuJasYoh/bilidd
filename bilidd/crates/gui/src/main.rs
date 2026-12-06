//! bilidd GUI 可执行入口（薄壳；逻辑在 gui_lib）。
// Windows 发布构建不弹控制台；调试构建保留便于看日志。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    gui_lib::run()
}
