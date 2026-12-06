// 设置 store（夹具值，交互即时生效但不落盘；真实项目 config_show/config_set）。
// 主题/动画三态在 stores/theme.ts（真切换）；这里放下载/网络/凭证/工具偏好。
import { reactive } from "vue";

export type ConflictPolicy = "ask" | "skip" | "continue";
export type ProxyMode = "direct" | "system" | "custom";
export type CredentialBackend = "file" | "keyring";
export type FfmpegSource = "bundled" | "path" | "custom";
export type BatchType = "merge" | "video" | "audio";

export interface Settings {
  outDir: string;
  nameTemplate: string;
  listSubdir: boolean;
  ownerSubdir: boolean;
  concurrency: number;
  /** 全局限速 MiB/s；0 = 不限速。 */
  speedLimit: number;
  onConflict: ConflictPolicy;
  skipCompleted: boolean;
  proxyMode: ProxyMode;
  proxyUrl: string;
  credentialBackend: CredentialBackend;
  ffmpegSource: FfmpegSource;
  ffmpegPath: string;
  batchType: BatchType;
  batchCodec: string;
  batchAudio: string;
}

export const DEFAULT_OUT_DIR = "D:\\Videos\\bilidd";

export const settings = reactive<Settings>({
  outDir: DEFAULT_OUT_DIR,
  nameTemplate: "{title} - {up} [{qn}]",
  listSubdir: true,
  ownerSubdir: false,
  concurrency: 3,
  speedLimit: 0,
  onConflict: "ask",
  skipCompleted: true,
  proxyMode: "direct",
  proxyUrl: "",
  credentialBackend: "file",
  ffmpegSource: "bundled",
  ffmpegPath: "",
  batchType: "merge",
  batchCodec: "auto",
  batchAudio: "auto",
});

/** 「更改目录」的预设候选（真实项目走 pick_dir 原生对话框）。 */
export const presetDirs = [DEFAULT_OUT_DIR, "C:\\Users\\23500\\Downloads", "E:\\Media\\bilibili"];
