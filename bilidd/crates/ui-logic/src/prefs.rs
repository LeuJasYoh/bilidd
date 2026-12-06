//! 界面偏好：diff-only 落盘（只存与默认不同项）+ 迁移计数。
//!
//! 语义（参考 Argus `argus-view-logic/prefs.rs`）：
//! - 从未改动的项不落盘，随新版本默认值走，不需要迁移；
//! - 已保存且含义必须变的项，走 `MIGRATIONS` 每配置只跑一次，计数单独落盘；
//! - 读取用 `#[serde(default)]`，旧文件缺键/多未知键都能读（向前兼容）。
//!
//! 三态：主题 `None`=跟随系统、`Some(true)`=浅色、`Some(false)`=深色；
//! 动画同理（Argus charts.rs:1911 同款）。

use serde::{Deserialize, Serialize};

/// 侧栏默认宽度（px；设计给范围 200–320，默认取 232 与 Argus 一致）。
pub const DEFAULT_SIDEBAR_WIDTH: u16 = 232;
/// 侧栏最小宽度（px）。
pub const SIDEBAR_MIN: u16 = 200;
/// 侧栏最大宽度（px）。
pub const SIDEBAR_MAX: u16 = 320;

/// 主题三态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeMode {
    /// 跟随系统。
    System,
    /// 浅色。
    Light,
    /// 深色。
    Dark,
}

impl ThemeMode {
    /// 由存储值还原（None=系统，Some(true)=浅色，Some(false)=深色）。
    pub fn from_option(value: Option<bool>) -> Self {
        match value {
            None => ThemeMode::System,
            Some(true) => ThemeMode::Light,
            Some(false) => ThemeMode::Dark,
        }
    }

    /// 转回存储值。
    pub fn to_option(self) -> Option<bool> {
        match self {
            ThemeMode::System => None,
            ThemeMode::Light => Some(true),
            ThemeMode::Dark => Some(false),
        }
    }

    /// zh-CN 文案。
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::System => "跟随系统",
            ThemeMode::Light => "浅色",
            ThemeMode::Dark => "深色",
        }
    }
}

/// 动画三态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MotionMode {
    /// 跟随系统（尊重 prefers-reduced-motion）。
    System,
    /// 开。
    On,
    /// 关。
    Off,
}

impl MotionMode {
    /// 由存储值还原（None=系统，Some(true)=开，Some(false)=关）。
    pub fn from_option(value: Option<bool>) -> Self {
        match value {
            None => MotionMode::System,
            Some(true) => MotionMode::On,
            Some(false) => MotionMode::Off,
        }
    }

    /// 转回存储值。
    pub fn to_option(self) -> Option<bool> {
        match self {
            MotionMode::System => None,
            MotionMode::On => Some(true),
            MotionMode::Off => Some(false),
        }
    }

    /// 实际是否启用动画（`system_reduced` = 系统「减少动画」是否开启）。
    pub fn enabled(self, system_reduced: bool) -> bool {
        match self {
            MotionMode::System => !system_reduced,
            MotionMode::On => true,
            MotionMode::Off => false,
        }
    }

    /// zh-CN 文案。
    pub fn label(self) -> &'static str {
        match self {
            MotionMode::System => "跟随系统",
            MotionMode::On => "开",
            MotionMode::Off => "关",
        }
    }
}

/// 界面偏好（所有字段 Option：None 表示「用默认」）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// 主题：None=跟随系统，Some(true)=浅色，Some(false)=深色。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<bool>,
    /// 动画：None=跟随系统，Some(true)=开，Some(false)=关。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motion: Option<bool>,
    /// 侧栏宽度（None=默认 232px；读取时夹到 200–320）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<u16>,
    /// 指针在表/菜单上时冻结行序（None=默认开）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold_order_on_hover: Option<bool>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: None,
            motion: None,
            sidebar_width: None,
            hold_order_on_hover: Some(true),
        }
    }
}

impl Prefs {
    /// 生效的主题三态。
    pub fn theme_mode(&self) -> ThemeMode {
        ThemeMode::from_option(self.theme)
    }

    /// 设置主题三态（System 落盘为 None）。
    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.theme = mode.to_option();
    }

    /// 生效的动画三态。
    pub fn motion_mode(&self) -> MotionMode {
        MotionMode::from_option(self.motion)
    }

    /// 设置动画三态。
    pub fn set_motion_mode(&mut self, mode: MotionMode) {
        self.motion = mode.to_option();
    }

    /// 实际是否启用动画（消费系统「减少动画」）。
    pub fn motion_enabled(&self, system_reduced: bool) -> bool {
        self.motion_mode().enabled(system_reduced)
    }

    /// 生效的侧栏宽度（默认 232，夹到 200–320）。
    pub fn sidebar_width(&self) -> u16 {
        self.sidebar_width_value()
            .unwrap_or(DEFAULT_SIDEBAR_WIDTH)
            .clamp(SIDEBAR_MIN, SIDEBAR_MAX)
    }

    /// 已保存的原始侧栏宽度（None=默认）。
    pub fn sidebar_width_value(&self) -> Option<u16> {
        self.sidebar_width
            .map(|width| width.clamp(SIDEBAR_MIN, SIDEBAR_MAX))
    }

    /// 设置侧栏宽度（夹到 200–320）。
    pub fn set_sidebar_width(&mut self, width: u16) {
        self.sidebar_width = Some(width.clamp(SIDEBAR_MIN, SIDEBAR_MAX));
    }

    /// 生效的「冻结行序」开关（默认开）。
    pub fn hold_order_on_hover(&self) -> bool {
        self.hold_order_on_hover.unwrap_or(true)
    }

    /// 是否等同默认偏好。
    pub fn is_default(&self) -> bool {
        self == &Prefs::default()
    }
}

/// 只保留与默认不同的项（落盘用；默认值项写成 None）。
pub fn diff(prefs: &Prefs) -> Prefs {
    let defaults = Prefs::default();
    let keep = |value: Option<u16>, default: Option<u16>| {
        if value == default {
            None
        } else {
            value
        }
    };
    let keep_bool = |value: Option<bool>, default: Option<bool>| {
        if value == default {
            None
        } else {
            value
        }
    };
    Prefs {
        theme: keep_bool(prefs.theme, defaults.theme),
        motion: keep_bool(prefs.motion, defaults.motion),
        sidebar_width: keep(prefs.sidebar_width, defaults.sidebar_width),
        hold_order_on_hover: keep_bool(prefs.hold_order_on_hover, defaults.hold_order_on_hover),
    }
}

/// 落盘 JSON：只序列化与默认不同的项（默认偏好 → `{}`）。
pub fn to_json(prefs: &Prefs) -> Result<String, serde_json::Error> {
    serde_json::to_string(&diff(prefs))
}

/// 从落盘 JSON 读取（缺键走 serde default；未知键忽略，向前兼容）。
pub fn from_json(json: &str) -> Result<Prefs, serde_json::Error> {
    serde_json::from_str(json)
}

/// 迁移步：修正旧版本落盘、新版本语义变化的偏好项（只追加、不重排）。
type Migration = fn(&mut Prefs);

/// 已注册迁移（当前版本结构无历史包袱，为空）。
const MIGRATIONS: &[Migration] = &[];

/// 已注册的迁移步数（落盘计数的目标值）。
pub fn migration_count() -> usize {
    MIGRATIONS.len()
}

/// 从 `done` 步继续迁移到当前版本；返回新的迁移计数（落盘用）。
///
/// 计数来自新版本（大于本版本步数）时原样保留，不倒退。
pub fn migrate(prefs: &mut Prefs, done: usize) -> usize {
    migrate_steps(prefs, done, MIGRATIONS)
}

/// 迁移核心（可注入步骤，便于测试迁移计数语义）。
pub fn migrate_steps(prefs: &mut Prefs, done: usize, steps: &[Migration]) -> usize {
    if done >= steps.len() {
        return done;
    }
    for step in &steps[done..] {
        step(prefs);
    }
    steps.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_diff_is_empty() {
        let diff = diff(&Prefs::default());
        assert_eq!(
            diff,
            Prefs {
                theme: None,
                motion: None,
                sidebar_width: None,
                hold_order_on_hover: None
            }
        );
        assert!(Prefs::default().is_default());
    }

    #[test]
    fn changed_fields_survive_diff() {
        let prefs = Prefs {
            theme: Some(false),
            motion: Some(false),
            sidebar_width: None,
            hold_order_on_hover: Some(true),
        };
        let diff = diff(&prefs);
        assert_eq!(diff.theme, Some(false));
        // motion 默认 None，改动后应保留。
        assert_eq!(diff.motion, Some(false));
        // hold_order_on_hover 与默认相同（Some(true)），diff 后回落到 None。
        assert_eq!(diff.hold_order_on_hover, None);
    }

    #[test]
    fn diff_is_idempotent_and_json_omits_defaults() {
        let prefs = Prefs {
            theme: Some(false),
            motion: None,
            sidebar_width: Some(260),
            hold_order_on_hover: Some(true),
        };
        let once = diff(&prefs);
        assert_eq!(diff(&once), once);
        let json = to_json(&prefs).unwrap();
        assert_eq!(json, r#"{"theme":false,"sidebar_width":260}"#);
        assert_eq!(to_json(&Prefs::default()).unwrap(), "{}");
    }

    #[test]
    fn json_roundtrip_and_old_files_are_tolerated() {
        let prefs = Prefs {
            theme: Some(true),
            motion: Some(false),
            sidebar_width: Some(300),
            hold_order_on_hover: Some(false),
        };
        let back = from_json(&to_json(&prefs).unwrap()).unwrap();
        assert_eq!(back, prefs);
        // 旧文件缺键 / 多未知键都能读。
        let legacy = from_json(r#"{"theme":true,"unknownFutureKey":42}"#).unwrap();
        assert_eq!(legacy.theme, Some(true));
        assert_eq!(legacy.motion, None);
        assert_eq!(legacy.hold_order_on_hover, Some(true));
        assert!(from_json("{bad json").is_err());
    }

    #[test]
    fn theme_and_motion_three_states_roundtrip() {
        for (mode, stored) in [
            (ThemeMode::System, None),
            (ThemeMode::Light, Some(true)),
            (ThemeMode::Dark, Some(false)),
        ] {
            assert_eq!(ThemeMode::from_option(stored), mode);
            assert_eq!(mode.to_option(), stored);
            let mut prefs = Prefs::default();
            prefs.set_theme_mode(mode);
            assert_eq!(prefs.theme, stored);
            assert_eq!(prefs.theme_mode(), mode);
        }
        for (mode, stored) in [
            (MotionMode::System, None),
            (MotionMode::On, Some(true)),
            (MotionMode::Off, Some(false)),
        ] {
            assert_eq!(MotionMode::from_option(stored), mode);
            assert_eq!(mode.to_option(), stored);
            let mut prefs = Prefs::default();
            prefs.set_motion_mode(mode);
            assert_eq!(prefs.motion, stored);
            assert_eq!(prefs.motion_mode(), mode);
        }
    }

    #[test]
    fn motion_enabled_respects_system_reduced_motion() {
        let mut prefs = Prefs::default();
        assert!(prefs.motion_enabled(false), "system + 未减少动画 → 开");
        assert!(!prefs.motion_enabled(true), "system + 减少动画 → 关");
        prefs.set_motion_mode(MotionMode::On);
        assert!(prefs.motion_enabled(true), "显式开覆盖系统减少动画");
        prefs.set_motion_mode(MotionMode::Off);
        assert!(!prefs.motion_enabled(false), "显式关覆盖系统");
    }

    #[test]
    fn sidebar_width_clamps_to_design_range() {
        let mut prefs = Prefs::default();
        assert_eq!(prefs.sidebar_width(), DEFAULT_SIDEBAR_WIDTH);
        prefs.set_sidebar_width(10);
        assert_eq!(prefs.sidebar_width, Some(SIDEBAR_MIN));
        prefs.set_sidebar_width(9999);
        assert_eq!(prefs.sidebar_width, Some(SIDEBAR_MAX));
        // 旧文件里的越界值读取时也夹回来。
        let legacy = from_json(r#"{"sidebar_width":10}"#).unwrap();
        assert_eq!(legacy.sidebar_width(), SIDEBAR_MIN);
    }

    #[test]
    fn hold_order_defaults_to_on() {
        assert!(Prefs::default().hold_order_on_hover());
        let prefs = from_json("{}").unwrap();
        assert!(prefs.hold_order_on_hover());

        let off = from_json(r#"{"hold_order_on_hover":false}"#).unwrap();
        assert!(!off.hold_order_on_hover());
    }

    #[test]
    fn migration_counter_runs_each_step_once() {
        fn legacy_step(prefs: &mut Prefs) {
            prefs.set_theme_mode(ThemeMode::Dark);
        }
        let steps: &[Migration] = &[legacy_step];
        let mut prefs = Prefs::default();
        assert_eq!(migration_count(), MIGRATIONS.len());
        // 首次：执行 1 步，计数 → 1。
        assert_eq!(migrate_steps(&mut prefs, 0, steps), 1);
        assert_eq!(prefs.theme_mode(), ThemeMode::Dark);
        // 再读：计数已足够，不重复执行。
        let mut second = Prefs {
            theme: Some(true),
            ..Prefs::default()
        };
        assert_eq!(migrate_steps(&mut second, 1, steps), 1);
        assert_eq!(second.theme, Some(true), "已迁移过的配置不被二次改写");
        // 新版本计数更大：原样保留，不倒退。
        let mut third = Prefs::default();
        assert_eq!(migrate_steps(&mut third, 7, steps), 7);
        // 生产 MIGRATIONS 为空：迁移计数恒为已存值。
        let mut prefs = Prefs::default();
        assert_eq!(migrate(&mut prefs, 0), 0);
        assert_eq!(migrate(&mut prefs, 3), 3);
    }
}
