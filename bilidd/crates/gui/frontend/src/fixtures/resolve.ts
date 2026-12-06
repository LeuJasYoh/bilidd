// 解析夹具：单视频预览（真实档位，无假项）+ 批量清单（支持/不支持/已下载/解析失败）。
// 真实项目来自 resolve_preview / resolve_list IPC（G4 接入）。
const MiB = 1024 * 1024;

export interface QualityTier {
  qn: number;
  name: string;
  codec: string;
  bytes: number;
  /** 需要大会员（未登录/非会员时禁用并说明原因）。 */
  needVip?: boolean;
  /** 兼容性提示（8K/DV/HDR → 部分播放器不支持）。 */
  warn?: string;
}

export interface SinglePreview {
  bvid: string;
  title: string;
  up: string;
  duration: number;
  parts: number;
  coverSeed: string;
  tiers: QualityTier[];
}

/** 单视频示例：4K HDR（含会员档位与兼容性提示）。 */
export const singlePreview: SinglePreview = {
  bvid: "BV1city4K",
  title: "【4K HDR】城市夜景延时摄影 · 重制版",
  up: "影像记录者",
  duration: 754,
  parts: 3,
  coverSeed: "city4k",
  tiers: [
    { qn: 120, name: "4K 超清", codec: "HEVC", bytes: 1.21 * 1024 * MiB, needVip: true, warn: "HDR · 部分播放器不支持" },
    { qn: 116, name: "1080P 60帧", codec: "HEVC", bytes: 512 * MiB, needVip: true },
    { qn: 112, name: "1080P 高码率", codec: "AVC", bytes: 356 * MiB, needVip: true },
    { qn: 80, name: "1080P", codec: "AVC", bytes: 210 * MiB },
    { qn: 64, name: "720P", codec: "AVC", bytes: 128 * MiB },
    { qn: 32, name: "480P", codec: "AVC", bytes: 76 * MiB },
    { qn: 16, name: "360P", codec: "AVC", bytes: 41 * MiB },
  ],
};

/** 「已下载」示例：与任务夹具 t-done-city 同 BV，1080P 档已下载 → 置灰。 */
export const downloadedPreview: SinglePreview = {
  bvid: "BV1demo001",
  title: "城市夜景延时摄影合集",
  up: "影像记录者",
  duration: 754,
  parts: 1,
  coverSeed: "done-city",
  tiers: [
    { qn: 112, name: "1080P 高码率", codec: "AVC", bytes: 480 * MiB, needVip: true },
    { qn: 80, name: "1080P", codec: "AVC", bytes: 356 * MiB },
    { qn: 64, name: "720P", codec: "AVC", bytes: 210 * MiB },
    { qn: 32, name: "480P", codec: "AVC", bytes: 120 * MiB },
    { qn: 16, name: "360P", codec: "AVC", bytes: 68 * MiB },
  ],
};

export interface BatchTier {
  qn: number;
  name: string;
  codec: string;
  bytes: number;
}

export interface BatchItem {
  id: string;
  index: number;
  bvid: string;
  title: string;
  up: string;
  duration: number;
  supported: boolean;
  reason?: string;
  downloaded: boolean;
  tiers: BatchTier[];
  defaultQn: number;
  coverSeed: string;
}

export interface BatchFailure {
  index: number;
  title: string;
  reason: string;
}

export interface BatchManifest {
  listTitle: string;
  items: BatchItem[];
  failures: BatchFailure[];
}

function tiers(scale: number, hevc = false): BatchTier[] {
  return [
    { qn: 80, name: "1080P", codec: hevc ? "HEVC" : "AVC", bytes: Math.round(210 * scale) * MiB },
    { qn: 64, name: "720P", codec: "AVC", bytes: Math.round(128 * scale) * MiB },
    { qn: 32, name: "480P", codec: "AVC", bytes: Math.round(76 * scale) * MiB },
    { qn: 16, name: "360P", codec: "AVC", bytes: Math.round(41 * scale) * MiB },
  ];
}

function item(index: number, bvid: string, title: string, up: string, duration: number, scale: number, extra: Partial<BatchItem> = {}): BatchItem {
  return {
    id: `bi-${bvid}`,
    index,
    bvid,
    title,
    up,
    duration,
    supported: true,
    downloaded: false,
    tiers: tiers(scale, index % 3 === 0),
    defaultQn: 80,
    coverSeed: bvid,
    ...extra,
  };
}

/** 收藏夹清单示例：12 项（2 不支持、2 已下载）+ 1 项解析失败（显式清单）。 */
export const batchManifest: BatchManifest = {
  listTitle: "收藏夹：每周必看精选",
  items: [
    item(1, "BV1week01", "每周必看 #215 精选", "哔哩哔哩每周必看", 612, 1.0),
    item(2, "BV1week02", "科技美学 年度盘点", "科技美学", 900, 1.5),
    item(3, "BV1week03", "美食探店 合集", "盗月社", 480, 0.85, { downloaded: true }),
    item(4, "BV1week04", "旅行 Vlog：川西环线", "links", 1200, 1.2),
    item(5, "BV1week05", "手工耿 无用发明大全", "手工耿", 720, 1.1),
    item(6, "BV1week06", "互动视频：命运选择题", "互动剧场", 600, 1.0, { supported: false, reason: "互动视频暂不支持下载" }),
    item(7, "BV1week07", "罗翔说刑法 合集", "罗翔说刑法", 1800, 1.6),
    item(8, "BV1week08", "影视飓风 画质评测", "影视飓风", 960, 1.4),
    item(9, "BV1week09", "充电专属：幕后花絮", "某 UP 主", 420, 0.8, { supported: false, reason: "充电专属视频，无法解析" }),
    item(10, "BV1rust00", "编程教程：Rust 入门到实践", "码农高天", 5400, 1.9, { downloaded: true }),
    item(11, "BV1week11", "城市夜景延时摄影合集", "影像记录者", 754, 1.0),
    item(12, "BV1week12", "演唱会 全场中字", "音乐现场", 6600, 2.2),
  ],
  failures: [{ index: 13, title: "已失效的视频", reason: "视频已失效或已被删除（av170001）" }],
};

/** 多行链接示例中未知 BV 的兜底条目构造。 */
export function genericItem(bv: string, index: number): BatchItem {
  return item(index, bv, `视频 ${bv}`, "未知 UP 主", 300 + index * 60, 1.0);
}
