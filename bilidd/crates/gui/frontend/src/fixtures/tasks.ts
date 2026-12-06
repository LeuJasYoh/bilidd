// 任务夹具（设计 §7：排队/下载中/暂停/合并/完成/失败/未知总量/批量组）。
// 纯静态数据 + 少量脚本标记（scriptFail/autoRetryIn），由 demo/backend.ts 的夹具引擎推进。
// 仅浏览器降级使用；真 IPC 路径的任务数据来自后端 tasks_list。
import type { DemoTask } from "../demo/types";

const MiB = 1024 * 1024;
const GiB = 1024 * MiB;

type Seed = Partial<DemoTask> & Pick<DemoTask, "id" | "title" | "up">;

function mk(seed: Seed, now: number): DemoTask {
  return {
    kind: "single",
    bvid: "",
    coverSeed: seed.id,
    duration: 600,
    status: "queued",
    downloaded: 0,
    total: null,
    speed: 0,
    baseSpeed: 6 * MiB,
    qn: 80,
    qnName: "1080P",
    codec: "AVC",
    container: "mp4",
    dir: "D:\\Videos\\bilidd",
    filename: seed.title + ".mp4",
    retries: 0,
    createdAt: now,
    completedAt: null,
    parentId: null,
    childIds: [],
    mergeProgress: 0,
    ...seed,
  };
}

/** 构建一份全新夹具（重置演示用）。时间戳相对当前时刻。 */
export function buildTaskFixtures(): Record<string, DemoTask> {
  const now = Date.now();
  const min = 60_000;
  const list: Seed[] = [
    // 批量组：收藏夹（4 个子任务，聚合行可展开）
    { id: "batch-weekly", kind: "batch", title: "收藏夹：每周必看精选", up: "4 个视频", coverSeed: "weekly", duration: 0, qnName: "多档位", codec: "—", createdAt: now - 2 * min, childIds: ["bw-1", "bw-2", "bw-3", "bw-4"], downloaded: 388 * MiB, total: 970 * MiB, status: "queued" },
    { id: "bw-1", parentId: "batch-weekly", title: "每周必看 #215 精选", up: "哔哩哔哩每周必看", bvid: "BV1week01", duration: 612, total: 210 * MiB, createdAt: now - 2 * min },
    { id: "bw-2", parentId: "batch-weekly", title: "科技美学 年度盘点", up: "科技美学", bvid: "BV1week02", duration: 900, total: 320 * MiB, createdAt: now - 2 * min },
    { id: "bw-3", parentId: "batch-weekly", title: "美食探店 合集", up: "盗月社", bvid: "BV1week03", duration: 480, total: 180 * MiB, downloaded: 180 * MiB, status: "completed", createdAt: now - 2 * min, completedAt: now - 20 * min },
    { id: "bw-4", parentId: "batch-weekly", title: "旅行 Vlog：川西环线", up: "links", bvid: "BV1week04", duration: 1200, total: 260 * MiB, downloaded: 208 * MiB, status: "paused", createdAt: now - 2 * min },
    // 下载中 ×3（恰好占满默认并发 3）
    { id: "t-city4k", title: "【4K HDR】城市夜景延时摄影 · 重制版", up: "影像记录者", bvid: "BV1city4K", coverSeed: "city4k", duration: 754, status: "downloading", qn: 120, qnName: "4K 超清", codec: "HEVC", total: 1.21 * GiB, downloaded: 0.452 * 1.21 * GiB, baseSpeed: 9 * MiB, speed: 9 * MiB, createdAt: now - 3 * min },
    { id: "t-live", title: "直播回放 · 深夜电台（总量未知）", up: "直播姬", bvid: "BV1live00", coverSeed: "live", duration: 7200, status: "downloading", total: null, downloaded: 23.4 * MiB, baseSpeed: 6 * MiB, speed: 6 * MiB, createdAt: now - 4 * min },
    { id: "t-fail-net", title: "纪录片：蓝色星球 第二季 01", up: "纪录片之家", bvid: "BV1doc001", coverSeed: "doc", duration: 3000, status: "downloading", total: 480 * MiB, downloaded: 0.55 * 480 * MiB, baseSpeed: 8 * MiB, speed: 8 * MiB, scriptFail: true, createdAt: now - 5 * min },
    // 排队 ×2
    { id: "t-piano", title: "【Hi-Res】钢琴即兴合集", up: "琴键上的猫", bvid: "BV1piano0", coverSeed: "piano", duration: 2400, qn: 0, qnName: "Hi-Res 无损", codec: "FLAC", container: "m4a", total: 88 * MiB, createdAt: now - 6 * min },
    { id: "t-doc", title: "电影：流浪地球 2", up: "影视飓风", bvid: "BV1movie0", coverSeed: "movie", duration: 10380, qn: 116, qnName: "1080P 60帧", codec: "HEVC", total: 1.8 * GiB, createdAt: now - 7 * min },
    // 暂停（保留断点）
    { id: "t-game", title: "游戏实况 精选剪辑", up: "老番茄", bvid: "BV1game00", coverSeed: "game", duration: 1500, status: "paused", total: 640 * MiB, downloaded: 0.623 * 640 * MiB, createdAt: now - 8 * min },
    // 合并中
    { id: "t-concert", title: "演唱会 全场中字", up: "音乐现场", bvid: "BV1concert", coverSeed: "concert", duration: 6600, status: "merging", mergeProgress: 35, total: 2.4 * GiB, downloaded: 2.4 * GiB, createdAt: now - 10 * min },
    // 失败：自动重试倒计时（网络类错误）
    { id: "t-fail-retry", title: "番剧：间谍过家家 第 12 话", up: "番剧搬运工", bvid: "BV1anime0", coverSeed: "anime", duration: 1440, status: "failed", failReason: "网络错误：连接被重置", autoRetryIn: 8, retries: 1, total: 220 * MiB, downloaded: 0.34 * 220 * MiB, createdAt: now - 12 * min },
    // 失败：不可自动重试（权限类错误，原因可见）
    { id: "t-fail-vip", title: "【8K】风光摄影 极致画质", up: "影像记录者", bvid: "BV1photo8k", coverSeed: "photo", duration: 900, status: "failed", failReason: "清晰度受限：该档位需要大会员登录", qn: 127, qnName: "8K 超高清", codec: "AV1", total: 900 * MiB, createdAt: now - 15 * min },
    // 完成 ×3（BV1demo001 与下载页「已下载示例」同 BV；BV1week03/BV1rust00 与批量清单条目同 BV → 身份化已下载检测）
    { id: "t-done-week3", title: "美食探店 合集", up: "盗月社", bvid: "BV1week03", coverSeed: "week3", duration: 480, status: "completed", total: 180 * MiB, downloaded: 180 * MiB, createdAt: now - 40 * min, completedAt: now - 38 * min },
    { id: "t-done-city", title: "城市夜景延时摄影合集", up: "影像记录者", bvid: "BV1demo001", coverSeed: "done-city", duration: 754, status: "completed", total: 356 * MiB, downloaded: 356 * MiB, createdAt: now - 30 * min, completedAt: now - 28 * min },
    { id: "t-done-rust", title: "编程教程：Rust 入门到实践", up: "码农高天", bvid: "BV1rust00", coverSeed: "rust", duration: 5400, status: "completed", total: 1.1 * GiB, downloaded: 1.1 * GiB, createdAt: now - 60 * min, completedAt: now - 55 * min },
  ];
  const out: Record<string, DemoTask> = {};
  for (const seed of list) out[seed.id] = mk(seed, now);
  return out;
}
