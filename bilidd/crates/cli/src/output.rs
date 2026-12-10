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
//! - `list-resolve`：`{"title","total","items":[{kind,bvid,aid,ep_id,season_id,title,
//!   owner,duration,pubdate,unsupported_reason}],"warnings"}`
//! - `get` 列表批量：`{"input","kind":"list","list":{title,total},"status",
//!   "succeeded","failed","skipped","unsupported","paused","cancelled",
//!   "items":[{index,title,bvid,aid,ep_id,input,task_id,status,path?,error?,reason?}],
//!   "warnings"}`；与单视频结果混用时按输入顺序组成数组。
//! - `tasks clean`：`{"deleted","completed","failed","paused","other"}`。
//! - `tasks list` 与 `list` 同契约（任务对象数组）；`tasks retry` 与单视频 get 同契约。
//!
//! 全部输出走 stdout；进度/警告走 stderr，保证 `bilidd --json ... | jq` 干净。

use std::path::Path;

use contract::{Error, ErrorKind, TaskStatus};
use driver::{
    BatchItemReport, BatchOutcome, BatchReport, BatchStatus, ListItem, ListItemKind, MediaList,
    StoredTask,
};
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

// ---------- 列表 / 批量 / 任务清理（M3-3） ----------

/// 列表条目类型名（JSON 契约：video / bangumi / unsupported）。
pub fn list_item_kind_name(kind: ListItemKind) -> &'static str {
    match kind {
        ListItemKind::Video => "video",
        ListItemKind::Bangumi => "bangumi",
        ListItemKind::Unsupported => "unsupported",
    }
}

/// 单个列表条目 -> JSON（items 元素形状）。
pub fn list_item_json(item: &ListItem) -> Value {
    json!({
        "kind": list_item_kind_name(item.kind),
        "bvid": item.bvid,
        "aid": item.aid,
        "ep_id": item.ep_id,
        "season_id": item.season_id,
        "title": item.title,
        "owner": item.owner,
        "duration": item.duration,
        "pubdate": item.pubdate,
        "unsupported_reason": item.unsupported_reason,
    })
}

/// 列表解析结果 -> JSON（list-resolve 契约）：{title,total,items,warnings}。
pub fn media_list_json(list: &MediaList) -> Value {
    json!({
        "title": list.title,
        "total": list.total,
        "items": list.items.iter().map(list_item_json).collect::<Vec<_>>(),
        "warnings": list.warnings,
    })
}

/// 批量整体状态名（JSON 契约）。
pub fn batch_status_name(status: BatchStatus) -> &'static str {
    match status {
        BatchStatus::Completed => "completed",
        BatchStatus::PartiallyFailed => "partially_failed",
        BatchStatus::Paused => "paused",
        BatchStatus::Cancelled => "cancelled",
    }
}

/// 单项终态名（JSON 契约）。
pub fn batch_outcome_name(outcome: &BatchOutcome) -> &'static str {
    match outcome {
        BatchOutcome::Completed { .. } => "completed",
        BatchOutcome::Failed { .. } => "failed",
        BatchOutcome::Skipped { .. } => "skipped",
        BatchOutcome::Unsupported { .. } => "unsupported",
        BatchOutcome::Paused => "paused",
        BatchOutcome::Cancelled => "cancelled",
    }
}

/// 批量单项 -> JSON（path/error/reason 按终态出现）。
pub fn batch_item_json(item: &BatchItemReport) -> Value {
    let mut value = json!({
        "index": item.item.index,
        "title": item.item.title,
        "bvid": item.item.bvid,
        "aid": item.item.aid,
        "ep_id": item.item.ep_id,
        "input": item.item.input,
        "task_id": item.task_id,
        "status": batch_outcome_name(&item.outcome),
    });
    let object = value.as_object_mut().expect("json! 产出的是对象");
    match &item.outcome {
        BatchOutcome::Completed { path } => {
            object.insert("path".into(), json!(path.display().to_string()));
        }
        BatchOutcome::Failed { error } => {
            object.insert("error".into(), error_body(error));
        }
        BatchOutcome::Skipped { reason } | BatchOutcome::Unsupported { reason } => {
            object.insert("reason".into(), json!(reason));
        }
        BatchOutcome::Paused | BatchOutcome::Cancelled => {}
    }
    value
}

/// 批量报告 -> JSON（get 列表路径的新契约；单视频 get 形状不变）。
pub fn batch_report_json(input: &str, list: &MediaList, report: &BatchReport) -> Value {
    json!({
        "input": input,
        "kind": "list",
        "list": {
            "title": list.title,
            "total": list.total,
        },
        "status": batch_status_name(report.status),
        "succeeded": report.succeeded,
        "failed": report.failed,
        "skipped": report.skipped,
        "unsupported": report.unsupported,
        "paused": report.paused,
        "cancelled": report.cancelled,
        "items": report.items.iter().map(batch_item_json).collect::<Vec<_>>(),
        "warnings": report.warnings,
    })
}

/// tasks clean 结果 -> JSON。
pub fn tasks_clean_json(
    deleted: usize,
    completed: usize,
    failed: usize,
    paused: usize,
    other: usize,
) -> Value {
    json!({
        "deleted": deleted,
        "completed": completed,
        "failed": failed,
        "paused": paused,
        "other": other,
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
    use std::path::PathBuf;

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

    // ---------- 列表 / 批量 / 清理（M3-3） ----------

    use driver::{BatchItemRef, ListItemKind};

    fn list_item(
        kind: ListItemKind,
        bvid: Option<&str>,
        aid: Option<u64>,
        ep_id: Option<u64>,
        title: &str,
    ) -> ListItem {
        ListItem {
            kind,
            bvid: bvid.map(str::to_owned),
            aid,
            ep_id,
            season_id: None,
            page: None,
            title: title.to_owned(),
            owner: "UP主".into(),
            duration: Some(65),
            pubdate: Some(1_700_000_000),
            unsupported_reason: None,
        }
    }

    fn sample_list() -> MediaList {
        MediaList {
            title: Some("收藏夹A".into()),
            total: Some(3),
            items: vec![
                list_item(
                    ListItemKind::Video,
                    Some("BV1xx411c7mD"),
                    Some(1),
                    None,
                    "视频",
                ),
                list_item(ListItemKind::Bangumi, None, None, Some(111), "番剧"),
                ListItem {
                    unsupported_reason: Some("收藏夹里的番剧条目缺 ep 信息".into()),
                    ..list_item(ListItemKind::Unsupported, None, None, None, "不支持项")
                },
            ],
            warnings: vec!["第 2 页拉取失败，已保留前一页".into()],
        }
    }

    fn report_item(
        index: usize,
        title: &str,
        task_id: Option<&str>,
        outcome: BatchOutcome,
    ) -> BatchItemReport {
        BatchItemReport {
            item: BatchItemRef {
                index,
                title: title.to_owned(),
                bvid: Some(format!("BV{}", index + 1)),
                aid: None,
                ep_id: None,
                input: Some(format!("BV{}", index + 1)),
            },
            task_id: task_id.map(str::to_owned),
            outcome,
        }
    }

    fn sample_report() -> BatchReport {
        BatchReport {
            status: BatchStatus::PartiallyFailed,
            items: vec![
                report_item(
                    0,
                    "完成项",
                    Some("t1"),
                    BatchOutcome::Completed {
                        path: PathBuf::from("D:/out/完成项.mp4"),
                    },
                ),
                report_item(
                    1,
                    "失败项",
                    Some("t2"),
                    BatchOutcome::Failed {
                        error: Error::retry_block(500, "服务器错误"),
                    },
                ),
                report_item(
                    2,
                    "跳过项",
                    None,
                    BatchOutcome::Skipped {
                        reason: "已完成，跳过".into(),
                    },
                ),
                report_item(
                    3,
                    "不支持项",
                    None,
                    BatchOutcome::Unsupported {
                        reason: "缺身份字段".into(),
                    },
                ),
                report_item(4, "暂停项", None, BatchOutcome::Paused),
                report_item(5, "取消项", None, BatchOutcome::Cancelled),
            ],
            warnings: vec!["并发已夹到 3".into()],
            succeeded: 1,
            failed: 1,
            skipped: 1,
            unsupported: 1,
            paused: 1,
            cancelled: 1,
        }
    }

    #[test]
    fn list_item_kind_names_are_stable() {
        assert_eq!(list_item_kind_name(ListItemKind::Video), "video");
        assert_eq!(list_item_kind_name(ListItemKind::Bangumi), "bangumi");
        assert_eq!(
            list_item_kind_name(ListItemKind::Unsupported),
            "unsupported"
        );
    }

    #[test]
    fn media_list_json_shape_is_pinned() {
        let value = media_list_json(&sample_list());
        let object = value.as_object().expect("必须是对象");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["items", "title", "total", "warnings"]);
        assert_eq!(value["title"], json!("收藏夹A"));
        assert_eq!(value["total"], json!(3));
        let items = value["items"].as_array().expect("items 必须是数组");
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["kind"], json!("video"));
        assert_eq!(items[0]["bvid"], json!("BV1xx411c7mD"));
        assert_eq!(items[0]["owner"], json!("UP主"));
        assert_eq!(items[0]["duration"], json!(65));
        assert_eq!(items[1]["kind"], json!("bangumi"));
        assert_eq!(items[1]["ep_id"], json!(111));
        assert_eq!(items[2]["kind"], json!("unsupported"));
        assert_eq!(
            items[2]["unsupported_reason"],
            json!("收藏夹里的番剧条目缺 ep 信息")
        );
        assert_eq!(value["warnings"].as_array().unwrap().len(), 1);
        // 空列表也是合法契约。
        let empty = MediaList::default();
        let value = media_list_json(&empty);
        assert_eq!(value["title"], Value::Null);
        assert_eq!(value["items"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn batch_status_and_outcome_names_are_stable() {
        assert_eq!(batch_status_name(BatchStatus::Completed), "completed");
        assert_eq!(
            batch_status_name(BatchStatus::PartiallyFailed),
            "partially_failed"
        );
        assert_eq!(batch_status_name(BatchStatus::Paused), "paused");
        assert_eq!(batch_status_name(BatchStatus::Cancelled), "cancelled");
        assert_eq!(
            batch_outcome_name(&BatchOutcome::Completed {
                path: PathBuf::from("x")
            }),
            "completed"
        );
        assert_eq!(
            batch_outcome_name(&BatchOutcome::Failed {
                error: Error::fatal(1, "x")
            }),
            "failed"
        );
        assert_eq!(
            batch_outcome_name(&BatchOutcome::Skipped { reason: "r".into() }),
            "skipped"
        );
        assert_eq!(
            batch_outcome_name(&BatchOutcome::Unsupported { reason: "r".into() }),
            "unsupported"
        );
        assert_eq!(batch_outcome_name(&BatchOutcome::Paused), "paused");
        assert_eq!(batch_outcome_name(&BatchOutcome::Cancelled), "cancelled");
    }

    #[test]
    fn batch_report_json_shape_covers_every_outcome() {
        let value = batch_report_json("fav123", &sample_list(), &sample_report());
        assert_eq!(value["input"], json!("fav123"));
        assert_eq!(value["kind"], json!("list"));
        assert_eq!(value["list"]["title"], json!("收藏夹A"));
        assert_eq!(value["list"]["total"], json!(3));
        assert_eq!(value["status"], json!("partially_failed"));
        assert_eq!(value["succeeded"], json!(1));
        assert_eq!(value["failed"], json!(1));
        assert_eq!(value["skipped"], json!(1));
        assert_eq!(value["unsupported"], json!(1));
        assert_eq!(value["paused"], json!(1));
        assert_eq!(value["cancelled"], json!(1));
        assert_eq!(value["warnings"], json!(["并发已夹到 3"]));

        let items = value["items"].as_array().expect("items 必须是数组");
        assert_eq!(items.len(), 6);
        assert_eq!(items[0]["status"], json!("completed"));
        assert_eq!(items[0]["path"], json!("D:/out/完成项.mp4"));
        assert!(items[0].get("error").is_none());
        assert!(items[0].get("reason").is_none());
        assert_eq!(items[1]["status"], json!("failed"));
        assert_eq!(items[1]["error"]["kind"], json!("retry_block"));
        assert_eq!(items[1]["error"]["code"], json!(500));
        assert!(items[1].get("path").is_none());
        assert_eq!(items[2]["status"], json!("skipped"));
        assert_eq!(items[2]["reason"], json!("已完成，跳过"));
        assert_eq!(items[3]["status"], json!("unsupported"));
        assert_eq!(items[3]["reason"], json!("缺身份字段"));
        assert_eq!(items[4]["status"], json!("paused"));
        assert_eq!(items[5]["status"], json!("cancelled"));
        for item in items {
            assert!(item.get("task_id").is_some(), "task_id 字段始终存在");
        }
    }

    #[test]
    fn tasks_clean_json_shape_is_pinned() {
        let value = tasks_clean_json(7, 5, 2, 0, 0);
        assert_eq!(value["deleted"], json!(7));
        assert_eq!(value["completed"], json!(5));
        assert_eq!(value["failed"], json!(2));
        assert_eq!(value["paused"], json!(0));
        assert_eq!(value["other"], json!(0));
    }
}
