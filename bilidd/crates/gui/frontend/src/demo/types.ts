// 浏览器降级专用：夹具引擎内部任务形状（仅 demo/backend.ts 与 fixtures 使用）。
// 生产路径（isTauri）不经过这里——stores/views 只消费后端 TaskRow 投影。
export type DemoStatus = "queued" | "downloading" | "paused" | "merging" | "completed" | "failed";

export interface DemoTask {
  id: string;
  kind: "single" | "batch";
  bvid: string;
  title: string;
  up: string;
  coverSeed: string;
  /** 秒；批量组为 0。 */
  duration: number;
  status: DemoStatus;
  downloaded: number;
  /** null = 总量未知（不伪造百分比）。 */
  total: number | null;
  /** B/s，EMA 平滑后的展示速度。 */
  speed: number;
  /** 基准速度（夹具引擎用）。 */
  baseSpeed: number;
  qn: number;
  qnName: string;
  codec: string;
  container: string;
  dir: string;
  filename: string;
  failReason?: string;
  /** 自动重试倒计时（秒）；null/undefined = 不自动重试。 */
  autoRetryIn?: number | null;
  retries: number;
  createdAt: number;
  completedAt: number | null;
  parentId: string | null;
  childIds: string[];
  /** 合并阶段进度 0-100。 */
  mergeProgress: number;
  /** 夹具脚本：到 70% 失败一次（演示网络错误 + 自动重试）。 */
  scriptFail?: boolean;
}
