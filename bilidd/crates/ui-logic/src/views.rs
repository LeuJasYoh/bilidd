//! 页面/导航视图模型：四屏扁平导航（BiliDesk 取舍，首版）。
//!
//! 对齐 demo：**导航栏只有 3 项**（下载/任务/设置），登录走账号胶囊打开的
//! 模态而不是导航项；但设计 `4 把登录页算作四屏之一（页面常驻只切显隐），
//! 所以 [`View::ALL`] 保留 4 项，[`View::NAV`] 只给导航栏用的 3 项。

use serde::{Deserialize, Serialize};

/// 顶层视图（ALL 顺序即页面/导航顺序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum View {
    /// 下载页（链接 → 解析预览 → 入队）。
    Download,
    /// 任务页（任务表/控制）。
    Tasks,
    /// 登录页（QR/Cookie；demo 以模态呈现）。
    Login,
    /// 设置页。
    Settings,
}

impl View {
    /// 全部页面（4 屏；页面常驻只切显隐）。
    pub const ALL: [View; 4] = [View::Download, View::Tasks, View::Login, View::Settings];

    /// 导航栏可见项（3 项；登录走账号胶囊模态，对齐 demo NavRail）。
    pub const NAV: [View; 3] = [View::Download, View::Tasks, View::Settings];

    /// 默认视图（启动落地页）。
    pub const DEFAULT: View = View::Download;

    /// 稳定视图 id（前端 `data-view` / hash 用）。
    pub fn id(self) -> &'static str {
        match self {
            View::Download => "download",
            View::Tasks => "tasks",
            View::Login => "login",
            View::Settings => "settings",
        }
    }

    /// zh-CN 导航文案。
    pub fn label(self) -> &'static str {
        match self {
            View::Download => "下载",
            View::Tasks => "任务",
            View::Login => "登录",
            View::Settings => "设置",
        }
    }

    /// 是否出现在主导航栏（登录页不算）。
    pub fn is_nav(self) -> bool {
        Self::NAV.contains(&self)
    }

    /// 由视图 id 还原（未知 id 返回 None，调用方决定回默认）。
    pub fn from_id(id: &str) -> Option<View> {
        Self::ALL.iter().copied().find(|view| view.id() == id)
    }

    /// 由视图 id 还原，未知/空回默认（URL hash 解码容错）。
    pub fn from_id_or_default(id: &str) -> View {
        Self::from_id(id.trim()).unwrap_or(Self::DEFAULT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_views_have_unique_ids_and_labels() {
        let mut ids: Vec<&str> = View::ALL.iter().map(|v| v.id()).collect();
        let mut labels: Vec<&str> = View::ALL.iter().map(|v| v.label()).collect();
        assert_eq!(ids.len(), 4);
        ids.sort();
        ids.dedup();
        labels.sort();
        labels.dedup();
        assert_eq!(ids.len(), 4, "视图 id 唯一");
        assert_eq!(labels.len(), 4, "视图文案唯一");
    }

    #[test]
    fn nav_is_three_views_without_login() {
        assert_eq!(View::NAV.len(), 3);
        assert!(View::NAV.contains(&View::Download));
        assert!(View::NAV.contains(&View::Tasks));
        assert!(View::NAV.contains(&View::Settings));
        assert!(!View::NAV.contains(&View::Login));
        assert!(!View::Login.is_nav());
        assert!(View::Download.is_nav());
        // NAV 顺序是 ALL 的子序列。
        let nav_ids: Vec<&str> = View::NAV.iter().map(|v| v.id()).collect();
        assert_eq!(nav_ids, vec!["download", "tasks", "settings"]);
    }

    #[test]
    fn from_id_roundtrips_and_unknown_falls_back() {
        for view in View::ALL {
            assert_eq!(View::from_id(view.id()), Some(view));
        }
        assert_eq!(View::from_id("nope"), None);
        assert_eq!(View::from_id_or_default("nope"), View::DEFAULT);
        assert_eq!(View::from_id_or_default(" tasks "), View::Tasks);
        assert_eq!(View::from_id_or_default(""), View::Download);
    }

    #[test]
    fn json_uses_kebab_case_ids() {
        assert_eq!(
            serde_json::to_string(&View::Download).unwrap(),
            r#""download""#
        );
        assert_eq!(serde_json::to_string(&View::Login).unwrap(), r#""login""#);
    }
}
