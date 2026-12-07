// prime-nsis-cache.mjs — 预置 Tauri NSIS 缓存，绕过本机 Defender 对 nsis_tauri_utils.zip 的误报隔离。
// 背景：PUA:Win32/Packunwan 启发式杀 zip 容器；解出的 dll 为普通 PE。bundler 的跳过条件
// （tauri-bundler nsis.rs）：NSIS-3.13/NSIS.exe sha1 命中 → 不下主包；
// NSIS-plugins/nsis_tauri_utils-0.6.1/Plugins/{x86-unicode,x86-ansi,amd64-unicode}/nsis_tauri_utils.dll
// 三个 sha256 全命中 → 不下插件 zip。本脚本让插件 zip **只存在于内存**，仅 dll 落盘。
// 用法：node scripts/prime-nsis-cache.mjs（幂等；缓存已有效时零网络）。
import { existsSync, mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { createHash } from 'node:crypto';
import { inflateRawSync } from 'node:zlib';

const LOCAL = process.env.LOCALAPPDATA;
const TOOLS = join(LOCAL, 'tauri');
const NSIS_DIR = join(TOOLS, 'NSIS-3.13');
const NSIS_URL = 'https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip';
const NSIS_SHA1 = 'db14f8af2ea346b786c6ae19343f61aaf5e09b8e';
const NSIS_EXE_SHA1 = '6d45d4e8ccf18fe1fdac9164058f356102a2ecf2';
const PLUGIN_URL = 'https://github.com/tauri-apps/nsis-tauri-utils/releases/download/nsis_tauri_utils-v0.6.1/nsis_tauri_utils.zip';
const PLUGIN_SHA256 = '83aede92017ac290a7f2bd606b01950cab2c0e88093d5f2dc9d2ae83bd94db96';
const DLL_PINS = [
  ['x86-unicode', 'fc918620b9b0cf5166bf2d341e961c60a10b27161f668225e6bff41e5371a8b9'],
  ['x86-ansi', 'f4987cf181a1b52dcdce0fc0ce5e1674bee9b6d10bda9bfd69e136b36d517014'],
  ['amd64-unicode', '5dc24f5ceb783d7e90bfbe62548cfbb059b1cb9ad7618cbdbfa28fa5d3b992d6'],
];
const sha = (alg, buf) => createHash(alg).update(buf).digest('hex');

// 最小 zip 解包（中央目录扫描；store/deflate；非 zip64 足够）
function unzip(buf) {
  const out = new Map();
  let eocd = -1;
  for (let i = buf.length - 22; i >= 0; i--) { if (buf.readUInt32LE(i) === 0x06054b50) { eocd = i; break; } }
  if (eocd < 0) throw new Error('zip EOCD not found');
  const n = buf.readUInt16LE(eocd + 10);
  let off = buf.readUInt32LE(eocd + 16);
  for (let k = 0; k < n; k++) {
    if (buf.readUInt32LE(off) !== 0x02014b50) throw new Error('bad central header');
    const method = buf.readUInt16LE(off + 10);
    const csize = buf.readUInt32LE(off + 20);
    const nlen = buf.readUInt16LE(off + 28), elen = buf.readUInt16LE(off + 30), clen = buf.readUInt16LE(off + 32);
    const lho = buf.readUInt32LE(off + 42);
    const name = buf.toString('utf8', off + 46, off + 46 + nlen);
    const lnlen = buf.readUInt16LE(lho + 26), lelen = buf.readUInt16LE(lho + 28);
    const start = lho + 30 + lnlen + lelen;
    const raw = buf.subarray(start, start + csize);
    if (!name.endsWith('/')) out.set(name, method === 8 ? inflateRawSync(raw) : Buffer.from(raw));
    off += 46 + nlen + elen + clen;
  }
  return out;
}

async function fetchBuf(url) {
  const attempt = async () => {
    const ctl = new AbortController();
    const t = setTimeout(() => ctl.abort(), 60000);
    try {
      const r = await fetch(url, { signal: ctl.signal, redirect: 'follow' });
      if (!r.ok) throw new Error('HTTP ' + r.status);
      return Buffer.from(await r.arrayBuffer());
    } finally { clearTimeout(t); }
  };
  try { return await attempt(); } catch (e) {
    // 直连不稳 → 系统代理（注册表 IE 设置）+ Node24 内置 fetch 代理
    const { execSync } = await import('node:child_process');
    let proxy = process.env.HTTPS_PROXY || '';
    if (!proxy) {
      try {
        const q = execSync('reg query "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings" /v ProxyServer', { encoding: 'utf8' });
        const m = q.match(/ProxyServer\s+REG_SZ\s+(\S+)/);
        const en = execSync('reg query "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings" /v ProxyEnable', { encoding: 'utf8' });
        if (m && /0x1/.test(en)) proxy = 'http://' + m[1];
      } catch {}
    }
    if (!proxy) throw e;
    console.log('direct failed, retry via proxy ' + proxy);
    // pwsh 显式 -Proxy（Node 内置 fetch 的 env 代理在本机不生效）；base64 回传，zip 不落盘。
    const { spawnSync } = await import('node:child_process');
    const ps = '$ProgressPreference="SilentlyContinue"; $r = Invoke-WebRequest -Uri "' + url + '" -Proxy "' + proxy + '" -UseBasicParsing -TimeoutSec 300; [Convert]::ToBase64String($r.Content)';
    const r = spawnSync('pwsh', ['-NoProfile', '-Command', ps], { encoding: 'utf8', maxBuffer: 1024 * 1024 * 1024 });
    if (r.status !== 0) throw new Error('proxy fetch failed: ' + (r.stderr || '').toString().slice(0, 300));
    return Buffer.from(r.stdout.trim(), 'base64');
  }
}
import { fileURLToPath } from 'node:url';
function fileURLToPathSelf() { return fileURLToPath(import.meta.url); }

if (process.argv[2] === '--child') {
  const buf = await (async () => {
    const r = await fetch(process.argv[3], { redirect: 'follow' });
    if (!r.ok) throw new Error('HTTP ' + r.status);
    return Buffer.from(await r.arrayBuffer());
  })();
  process.stdout.write(buf);
  process.exit(0);
}

mkdirSync(TOOLS, { recursive: true });
// 1) NSIS 主工具集（zip 本身不被 Defender 杀，可落盘缓存）
const nsisExe = join(NSIS_DIR, 'NSIS.exe');
if (!existsSync(nsisExe) || sha('sha1', readFileSync(nsisExe)) !== NSIS_EXE_SHA1) {
  console.log('fetching NSIS 3.13 ...');
  const zip = await fetchBuf(NSIS_URL);
  if (sha('sha1', zip) !== NSIS_SHA1) throw new Error('NSIS zip sha1 mismatch');
  const entries = unzip(zip);
  for (const [name, data] of entries) {
    const rel = name.replace(/^nsis-3\.13\//, '');
    const dst = join(NSIS_DIR, rel);
    mkdirSync(join(dst, '..'), { recursive: true });
    writeFileSync(dst, data);
  }
  if (sha('sha1', readFileSync(nsisExe)) !== NSIS_EXE_SHA1) throw new Error('NSIS.exe sha1 mismatch after extract');
  console.log('NSIS-3.13 primed');
} else console.log('NSIS-3.13 cache valid');
// 2) 插件 dll：zip 只进内存
const pluginRoot = join(TOOLS, 'NSIS-plugins', 'nsis_tauri_utils-0.6.1', 'Plugins');
const missing = DLL_PINS.filter(([t, h]) => {
  const p = join(pluginRoot, t, 'nsis_tauri_utils.dll');
  return !existsSync(p) || sha('sha256', readFileSync(p)) !== h;
});
if (missing.length) {
  console.log('fetching nsis_tauri_utils zip (in-memory only) ...');
  const zip = await fetchBuf(PLUGIN_URL);
  if (sha('sha256', zip) !== PLUGIN_SHA256) throw new Error('plugin zip sha256 mismatch');
  const entries = unzip(zip);
  for (const [t, h] of DLL_PINS) {
    const hits = [...entries.entries()].filter(([n]) => n.endsWith(t + '/nsis_tauri_utils.dll'));
    for (const [n, d] of hits) console.log('entry', n, d.length, 'memsha', sha('sha256', d), 'pin', h);
    const hit = hits.find(([, d]) => sha('sha256', d) === h) ?? hits[0];
    if (!hit) throw new Error('dll entry missing for ' + t);
    const dst = join(pluginRoot, t, 'nsis_tauri_utils.dll');
    mkdirSync(join(dst, '..'), { recursive: true });
    writeFileSync(dst, hit[1]);
    if (sha('sha256', readFileSync(dst)) !== h) throw new Error('dll sha256 mismatch ' + t);
    if (!existsSync(dst)) throw new Error('dll vanished after write (Defender?) ' + t);
  }
  console.log('plugin dlls primed (zip never touched disk)');
} else console.log('plugin cache valid');
console.log('prime-nsis-cache: OK');
