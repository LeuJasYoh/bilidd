#!/usr/bin/env node
// fetch-ffmpeg.mjs — 为安装包准备静态 LGPL ffmpeg（D7：ffmpeg 永远自带，bundle/ 随安装包释放）。
//
// 用法：node scripts/fetch-ffmpeg.mjs [--force]
//   默认：vendor/ffmpeg-static/ffmpeg.exe 已存在且 sha256 与 pin 一致 → 跳过下载，仅跑自检。
//   --force：忽略缓存与已有 exe，强制重新下载。
//   失败（下载/sha256/解压/许可证门禁/自检任一环节）→ 退出码非 0。
//
// ── 选型与 pin（确定性版本，勿用滚动的 latest 标签）────────────────────────────
// 构建方：BtbN/FFmpeg-Builds（GitHub 已转移至 FFmpeg-Builds/FFmpeg-Builds，旧 URL 自动重定向；
//         本脚本 pin 的 BtbN URL 于 2026-12-07 实测 HTTP 200，Content-Length=171084773；
//         直连不稳定，实测经系统代理可达，见下方验证记录）。
// 变体：win64-lgpl（静态单文件 exe，无 DLL 依赖；LGPL 变体不含 GPL 组件，规避 GPL 传染）。
// 资产：ffmpeg-n8.1.4-win64-lgpl-8.1.zip —— FFmpeg 稳定发行版 n8.1.4（release/8.1 分支），
//       取自不可变的日期标签 autobuild-2026-12-03-12-48（master-latest / n9.1 为滚动开发版，不选）。
// 许可证事实（供 notices 引用，实测自 ffmpeg -version，见下方验证记录）：
//   * configure 不含 --enable-gpl、不含 --enable-nonfree（脚本内有硬门禁，含则直接失败）。
//   * 源码对应：构建脚本 https://github.com/BtbN/FFmpeg-Builds （tag autobuild-2026-12-03-12-48）
//     + FFmpeg 上游 https://github.com/FFmpeg/FFmpeg tag n8.1.4（commit 见验证记录）。
//   * 静态链接意味着分发 exe 时须随附 LGPL 文本与源码获取途径（notices 文本由他人负责）。
//
// ── 验证记录（2026-12-07 本机实测，Windows / Node v24.22.1）─────────────────────
// 网络：github.com:443 直连不稳定（bootstrap 时 TCP 不通，Test-NetConnection/curl 均失败；
//       复跑时探测又可达）。脚本先试直连，不通则自动检测系统代理 127.0.0.1:7897（注册表
//       ProxyEnable=1）并以 NODE_USE_ENV_PROXY=1 重 exec。资产 URL 经代理 HEAD 实测 HTTP 200，
//       Content-Length=171084773；BtbN 旧 org URL 与新 org（FFmpeg-Builds/FFmpeg-Builds）均可达。
// 下载：zip 171084773 bytes，sha256=d81f1df9a5a09e246d64e8b92e9f674bb05bde97765f7a2e4c138c0c1f6d003b
// 解压：zip 内 ffmpeg-n8.1.4-win64-lgpl-8.1/bin/ffmpeg.exe → vendor/ffmpeg-static/ffmpeg.exe，
//       134102016 bytes（127.9 MiB），sha256=8965cba9e2bd199234a76853726b962ed74c2d4ff841d7fdceb67ac48b071d0a，
//       CRC32 校验通过；exe 在旁边无任何 DLL 的 vendor 目录内独立运行（静态自包含实证）。
// -version 首行（原文）：ffmpeg version n8.1.4-20261203 Copyright (c) 2000-2026 the FFmpeg developers
//       release 标签构建显示 n8.1.4-<builddate>（extra-version=20261203），无 master 构建的
//       N-xxxxx-g<hash> 形式；上游 commit 以 FFmpeg/FFmpeg tag n8.1.4 为准（GitHub API 实测）：
//       commit b591b1fc0f69af869a2462963b96ef8aeeb456b6（annotated tag 对象 c76d21d928d5f6e10e3c7c896ce0c29681baacff）。
// configure 关键事实（全文见 vendor/ffmpeg-static/verification.json）：
//       无 --enable-gpl、无 --enable-nonfree（脚本硬门禁，含则失败）；含 --enable-version3（LGPLv3+）；
//       显式 --disable-libx264 --disable-libx265 --disable-libxvid --disable-libxavs2
//           --disable-libvidstab --disable-librubberband（GPL 组件全部剔除）；
//       含原生 mpeg4/aac 编码器（自检用）；无 libx264，自检勿改 x264。
// 自检（lavfi → -c copy → 全解码）：testsrc2 2s 320x240@25 → mpeg4；sine 440Hz 2s → aac；
//       -c copy 合并 merged.mp4 后 ffmpeg -i + -f null 全解码通过（静态包不带 ffprobe，用 ffmpeg 验证）：
//       Duration: 00:00:02.00, start: 0.000000, bitrate: 958 kb/s；
//       Stream #0:0 Video: mpeg4 (Simple Profile) (mp4v), yuv420p, 320x240, 25 fps；
//       Stream #0:1 Audio: aac (LC) (mp4a), 44100 Hz, mono。
//       产物保留：vendor/ffmpeg-static/.selftest/{video.mp4,audio.m4a,merged.mp4}。
// 门禁：bootstrap 运行退出码 0；pin 回填后复跑（无 --force）走「exe sha256 命中 → 跳过下载 →
//       许可证门禁 + 自检」快路径，退出码 0；verification.json 已生成。
//       --force 重下门禁因 GitHub 大资产停滞被 lead 中止；随后从已验证备份恢复 exe，
//       Get-FileHash 与 pin 一致（8965cba9…），清理 .cache 的 .part/.bak，恢复后无 --force
//       复跑快路径退出码 0（幂等实证：exe 在位且 sha 命中即不触网下载）。
// 下游闭环（p3-nsis 实测回执，2026-12-07）：tauri-build 复制到 target/debug/bundle/ffmpeg.exe
//       的副本 sha256 与本 pin 一致；cargo build -p gui --features custom-protocol exit 0；
//       makensis 3.13 用本 exe 作 payload 编译安装器模板通过，LZMA 后约 41.7MB。
// notices 提示（文本他人写）：静态 LGPL 分发需随附 LGPL 文本与源码获取途径；源码对应
//       BtbN/FFmpeg-Builds tag autobuild-2026-12-03-12-48 + FFmpeg/FFmpeg tag n8.1.4（commit 见上）。
//
// 产物：bilidd/vendor/ffmpeg-static/ffmpeg.exe（根 .gitignore 的 /bilidd/vendor/ 已忽略全部产物；
//       目录内另备 .gitignore 双保险。仅本脚本入库）。
// 自检产物保留在 vendor/ffmpeg-static/.selftest/（lavfi mpeg4+aac → -c copy 合并 mp4 → 全解码验证）。
// 注意：LGPL 构建无 libx264，自检用原生 mpeg4/aac 编码器，勿改 x264。

import { createHash } from 'node:crypto';
import { createReadStream, existsSync, mkdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { inflateRawSync } from 'node:zlib';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawn, execFileSync } from 'node:child_process';
import net from 'node:net';
import { Readable, Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { createWriteStream } from 'node:fs';

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const vendorDir = join(repoRoot, 'vendor', 'ffmpeg-static');
const exePath = join(vendorDir, 'ffmpeg.exe');
const cacheDir = join(vendorDir, '.cache');
const selftestDir = join(vendorDir, '.selftest');

// ── pin 常量（首次 bootstrap 运行后回填；null = bootstrap 模式：计算并打印 sha，不做校验）──
const ASSET_URL = 'https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-12-03-12-48/ffmpeg-n8.1.4-win64-lgpl-8.1.zip';
const ASSET_NAME = 'ffmpeg-n8.1.4-win64-lgpl-8.1.zip';
const ZIP_SHA256 = 'd81f1df9a5a09e246d64e8b92e9f674bb05bde97765f7a2e4c138c0c1f6d003b'; // 2026-12-07 下载实测（171084773 bytes）
const EXE_SHA256 = '8965cba9e2bd199234a76853726b962ed74c2d4ff841d7fdceb67ac48b071d0a'; // 2026-12-07 解压实测（134102016 bytes）

const force = process.argv.includes('--force');
if (process.argv.includes('--help') || process.argv.includes('-h')) {
  console.log('用法: node scripts/fetch-ffmpeg.mjs [--force]  （详见脚本头注释）');
  process.exit(0);
}
const unknown = process.argv.slice(2).filter(a => a !== '--force');
if (unknown.length) { console.error('未知参数: ' + unknown.join(' ')); process.exit(1); }

const log = (...a) => console.log('[fetch-ffmpeg]', ...a);
const die = (msg) => { console.error('[fetch-ffmpeg] 失败: ' + msg); process.exit(1); };

// ── 网络路由：先试直连；直连不通则自动检测用户系统代理（Windows 注册表 IE 设置）。
//    Node 内置 fetch 不读系统代理；Node>=24 支持 NODE_USE_ENV_PROXY=1 + HTTPS_PROXY 环境变量，
//    故检测到代理后带代理 env 重 exec 自身一次（FETCH_FFMPEG_PROXY_APPLIED 防循环）。
//    实测（2026-12-07，本机）：直连不稳定（bootstrap 时 TCP 不通，复跑时探测又可达）；系统代理 127.0.0.1:7897 可达。
function systemProxy() {
  try {
    const key = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings';
    const en = execFileSync('reg', ['query', key, '/v', 'ProxyEnable'], { encoding: 'utf8', windowsHide: true });
    if (!/ProxyEnable\s+REG_DWORD\s+0x1/i.test(en)) return null;
    const sv = execFileSync('reg', ['query', key, '/v', 'ProxyServer'], { encoding: 'utf8', windowsHide: true });
    const m = sv.match(/ProxyServer\s+REG_SZ\s+(.+)/i);
    if (!m) return null;
    let v = m[1].trim();
    if (v.includes('=')) { // 分协议形式 http=host:port;https=host:port
      const segs = v.split(';').map(s => s.trim());
      const seg = segs.find(s => /^https=/i.test(s)) || segs.find(s => /^http=/i.test(s));
      if (!seg) return null;
      v = seg.split('=').slice(1).join('=');
    }
    if (!v) return null;
    return /^https?:\/\//i.test(v) ? v : 'http://' + v;
  } catch { return null; }
}

function tcpReachable(host, port, ms = 4000) {
  return new Promise(resolve => {
    const s = net.connect({ host, port });
    const done = ok => { s.destroy(); resolve(ok); };
    s.setTimeout(ms, () => done(false));
    s.once('connect', () => done(true));
    s.once('error', () => done(false));
  });
}

if (!process.env.FETCH_FFMPEG_PROXY_APPLIED) {
  const envProxy = process.env.HTTPS_PROXY || process.env.https_proxy || process.env.HTTP_PROXY || process.env.http_proxy || process.env.ALL_PROXY || process.env.all_proxy || null;
  let proxy = envProxy;
  if (proxy) log('使用环境变量代理: ' + proxy);
  else if (await tcpReachable('github.com', 443, 4000)) log('直连 github.com:443 可达，走直连');
  else {
    proxy = systemProxy();
    if (proxy) log('直连不可达，检测到系统代理: ' + proxy + '（Node>=24 NODE_USE_ENV_PROXY 重 exec 启用）');
    else log('直连不可达且未检测到系统代理，仍尝试直连（可能失败；可设 HTTPS_PROXY 环境变量）');
  }
  if (proxy) {
    let code;
    try {
      code = await new Promise((resolve, reject) => {
        const child = spawn(process.execPath, [fileURLToPath(import.meta.url), ...process.argv.slice(2)], {
          stdio: 'inherit', windowsHide: true,
          env: { ...process.env, NODE_USE_ENV_PROXY: '1', HTTPS_PROXY: proxy, HTTP_PROXY: proxy, NO_PROXY: '', FETCH_FFMPEG_PROXY_APPLIED: '1' },
        });
        child.on('close', resolve);
        child.on('error', reject);
      });
    } catch (e) { die('代理子进程启动失败: ' + e.message); }
    process.exit(code ?? 1);
  }
}

async function sha256File(p) {
  const h = createHash('sha256');
  for await (const chunk of createReadStream(p)) h.update(chunk);
  return h.digest('hex');
}

// ── 下载（直连优先；Node fetch 自动跟随 GitHub → objects.githubusercontent.com 重定向）──
async function download(url, dest) {
  const part = dest + '.part';
  const res = await fetch(url, { redirect: 'follow', signal: AbortSignal.timeout(20 * 60 * 1000) });
  if (!res.ok || !res.body) throw new Error('HTTP ' + res.status + ' ' + url);
  const total = Number(res.headers.get('content-length') || 0);
  let got = 0, lastPrint = 0;
  const counter = new Transform({
    transform(chunk, _enc, cb) { got += chunk.length; if (got - lastPrint > 32 * 1024 * 1024) { lastPrint = got; log('下载中 ' + (got / 1048576).toFixed(0) + ' MiB' + (total ? ' / ' + (total / 1048576).toFixed(0) + ' MiB' : '')); } cb(null, chunk); }
  });
  await pipeline(Readable.fromWeb(res.body), counter, createWriteStream(part));
  if (total && got !== total) throw new Error('下载不完整: ' + got + ' != ' + total);
  renameSync(part, dest);
  return got;
}

async function ensureZip() {
  mkdirSync(cacheDir, { recursive: true });
  const zipPath = join(cacheDir, ASSET_NAME);
  if (force) { rmSync(zipPath, { force: true }); rmSync(exePath, { force: true }); }
  if (existsSync(zipPath)) {
    const sha = await sha256File(zipPath);
    if (!ZIP_SHA256 || sha === ZIP_SHA256) { log('复用缓存 zip: ' + zipPath); return { zipPath, sha }; }
    log('缓存 zip sha256 与 pin 不符，删除重下: ' + sha);
    rmSync(zipPath, { force: true });
  }
  let lastErr;
  for (let attempt = 1; attempt <= 3; attempt++) {
    try {
      log('下载 (' + attempt + '/3): ' + ASSET_URL);
      const bytes = await download(ASSET_URL, zipPath);
      const sha = await sha256File(zipPath);
      if (ZIP_SHA256 && sha !== ZIP_SHA256) { rmSync(zipPath, { force: true }); die('zip sha256 与 pin 不符（资产可能被替换？）\n  期望 ' + ZIP_SHA256 + '\n  实际 ' + sha); }
      log('zip 就绪: ' + bytes + ' bytes, sha256=' + sha);
      return { zipPath, sha };
    } catch (e) { lastErr = e; log('下载出错: ' + e.message); rmSync(zipPath + '.part', { force: true }); }
  }
  throw lastErr;
}

// ── 最小 zip 解压器（中央目录定位 + raw inflate + CRC32 校验；无第三方依赖）──
const CRC_TABLE = (() => { const t = new Uint32Array(256); for (let n = 0; n < 256; n++) { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; t[n] = c >>> 0; } return t; })();
function crc32(buf) { let c = 0xffffffff; for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; }

function extractFfmpegExe(zipPath) {
  const buf = readFileSync(zipPath);
  let eocd = -1;
  for (let i = buf.length - 22; i >= Math.max(0, buf.length - 22 - 65535); i--) {
    if (buf.readUInt32LE(i) === 0x06054b50) { eocd = i; break; }
  }
  if (eocd < 0) throw new Error('zip EOCD 未找到');
  const entries = buf.readUInt16LE(eocd + 10);
  const cdOffset = buf.readUInt32LE(eocd + 16);
  if (cdOffset === 0xffffffff || entries === 0xffff) throw new Error('zip64 不支持（本资产不应出现）');
  let p = cdOffset, target = null;
  for (let n = 0; n < entries; n++) {
    if (buf.readUInt32LE(p) !== 0x02014b50) throw new Error('中央目录签名损坏 @' + p);
    const method = buf.readUInt16LE(p + 10);
    const crc = buf.readUInt32LE(p + 16);
    const compSize = buf.readUInt32LE(p + 20);
    const uncompSize = buf.readUInt32LE(p + 24);
    const nameLen = buf.readUInt16LE(p + 28), extraLen = buf.readUInt16LE(p + 30), commentLen = buf.readUInt16LE(p + 32);
    const localOffset = buf.readUInt32LE(p + 42);
    const name = buf.toString('utf8', p + 46, p + 46 + nameLen);
    if (/(^|\/)bin\/ffmpeg\.exe$/.test(name)) target = { name, method, crc, compSize, uncompSize, localOffset };
    p += 46 + nameLen + extraLen + commentLen;
  }
  if (!target) throw new Error('zip 内未找到 bin/ffmpeg.exe');
  if (buf.readUInt32LE(target.localOffset) !== 0x04034b50) throw new Error('local header 签名损坏');
  const dataStart = target.localOffset + 30 + buf.readUInt16LE(target.localOffset + 26) + buf.readUInt16LE(target.localOffset + 28);
  const comp = buf.subarray(dataStart, dataStart + target.compSize);
  let out;
  if (target.method === 0) out = Buffer.from(comp);
  else if (target.method === 8) out = inflateRawSync(comp, { maxOutputLength: target.uncompSize });
  else throw new Error('不支持的压缩方法 ' + target.method);
  if (out.length !== target.uncompSize) throw new Error('解压大小不符');
  if (crc32(out) !== target.crc) throw new Error('解压 CRC32 校验失败');
  log('解出 ' + target.name + ' → ' + exePath + ' (' + out.length + ' bytes)');
  mkdirSync(vendorDir, { recursive: true });
  writeFileSync(exePath, out);
}

// ── 运行 ffmpeg 并收集输出（cwd=vendorDir：旁边无任何 DLL，跑通即证明静态自包含）──
function runFfmpeg(args, timeoutMs = 120000) {
  return new Promise((resolve, reject) => {
    const child = spawn(exePath, ['-nostdin', '-hide_banner', '-nostats', ...args], { cwd: vendorDir, windowsHide: true });
    let stdout = '', stderr = '';
    const timer = setTimeout(() => { child.kill('SIGKILL'); reject(new Error('ffmpeg 超时: ' + args.join(' '))); }, timeoutMs);
    child.stdout.on('data', d => { stdout += d; });
    child.stderr.on('data', d => { stderr += d; });
    child.on('error', e => { clearTimeout(timer); reject(e); });
    child.on('close', code => { clearTimeout(timer); resolve({ code, stdout, stderr }); });
  });
}

async function selftest() {
  rmSync(selftestDir, { recursive: true, force: true });
  mkdirSync(selftestDir, { recursive: true });
  const video = join(selftestDir, 'video.mp4');
  const audio = join(selftestDir, 'audio.m4a');
  const merged = join(selftestDir, 'merged.mp4');

  // 1) lavfi 生成 mpeg4 视频（原生编码器，LGPL 安全；勿用 x264）
  let r = await runFfmpeg(['-y', '-f', 'lavfi', '-i', 'testsrc2=duration=2:size=320x240:rate=25', '-c:v', 'mpeg4', '-q:v', '5', video]);
  if (r.code !== 0 || !existsSync(video)) die('lavfi mpeg4 视频生成失败 (code=' + r.code + ')\n' + r.stderr.slice(-2000));
  // 2) lavfi 生成 aac 音频
  r = await runFfmpeg(['-y', '-f', 'lavfi', '-i', 'sine=frequency=440:sample_rate=44100:duration=2', '-c:a', 'aac', '-b:a', '128k', audio]);
  if (r.code !== 0 || !existsSync(audio)) die('lavfi aac 音频生成失败 (code=' + r.code + ')\n' + r.stderr.slice(-2000));
  // 3) -c copy 合并 mp4（产品合并链路同款）
  r = await runFfmpeg(['-y', '-i', video, '-i', audio, '-c', 'copy', merged]);
  if (r.code !== 0 || !existsSync(merged)) die('-c copy 合并失败 (code=' + r.code + ')\n' + r.stderr.slice(-2000));
  // 4) 全解码验证可播放（静态包不带 ffprobe，用 ffmpeg -i + -f null 解码；时长/流一并检查）
  r = await runFfmpeg(['-i', merged, '-f', 'null', '-']);
  if (r.code !== 0) die('合并产物解码失败 (code=' + r.code + ')\n' + r.stderr.slice(-2000));
  const dur = r.stderr.match(/Duration:\s*(\d{2}):(\d{2}):(\d{2}(?:\.\d+)?)/);
  const seconds = dur ? Number(dur[1]) * 3600 + Number(dur[2]) * 60 + Number(dur[3]) : NaN;
  const hasVideo = /Video: mpeg4/.test(r.stderr);
  const hasAudio = /Audio: aac/.test(r.stderr);
  if (!(seconds >= 1.8 && seconds <= 2.3) || !hasVideo || !hasAudio) {
    die('合并产物校验不通过: duration=' + seconds + 's video(mpeg4)=' + hasVideo + ' audio(aac)=' + hasAudio + '\n' + r.stderr.slice(-2000));
  }
  const evidence = r.stderr.split('\n').filter(l => /Input #0|Duration:|Stream #0:/.test(l)).map(l => l.trim());
  log('自检通过: -c copy 合并产物全解码 OK, duration=' + seconds.toFixed(2) + 's, 流=mpeg4+aac');
  for (const l of evidence) log('  ' + l);
  log('自检产物: ' + merged);
  return { durationSeconds: seconds, streams: ['mpeg4 (video)', 'aac (audio)'], mergedPath: merged, probeEvidence: evidence };
}

// ── 主流程 ──
const bootstrap = !ZIP_SHA256 || !EXE_SHA256;
if (bootstrap) log('bootstrap 模式：pin 常量为 null，本次计算并打印 sha256，跑完后请回填脚本常量');
mkdirSync(vendorDir, { recursive: true });

let zipSha = ZIP_SHA256, exeSha = EXE_SHA256, zipBytes = null;
const exeAlreadyPinned = !force && existsSync(exePath) && EXE_SHA256 && (await sha256File(exePath)) === EXE_SHA256;
if (exeAlreadyPinned) {
  log('exe 已在位且 sha256 与 pin 一致，跳过下载: ' + exePath);
} else {
  const z = await ensureZip();
  zipSha = z.sha; zipBytes = statSync(z.zipPath).size;
  extractFfmpegExe(z.zipPath);
  exeSha = await sha256File(exePath);
  if (EXE_SHA256 && exeSha !== EXE_SHA256) die('exe sha256 与 pin 不符\n  期望 ' + EXE_SHA256 + '\n  实际 ' + exeSha);
  rmSync(z.zipPath, { force: true }); // 解压校验完毕即删 zip，省磁盘（--force 可重下）
  log('已删除缓存 zip（如需离线重跑请保留缓存或重新下载）');
}
if (!existsSync(exePath)) die('ffmpeg.exe 不存在');
const exeBytes = statSync(exePath).size;

// -version + 许可证硬门禁
const ver = await runFfmpeg(['-version']);
if (ver.code !== 0) die('ffmpeg -version 运行失败 (code=' + ver.code + ')\n' + ver.stderr.slice(-2000));
const versionLine = ver.stdout.split('\n')[0].trim();
const cfgMatch = ver.stdout.match(/configuration: (.*)/);
const configuration = cfgMatch ? cfgMatch[1].trim() : '';
log(versionLine);
log('configuration: ' + configuration);
if (/--enable-gpl(\s|$)/.test(configuration)) die('许可证门禁：configure 含 --enable-gpl，不是 LGPL 构建！');
if (/--enable-nonfree(\s|$)/.test(configuration)) die('许可证门禁：configure 含 --enable-nonfree！');
log('许可证门禁通过: 无 --enable-gpl / --enable-nonfree（LGPL 静态构建）');

const st = await selftest();

const record = {
  fetchedAt: new Date().toISOString(),
  assetUrl: ASSET_URL, assetName: ASSET_NAME,
  zipSha256: zipSha, zipBytes,
  exePath, exeSha256: exeSha, exeBytes,
  versionLine, configuration,
  license: { variant: 'win64-lgpl-static', enableGpl: false, enableNonfree: false, buildRepo: 'https://github.com/BtbN/FFmpeg-Builds (→ FFmpeg-Builds/FFmpeg-Builds)', buildTag: 'autobuild-2026-12-03-12-48', upstream: 'FFmpeg/FFmpeg tag n8.1.4' },
  selftest: st,
};
writeFileSync(join(vendorDir, 'verification.json'), JSON.stringify(record, null, 2) + '\n');

console.log('\n========== 摘要 ==========');
log('exe: ' + exePath + ' (' + exeBytes + ' bytes = ' + (exeBytes / 1048576).toFixed(1) + ' MiB)');
log('zip sha256: ' + zipSha);
log('exe sha256: ' + exeSha);
log('版本: ' + versionLine);
log('自检: mpeg4+aac → -c copy → 全解码 OK (' + st.durationSeconds.toFixed(2) + 's)');
log('验证记录: ' + join(vendorDir, 'verification.json'));
if (bootstrap) {
  console.log('\n!!! bootstrap：请把以下值回填进脚本常量 !!!');
  console.log('ZIP_SHA256 = ' + JSON.stringify(zipSha));
  console.log('EXE_SHA256 = ' + JSON.stringify(exeSha));
}
process.exit(0);
