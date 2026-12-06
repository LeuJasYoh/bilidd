// 主题/动画三态全局状态（模块单例，demo 不引 Pinia）。
// 机制与设计 §5 对齐：显式选择写 <html data-theme>，tokens.css 据此钉住 color-scheme；
// 跟随系统移除属性，交还 light-dark() + prefers-color-scheme。
// 动画三态写 <html data-motion>（off 时令牌时长归零）。
// NConfigProvider 的浅深 theme 由 effectiveDark 驱动（见 naive-theme.ts）。
import { computed, ref, watch } from "vue";
import type { MotionMode, ThemeMode } from "../styles/tokens";

const THEME_KEY = "bilidd-theme";
const MOTION_KEY = "bilidd-motion";
const THEME_MODES = ["system", "light", "dark"] as const;
const MOTION_MODES = ["system", "on", "off"] as const;

const url = new URLSearchParams(window.location.search);

function readStored<T extends string>(key: string, valid: readonly T[], fallback: T): T {
  try {
    const v = localStorage.getItem(key);
    return v !== null && (valid as readonly string[]).includes(v) ? (v as T) : fallback;
  } catch {
    return fallback;
  }
}

function urlPick<T extends string>(name: string, valid: readonly T[]): T | null {
  const v = url.get(name);
  return v !== null && (valid as readonly string[]).includes(v) ? (v as T) : null;
}

// URL 参数仅供演示/截图（?theme=dark&motion=off）：本次会话生效，不写 localStorage。
const urlTheme = urlPick("theme", THEME_MODES);
const urlMotion = urlPick("motion", MOTION_MODES);

export const themeMode = ref<ThemeMode>(urlTheme ?? readStored(THEME_KEY, THEME_MODES, "system"));
export const motionMode = ref<MotionMode>(urlMotion ?? readStored(MOTION_KEY, MOTION_MODES, "system"));

// 系统偏好必须监听 change（系统随时切换）；只影响 system 态的解析结果。
const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");
export const systemDark = ref(darkQuery.matches);
darkQuery.addEventListener("change", (e) => {
  systemDark.value = e.matches;
});

/** 当前生效的深色与否：NConfigProvider :theme 与 naive-theme 选择据此切换。 */
export const effectiveDark = computed(() =>
  themeMode.value === "system" ? systemDark.value : themeMode.value === "dark",
);

function persist(key: string, value: string, isDefault: boolean, locked: boolean): void {
  if (locked) return;
  try {
    if (isDefault) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // 持久化失败不影响本次切换生效。
  }
}

function applyTheme(): void {
  const root = document.documentElement;
  if (themeMode.value === "system") root.removeAttribute("data-theme");
  else root.dataset.theme = themeMode.value;
  persist(THEME_KEY, themeMode.value, themeMode.value === "system", urlTheme !== null);
}

function applyMotion(): void {
  const root = document.documentElement;
  if (motionMode.value === "system") root.removeAttribute("data-motion");
  else root.dataset.motion = motionMode.value;
  persist(MOTION_KEY, motionMode.value, motionMode.value === "system", urlMotion !== null);
}

watch(themeMode, applyTheme, { immediate: true });
watch(motionMode, applyMotion, { immediate: true });

export function setTheme(m: ThemeMode): void {
  themeMode.value = m;
}
export function setMotion(m: MotionMode): void {
  motionMode.value = m;
}

// 跨标签页同步（含 clear() 的 key=null）。
window.addEventListener("storage", (e) => {
  if (e.key === THEME_KEY || e.key === null) {
    themeMode.value = urlTheme ?? readStored(THEME_KEY, THEME_MODES, "system");
  }
  if (e.key === MOTION_KEY || e.key === null) {
    motionMode.value = urlMotion ?? readStored(MOTION_KEY, MOTION_MODES, "system");
  }
});
