//! 任务排序：比较器全在 Rust（按列键、缺失值最后、同值标题升序兜底）。
//!
//! 语义对齐 GUI demo `stores/tasks.ts` 的 `compareTasks`（Argus
//! `process_rows.rs:69-99` 同款）：
//! - 主键比较按 raw 精度（进度百分比/总字节/速度），不比较展示字符串；
//! - **缺失值永远排最后**（不随升降序翻转，避免未知总量被当成 0 顶到前面）；
//! - 主键相同 → 标题升序 → 创建时间降序 → task_id 升序（严格全序，稳定）。
//!
//! 文本比较是「自然序」近似：ASCII 数字段按数值比较（`第2集` < `第10集`）、
//! 大小写不敏感。Rust 侧不引 ICU/Collator（D1），中文按 Unicode 码位，
//! 与浏览器 `Intl.Collator` 近似但不完全等价。

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::columns::ColumnKey;
use crate::task_row::TaskRow;

/// 可排序列（8 个列键一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SortKey {
    /// 按创建时间。
    CreatedAt,
    /// 按标题。
    Title,
    /// 按状态。
    Status,
    /// 按进度百分比。
    Progress,
    /// 按总大小。
    Size,
    /// 按速度。
    Speed,
    /// 按画质 qn。
    Quality,
    /// 按容器名。
    Container,
}

impl SortKey {
    /// 列键 → 排序键（一一对应）。
    pub fn from_column(key: ColumnKey) -> SortKey {
        match key {
            ColumnKey::Title => SortKey::Title,
            ColumnKey::Status => SortKey::Status,
            ColumnKey::Progress => SortKey::Progress,
            ColumnKey::Size => SortKey::Size,
            ColumnKey::Speed => SortKey::Speed,
            ColumnKey::Quality => SortKey::Quality,
            ColumnKey::Container => SortKey::Container,
            ColumnKey::CreatedAt => SortKey::CreatedAt,
        }
    }

    /// 排序键 → 列键。
    pub fn column(self) -> ColumnKey {
        match self {
            SortKey::CreatedAt => ColumnKey::CreatedAt,
            SortKey::Title => ColumnKey::Title,
            SortKey::Status => ColumnKey::Status,
            SortKey::Progress => ColumnKey::Progress,
            SortKey::Size => ColumnKey::Size,
            SortKey::Speed => ColumnKey::Speed,
            SortKey::Quality => ColumnKey::Quality,
            SortKey::Container => ColumnKey::Container,
        }
    }
}

/// 排序规格：单列 + 方向（升/降）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    /// 主排序键。
    pub key: SortKey,
    /// true = 降序。
    pub descending: bool,
}

impl SortSpec {
    /// 升序规格。
    pub fn ascending(key: SortKey) -> Self {
        Self {
            key,
            descending: false,
        }
    }

    /// 降序规格。
    pub fn descending(key: SortKey) -> Self {
        Self {
            key,
            descending: true,
        }
    }
}

impl Default for SortSpec {
    /// 默认：创建时间降序（新任务在前；对齐 demo）。
    fn default() -> Self {
        Self {
            key: SortKey::CreatedAt,
            descending: true,
        }
    }
}

/// 状态排序秩：进行中在前，完成在最后（对齐 demo `STATUS_RANK`，插入 Parsing）。
fn status_rank(status: contract::TaskStatus) -> u8 {
    use contract::TaskStatus;
    match status {
        TaskStatus::Downloading => 0,
        TaskStatus::Parsing => 1,
        TaskStatus::Merging => 2,
        TaskStatus::Queued => 3,
        TaskStatus::Paused => 4,
        TaskStatus::Failed => 5,
        TaskStatus::Completed => 6,
    }
}

/// 缺失值最后（不随方向翻转）；两个都有值时按方向比较。
fn cmp_option<T: PartialOrd>(a: Option<T>, b: Option<T>, descending: bool) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            let ordering = a.partial_cmp(&b).unwrap_or(Ordering::Equal);
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        }
    }
}

/// 速度排序值：只有下载中才算有效（demo：暂停/失败行速度按缺失排最后）。
fn speed_value(row: &TaskRow) -> Option<f64> {
    if row.status == contract::TaskStatus::Downloading {
        row.speed_bps.filter(|value| value.is_finite())
    } else {
        None
    }
}

/// 画质排序值：qn=0（无视频流）按缺失处理。
fn quality_value(row: &TaskRow) -> Option<u32> {
    (row.qn > 0).then_some(row.qn)
}

/// 文本自然序比较（ASCII 数字段按数值、大小写不敏感；详见模块文档）。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let a = a.trim();
    let b = b.trim();
    let (abytes, bbytes) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    while i < abytes.len() && j < bbytes.len() {
        let ca = a[i..].chars().next().expect("i 落在字符边界");
        let cb = b[j..].chars().next().expect("j 落在字符边界");
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let ai_end = scan_digits(abytes, i);
            let bj_end = scan_digits(bbytes, j);
            let a_digits = &a[i..ai_end];
            let b_digits = &b[j..bj_end];
            let a_sig = a_digits.trim_start_matches('0');
            let b_sig = b_digits.trim_start_matches('0');
            let ordering = a_sig.len().cmp(&b_sig.len()).then_with(|| a_sig.cmp(b_sig));
            if ordering != Ordering::Equal {
                return ordering;
            }
            i = ai_end;
            j = bj_end;
            continue;
        }
        let ordering = lowercase_char(ca).cmp(&lowercase_char(cb));
        if ordering != Ordering::Equal {
            return ordering;
        }
        i += ca.len_utf8();
        j += cb.len_utf8();
    }
    (abytes.len() - i).cmp(&(bbytes.len() - j))
}

fn scan_digits(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    end
}

fn lowercase_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// 主键 + 兜底比较（严格全序：不会因相等返回 Equal 而依赖排序稳定性）。
pub fn compare(a: &TaskRow, b: &TaskRow, spec: &SortSpec) -> Ordering {
    let descending = spec.descending;
    let primary = match spec.key {
        SortKey::CreatedAt => {
            let ordering = a.created_at.cmp(&b.created_at);
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        }
        SortKey::Title => {
            let ordering = natural_cmp(&a.title, &b.title);
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        }
        SortKey::Status => {
            let ordering = status_rank(a.status).cmp(&status_rank(b.status));
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        }
        SortKey::Progress => cmp_option(a.percent, b.percent, descending),
        SortKey::Size => cmp_option(a.total_bytes, b.total_bytes, descending),
        SortKey::Speed => cmp_option(speed_value(a), speed_value(b), descending),
        SortKey::Quality => cmp_option(quality_value(a), quality_value(b), descending),
        SortKey::Container => {
            let ordering = natural_cmp(&a.container, &b.container);
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        }
    };
    if primary != Ordering::Equal {
        return primary;
    }
    // 同值兜底：标题升序 → 创建时间降序 → task_id 升序（与方向无关，保证稳定）。
    natural_cmp(&a.title, &b.title)
        .then_with(|| b.created_at.cmp(&a.created_at))
        .then_with(|| a.task_id.cmp(&b.task_id))
}

/// 排序行（返回克隆；小表用，调用方拿到可直接 from_rows 的新序）。
pub fn sort_rows(rows: &[TaskRow], spec: &SortSpec) -> Vec<TaskRow> {
    let mut sorted = rows.to_vec();
    sorted.sort_by(|a, b| compare(a, b, spec));
    sorted
}

/// 排序并只取 id（G3 算 order 用，避免整行拷贝）。
pub fn sort_ids(rows: &[TaskRow], spec: &SortSpec) -> Vec<String> {
    let mut ids: Vec<(&TaskRow, String)> =
        rows.iter().map(|row| (row, row.task_id.clone())).collect();
    ids.sort_by(|(a, _), (b, _)| compare(a, b, spec));
    ids.into_iter().map(|(_, id)| id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_row::{project, TaskSeed};
    use contract::TaskStatus;

    fn row(task_id: &str, title: &str, status: TaskStatus, created_at: i64) -> TaskRow {
        project(&TaskSeed {
            task_id: task_id.into(),
            title: title.into(),
            owner: "UP".into(),
            bvid: None,
            status,
            downloaded_bytes: 0,
            total_bytes: None,
            speed_bps: None,
            qn: 80,
            container: Some("mp4".into()),
            created_at,
            finished_at: None,
            list_name: None,
            error: None,
            cover_url: None,
            path: None,
        })
    }

    fn with_total(mut input: TaskRow, total: u64) -> TaskRow {
        input.total_bytes = Some(total);
        input.percent = crate::format::percent_opt(input.downloaded_bytes, Some(total));
        input
    }

    #[test]
    fn every_column_has_a_sort_key() {
        for key in ColumnKey::ALL {
            let sort_key = SortKey::from_column(key);
            assert_eq!(sort_key.column(), key);
        }
    }

    #[test]
    fn natural_cmp_orders_numbers_by_value() {
        assert_eq!(natural_cmp("第2集", "第10集"), Ordering::Less);
        assert_eq!(natural_cmp("第10集", "第2集"), Ordering::Greater);
        assert_eq!(natural_cmp("abc", "ABC"), Ordering::Equal);
        assert_eq!(natural_cmp("02", "2"), Ordering::Equal);
        assert_eq!(natural_cmp("a", "ab"), Ordering::Less);
        assert_eq!(natural_cmp("  x  ", "x"), Ordering::Equal);
    }

    #[test]
    fn created_at_default_is_descending() {
        let rows = vec![
            row("a", "A", TaskStatus::Queued, 100),
            row("b", "B", TaskStatus::Queued, 300),
            row("c", "C", TaskStatus::Queued, 200),
        ];
        let sorted = sort_rows(&rows, &SortSpec::default());
        let ids: Vec<&str> = sorted.iter().map(|r| r.task_id.as_str()).collect();
        assert_eq!(ids, vec!["b", "c", "a"]);
    }

    #[test]
    fn missing_values_sort_last_in_both_directions() {
        let rows = vec![
            with_total(row("a", "A", TaskStatus::Queued, 1), 100),
            row("b", "B", TaskStatus::Queued, 2),
            with_total(row("c", "C", TaskStatus::Queued, 3), 300),
        ];
        for descending in [false, true] {
            let spec = SortSpec {
                key: SortKey::Size,
                descending,
            };
            let sorted = sort_rows(&rows, &spec);
            assert_eq!(
                sorted.last().map(|r| r.task_id.as_str()),
                Some("b"),
                "缺失总大小应排最后（descending={descending}）"
            );
        }
    }

    #[test]
    fn progress_and_speed_comparators_use_raw_values() {
        let mut a = with_total(row("a", "A", TaskStatus::Downloading, 1), 1000);
        a.downloaded_bytes = 500;
        a.percent = Some(50.0);
        a.speed_bps = Some(2000.0);
        let mut b = with_total(row("b", "B", TaskStatus::Downloading, 2), 1000);
        b.downloaded_bytes = 900;
        b.percent = Some(90.0);
        b.speed_bps = Some(1000.0);
        let rows = vec![a, b];
        let by_progress = sort_rows(
            &rows,
            &SortSpec {
                key: SortKey::Progress,
                descending: true,
            },
        );
        assert_eq!(
            by_progress
                .iter()
                .map(|r| r.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "a"]
        );
        let by_speed = sort_rows(
            &rows,
            &SortSpec {
                key: SortKey::Speed,
                descending: false,
            },
        );
        assert_eq!(
            by_speed
                .iter()
                .map(|r| r.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "a"]
        );
    }

    #[test]
    fn paused_rows_ignore_stale_speed_for_sorting() {
        let mut paused_with_speed = row("paused", "P", TaskStatus::Paused, 1);
        paused_with_speed.speed_bps = Some(9_999.0);
        let mut downloading = row("down", "D", TaskStatus::Downloading, 2);
        downloading.speed_bps = Some(1.0);
        // 暂停行速度按缺失 → 无论方向都排最后（即使 raw 速度更大）。
        for descending in [false, true] {
            let sorted = sort_rows(
                &[paused_with_speed.clone(), downloading.clone()],
                &SortSpec {
                    key: SortKey::Speed,
                    descending,
                },
            );
            assert_eq!(
                sorted
                    .iter()
                    .map(|r| r.task_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["down", "paused"],
                "descending={descending}"
            );
        }
    }

    #[test]
    fn status_rank_puts_active_first_and_completed_last() {
        let rows = vec![
            row("done", "D", TaskStatus::Completed, 1),
            row("down", "W", TaskStatus::Downloading, 2),
            row("fail", "F", TaskStatus::Failed, 3),
        ];
        let sorted = sort_rows(&rows, &SortSpec::ascending(SortKey::Status));
        let ids: Vec<&str> = sorted.iter().map(|r| r.task_id.as_str()).collect();
        assert_eq!(ids, vec!["down", "fail", "done"]);
        let sorted = sort_rows(&rows, &SortSpec::descending(SortKey::Status));
        let ids: Vec<&str> = sorted.iter().map(|r| r.task_id.as_str()).collect();
        assert_eq!(ids, vec!["done", "fail", "down"]);
    }

    #[test]
    fn ties_break_by_title_then_newer_then_task_id() {
        let rows = vec![
            row("t2", "同名", TaskStatus::Queued, 100),
            row("t1", "同名", TaskStatus::Queued, 200),
            row("t3", "同名", TaskStatus::Queued, 100),
        ];
        let sorted = sort_rows(&rows, &SortSpec::default());
        let ids: Vec<&str> = sorted.iter().map(|r| r.task_id.as_str()).collect();
        // 创建时间降序 → t1(200) 先；同创建时间按 task_id 升序 → t2,t3。
        assert_eq!(ids, vec!["t1", "t2", "t3"]);
    }

    #[test]
    fn quality_and_container_sort_by_raw_value() {
        let mut a = row("a", "A", TaskStatus::Queued, 1);
        a.qn = 80;
        a.quality = "1080P".into();
        let mut b = row("b", "B", TaskStatus::Queued, 2);
        b.qn = 120;
        b.quality = "4K".into();
        let sorted = sort_rows(
            &[a, b],
            &SortSpec {
                key: SortKey::Quality,
                descending: true,
            },
        );
        assert_eq!(
            sorted
                .iter()
                .map(|r| r.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "a"]
        );
        let x = row("x", "X", TaskStatus::Queued, 3);
        let mut y = row("y", "Y", TaskStatus::Queued, 4);
        y.container = "mkv".into();
        let sorted = sort_rows(&[x, y], &SortSpec::ascending(SortKey::Container));
        assert_eq!(
            sorted
                .iter()
                .map(|r| r.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["y", "x"],
            "mkv < mp4（字符串序）"
        );
    }

    #[test]
    fn sort_ids_matches_sort_rows() {
        let rows = vec![
            row("a", "A", TaskStatus::Queued, 100),
            row("b", "B", TaskStatus::Queued, 300),
            row("c", "C", TaskStatus::Queued, 200),
        ];
        let spec = SortSpec::ascending(SortKey::CreatedAt);
        let ids = sort_ids(&rows, &spec);
        let expected: Vec<String> = sort_rows(&rows, &spec)
            .into_iter()
            .map(|r| r.task_id)
            .collect();
        assert_eq!(ids, expected);
    }
}
