// Naive UI 主题令牌注入：从 styles/tokens.ts（gen-theme 生成物，源 resources/theme.json）
// 构建浅/深两套 GlobalThemeOverrides，NConfigProvider 按 effectiveDark 消费。
// 纪律：颜色一律来自令牌，不写死；hover/pressed 变体由令牌色混合计算。
// 自定义 CSS（shell/表格/卡片）直接消费 tokens.css 变量；Naive 组件走这里的 JS 值。
import type { GlobalThemeOverrides } from "naive-ui";
import { tokens } from "./styles/tokens";

type Mode = "light" | "dark";
type ColorKey = keyof typeof tokens.colors;

function c(mode: Mode, key: ColorKey): string {
  return tokens.colors[key][mode];
}

function hexToRgb(hex: string): [number, number, number] {
  const h = hex.replace("#", "");
  return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16)];
}

/** 两色混合（t=0→a，t=1→b）。用于生成 accent 的 hover/pressed 变体。 */
function mix(a: string, b: string, t: number): string {
  const [r1, g1, b1] = hexToRgb(a);
  const [r2, g2, b2] = hexToRgb(b);
  const ch = (x: number, y: number) =>
    Math.round(x + (y - x) * t)
      .toString(16)
      .padStart(2, "0");
  return `#${ch(r1, r2)}${ch(g1, g2)}${ch(b1, b2)}`;
}

function alpha(hex: string, a: number): string {
  const [r, g, b] = hexToRgb(hex);
  return `rgba(${r}, ${g}, ${b}, ${a})`;
}

function build(mode: Mode): GlobalThemeOverrides {
  const accent = c(mode, "accent");
  const accentHover = mix(accent, "#ffffff", 0.14);
  const accentPressed = mix(accent, "#000000", 0.14);
  const danger = c(mode, "danger");
  const success = c(mode, "status-completed");
  const warning = c(mode, "status-paused");
  const ink = c(mode, "ink");
  const ink2 = c(mode, "ink-2");
  const ink3 = c(mode, "ink-3");
  // 文本安全派生色（与 styles.css 的 --accent-ink/--status-paused-ink 同配比）：
  // 强调/暂停色向 ink 混合压暗，仅用于文字，达 WCAG AA；图形仍用原色。
  const accentText = mix(accent, ink, 0.42);
  const pausedText = mix(warning, ink, 0.35);
  const stroke = c(mode, "stroke");
  const strokeStrong = c(mode, "stroke-strong");
  const layer = c(mode, "layer");
  const layerStrong = c(mode, "layer-strong");
  const flyout = c(mode, "flyout");
  const control = c(mode, "control");
  const hover = c(mode, "hover");
  const hoverStrong = c(mode, "hover-strong");
  const press = c(mode, "press");
  const focusShadow = `0 0 0 2px ${alpha(accent, 0.25)}`;
  const shadow1 = mode === "light" ? "0 1px 4px rgba(0, 0, 0, 0.08)" : "0 1px 4px rgba(0, 0, 0, 0.32)";
  const shadow2 = mode === "light" ? "0 4px 16px rgba(0, 0, 0, 0.10)" : "0 4px 16px rgba(0, 0, 0, 0.40)";
  const shadow3 = mode === "light" ? "0 8px 32px rgba(0, 0, 0, 0.14)" : "0 8px 32px rgba(0, 0, 0, 0.52)";
  const ease = tokens.motion.easeOut;

  return {
    common: {
      fontFamily: tokens.fonts.sans,
      fontFamilyMono: tokens.fonts.mono,
      fontWeight: "400",
      fontWeightStrong: "600",
      cubicBezierEaseInOut: ease,
      cubicBezierEaseOut: ease,
      cubicBezierEaseIn: ease,
      borderRadius: "6px",
      borderRadiusSmall: "4px",
      fontSize: "13px",
      fontSizeMini: "11px",
      fontSizeTiny: "11px",
      fontSizeSmall: "12px",
      fontSizeMedium: "13px",
      fontSizeLarge: "14px",
      fontSizeHuge: "16px",
      lineHeight: "1.4",
      textColorBase: ink,
      textColor1: ink,
      textColor2: ink2,
      textColor3: ink3,
      textColorDisabled: ink3,
      placeholderColor: ink2,
      placeholderColorDisabled: ink3,
      borderColor: stroke,
      dividerColor: stroke,
      primaryColor: accent,
      primaryColorHover: accentHover,
      primaryColorPressed: accentPressed,
      primaryColorSuppl: accent,
      infoColor: accent,
      infoColorHover: accentHover,
      infoColorPressed: accentPressed,
      infoColorSuppl: accent,
      successColor: success,
      successColorHover: mix(success, "#ffffff", 0.14),
      successColorPressed: mix(success, "#000000", 0.14),
      successColorSuppl: success,
      warningColor: warning,
      warningColorHover: mix(warning, "#ffffff", 0.14),
      warningColorPressed: mix(warning, "#000000", 0.14),
      warningColorSuppl: warning,
      errorColor: danger,
      errorColorHover: mix(danger, "#ffffff", 0.14),
      errorColorPressed: mix(danger, "#000000", 0.14),
      errorColorSuppl: danger,
      bodyColor: c(mode, "window-bg"),
      cardColor: layer,
      modalColor: layer,
      popoverColor: flyout,
      tableColor: layer,
      tableColorHover: hover,
      tableColorStriped: layerStrong,
      hoverColor: hover,
      pressedColor: press,
      opacityDisabled: "0.5",
      inputColor: control,
      inputColorDisabled: layerStrong,
      buttonColor2: hover,
      buttonColor2Hover: hoverStrong,
      buttonColor2Pressed: press,
      clearColor: ink3,
      clearColorHover: ink2,
      clearColorPressed: ink,
      scrollbarColor: c(mode, "scroll-thumb"),
      scrollbarColorHover: hoverStrong,
      scrollbarWidth: "8px",
      scrollbarHeight: "8px",
      scrollbarBorderRadius: "4px",
      progressRailColor: c(mode, "progress-track"),
      railColor: c(mode, "progress-track"),
      iconColor: ink2,
      iconColorHover: ink,
      iconColorPressed: ink,
      iconColorDisabled: ink3,
      closeIconColor: ink3,
      closeIconColorHover: ink2,
      closeIconColorPressed: ink,
      closeColorHover: hover,
      closeColorPressed: press,
      actionColor: layerStrong,
      boxShadow1: shadow1,
      boxShadow2: shadow2,
      boxShadow3: shadow3,
    },
    Button: {
      heightTiny: "22px",
      heightSmall: "26px",
      heightMedium: "30px",
      heightLarge: "34px",
      paddingTiny: "0 8px",
      paddingSmall: "0 10px",
      paddingMedium: "0 14px",
      paddingLarge: "0 18px",
      fontSizeTiny: "11px",
      fontSizeSmall: "12px",
      fontSizeMedium: "13px",
      fontSizeLarge: "14px",
      borderRadiusTiny: "4px",
      borderRadiusSmall: "5px",
      borderRadiusMedium: "6px",
      borderRadiusLarge: "6px",
      colorPrimary: accent,
      colorHoverPrimary: accentHover,
      colorPressedPrimary: accentPressed,
      colorFocusPrimary: accentHover,
      textColorPrimary: c(mode, "on-accent"),
      textColorHoverPrimary: c(mode, "on-accent"),
      textColorPressedPrimary: c(mode, "on-accent"),
      textColorFocusPrimary: c(mode, "on-accent"),
      borderPrimary: "none",
      borderHoverPrimary: "none",
      borderPressedPrimary: "none",
      borderFocusPrimary: "none",
      fontWeight: "400",
    },
    Input: {
      borderRadius: "6px",
      border: `1px solid ${stroke}`,
      borderHover: `1px solid ${strokeStrong}`,
      borderFocus: `1px solid ${accent}`,
      boxShadowFocus: focusShadow,
      color: control,
      colorFocus: control,
      colorDisabled: layerStrong,
      textColor: ink,
      textColorDisabled: ink3,
      placeholderColor: ink2,
      placeholderColorDisabled: ink3,
      caretColor: accent,
      heightSmall: "26px",
      heightMedium: "30px",
      heightLarge: "34px",
      fontSizeSmall: "12px",
      fontSizeMedium: "13px",
      fontSizeLarge: "14px",
      paddingSmall: "0 10px",
      paddingMedium: "0 12px",
      iconColor: ink3,
      iconColorHover: ink2,
      iconColorPressed: ink,
      iconColorDisabled: ink3,
      clearIconColor: ink3,
      clearIconColorHover: ink2,
      clearIconColorPressed: ink,
      loadingColor: accent,
      loadingColorHover: accentHover,
      loadingColorPressed: accentPressed,
    },
    InternalSelection: {
      border: `1px solid ${stroke}`,
      borderHover: `1px solid ${strokeStrong}`,
      borderActive: `1px solid ${accent}`,
      borderFocus: `1px solid ${accent}`,
      boxShadowActive: focusShadow,
      boxShadowFocus: focusShadow,
      color: control,
      colorActive: control,
      colorDisabled: layerStrong,
      textColor: ink,
      textColorDisabled: ink3,
      placeholderColor: ink2,
      placeholderColorDisabled: ink3,
      arrowColor: ink3,
      arrowColorHover: ink2,
      arrowColorActive: ink2,
      arrowColorDisabled: ink3,
      clearColor: ink3,
      clearColorHover: ink2,
      clearColorPressed: ink,
      loadingColor: accent,
      loadingColorHover: accentHover,
      loadingColorPressed: accentPressed,
    },
    InternalSelectMenu: {
      menuColor: flyout,
      menuBoxShadow: shadow2,
      menuBorderRadius: "6px",
      optionColorPending: hover,
      optionColorActive: alpha(accent, mode === "light" ? 0.1 : 0.16),
      optionColorActivePending: alpha(accent, mode === "light" ? 0.14 : 0.22),
      optionTextColor: ink,
      optionTextColorActive: accentText,
      optionTextColorPending: ink,
      optionCheckColor: accent,
      loadingColor: accent,
    },
    DataTable: {
      borderColor: stroke,
      tdColor: layer,
      tdColorHover: hover,
      tdColorStriped: layerStrong,
      thColor: layerStrong,
      thColorHover: hoverStrong,
      thTextColor: ink2,
      tdTextColor: ink,
      borderRadius: "8px",
      lineHeight: "1.4",
      padding: "8px 12px",
      fontSize: "13px",
      thFontWeight: "600",
      sorterSize: "14px",
      filterSize: "14px",
    },
    Progress: {
      railColor: c(mode, "progress-track"),
      fillColor: accent,
      fillColorProcessing: accent,
      fontSize: "12px",
      fontSizeCircle: "13px",
      fontWeightCircle: "600",
      circleRailColor: c(mode, "progress-track"),
      iconColor: accent,
      textColorCircle: ink,
      textColorLineInner: c(mode, "on-accent"),
      textColorLineOuter: ink2,
    },
    Modal: {
      color: layer,
      textColor: ink,
      borderRadius: "8px",
      boxShadow: shadow3,
    },
    Dialog: {
      color: layer,
      textColor: ink,
      boxShadow: shadow3,
    },
    Card: {
      color: layer,
      colorModal: layer,
      colorPopover: flyout,
      colorEmbedded: layerStrong,
      borderColor: stroke,
      borderRadius: "8px",
      lineHeight: "1.4",
      paddingSmall: "12px 16px",
      paddingMedium: "16px 20px",
      paddingLarge: "20px 24px",
      titleFontSizeSmall: "14px",
      titleFontSizeMedium: "15px",
      titleFontSizeLarge: "16px",
      titleTextColor: ink,
      titleFontWeight: "600",
      boxShadow: shadow1,
      closeIconColor: ink3,
      closeIconColorHover: ink2,
      closeIconColorPressed: ink,
      closeColorHover: hover,
      closeColorPressed: press,
    },
    Tag: {
      borderRadius: "4px",
      heightSmall: "20px",
      heightMedium: "22px",
      fontSizeSmall: "11px",
      fontSizeMedium: "12px",
      textColor: ink2,
      // 类型标签文字用文本安全色（原 info/primary=accent、warning=paused 在浅底不足 4.5:1）。
      textColorInfo: accentText,
      textColorPrimary: accentText,
      textColorWarning: pausedText,
      border: `1px solid ${stroke}`,
      colorBordered: layerStrong,
    },
    Checkbox: {
      borderRadius: "3px",
      sizeSmall: "14px",
      sizeMedium: "16px",
      sizeLarge: "18px",
      colorChecked: accent,
      border: `1px solid ${strokeStrong}`,
      borderChecked: `1px solid ${accent}`,
      borderFocus: `1px solid ${accent}`,
      boxShadowFocus: focusShadow,
      checkMarkColor: c(mode, "on-accent"),
      textColor: ink,
      textColorDisabled: ink3,
      labelFontSizeSmall: "12px",
      labelFontSizeMedium: "13px",
      labelFontSizeLarge: "14px",
      labelPadding: "0 8px",
      labelLineHeight: "1.4",
    },
    Radio: {
      radioSizeMedium: "16px",
      radioSizeSmall: "14px",
      radioSizeLarge: "18px",
      dotColorChecked: accent,
      borderChecked: `1px solid ${accent}`,
      boxShadowFocus: focusShadow,
      textColor: ink,
      textColorDisabled: ink3,
      labelFontSizeMedium: "13px",
      labelPadding: "0 8px",
      labelLineHeight: "1.4",
    },
    Switch: {
      railColorActive: accent,
      buttonColor: "#ffffff",
      boxShadowFocus: focusShadow,
      railBoxShadowFocus: focusShadow,
      textColor: ink,
      loadingColor: accent,
    },
    Tooltip: {
      color: flyout,
      textColor: ink,
      borderRadius: "6px",
      boxShadow: shadow2,
      padding: "6px 10px",
      fontSize: "12px",
    },
    Popover: {
      color: flyout,
      textColor: ink,
      borderRadius: "8px",
      boxShadow: shadow2,
      padding: "12px 16px",
      fontSize: "13px",
    },
    Dropdown: {
      color: flyout,
      textColor: ink,
      optionColorHover: hover,
      optionTextColor: ink,
      optionTextColorHover: ink,
      borderRadius: "8px",
      boxShadow: shadow2,
      padding: "4px",
      fontSize: "13px",
    },
    Tabs: {
      tabFontSizeSmall: "12px",
      tabFontSizeMedium: "13px",
      tabFontSizeLarge: "14px",
      tabTextColorSegment: ink2,
      tabTextColorHoverSegment: ink,
      tabTextColorActiveSegment: accentText,
      tabTextColorDisabledSegment: ink3,
      tabColorSegment: layerStrong,
      tabBorderColorSegment: stroke,
      panePaddingSmall: "12px 0 0 0",
      panePaddingMedium: "16px 0 0 0",
    },
    Empty: {
      textColor: ink2,
      iconColor: ink3,
      fontSize: "13px",
      extraTextColor: ink2,
      iconSize: "40px",
    },
    Spin: {
      color: accent,
      textColor: ink2,
      sizeSmall: "16px",
      sizeMedium: "20px",
      sizeLarge: "24px",
    },
    Alert: {
      borderRadius: "6px",
      padding: "10px 14px",
      fontSize: "13px",
      titleFontWeight: "600",
    },
    Form: {
      labelTextColor: ink2,
      labelFontSizeTopMedium: "13px",
      labelFontSizeLeftMedium: "13px",
      labelFontWeight: "400",
      feedbackFontSizeMedium: "12px",
      asteriskColor: danger,
    },
    Divider: {
      color: stroke,
      textColor: ink2,
      fontSize: "12px",
      fontWeight: "400",
    },
  };
}

/** 浅色 overrides（NConfigProvider :theme-overrides，:theme 缺省=浅）。 */
export const lightOverrides = build("light");
/** 深色 overrides（配合 naive-ui darkTheme）。 */
export const darkOverrides = build("dark");
