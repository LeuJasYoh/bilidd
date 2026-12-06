// 开发期 bundled ffmpeg：把 pinned 构建（bilidd/.dev-ffmpeg/，gitignore）
// 以 junction 挂到 target/debug/bundle/，使「exe 同目录 bundle/」定位命中（D7 永远自带）。
// 用法：node scripts/dev-bundle.mjs [--src <dir>]（默认 bilidd/.dev-ffmpeg；
// 首次可用 --src D:\Tools\ffmpeg\bin 先拷贝一份 pinned 副本再挂）。
// 清理 target 后重编 exe 完毕再跑本脚本即可；ui-run 的隔离 exe 副本会再 junction 到这里。
import { existsSync, mkdirSync, cpSync, symlinkSync, rmSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const argSrc = process.argv.indexOf('--src');
const src = argSrc > -1 ? process.argv[argSrc + 1] : join(repoRoot, '.dev-ffmpeg');
const dst = join(repoRoot, 'target', 'debug', 'bundle');
if (!existsSync(src)) {
  console.error('源不存在: ' + src + '（首次用 --src 指向一份 ffmpeg 构建目录）');
  process.exit(1);
}
if (argSrc > -1 && src !== join(repoRoot, '.dev-ffmpeg')) {
  mkdirSync(join(repoRoot, '.dev-ffmpeg'), { recursive: true });
  cpSync(src, join(repoRoot, '.dev-ffmpeg'), { recursive: true });
  console.log('pinned 副本已建立: bilidd/.dev-ffmpeg');
}
mkdirSync(dirname(dst), { recursive: true });
if (existsSync(dst)) rmSync(dst, { recursive: true, force: true });
symlinkSync(join(repoRoot, '.dev-ffmpeg'), dst, 'junction');
console.log('junction: target/debug/bundle -> bilidd/.dev-ffmpeg');
