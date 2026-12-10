//! 暂停/取消/恢复状态机 + generation token（D8⑤）。
//!
//! 设计意图：
//! - 引擎是**可中断**的：暂停/取消置 halt 标志，令牌桶等待与退避睡眠切片
//!   检查后立刻让出，不睡死在长等待里；
//! - **generation token**：任何一次暂停/取消/失败都 bump 代数，块任务在进入
//!   await 前后校验 token——过期的任务**即使拿到了 206 响应体也必须丢弃**，
//!   绝不把旧轮次的数据写进新状态（D8⑤）；
//! - 恢复（resume）也 bump：旧 ticket 永远失效，新一轮重新捕获 ticket，语义
//!   简单可证；
//! - 状态迁移用 Mutex + tokio::sync::watch：watch 保存最新值，等待方不会
//!   因"通知早于注册"丢唤醒。
//!
//! 语义约定：暂停不是失败（`is_paused`），取消是终态（resume 不再生效）；
//! 两者都用 `contract::Error` 携带特殊 code 上抛，避免污染三分类契约。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use contract::{Error, ErrorKind, Result};
use tokio::sync::watch;

/// 暂停错误的业务码（engine 内部约定；kind=Fatal 表示不自动重试）。
pub const CODE_PAUSED: i64 = -1001;
/// 取消错误的业务码。
pub const CODE_CANCELLED: i64 = -1002;
/// 轮次过期（generation 失效但控制状态仍 Running，如失败后主动失效）。
pub const CODE_STALE: i64 = -1003;

/// 构造"已暂停"错误。
pub fn paused_error() -> Error {
    Error::new(ErrorKind::Fatal, CODE_PAUSED, "下载已暂停")
}

/// 构造"已取消"错误。
pub fn cancelled_error() -> Error {
    Error::new(ErrorKind::Fatal, CODE_CANCELLED, "下载已取消")
}

/// 构造"轮次已过期"错误。
pub fn stale_error() -> Error {
    Error::new(ErrorKind::Fatal, CODE_STALE, "下载轮次已过期")
}

/// 是否暂停错误。
pub fn is_paused(err: &Error) -> bool {
    err.code == CODE_PAUSED
}

/// 是否取消错误。
pub fn is_cancelled(err: &Error) -> bool {
    err.code == CODE_CANCELLED
}

/// 是否轮次过期错误。
pub fn is_stale(err: &Error) -> bool {
    err.code == CODE_STALE
}

/// 控制状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControlState {
    /// 运行中。
    #[default]
    Running,
    /// 暂停（进度保留，可恢复）。
    Paused,
    /// 取消（终态）。
    Cancelled,
}

/// 某个下载轮次持有的代数凭证（拷贝即可在线程间传递）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenerationToken {
    epoch: u64,
}

impl GenerationToken {
    /// 凭证代数（测试/诊断用）。
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
}

struct ControlInner {
    /// 可选父级控制（全局控制 → 单任务子控制；父级暂停/取消自动覆盖子级）。
    parent: Option<Arc<ControlInner>>,
    /// 当前代数：每次状态迁移/主动失效 +1。
    generation: AtomicU64,
    /// 令牌桶/睡眠共用的中断标志（暂停或取消置位，恢复清除）。
    halt: Arc<AtomicBool>,
    state: Mutex<ControlState>,
    /// 状态广播（watch 保存最新值，杜绝通知丢失）。
    tx: watch::Sender<ControlState>,
}

impl ControlInner {
    /// 状态迁移：仅当 old 满足条件时切换到 new，返回是否发生迁移。
    fn transition(&self, from: &[ControlState], to: ControlState) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if !from.contains(&guard) {
            return false;
        }
        *guard = to;
        // send_replace：无订阅者时也要更新 watch 的当前值（send 在无接收者时
        // 会失败且不落值）；先广播再放锁，等待方唤醒后能立即读到新状态。
        self.tx.send_replace(*guard);
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.halt
            .store(to != ControlState::Running, Ordering::SeqCst);
        true
    }

    /// 合并父级后的有效状态（Cancelled > Paused > Running）。
    fn effective_state(&self) -> ControlState {
        let own = *self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(parent) = &self.parent else {
            return own;
        };
        match (parent.effective_state(), own) {
            (ControlState::Cancelled, _) | (_, ControlState::Cancelled) => ControlState::Cancelled,
            (ControlState::Paused, _) | (_, ControlState::Paused) => ControlState::Paused,
            (ControlState::Running, ControlState::Running) => ControlState::Running,
        }
    }

    /// 合并父级后的有效代数（任一层迁移都会使子级旧 ticket 失效）。
    fn effective_generation(&self) -> u64 {
        let own = self.generation.load(Ordering::SeqCst);
        match &self.parent {
            Some(parent) => own.wrapping_add(parent.effective_generation()),
            None => own,
        }
    }
}

/// 下载控制句柄（Clone 共享同一状态）。
#[derive(Clone)]
pub struct DownloadControl {
    inner: Arc<ControlInner>,
}

impl Default for DownloadControl {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for DownloadControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadControl")
            .field("state", &self.state())
            .finish()
    }
}

impl DownloadControl {
    /// 新建（Running，代数 0）。
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(ControlState::Running);
        Self {
            inner: Arc::new(ControlInner {
                parent: None,
                generation: AtomicU64::new(0),
                halt: Arc::new(AtomicBool::new(false)),
                state: Mutex::new(ControlState::Running),
                tx,
            }),
        }
    }

    /// 派生子控制句柄（单任务独立暂停/恢复/取消，同时响应父级全局控制）。
    pub fn child(&self) -> Self {
        let (tx, _rx) = watch::channel(ControlState::Running);
        Self {
            inner: Arc::new(ControlInner {
                parent: Some(Arc::clone(&self.inner)),
                generation: AtomicU64::new(0),
                halt: Arc::new(AtomicBool::new(false)),
                state: Mutex::new(ControlState::Running),
                tx,
            }),
        }
    }

    /// 当前有效状态（含父级）。
    pub fn state(&self) -> ControlState {
        self.inner.effective_state()
    }

    /// 是否暂停中。
    pub fn is_paused(&self) -> bool {
        self.state() == ControlState::Paused
    }

    /// 是否已取消。
    pub fn is_cancelled(&self) -> bool {
        self.state() == ControlState::Cancelled
    }

    /// 当前有效代数（含父级）。
    pub fn generation(&self) -> u64 {
        self.inner.effective_generation()
    }

    /// 捕获当前轮次的凭证。
    pub fn ticket(&self) -> GenerationToken {
        GenerationToken {
            epoch: self.generation(),
        }
    }

    /// 凭证是否已过期（暂停/取消/失败 bump 后为 true）。
    pub fn is_stale(&self, token: &GenerationToken) -> bool {
        token.epoch != self.generation()
    }

    /// 主动失效当前轮次（任务级失败时调用，使在飞块任务自我丢弃）。
    /// 返回新代数。
    pub fn bump_generation(&self) -> u64 {
        self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// 暂停（Running → Paused）。返回是否发生迁移。
    pub fn pause(&self) -> bool {
        self.inner
            .transition(&[ControlState::Running], ControlState::Paused)
    }

    /// 恢复（Paused → Running）。取消后不可恢复。
    pub fn resume(&self) -> bool {
        self.inner
            .transition(&[ControlState::Paused], ControlState::Running)
    }

    /// 取消（终态）。
    pub fn cancel(&self) -> bool {
        self.inner.transition(
            &[ControlState::Running, ControlState::Paused],
            ControlState::Cancelled,
        )
    }

    /// 中断标志（令牌桶/睡眠挂接用）。
    pub fn halt_flag(&self) -> Arc<AtomicBool> {
        self.inner.halt.clone()
    }

    /// 同步检查：Running → Ok，Paused/Cancelled → 对应错误。
    pub fn check(&self) -> Result<()> {
        match self.state() {
            ControlState::Running => Ok(()),
            ControlState::Paused => Err(paused_error()),
            ControlState::Cancelled => Err(cancelled_error()),
        }
    }

    /// 等待进入 Running（暂停时挂起，取消时立刻返回错误；同时监听父级与本级）。
    pub async fn wait_until_running(&self) -> Result<()> {
        let mut own_rx = self.inner.tx.subscribe();
        let mut parent_rx = self.inner.parent.as_ref().map(|p| p.tx.subscribe());
        loop {
            let _ = own_rx.borrow_and_update();
            if let Some(ref mut prx) = parent_rx {
                let _ = prx.borrow_and_update();
            }
            match self.state() {
                ControlState::Running => return Ok(()),
                ControlState::Cancelled => return Err(cancelled_error()),
                ControlState::Paused => {
                    let changed = match parent_rx.as_mut() {
                        Some(prx) => {
                            tokio::select! {
                                res = own_rx.changed() => res.is_ok(),
                                res = prx.changed() => res.is_ok(),
                            }
                        }
                        None => own_rx.changed().await.is_ok(),
                    };
                    if !changed {
                        return Err(cancelled_error());
                    }
                }
            }
        }
    }

    /// 可中断睡眠：暂停/取消/恢复时立刻返回，由调用方重新 `check`。
    pub async fn sleep_interruptible(&self, dur: Duration) -> Result<()> {
        if dur.is_zero() {
            return self.check();
        }
        let mut own_rx = self.inner.tx.subscribe();
        match self.inner.parent.as_ref().map(|p| p.tx.subscribe()) {
            Some(mut prx) => {
                tokio::select! {
                    _ = tokio::time::sleep(dur) => self.check(),
                    _ = own_rx.changed() => self.check(),
                    _ = prx.changed() => self.check(),
                }
            }
            None => {
                tokio::select! {
                    _ = tokio::time::sleep(dur) => self.check(),
                    _ = own_rx.changed() => self.check(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------- 状态迁移 ----------

    #[test]
    fn pause_resume_cancel_transitions() {
        let c = DownloadControl::new();
        assert_eq!(c.state(), ControlState::Running);
        assert!(c.pause());
        assert!(c.is_paused());
        assert!(!c.pause()); // 幂等
        assert!(c.resume());
        assert_eq!(c.state(), ControlState::Running);
        assert!(!c.resume());
        assert!(c.cancel());
        assert!(c.is_cancelled());
        assert!(!c.resume()); // 取消是终态
        assert!(!c.cancel());
    }

    #[test]
    fn pause_when_cancelled_is_noop() {
        let c = DownloadControl::new();
        assert!(c.cancel());
        assert!(!c.pause());
        assert!(c.is_cancelled());
    }

    // ---------- generation token ----------

    #[test]
    fn generation_bumps_on_every_transition() {
        let c = DownloadControl::new();
        let t0 = c.ticket();
        assert!(!c.is_stale(&t0));
        c.pause();
        assert!(c.is_stale(&t0));
        let t1 = c.ticket();
        c.resume();
        assert!(c.is_stale(&t1));
        let t2 = c.ticket();
        c.cancel();
        assert!(c.is_stale(&t2));
        assert!(c.generation() >= 3);
    }

    #[test]
    fn failure_invalidation_invalidate_tickets() {
        let c = DownloadControl::new();
        let t = c.ticket();
        assert_eq!(c.bump_generation(), t.epoch() + 1);
        assert!(c.is_stale(&t));
        // 状态仍是 Running（失效不等于暂停）。
        assert_eq!(c.state(), ControlState::Running);
        // 新一轮重新捕获 ticket 即可继续。
        assert!(!c.is_stale(&c.ticket()));
    }

    // ---------- halt 标志 ----------

    #[test]
    fn halt_flag_follows_state() {
        let c = DownloadControl::new();
        let halt = c.halt_flag();
        assert!(!halt.load(Ordering::SeqCst));
        c.pause();
        assert!(halt.load(Ordering::SeqCst));
        c.resume();
        assert!(!halt.load(Ordering::SeqCst));
        c.cancel();
        assert!(halt.load(Ordering::SeqCst));
    }

    // ---------- 异步等待 ----------

    #[tokio::test(start_paused = true)]
    async fn wait_until_running_blocks_while_paused() {
        let c = DownloadControl::new();
        c.pause();
        let waiter = tokio::spawn({
            let c = c.clone();
            async move { c.wait_until_running().await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!waiter.is_finished(), "暂停期间不应返回");
        c.resume();
        waiter.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn wait_until_running_returns_cancelled() {
        let c = DownloadControl::new();
        c.cancel();
        let err = c.wait_until_running().await.unwrap_err();
        assert!(is_cancelled(&err));
    }

    #[tokio::test(start_paused = true)]
    async fn sleep_interruptible_wakes_on_pause() {
        let c = DownloadControl::new();
        let sleeper = tokio::spawn({
            let c = c.clone();
            async move { c.sleep_interruptible(Duration::from_secs(60)).await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        c.pause();
        let err = sleeper.await.unwrap().unwrap_err();
        assert!(is_paused(&err));
    }

    #[test]
    fn child_control_isolates_siblings_and_obeys_parent() {
        let parent = DownloadControl::new();
        let task_a = parent.child();
        let task_b = parent.child();

        assert!(task_a.pause());
        assert!(task_a.is_paused());
        assert_eq!(task_b.state(), ControlState::Running);
        assert_eq!(parent.state(), ControlState::Running);

        assert!(task_a.resume());
        assert_eq!(task_a.state(), ControlState::Running);

        // 父级全局暂停同时作用于所有子任务。
        assert!(parent.pause());
        assert!(task_a.is_paused());
        assert!(task_b.is_paused());
        assert!(parent.resume());
        assert_eq!(task_a.state(), ControlState::Running);
        assert_eq!(task_b.state(), ControlState::Running);

        // 单任务取消不影响兄弟任务。
        assert!(task_a.cancel());
        assert!(task_a.is_cancelled());
        assert_eq!(task_b.state(), ControlState::Running);
    }
}
