//! 机器可读输出（--json）的 JSON 形状（纯函数，可单测）。
//!
//! 这里是**脚本契约**，改字段名视为破坏性变更（tests 钉住形状）：
//!
//! - `list`：任务对象数组
//!   `[{"task_id","title","owner","status","percent","downloaded_bytes","total_bytes","created_time","completed_time"}]`
//! - `get` 单条成功：`{"url","title","task_id","path","status":"ok"}`
//! - `get` 单条失败：`{"url","status":"failed","error":{"kind","code","message"}}`
//! - `get` 单条暂停：`{"url","title","task_id","status":"paused","message"}`
//! - 多链接时上述对象组成数组（失败项隔离，不影响其它项）。
//!
//! 全部输出走 stdout；进度/警告走 stderr，保证 `bilidd --json ... | jq` 干净。

use std::path::Path;

use contract::{Error, ErrorKind, TaskStatus};
use driver::StoredTask;
use serde_json::{json, Value};

/// 任务状态机名（JSON 用；界面中文标签在 ui::status_label）。
pub fn status_name(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Queued => "queued",
        TaskStatus::Parsing => "parsing",
        TaskStatus::Downloading => "downloading",
        TaskStatus::Paused => "paused",
        TaskStatus::Merging => "merging",
        TaskStatus::Completed => "completed",
        TaskStatus::Failed => "failed",
    }
}

/// 错误分类名（对应 contract::ErrorKind）。
pub fn error_kind_name(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::RetryBlock => "retry_block",
        ErrorKind::ReResolve => "re_resolve",
        ErrorKind::Fatal => "fatal",
    }
}

/// 百分比（0-100，保留一位小数；总大小未知时 0）。
pub fn percent(downloaded: u64, total: Option<u64>) -> f64 {
    match total.filter(|total| *total > 0) {
        Some(total) => (downloaded as f64 / total as f64 * 1000.0).round() / 10.0,
        None => 0.0,
    }
}

/// 单个任务 -> JSON 对象。
pub fn task_json(task: &StoredTask) -> Value {
    json!({
        "task_id": task.task_id(),
        "title": task.title,
        "owner": task.owner,
        "status": status_name(task.status()),
        "percent": percent(task.snapshot.downloaded_bytes, task.snapshot.total_bytes),
        "downloaded_bytes": task.snapshot.downloaded_bytes,
        "total_bytes": task.snapshot.total_bytes,
        "created_time": task.created_time,
        "completed_time": task.completed_time,
    })
}

/// 任务列表 -> JSON 数组。
pub fn task_list_json(tasks: &[StoredTask]) -> Value {
    Value::Array(tasks.iter().map(task_json).collect())
}

/// get 单条成功结果。
pub fn success_json(url: &str, title: &str, task_id: &str, path: &Path) -> Value {
    json!({
        "url": url,
        "title": title,
        "task_id": task_id,
        "path": path.display().to_string(),
        "status": "ok",
    })
}

/// get 单条失败结果（失败隔离时每项一条）。
pub fn failure_json(url: &str, error: &Error) -> Value {
    json!({
        "url": url,
        "status": "failed",
        "error": error_body(error),
    })
}

/// 错误对象（单链接失败时直接输出它）。
pub fn error_json(error: &Error) -> Value {
    json!({ "error": error_body(error) })
}

/// 暂停结果：暂停不是失败（退出码 0），明确给出任务 id 与续传提示。
pub fn paused_json(url: &str, title: &str, task_id: &str) -> Value {
    json!({
        "url": url,
        "title": title,
        "task_id": task_id,
        "status": "paused",
        "message": "进度已保存，重跑同命令可续传",
    })
}

/// 错误体：{kind, code, message}。
fn error_body(error: &Error) -> Value {
    json!({
        "kind": error_kind_name(error.kind),
        "code": error.code,
        "message": error.message,
    })
}

/// 打印 JSON 到 stdout（紧凑单行，管道友好）。
pub fn print_json(value: &Value) {
    println!("{value}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::{MediaKind, ProgressSnapshot, TaskIdentity};

    fn identity(cid: u64) -> TaskIdentity {
        TaskIdentity {
            kind: MediaKind::Video,
            bvid: Some("BV1xx411c7mD".into()),
            aid: Some(170001),
            cid,
            ep_id: None,
            season_id: None,
            qn: 80,
            codecid: 7,
            audio_id: 30280,
        }
    }

    fn task(status: TaskStatus, downloaded: u64, total: Option<u64>) -> StoredTask {
        let mut task = StoredTask::new("t1", identity(11), "示例标题", 1000);
        task.owner = "UP主".into();
        task.snapshot = ProgressSnapshot {
            task_id: "t1".into(),
            seq: 3,
            status,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: Some(1024.0),
            chunk_offsets: Default::default(),
        };
        task
    }

    #[test]
    fn status_names_are_machine_readable() {
        assert_eq!(status_name(TaskStatus::Queued), "queued");
        assert_eq!(status_name(TaskStatus::Downloading), "downloading");
        assert_eq!(status_name(TaskStatus::Paused), "paused");
        assert_eq!(status_name(TaskStatus::Completed), "completed");
        assert_eq!(status_name(TaskStatus::Failed), "failed");
    }

    #[test]
    fn error_kind_names_are_stable() {
        assert_eq!(error_kind_name(ErrorKind::RetryBlock), "retry_block");
        assert_eq!(error_kind_name(ErrorKind::ReResolve), "re_resolve");
        assert_eq!(error_kind_name(ErrorKind::Fatal), "fatal");
    }

    #[test]
    fn percent_rounds_to_one_decimal() {
        assert_eq!(percent(0, None), 0.0);
        assert_eq!(percent(5, None), 0.0);
        assert_eq!(percent(1, Some(3)), 33.3);
        assert_eq!(percent(1, Some(0)), 0.0);
        assert_eq!(percent(10, Some(10)), 100.0);
    }

    #[test]
    fn task_json_shape_is_pinned() {
        let value = task_json(&task(TaskStatus::Downloading, 25, Some(100)));
        let object = value.as_object().expect("必须是对象");
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            vec![
                "completed_time",
                "created_time",
                "downloaded_bytes",
                "owner",
                "percent",
                "status",
                "task_id",
                "title",
                "total_bytes",
            ],
            "字段集合是脚本契约"
        );
        assert_eq!(value["task_id"], json!("t1"));
        assert_eq!(value["title"], json!("示例标题"));
        assert_eq!(value["owner"], json!("UP主"));
        assert_eq!(value["status"], json!("downloading"));
        assert_eq!(value["percent"], json!(25.0));
        assert_eq!(value["downloaded_bytes"], json!(25));
        assert_eq!(value["total_bytes"], json!(100));
        assert_eq!(value["created_time"], json!(1000));
        assert_eq!(value["completed_time"], Value::Null);
    }

    #[test]
    fn task_list_json_is_array_of_tasks() {
        let value = task_list_json(&[
            task(TaskStatus::Downloading, 1, Some(2)),
            task(TaskStatus::Completed, 2, Some(2)),
        ]);
        let array = value.as_array().expect("必须是数组");
        assert_eq!(array.len(), 2);
        assert_eq!(array[0]["status"], json!("downloading"));
        assert_eq!(array[1]["status"], json!("completed"));
    }

    #[test]
    fn success_shape_has_path_and_title() {
        let value = success_json("BV1xx", "标题", "task-1", Path::new("D:/out/标题.mp4"));
        assert_eq!(value["status"], json!("ok"));
        assert_eq!(value["url"], json!("BV1xx"));
        assert_eq!(value["title"], json!("标题"));
        assert_eq!(value["task_id"], json!("task-1"));
        assert_eq!(value["path"], json!("D:/out/标题.mp4"));
    }

    #[test]
    fn failure_shape_matches_error_contract() {
        let error = Error::re_resolve(-101, "登录态失效");
        let value = failure_json("BV1xx", &error);
        assert_eq!(value["url"], json!("BV1xx"));
        assert_eq!(value["status"], json!("failed"));
        assert_eq!(value["error"]["kind"], json!("re_resolve"));
        assert_eq!(value["error"]["code"], json!(-101));
        assert_eq!(value["error"]["message"], json!("登录态失效"));

        // 单链接失败时直接输出 {error:{...}}。
        let single = error_json(&error);
        assert_eq!(single["error"]["kind"], json!("re_resolve"));
        assert_eq!(single["error"]["code"], json!(-101));
        assert_eq!(single["error"]["message"], json!("登录态失效"));
    }

    #[test]
    fn paused_shape_is_not_a_failure() {
        let value = paused_json("BV1xx", "标题", "task-1");
        assert_eq!(value["status"], json!("paused"));
        assert_eq!(value["task_id"], json!("task-1"));
        assert!(value["message"].as_str().unwrap().contains("续传"));
    }
}
