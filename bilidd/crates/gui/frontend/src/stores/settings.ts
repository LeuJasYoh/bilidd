// 设置 store（真 IPC）：config_show 渲染 9 键 + 来源，config_set 落盘（下次启动生效），
// config_path 给数据根/配置文件路径，pick_dir 原生选目录。
// 主题/动画三态在 stores/theme.ts（v1 localStorage 记忆；后端 prefs 持久化后置）。
// 命名模板/并发/分层/跳过已完成是「会话级下载默认」：后端 config 无这些键，
// 它们随每次入队 opts 发送（DownloadOptions），不做持久化。
import { computed, reactive } from "vue";
import { asCommandError, invoke, isTauri } from "../ipc/client";
import type { ConfigPathView, ConfigRow, PickDirView } from "../ipc/types";
import { pushToast } from "./toast";

/** 后端配置键集合（gui/src/config.rs CONFIG_KEYS，顺序即展示顺序）。 */
export const CONFIG_KEYS = [
  "proxy", "limit_rate", "qn", "codec", "audio", "output_dir", "ffmpeg_path", "vault", "on_conflict",
] as const;
export type ConfigKey = (typeof CONFIG_KEYS)[number];

export const configState = reactive({
  rows: {} as Record<string, ConfigRow>,
  path: null as ConfigPathView | null,
  loading: false,
  error: "",
  ready: false,
});

/** 会话级下载默认（随入队 opts 发送；刷新页面回默认，后端 prefs 后置）。 */
export const session = reactive({
  nameTemplate: "{title} - {owner} [{qn}]",
  /** 批量并发：driver 风控保守上限 3（BatchOptions clamp 1..=3）。 */
  concurrency: 2,
  listSubdir: true,
  ownerSubdir: false,
  skipCompleted: true,
});

export async function initSettings(): Promise<void> {
  configState.loading = true;
  try {
    const rows = await invoke<ConfigRow[]>("config_show");
    const map: Record<string, ConfigRow> = {};
    for (const row of rows) map[row.key] = row;
    configState.rows = map;
    configState.path = await invoke<ConfigPathView>("config_path");
    configState.ready = true;
    configState.error = "";
  } catch (error) {
    configState.error = asCommandError(error).message;
  } finally {
    configState.loading = false;
  }
}

/** 写一个配置键（value=null 重置默认）。返回是否成功。 */
export async function setConfig(key: ConfigKey, value: unknown, silent = false): Promise<boolean> {
  try {
    const row = await invoke<ConfigRow>("config_set", { request: { key, value } });
    configState.rows[key] = row;
    if (!silent) {
      pushToast(
        "info",
        value == null ? "已恢复默认" : "已保存",
        isTauri ? "下次启动生效（输出目录随每次入队即时生效）" : "浏览器演示不落盘",
      );
    }
    return true;
  } catch (error) {
    pushToast("error", "保存失败", asCommandError(error).message);
    return false;
  }
}

/** 当前输出目录（config output_dir 生效值）。 */
export const outDir = computed(() => {
  const v = configState.rows.output_dir?.value;
  return typeof v === "string" ? v : "";
});

/** 全局限速（后端 B/s；界面 MiB/s 编辑）。 */
export const limitMiB = computed(() => {
  const v = configState.rows.limit_rate?.value;
  return typeof v === "number" ? Math.round((v / (1024 * 1024)) * 100) / 100 : 0;
});

/** 原生选目录（真 IPC）；浏览器演示返回 null，由视图走预设 popover。 */
export async function pickDirectory(): Promise<string | null> {
  if (!isTauri) return null;
  try {
    const result = await invoke<PickDirView>("pick_dir", {
      request: { title: "选择下载目录", initial_dir: outDir.value || null },
    });
    return result.path;
  } catch (error) {
    pushToast("error", "选择目录失败", asCommandError(error).message);
    return null;
  }
}

/** 演示预设目录（仅浏览器降级 popover 用）。 */
export const presetDirs = ["D:\\Videos\\bilidd", "C:\\Users\\23500\\Downloads", "E:\\Media\\bilibili"];
