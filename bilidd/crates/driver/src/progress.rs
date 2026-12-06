//! 进度归一：engine/mux 的原始进度 -> driver::ProgressEvent。
//!
//! 两层进度两条路，语义不同不可混：
//! - 持久化快照（contract::ProgressSnapshot，engine 上报）：seq 由 engine 保证单调，
//!   经 store 的 latest-wins 落库，是断点续传的权威数据；
//! - 界面事件（ProgressEvent，driver 归一）：seq 是 driver 自己的 UI 事件序号，
//!   把下载/合并/重解析/终态压成一条单调流，CLI/GUI 只消费这一条。
//!
//! 库层不碰终端：事件回调是调用方注入的 ProgressCallback，driver 内部不打印。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use contract::{ProgressSink, ProgressSnapshot, TaskStatus};
use store::TaskStore;

/// 界面进度回调（库层只回调，渲染由界面层决定）。
pub type ProgressCallback = Arc<dyn Fn(&ProgressEvent) + Send + Sync>;

/// 进度阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// 下载中（含 engine 的初始/续传种子快照）。
    Download,
    /// ffmpeg 合并中。
    Merge,
    /// 重新取流（URL 过期/风控/合并输入缺失）。
    ReResolve,
    /// 全部完成（合并交付已成功）。
    Completed,
    /// 已暂停（进度保留，可 resume）。
    Paused,
    /// 已取消（终态）。
    Cancelled,
    /// 失败。
    Failed,
}

/// 归一的界面进度事件。
#[derive(Debug, Clone, PartialEq)]
pub struct ProgressEvent {
    /// 任务 id（store 快照主键）。
    pub task_id: String,
    /// driver 界面事件序号（同一任务单调递增，从 1 开始）。
    pub seq: u64,
    /// 阶段。
    pub stage: Stage,
    /// 已确认落盘字节（Merge/ReResolve 等阶段沿用最近一次下载值）。
    pub downloaded_bytes: u64,
    /// 总字节（未知为 None）。
    pub total_bytes: Option<u64>,
    /// 瞬时速度（字节/秒）。
    pub speed_bps: Option<f64>,
    /// 百分比（0-100；合并阶段为 ffmpeg 进度）。
    pub percent: f64,
    /// 人话状态文案。
    pub message: String,
}

/// 事件发射器：持有 UI 事件序号与调用方回调。
pub(crate) struct Emitter {
    task_id: String,
    seq: Arc<AtomicU64>,
    callback: Option<ProgressCallback>,
    /// 最近一次下载进度（阶段事件补全 downloaded/total 用）。
    last: Mutex<(u64, Option<u64>)>,
}

impl Emitter {
    pub(crate) fn new(task_id: impl Into<String>, callback: Option<ProgressCallback>) -> Self {
        Self {
            task_id: task_id.into(),
            seq: Arc::new(AtomicU64::new(0)),
            callback,
            last: Mutex::new((0, None)),
        }
    }

    fn emit(
        &self,
        stage: Stage,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        speed_bps: Option<f64>,
        percent: f64,
        message: impl Into<String>,
    ) {
        let Some(callback) = &self.callback else {
            return;
        };
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let event = ProgressEvent {
            task_id: self.task_id.clone(),
            seq,
            stage,
            downloaded_bytes,
            total_bytes,
            speed_bps,
            percent: percent.clamp(0.0, 100.0),
            message: message.into(),
        };
        callback(&event);
    }

    /// engine 快照 -> 下载/终态事件（合并完成事件由 driver 在交付后发）。
    pub(crate) fn on_snapshot(&self, snapshot: &ProgressSnapshot) {
        if let Ok(mut last) = self.last.lock() {
            *last = (snapshot.downloaded_bytes, snapshot.total_bytes);
        }
        let percent = snapshot
            .total_bytes
            .filter(|total| *total > 0)
            .map(|total| snapshot.downloaded_bytes as f64 / total as f64 * 100.0)
            .unwrap_or(0.0);
        // engine 的 Completed 只代表"分块下载完"，真正完成要等合并交付，
        // 因此这里压回 Download 阶段，避免界面提前显示 100%。
        let (stage, message) = match snapshot.status {
            TaskStatus::Paused => (Stage::Paused, "已暂停（进度已保存，可续传）"),
            TaskStatus::Failed => (Stage::Failed, "下载失败"),
            TaskStatus::Completed => (Stage::Download, "下载完成，准备合并"),
            TaskStatus::Merging => (Stage::Merge, "合并中"),
            TaskStatus::Queued => (Stage::Download, "排队中"),
            TaskStatus::Parsing => (Stage::Download, "解析中"),
            TaskStatus::Downloading => (Stage::Download, "下载中"),
        };
        self.emit(
            stage,
            snapshot.downloaded_bytes,
            snapshot.total_bytes,
            snapshot.speed_bps,
            percent,
            message,
        );
    }

    /// ffmpeg 合并进度（0-99）。
    pub(crate) fn merge(&self, percent: u32) {
        let (downloaded, total) = self.last.lock().map(|l| *l).unwrap_or((0, None));
        self.emit(
            Stage::Merge,
            downloaded,
            total,
            None,
            percent as f64,
            "合并中",
        );
    }

    /// 重新取流提示。
    pub(crate) fn re_resolve(&self, attempt: u32, reason: &str) {
        let (downloaded, total) = self.last.lock().map(|l| *l).unwrap_or((0, None));
        self.emit(
            Stage::ReResolve,
            downloaded,
            total,
            None,
            0.0,
            format!("媒体链接失效，正在重新解析（第 {attempt} 次）：{reason}"),
        );
    }

    /// 全部完成。
    pub(crate) fn completed(&self) {
        let (downloaded, total) = self.last.lock().map(|l| *l).unwrap_or((0, None));
        self.emit(Stage::Completed, downloaded, total, None, 100.0, "完成");
    }

    /// 失败（带人话原因；分类错误由调用方返回）。
    pub(crate) fn failed(&self, reason: &str) {
        let (downloaded, total) = self.last.lock().map(|l| *l).unwrap_or((0, None));
        let percent = total
            .filter(|total| *total > 0)
            .map(|total| downloaded as f64 / total as f64 * 100.0)
            .unwrap_or(0.0);
        self.emit(Stage::Failed, downloaded, total, None, percent, reason);
    }

    /// 取消。
    pub(crate) fn cancelled(&self) {
        let (downloaded, total) = self.last.lock().map(|l| *l).unwrap_or((0, None));
        self.emit(Stage::Cancelled, downloaded, total, None, 0.0, "已取消");
    }
}

/// engine 进度 sink：快照落库（seq 单调由 engine 保证）+ 捕获最新快照（续传种子）
/// + 归一成界面事件。
pub(crate) struct Sink {
    pub(crate) store: TaskStore,
    pub(crate) captured: Arc<Mutex<Option<ProgressSnapshot>>>,
    pub(crate) emitter: Arc<Emitter>,
}

impl ProgressSink for Sink {
    fn on_progress(&self, snapshot: &ProgressSnapshot) {
        // 先捕获再落库：ReResolve 回来后用最新快照做 seed（含 chunk_offsets）。
        if let Ok(mut guard) = self.captured.lock() {
            *guard = Some(snapshot.clone());
        }
        // 进度写失败不中断下载（store 把异步写错误放错误槽，界面层 take_errors 取）。
        let _ = self.store.update_snapshot(snapshot.clone());
        self.emitter.on_snapshot(snapshot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn snapshot(status: TaskStatus, downloaded: u64, total: Option<u64>) -> ProgressSnapshot {
        ProgressSnapshot {
            task_id: "t1".into(),
            seq: 1,
            status,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: Some(1024.0),
            chunk_offsets: BTreeMap::new(),
        }
    }

    fn collect() -> (Arc<Mutex<Vec<ProgressEvent>>>, ProgressCallback) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = log.clone();
        let callback: ProgressCallback = Arc::new(move |event: &ProgressEvent| {
            sink.lock().unwrap().push(event.clone());
        });
        (log, callback)
    }

    #[test]
    fn snapshot_maps_to_download_event_with_percent() {
        let (log, callback) = collect();
        let emitter = Emitter::new("t1", Some(callback));
        emitter.on_snapshot(&snapshot(TaskStatus::Downloading, 25, Some(100)));
        let events = log.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].stage, Stage::Download);
        assert_eq!(events[0].seq, 1);
        assert_eq!(events[0].percent, 25.0);
        assert_eq!(events[0].total_bytes, Some(100));
    }

    #[test]
    fn engine_completed_is_not_reported_as_final_completed() {
        let (log, callback) = collect();
        let emitter = Emitter::new("t1", Some(callback));
        emitter.on_snapshot(&snapshot(TaskStatus::Completed, 100, Some(100)));
        let events = log.lock().unwrap();
        assert_eq!(events[0].stage, Stage::Download);
        assert_eq!(events[0].percent, 100.0);
    }

    #[test]
    fn seq_is_monotonic_across_stages() {
        let (log, callback) = collect();
        let emitter = Emitter::new("t1", Some(callback));
        emitter.on_snapshot(&snapshot(TaskStatus::Downloading, 10, Some(100)));
        emitter.merge(50);
        emitter.re_resolve(1, "403");
        emitter.on_snapshot(&snapshot(TaskStatus::Downloading, 60, Some(100)));
        emitter.completed();
        let events = log.lock().unwrap();
        let seqs: Vec<u64> = events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
        assert_eq!(events[1].stage, Stage::Merge);
        assert_eq!(events[2].stage, Stage::ReResolve);
        assert_eq!(events.last().unwrap().stage, Stage::Completed);
        // 阶段事件沿用最近一次下载进度。
        assert_eq!(events[1].downloaded_bytes, 10);
    }

    #[test]
    fn paused_maps_to_paused_stage() {
        let (log, callback) = collect();
        let emitter = Emitter::new("t1", Some(callback));
        emitter.on_snapshot(&snapshot(TaskStatus::Paused, 10, Some(100)));
        assert_eq!(log.lock().unwrap()[0].stage, Stage::Paused);
    }

    #[test]
    fn no_callback_is_noop() {
        let emitter = Emitter::new("t1", None);
        emitter.on_snapshot(&snapshot(TaskStatus::Downloading, 1, Some(2)));
        emitter.completed();
        // 不 panic 即通过（无回调时事件被丢弃）。
    }
}
