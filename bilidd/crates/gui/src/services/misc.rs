//! 杂项命令：open_path（tauri-plugin-opener）/ pick_dir（tauri-plugin-dialog）。
//!
//! Rust 侧直接调插件 API（不经过前端 JS 插件命令），capabilities 里的
//! opener:default / dialog:default 是给前端 JS 插件调用预留的（G4 可能用）。

use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::dto::{OpenPathRequest, PickDirRequest, PickDirView};
use crate::error::{CmdResult, CommandError};

/// 打开文件/目录；reveal=true 时在文件管理器中定位。
pub fn open_path(app: &AppHandle, request: OpenPathRequest) -> CmdResult<()> {
    let path = request.path.trim();
    if path.is_empty() {
        return Err(CommandError::fatal("路径不能为空"));
    }
    let result = if request.reveal {
        app.opener().reveal_item_in_dir(path)
    } else {
        app.opener().open_path(path.to_owned(), None::<String>)
    };
    result.map_err(|error| CommandError::fatal(format!("打开路径失败（{path}）: {error}")))
}

/// 选择下载目录（原生对话框；取消返回 None）。
pub async fn pick_dir(app: AppHandle, request: Option<PickDirRequest>) -> CmdResult<PickDirView> {
    let request = request.unwrap_or_default();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut builder = app.dialog().file();
    builder = builder.set_title(
        request
            .title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "选择下载目录".to_owned()),
    );
    if let Some(dir) = request.initial_dir.filter(|dir| !dir.trim().is_empty()) {
        builder = builder.set_directory(dir);
    }
    builder.pick_folder(move |folder| {
        let path = folder.and_then(|folder| folder.into_path().ok());
        let _ = tx.send(path);
    });
    let path = rx
        .await
        .map_err(|_| CommandError::fatal("目录选择对话框已关闭"))?;
    Ok(PickDirView {
        path: path.map(|path| path.display().to_string()),
    })
}
