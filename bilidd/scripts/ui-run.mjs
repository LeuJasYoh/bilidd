#!/usr/bin/env node
// G5a 步骤执行器：读步骤 JSON → 启动隔离的 test 构建 → 经 embedded WebDriver 驱动
// WebView2（browser.execute 调 window.__BILIDD_TEST__ / DOM 操作）→ inspect/expect/截图。
//
// 用法：
//   node scripts/ui-run.mjs steps/tasks-page.json [--tag tasks] [--out target/ui-verify]
//        [--live] [--port 4445] [--keep-app] [--allow-foreground] [--timeout 60000]
//        [--data-dir <dir>] [--fixtures-dir <dir>] [--exe <test-bridge 构建的 gui.exe>]
//
// 隔离纪律（Argus 纪律的 Tauri 版，见 design §7）：
// - 运行前把 exe **复制**到输出目录（构建不锁文件、不污染 target/debug）；
// - --test 禁单实例锁 + WebView2 data_directory 指到输出目录（不碰真实 localStorage）；
// - 窗口显示在最底层且不激活（crates/gui/src/isolation.rs）；
// - Node 侧每 50ms 查前台 PID：前台落到测试进程 → 该次结果作废（exit 2）；
// - 结束时先复制日志、再删测试目录（--keep-app 保留现场）。
//
// 步骤键（对齐 Argus schema，Web/DOM 版）：
//   note / wait / settle / control / eval / inspect / expect / capture
// control 支持：page/theme/motion/pump/window/pref/data/click/input/js/wait
// expect 是点分路径 → 期望值（支持 $exists/$notExists/$notEmpty/$min/$max/$contains/$equals）。
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync, copyFileSync, symlinkSync } from 'node:fs';
import { dirname, join, resolve, basename } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createWebDriverClient, waitUntil } from './lib/webdriver.mjs';
import { startForegroundMonitor, parkPointer } from './lib/win.mjs';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(scriptDir, '..');

// ---------- 参数 ----------
function usage(message) {
  if (message) console.error('ui-run: ' + message);
  console.error(
    '用法: node scripts/ui-run.mjs <steps.json> [--tag name] [--out dir] [--live] ' +
      '[--port n] [--keep-app] [--allow-foreground] [--timeout ms] [--data-dir dir] ' +
      '[--fixtures-dir dir] [--exe path]',
  );
  process.exit(2);
}

const argv = process.argv.slice(2);
const options = {
  stepsPath: null,
  tag: null,
  out: join(repoRoot, 'target/ui-verify'),
  live: false,
  port: 4445,
  keepApp: false,
  allowForeground: false,
  timeoutMs: 90_000,
  dataDir: null,
  fixturesDir: join(repoRoot, 'fixtures'),
  exe: join(repoRoot, 'target/debug/gui.exe'),
};
for (let index = 0; index < argv.length; index += 1) {
  const arg = argv[index];
  if (arg === '--tag') options.tag = argv[++index];
  else if (arg === '--out') options.out = resolve(argv[++index]);
  else if (arg === '--live') options.live = true;
  else if (arg === '--port') options.port = Number(argv[++index]);
  else if (arg === '--keep-app') options.keepApp = true;
  else if (arg === '--allow-foreground') options.allowForeground = true;
  else if (arg === '--timeout') options.timeoutMs = Number(argv[++index]);
  else if (arg === '--data-dir') options.dataDir = resolve(argv[++index]);
  else if (arg === '--fixtures-dir') options.fixturesDir = resolve(argv[++index]);
  else if (arg === '--exe') options.exe = resolve(argv[++index]);
  else if (arg === '--help' || arg === '-h') usage();
  else if (arg.startsWith('--')) usage('未知参数 ' + arg);
  else if (!options.stepsPath) options.stepsPath = resolve(arg);
  else usage('多余参数 ' + arg);
}
if (!options.stepsPath) usage('缺少步骤 JSON');
if (!existsSync(options.stepsPath)) usage('步骤文件不存在: ' + options.stepsPath);
if (!existsSync(options.exe)) usage('测试 exe 不存在（先 cargo build -p gui --features test-bridge）: ' + options.exe);

// ---------- 读步骤 + 校验 ----------
const stepsDoc = JSON.parse(readFileSync(options.stepsPath, 'utf8'));
const aboutText =
  typeof stepsDoc.about === 'string'
    ? stepsDoc.about
    : stepsDoc.about && typeof stepsDoc.about === 'object'
      ? stepsDoc.about.title || stepsDoc.about.why || ''
      : '';
if (!aboutText || !String(aboutText).trim()) {
  console.error('ui-run: 步骤文件必须有 about（说明这个文件验收什么），拒绝执行');
  process.exit(2);
}
if (!Array.isArray(stepsDoc.steps) || stepsDoc.steps.length === 0) usage('steps 必须是非空数组');

const stepsBase = basename(options.stepsPath, '.json');
const tag = options.tag || stepsBase + '-' + new Date().toISOString().replace(/[:.]/g, '-');
const outDir = join(options.out, tag);
const dataDir = options.dataDir || join(outDir, 'data');
const appDir = join(outDir, 'app');
const shotsDir = join(outDir, 'shots');
const exeCopy = join(appDir, 'gui.exe');
mkdirSync(shotsDir, { recursive: true });
mkdirSync(appDir, { recursive: true });
mkdirSync(dataDir, { recursive: true });

// known-failures.json（G5a）：登记已知失败，登记的文件通过反而报错（防名单过期）。
const knownFailuresPath = join(repoRoot, 'steps/known-failures.json');
const knownFailures = existsSync(knownFailuresPath)
  ? JSON.parse(readFileSync(knownFailuresPath, 'utf8'))
  : { failures: [] };
const knownFailure = (knownFailures.failures || []).find(
  (entry) => entry.file === basename(options.stepsPath) || entry.file === stepsBase,
);

copyFileSync(options.exe, exeCopy);
// ffmpeg 永远自带（D7）：隔离 exe 副本旁必须也能见到 bundle/，否则定位落空。
// 用 junction 指向源 bundle（共享版构建数百 MB，不真拷）；源无 bundle 时跳过（开发期 PATH 回退）。
const srcBundle = join(dirname(options.exe), 'bundle');
const dstBundle = join(appDir, 'bundle');
if (existsSync(srcBundle) && !existsSync(dstBundle)) {
  symlinkSync(srcBundle, dstBundle, 'junction');
}

// ---------- 启动应用 ----------
const appArgs = ['--test', '--data-dir', dataDir];
if (!options.live) appArgs.push('--fixture', '--pump-paused');
if (!options.live && options.fixturesDir && existsSync(options.fixturesDir)) {
  appArgs.push('--fixtures-dir', options.fixturesDir);
}
const env = { ...process.env, TAURI_WEBDRIVER_PORT: String(options.port) };
const runEnv = stepsDoc.run && stepsDoc.run.env ? stepsDoc.run.env : {};
for (const [key, value] of Object.entries(runEnv)) env[key] = String(value);

const startedAt = new Date().toISOString();
const guiLog = { stdout: '', stderr: '' };
const app = spawn(exeCopy, appArgs, { env, cwd: outDir, windowsHide: true });
app.stdout.setEncoding('utf8');
app.stderr.setEncoding('utf8');
app.stdout.on('data', (chunk) => { guiLog.stdout += chunk; });
app.stderr.on('data', (chunk) => { guiLog.stderr += chunk; });
let appExited = false;
let appExit = null;
app.on('exit', (code, signal) => { appExited = true; appExit = { code, signal }; });

// ---------- 前台监视（不抢焦点纪律） ----------
const monitor = startForegroundMonitor((foregroundPid) => {
  if (foregroundPid === app.pid) monitor.record(foregroundPid);
});
await parkPointer();

const client = createWebDriverClient({ port: options.port });
const results = {
  about: aboutText,
  stepsFile: options.stepsPath,
  tag,
  live: options.live,
  exe: options.exe,
  appPid: app.pid ?? null,
  isolated: { dataDir, appDir, webviewDir: join(dataDir, 'webview2') },
  startedAt,
  finishedAt: null,
  exitCode: null,
  driver: { port: options.port, capabilities: null },
  inspections: {},
  axe: {},
  expects: [],
  captures: {},
  unsettled: [],
  controls: [],
  failures: [],
  steps: [],
  foreground: { violations: [], allowed: options.allowForeground },
  knownFailure: knownFailure ? { listed: true, reason: knownFailure.reason || '' } : null,
  logs: { stdout: '', stderr: '' },
};

// ---------- 页面异步任务（execute/sync 不 await Promise：窗口变量 + 轮询） ----------
let tokenCounter = 0;
async function runInPage(body, timeoutMs = 30_000) {
  const token = 'biliddRun' + String(++tokenCounter) + '_' + String(Date.now());
  const resultExpr = 'window.__BILIDD_UI_RUN__ && window.__BILIDD_UI_RUN__[' + JSON.stringify(token) + ']';
  const script =
    'window.__BILIDD_UI_RUN__ = window.__BILIDD_UI_RUN__ || {};' +
    'window.__BILIDD_UI_RUN__[' + JSON.stringify(token) + '] = { done: false };' +
    'var __biliddBox = window.__BILIDD_UI_RUN__;' +
    '(async function(){' +
      'try {' +
        'var value = await (async function(){' + body + '})();' +
        '__biliddBox[' + JSON.stringify(token) + '] = { done: true, value: value };' +
      '} catch (error) {' +
        '__biliddBox[' + JSON.stringify(token) + '] = { done: true, error: String((error && error.message) || error) };' +
      '}' +
    '})();' +
    'return true;';
  await client.execute(script);
  await waitUntil(
    async () => await client.execute('return !!(' + resultExpr + ' && ' + resultExpr + '.done);'),
    { timeoutMs, label: '页面异步任务' },
  );
  const serialized = await client.execute('return JSON.stringify(' + resultExpr + ');');
  await client.execute('delete window.__BILIDD_UI_RUN__[' + JSON.stringify(token) + ']; return true;');
  const result = JSON.parse(serialized);
  if (result.error) throw new Error(result.error);
  return result.value;
}

async function bridge(method, argsJson = '') {
  return await runInPage('return await window.__BILIDD_TEST__.' + method + '(' + argsJson + ');');
}

function sleep(ms) { return new Promise((resolvePromise) => setTimeout(resolvePromise, ms)); }

// ---------- expect 求值 ----------
function resolvePath(root, path) {
  const segments = path.split('.');
  let current = root;
  for (const segment of segments) {
    if (current === null || current === undefined) return undefined;
    if (Array.isArray(current) && /^[0-9]+$/.test(segment)) current = current[Number(segment)];
    else current = current[segment];
  }
  return current;
}

function deepEqual(a, b) { return JSON.stringify(a) === JSON.stringify(b); }

function matchesExpect(actual, expected) {
  if (expected && typeof expected === 'object' && !Array.isArray(expected)) {
    const keys = Object.keys(expected);
    const ops = keys.filter((key) => key.startsWith('$'));
    if (ops.length > 0) {
      for (const op of ops) {
        const want = expected[op];
        if (op === '$exists' && (actual === undefined) === want) return false;
        if (op === '$notExists' && (actual !== undefined) === want) return false;
        if (op === '$equals' && !deepEqual(actual, want)) return false;
        if (op === '$notEquals' && deepEqual(actual, want)) return false;
        if (op === '$notEmpty') {
          const empty = actual === undefined || actual === null || actual === '' || (Array.isArray(actual) && actual.length === 0);
          if (empty === Boolean(want)) return false;
        }
        if (op === '$min' && !(typeof actual === 'number' && actual >= want)) return false;
        if (op === '$max' && !(typeof actual === 'number' && actual <= want)) return false;
        if (op === '$contains') {
          const ok = typeof actual === 'string' ? actual.includes(want) : Array.isArray(actual) ? actual.includes(want) : false;
          if (!ok) return false;
        }
      }
      return true;
    }
    return deepEqual(actual, expected);
  }
  return deepEqual(actual, expected);
}

function summarize(value) {
  const text = JSON.stringify(value);
  if (text === undefined) return String(value);
  return text.length > 220 ? text.slice(0, 220) + '…' : text;
}

// ---------- control ----------
async function applyControl(control) {
  const applied = {};
  for (const [key, value] of Object.entries(control)) {
    if (key === 'page') applied.page = await bridge('page', JSON.stringify(value));
    else if (key === 'theme') applied.theme = await bridge('theme', JSON.stringify(value));
    else if (key === 'motion') applied.motion = await bridge('motion', JSON.stringify(value));
    else if (key === 'pump') applied.pump = await bridge('pump', JSON.stringify(Boolean(value)));
    else if (key === 'window') applied.window = await bridge('window', JSON.stringify(value[0]) + ',' + JSON.stringify(value[1]));
    else if (key === 'data') applied.data = await bridge('data', JSON.stringify(value));
    else if (key === 'pref') {
      applied.pref = {};
      for (const [prefKey, prefValue] of Object.entries(value)) {
        applied.pref[prefKey] = await bridge('pref', JSON.stringify(prefKey) + ',' + JSON.stringify(prefValue));
      }
    } else if (key === 'wait') await sleep(Number(value));
    else if (key === 'js') applied.js = await runInPage(String(value));
    else if (key === 'click') {
      const elementId = await client.findElement(String(value));
      if (elementId) {
        await client.clickElement(elementId);
        applied.click = { selector: value, via: 'w3c' };
      } else {
        await runInPage('var el = document.querySelector(' + JSON.stringify(value) + '); if (!el) throw new Error("找不到元素 ' + String(value).replace(/"/g, '') + '"); el.click(); return true;');
        applied.click = { selector: value, via: 'js' };
      }
    } else if (key === 'input') {
      const selector = value.selector;
      const text = value.text;
      // 用原生 value setter + input 事件驱动 v-model：W3C element/value 对空串清空不稳定，
      // 且 Naive NInput 的受控输入需要事件冒泡到 Vue 监听器。
      await runInPage(
        'var el = document.querySelector(' + JSON.stringify(selector) + ');' +
        'if (!el) throw new Error("找不到输入框: ' + String(selector).replace(/["'\\]/g, '') + '");' +
        'var proto = el.tagName === "TEXTAREA" ? window.HTMLTextAreaElement.prototype : window.HTMLInputElement.prototype;' +
        'var setter = Object.getOwnPropertyDescriptor(proto, "value").set;' +
        'setter.call(el, ' + JSON.stringify(text) + ');' +
        'el.dispatchEvent(new Event("input", { bubbles: true }));' +
        'el.dispatchEvent(new Event("change", { bubbles: true }));' +
        'return true;',
      );
      applied.input = { selector, via: 'js-native-setter' };
    } else {
      throw new Error('未知 control 键: ' + key);
    }
  }
  return applied;
}

// ---------- 主流程 ----------
let exitCode = 1;
try {
  await waitUntil(async () => { const status = await client.status(); return status; }, {
    timeoutMs: options.timeoutMs,
    intervalMs: 250,
    label: 'embedded WebDriver 服务',
  });
  if (appExited) throw new Error('应用提前退出: ' + JSON.stringify(appExit) + '\n' + guiLog.stderr.slice(-2000));
  results.driver.capabilities = await client.newSession({
    browserName: 'tauri',
    'tauri:options': { application: exeCopy },
  });
  // 等前端测试桥（test_info 命令存在且 --test 才暴露）。
  await waitUntil(
    async () => await client.execute(
      'return document.documentElement.dataset.testBridge === "on" && !!window.__BILIDD_TEST__;',
    ),
    { timeoutMs: options.timeoutMs, label: '前端测试桥' },
  );
  const info = await bridge('info');
  results.bridgeInfo = info;
  if (!info.enabled) throw new Error('测试桥未启用（缺 --test 或非 test-bridge 构建）');
  // 前端监听器已就绪：补发夹具批量事件（泵暂停时批量条也能出现；事件固定可重复）。
  results.announce = await bridge('announce');
  // 窗口尺寸（步骤 JSON 顶层 window）。
  if (Array.isArray(stepsDoc.window) && stepsDoc.window.length === 2) {
    results.window = await bridge('window', String(stepsDoc.window[0]) + ',' + String(stepsDoc.window[1]));
  }
  // 默认关动画（设计 §7：测试默认 data-motion=off；步骤可覆盖）。
  const settings = (stepsDoc.run && stepsDoc.run.settings) || {};
  await bridge('motion', JSON.stringify(settings.motion || 'off'));
  if (settings.theme) await bridge('theme', JSON.stringify(settings.theme));
  if (settings.prefs) {
    for (const [prefKey, prefValue] of Object.entries(settings.prefs)) {
      await bridge('pref', JSON.stringify(prefKey) + ',' + JSON.stringify(prefValue));
    }
  }
  if (stepsDoc.run && stepsDoc.run.data) await bridge('data', JSON.stringify(stepsDoc.run.data));

  const context = {
    inspections: results.inspections,
    captures: results.captures,
    lastInspect: null,
    lastEval: undefined,
    lastSettle: null,
    bridgeInfo: info,
  };

  for (let index = 0; index < stepsDoc.steps.length; index += 1) {
    const step = stepsDoc.steps[index];
    const stepLabel = 'step ' + index + (step.note ? '（' + step.note + '）' : '');
    const record = { index, note: step.note || '', actions: [], at: new Date().toISOString() };
    try {
      if (step.wait !== undefined) { await sleep(Number(step.wait)); record.actions.push('wait'); }
      if (step.control) {
        const applied = await applyControl(step.control);
        results.controls.push({ step: index, applied });
        record.actions.push('control');
      }
      if (step.eval !== undefined) {
        const value = await runInPage(String(step.eval));
        // eval 结果进 context，expect 可用 "lastEval.…" 断言 DOM 细节。
        context.lastEval = value;
        record.actions.push('eval');
        record.eval = value;
      }
      if (step.axe !== undefined) {
        // 可选 axe-core 一页一跑（语义/对比度；注入 node_modules/axe-core/axe.min.js）。
        const axePath = join(repoRoot, 'crates/gui/frontend/node_modules/axe-core/axe.min.js');
        if (!existsSync(axePath)) throw new Error('axe-core 未安装: ' + axePath);
        // 直接在内联脚本体里执行 axe 源码（CSP script-src 'self' 会拦 <script> 注入；
        // WebDriver execute 走 CDP Runtime.evaluate，不受 script-src 限制）。
        const axeSource = readFileSync(axePath, 'utf8');
        await runInPage(axeSource + '; return true;');
        const label = typeof step.axe === 'string' ? step.axe : step.axe.label || 'axe';
        const axe = await runInPage(
          'if (!window.axe) throw new Error("axe 未注入");' +
            'var result = await window.axe.run(document, { resultTypes: ["violations"] });' +
            'return { violations: result.violations.map(function(v){ return { id: v.id, impact: v.impact, help: v.help, nodes: v.nodes.length }; }), passes: (result.passes || []).length };',
        );
        results.axe[label] = axe;
        record.actions.push('axe:' + label);
        const serious = (axe.violations || []).filter(
          (violation) => violation.impact === 'serious' || violation.impact === 'critical',
        );
        // gate=false：只记录不判失败（首版「可选 axe」；CI 可读 results.axe 自行收紧）。
        const gate = typeof step.axe === 'object' && step.axe.gate === false ? false : true;
        if (gate && serious.length > 0) {
          results.failures.push({ step: index, kind: 'axe', label, violations: serious });
        }
      }
      if (step.settle !== undefined) {
        const settleOptions = step.settle && typeof step.settle === 'object' ? step.settle : {};
        const settled = await bridge('settle', JSON.stringify(settleOptions));
        context.lastSettle = settled;
        record.settle = settled;
        record.actions.push('settle');
        if (settled.unsettled) results.unsettled.push({ step: index, ...settled });
      }
      if (step.inspect !== undefined) {
        const label = typeof step.inspect === 'string' ? step.inspect : step.inspect.label;
        // inspect 前自动 settle（保证读到的布局/动画是稳定态）。
        const settled = await bridge('settle', '{"timeout_ms": 5000}');
        if (settled.unsettled) results.unsettled.push({ step: index, inspect: label, ...settled });
        const inspected = await bridge('inspect', JSON.stringify(label));
        results.inspections[label] = inspected;
        context.lastInspect = inspected;
        record.actions.push('inspect:' + label);
      }
      if (step.expect) {
        for (const [path, expected] of Object.entries(step.expect)) {
          const actual = resolvePath(context, path);
          const pass = matchesExpect(actual, expected);
          results.expects.push({ step: index, path, expected, actual, pass });
          if (!pass) results.failures.push({ step: index, kind: 'expect', path, expected, actual });
          record.actions.push('expect:' + path + (pass ? ' ok' : ' FAIL'));
        }
      }
      if (step.capture !== undefined) {
        const name = typeof step.capture === 'string' ? step.capture : step.capture.name;
        if (!name) throw new Error('capture 缺 name');
        if (typeof step.capture !== 'object' || step.capture.settle !== false) {
          const settled = await bridge('settle', '{"timeout_ms": 5000}');
          if (settled.unsettled) results.unsettled.push({ step: index, capture: name, ...settled });
        }
        const base64 = await client.screenshot();
        const png = Buffer.from(base64, 'base64');
        const target = join(shotsDir, name + '.png');
        writeFileSync(target, png);
        results.captures[name] = {
          path: target,
          bytes: png.length,
          sha256: createHash('sha256').update(png).digest('hex'),
        };
        record.actions.push('capture:' + name);
      }
      record.ok = true;
    } catch (error) {
      record.ok = false;
      record.error = String((error && error.message) || error);
      results.failures.push({ step: index, kind: 'step', error: record.error, note: step.note || '' });
    }
    results.steps.push(record);
  }

  exitCode = results.failures.length === 0 ? 0 : 1;
  if (knownFailure) {
    // 已知失败：登记文件失败 → 视为通过（记录原因）；通过反而报错（防名单过期）。
    if (exitCode !== 0) {
      exitCode = 0;
      results.knownFailure.failedAsExpected = true;
    } else {
      results.knownFailure.failedAsExpected = false;
      results.failures.push({ kind: 'known-failure-stale', error: '已知失败登记已过期：文件现在通过了，请从 known-failures.json 移除' });
      exitCode = 1;
    }
  }
} catch (error) {
  results.failures.push({ kind: 'fatal', error: String((error && error.stack) || error) });
  exitCode = 1;
} finally {
  results.finishedAt = new Date().toISOString();
  results.foreground.violations = monitor.getViolations();
  await client.deleteSession().catch(() => {});
  monitor.stop();
  if (!appExited) {
    try {
      spawnSync('taskkill', ['/PID', String(app.pid), '/T', '/F'], { windowsHide: true });
    } catch {
      try { app.kill(); } catch {}
    }
  }
  // 等进程真正退出，避免删目录时文件占用。
  for (let attempt = 0; attempt < 40 && !appExited; attempt += 1) await sleep(100);
  results.logs.stdout = guiLog.stdout.slice(-20_000);
  results.logs.stderr = guiLog.stderr.slice(-20_000);
  writeFileSync(join(outDir, 'gui-stdout.log'), guiLog.stdout);
  writeFileSync(join(outDir, 'gui-stderr.log'), guiLog.stderr);
  if (results.foreground.violations.length > 0 && !options.allowForeground) {
    console.error('ui-run: 前台落到测试进程 ' + results.foreground.violations.length + ' 次 → 本次结果作废');
    exitCode = 2;
  }
  results.exitCode = exitCode;
  writeFileSync(join(outDir, 'results.json'), JSON.stringify(results, null, 2) + '\n');
  if (!options.keepApp) {
    for (let attempt = 0; attempt < 20; attempt += 1) {
      try {
        rmSync(appDir, { recursive: true, force: true });
        // 用户提供的 --data-dir（真实凭证/任务库/config）只清测试 WebView2 profile，
        // 绝不删整个数据根；仅默认测试数据根（outDir/data）才整体删除。
        if (options.dataDir) {
          rmSync(join(dataDir, 'webview2'), { recursive: true, force: true });
        } else {
          rmSync(dataDir, { recursive: true, force: true });
        }
        break;
      } catch {
        await sleep(150);
      }
    }
  }
  console.log('ui-run: ' + stepsBase + ' → ' + (exitCode === 0 ? 'PASS' : 'FAIL(' + exitCode + ')'));
  console.log('  结果: ' + join(outDir, 'results.json'));
  console.log('  截图: ' + shotsDir + '（' + Object.keys(results.captures).length + ' 张）');
  if (results.unsettled.length > 0) console.log('  unsettled: ' + results.unsettled.length + ' 次');
  for (const failure of results.failures) console.error('  ✗ ' + JSON.stringify(failure));
  for (const violation of results.foreground.violations) console.error('  ✗ 前台违规 pid=' + violation.pid);
}
process.exit(exitCode);
