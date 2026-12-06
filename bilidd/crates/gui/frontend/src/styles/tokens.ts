/* 本文件由 bilidd/scripts/gen-theme.mjs 生成，请勿手改。
 * 源：crates/gui/resources/theme.json + motion.json。
 * 注意：样式一律用 tokens.css 的 CSS 变量；这里只为类型/常量读取（如 canvas、测试断言）。 */

export const tokens = {
  "fontSize": 13,
  "lineHeight": 1.4,
  "layout": {
    "unit": 16,
    "toolbarHeight": 48,
    "captionWidth": 46,
    "captionHeight": 32,
    "searchWidth": 480,
    "sidebarMin": 200,
    "sidebarMax": 320,
    "rail": 48
  },
  "fonts": {
    "sans": "\"Segoe UI Variable Text\", \"Microsoft YaHei UI\", \"Segoe UI\", system-ui, sans-serif",
    "mono": "\"Cascadia Mono\", Consolas, \"Courier New\", monospace"
  },
  "colors": {
    "accent": {
      "light": "#00AEEC",
      "dark": "#4CC2FF"
    },
    "on-accent": {
      "light": "#FFFFFF",
      "dark": "#00212E"
    },
    "brand": {
      "light": "#FB7299",
      "dark": "#FF8FB3"
    },
    "ink": {
      "light": "#1B1B1B",
      "dark": "#FFFFFF"
    },
    "ink-2": {
      "light": "#5C5C5C",
      "dark": "#C7C7C7"
    },
    "ink-3": {
      "light": "#8A8A8A",
      "dark": "#9A9A9A"
    },
    "window-bg": {
      "light": "#F3F3F3",
      "dark": "#202020"
    },
    "layer": {
      "light": "#FFFFFF",
      "dark": "#2B2B2B"
    },
    "layer-strong": {
      "light": "#FAFAFA",
      "dark": "#323232"
    },
    "hover": {
      "light": "rgba(0, 0, 0, 0.05)",
      "dark": "rgba(255, 255, 255, 0.06)"
    },
    "hover-strong": {
      "light": "rgba(0, 0, 0, 0.09)",
      "dark": "rgba(255, 255, 255, 0.10)"
    },
    "press": {
      "light": "rgba(0, 0, 0, 0.03)",
      "dark": "rgba(255, 255, 255, 0.03)"
    },
    "stroke": {
      "light": "rgba(0, 0, 0, 0.08)",
      "dark": "rgba(255, 255, 255, 0.08)"
    },
    "stroke-strong": {
      "light": "rgba(0, 0, 0, 0.16)",
      "dark": "rgba(255, 255, 255, 0.16)"
    },
    "control": {
      "light": "#FFFFFF",
      "dark": "#2B2B2B"
    },
    "control-hover": {
      "light": "#F9F9F9",
      "dark": "#383838"
    },
    "flyout": {
      "light": "#FFFFFF",
      "dark": "#2B2B2B"
    },
    "scrim": {
      "light": "rgba(0, 0, 0, 0.30)",
      "dark": "rgba(0, 0, 0, 0.50)"
    },
    "danger": {
      "light": "#D13438",
      "dark": "#FF6B6B"
    },
    "on-danger": {
      "light": "#FFFFFF",
      "dark": "#2A0000"
    },
    "scroll-thumb": {
      "light": "rgba(0, 0, 0, 0.35)",
      "dark": "rgba(255, 255, 255, 0.35)"
    },
    "status-queued": {
      "light": "#8A8A8A",
      "dark": "#9A9A9A"
    },
    "status-active": {
      "light": "#00AEEC",
      "dark": "#4CC2FF"
    },
    "status-paused": {
      "light": "#C27C0E",
      "dark": "#E0A030"
    },
    "status-merging": {
      "light": "#7B5BC4",
      "dark": "#B39DDB"
    },
    "status-completed": {
      "light": "#2E7D32",
      "dark": "#4ADE80"
    },
    "status-failed": {
      "light": "#D13438",
      "dark": "#FF6B6B"
    },
    "progress-track": {
      "light": "rgba(0, 0, 0, 0.08)",
      "dark": "rgba(255, 255, 255, 0.10)"
    },
    "focus-ring": {
      "light": "#00AEEC",
      "dark": "#4CC2FF"
    }
  },
  "motion": {
    "tMed": 167,
    "tSlow": 250,
    "easeOut": "cubic-bezier(0.1, 0.9, 0.2, 1)"
  }
} as const;

export type ThemeTokens = typeof tokens;
export type ThemeMode = "system" | "light" | "dark";
export type MotionMode = "system" | "on" | "off";
export type ColorToken = keyof ThemeTokens["colors"];

/** 颜色令牌键（浅深两套一致，已由生成脚本校验）。 */
export const colorTokenNames = [
  "accent",
  "on-accent",
  "brand",
  "ink",
  "ink-2",
  "ink-3",
  "window-bg",
  "layer",
  "layer-strong",
  "hover",
  "hover-strong",
  "press",
  "stroke",
  "stroke-strong",
  "control",
  "control-hover",
  "flyout",
  "scrim",
  "danger",
  "on-danger",
  "scroll-thumb",
  "status-queued",
  "status-active",
  "status-paused",
  "status-merging",
  "status-completed",
  "status-failed",
  "progress-track",
  "focus-ring",
] as const satisfies readonly ColorToken[];
