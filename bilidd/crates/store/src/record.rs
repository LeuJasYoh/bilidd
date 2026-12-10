//! record —— 持久化记录类型与纯装配函数。
//!
//! 设计意图（D1）：data 列只存**稳定身份 + 进度快照**，绝不存流 URL
//! （URL 是下载时新鲜解析的易变部分，存了必过期）。chunk_offsets 藏在
//! ProgressSnapshot 里随 data JSON 落盘，断点续传由此恢复。
//!
//! 行装配（TaskRecord::from_task）是纯函数：调用方线程算好 hash_id 与
//! JSON，写线程只做 IO —— 重活不占写线程，写顺序不被序列化拖慢。

use std::path::PathBuf;

use contract::{Error, ProgressSnapshot, Result, TaskIdentity, TaskStatus};
use serde::{Deserialize, Serialize};

use crate::hash_id::hash_id;

/// data 列的完整任务记录（serde JSON）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTask {
    /// 稳定任务身份（不含 URL）。
    pub identity: TaskIdentity,
    /// 标题（冗余到行列，列表免解析 JSON）。
    pub title: String,
    /// UP 主/作者（可空，向前兼容旧行）。
    #[serde(default)]
    pub owner: String,
    /// 进度快照（含状态与 chunk_offsets）。
    pub snapshot: ProgressSnapshot,
    /// 创建时刻（unix 秒）。
    pub created_time: i64,
    /// 完成时刻（unix 秒；未完成为 None）。
    #[serde(default)]
    pub completed_time: Option<i64>,
    /// 交付/临时文件所在目录（批量分层时为 out_dir 下的子目录；retry 据此定位续传）。
    /// 旧行无此字段→None（向前兼容）；单视频 get 仍由 -o 决定，不读它。
    #[serde(default)]
    pub delivery_dir: Option<PathBuf>,
    /// 合并交付后的最终文件路径（持久化，重启后仍可「打开文件」）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<PathBuf>,
    /// 封面静态图地址（仅作 UI 展示，非流媒体 CDN URL；字段名避开 url 遵守 D1 边界）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    /// 自定义交付主干（命名模板渲染结果，retry 时沿用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_stem: Option<String>,
    /// 发布时间（unix 秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pubdate: Option<u64>,
}

impl StoredTask {
    /// 新建排队任务（进度全零，状态 Queued）。
    pub fn new(
        task_id: impl Into<String>,
        identity: TaskIdentity,
        title: impl Into<String>,
        created_time: i64,
    ) -> Self {
        let task_id = task_id.into();
        Self {
            identity,
            title: title.into(),
            owner: String::new(),
            snapshot: ProgressSnapshot {
                task_id,
                seq: 0,
                status: TaskStatus::Queued,
                downloaded_bytes: 0,
                total_bytes: None,
                speed_bps: None,
                chunk_offsets: Default::default(),
            },
            created_time,
            completed_time: None,
            delivery_dir: None,
            output_path: None,
            cover: None,
            final_stem: None,
            pubdate: None,
        }
    }

    /// 任务 id（快照与行共用同一 id）。
    pub fn task_id(&self) -> &str {
        &self.snapshot.task_id
    }

    /// 当前状态。
    pub fn status(&self) -> TaskStatus {
        self.snapshot.status
    }

    /// 序列化为 data 列 JSON。
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|e| Error::fatal(0, format!("任务序列化失败: {e}")))
    }

    /// 从 data 列 JSON 反序列化（损坏行返回 Fatal，由调用方决定跳过或上报）。
    pub fn from_json(data: &str) -> Result<Self> {
        serde_json::from_str(data).map_err(|e| Error::fatal(0, format!("任务数据损坏: {e}")))
    }
}

/// 表行原料（列值已算好，写线程直接绑定参数）。
#[derive(Debug, Clone, PartialEq)]
pub struct TaskRecord {
    /// 任务 id（UNIQUE 列）。
    pub task_id: String,
    /// 内容查重键。
    pub hash_id: String,
    /// 标题。
    pub title: String,
    /// 时间列值：download_task 用 created_time，completed_task 用 completed_time。
    pub time: i64,
    /// data 列 JSON。
    pub data: String,
}

impl TaskRecord {
    /// 纯装配：从 StoredTask 算 hash_id + JSON + 时间列。
    pub fn from_task(task: &StoredTask, completed: bool) -> Result<Self> {
        let time = if completed {
            task.completed_time.unwrap_or(task.created_time)
        } else {
            task.created_time
        };
        Ok(Self {
            task_id: task.task_id().to_owned(),
            hash_id: hash_id(&task.identity),
            title: task.title.clone(),
            time,
            data: task.to_json()?,
        })
    }
}

/// 解析历史条目（history 表；URL 只进历史不进任务，D1 边界）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryEntry {
    /// 历史 id（UNIQUE，调用方生成，如输入链接的规范化 hash）。
    pub history_id: String,
    /// 标题。
    pub title: String,
    /// 原始输入链接。
    pub url: String,
    /// 内容类型标签（video/bangumi/…，自由文本）。
    pub kind: String,
    /// 记录时刻（unix 秒）。
    pub created_time: i64,
}

/// 测试支撑：跨模块共享的身份构造（仅 cfg(test) 编译）。
#[cfg(test)]
pub(crate) mod tests_support {
    use contract::{MediaKind, TaskIdentity};

    /// 投稿视频身份（cid 可变，其余固定）。
    pub fn identity(cid: u64) -> TaskIdentity {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::MediaKind;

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

    #[test]
    fn new_task_is_queued_and_empty() {
        let t = StoredTask::new("t1", identity(1), "标题", 1000);
        assert_eq!(t.task_id(), "t1");
        assert_eq!(t.status(), TaskStatus::Queued);
        assert_eq!(t.snapshot.downloaded_bytes, 0);
        assert!(t.snapshot.chunk_offsets.is_empty());
        assert_eq!(t.created_time, 1000);
        assert_eq!(t.completed_time, None);
    }

    /// JSON 往返无损：chunk_offsets 藏在 data 里完整恢复。
    #[test]
    fn json_roundtrip_preserves_offsets() {
        let mut t = StoredTask::new("t1", identity(1), "标题", 1000);
        t.snapshot.status = TaskStatus::Downloading;
        t.snapshot.downloaded_bytes = 4_194_304;
        t.snapshot.total_bytes = Some(10_000_000);
        t.snapshot.chunk_offsets.insert("video:0".into(), 1_048_576);
        t.snapshot.chunk_offsets.insert("audio:0".into(), 524_288);
        let json = t.to_json().unwrap();
        let back = StoredTask::from_json(&json).unwrap();
        assert_eq!(back.snapshot.chunk_offsets, t.snapshot.chunk_offsets);
        assert_eq!(back.snapshot.downloaded_bytes, t.snapshot.downloaded_bytes);
        assert_eq!(back.identity.cid, 1);
        // D1 检查：data JSON 不含任何 URL 字段。
        assert!(!json.contains("url"));
    }

    /// 旧行缺 owner/completed_time 字段仍可解析（向前兼容）。
    #[test]
    fn missing_optional_fields_tolerated() {
        let t = StoredTask::new("t1", identity(1), "标题", 1000);
        let mut v: serde_json::Value = serde_json::from_str(&t.to_json().unwrap()).unwrap();
        v.as_object_mut().unwrap().remove("owner");
        v.as_object_mut().unwrap().remove("completed_time");
        let back = StoredTask::from_json(&v.to_string()).unwrap();
        assert_eq!(back.owner, "");
        assert_eq!(back.completed_time, None);
    }

    /// delivery_dir 默认 None（单视频/旧调用方不传目录）。
    #[test]
    fn new_task_has_no_delivery_dir() {
        let t = StoredTask::new("t1", identity(1), "标题", 1000);
        assert_eq!(t.delivery_dir, None);
    }

    /// delivery_dir 是 data JSON 的一部分：往返无损（批量子目录可恢复）。
    #[test]
    fn json_roundtrip_preserves_delivery_dir() {
        let mut t = StoredTask::new("t1", identity(1), "标题", 1000);
        let dir = PathBuf::from("out").join("音乐").join("UP主");
        t.delivery_dir = Some(dir.clone());
        let json = t.to_json().unwrap();
        assert!(json.contains("delivery_dir"), "JSON 应带目录字段: {json}");
        let back = StoredTask::from_json(&json).unwrap();
        assert_eq!(back.delivery_dir, Some(dir));
    }

    /// 旧行（data JSON 还没有 delivery_dir 字段）反序列化为 None，不报错。
    #[test]
    fn old_json_without_delivery_dir_is_none() {
        let t = StoredTask::new("t1", identity(1), "标题", 1000);
        let mut v: serde_json::Value = serde_json::from_str(&t.to_json().unwrap()).unwrap();
        // 模拟本次改动前落盘的旧行。
        v.as_object_mut().unwrap().remove("delivery_dir");
        let back = StoredTask::from_json(&v.to_string()).unwrap();
        assert_eq!(back.delivery_dir, None);
        assert_eq!(back.title, "标题");
    }

    #[test]
    fn corrupted_json_is_fatal_error() {
        let e = StoredTask::from_json("{not json").unwrap_err();
        assert_eq!(e.kind, contract::ErrorKind::Fatal);
    }

    /// 行装配：hash_id 与身份一致；completed 行取 completed_time。
    #[test]
    fn record_assembly_uses_right_time_column() {
        let mut t = StoredTask::new("t1", identity(1), "标题", 1000);
        let r = TaskRecord::from_task(&t, false).unwrap();
        assert_eq!(r.time, 1000);
        assert_eq!(r.hash_id, hash_id(&t.identity));
        assert_eq!(r.task_id, "t1");
        t.completed_time = Some(2000);
        let r = TaskRecord::from_task(&t, true).unwrap();
        assert_eq!(r.time, 2000);
        // completed_time 缺失时回退 created_time（不写 0 脏值）。
        t.completed_time = None;
        assert_eq!(TaskRecord::from_task(&t, true).unwrap().time, 1000);
    }

    #[test]
    fn json_roundtrip_preserves_phase1_metadata_without_url_key() {
        let mut t = StoredTask::new("t1", identity(1), "标题", 1000);
        t.output_path = Some(PathBuf::from("D:/videos/final.mp4"));
        t.cover = Some("https://i0.hdslb.com/bfs/archive/abc.jpg".into());
        t.final_stem = Some("2026-01-01_标题".into());
        t.pubdate = Some(1_700_000_000);
        let json = t.to_json().unwrap();
        assert!(
            !json.contains("url"),
            "字段名不得包含 url（D1 边界）: {json}"
        );
        let back = StoredTask::from_json(&json).unwrap();
        assert_eq!(back.output_path, t.output_path);
        assert_eq!(back.cover, t.cover);
        assert_eq!(back.final_stem, t.final_stem);
        assert_eq!(back.pubdate, t.pubdate);
    }
}
