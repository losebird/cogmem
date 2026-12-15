// 控制台全视图审计（CDP 驱动 headless Chrome，node 22 内置 WebSocket）——只读导航。
// 遍历侧栏 17 个视图，逐个采集：JS 异常 / console error / 非 2xx 网络响应 / 渲染信号。
// 安全边界：只点侧栏 `aside button[title=<视图名>]`（触发 onNavigate→视图挂载→GET），
// 绝不点视图内动作按钮（批准/忘记/静音/重建/发送/运行）——不变更任何数据。
// 令牌只经环境变量进入，绝不写入输出/截图文件名/日志。
// 用法: COGMEM_TOKEN=… COGMEM_PORT=… node console_audit.mjs <outdir>
import { spawn } from 'node:child_process';
import { writeFileSync, mkdirSync, existsSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const TOKEN = process.env.COGMEM_TOKEN;
const PORT = process.env.COGMEM_PORT;
const OUT = process.argv[2];
if (!TOKEN || !PORT || !OUT) { console.error('need COGMEM_TOKEN, COGMEM_PORT, outdir'); process.exit(2); }
mkdirSync(OUT, { recursive: true });

const CHROME_CANDIDATES = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
];
const CHROME = CHROME_CANDIDATES.find((p) => existsSync(p));
if (!CHROME) { console.error('no chrome/edge found'); process.exit(2); }

const profileDir = path.join(os.tmpdir(), 'cogmem-cdp-audit-' + Date.now());
const chrome = spawn(CHROME, [
  '--headless=new', '--disable-gpu', '--no-sandbox',
  '--remote-debugging-port=0',
  '--user-data-dir=' + profileDir,
  'about:blank',
], { stdio: ['ignore', 'ignore', 'pipe'] });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ── CDP 握手 ──
let wsUrl = null;
let errBuf = '';
chrome.stderr.on('data', (d) => {
  errBuf += d.toString();
  const m = errBuf.match(/DevTools listening on (ws:\/\/\S+)/);
  if (m && !wsUrl) wsUrl = m[1];
});
for (let i = 0; i < 60 && !wsUrl; i++) await sleep(250);
if (!wsUrl) { console.error('no DevTools URL:\n' + errBuf.slice(-500)); chrome.kill(); rmSync(profileDir, { recursive: true, force: true }); process.exit(1); }

const ws = new WebSocket(wsUrl);
let idc = 0;
const pending = new Map();
// 信号缓冲（每视图前 reset）
let jsExceptions = [];
let consoleErrors = [];
let netResponses = [];
let netFailures = [];

ws.addEventListener('message', (ev) => {
  const msg = JSON.parse(typeof ev.data === 'string' ? ev.data : ev.data.toString());
  if (msg.id !== undefined && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) reject(new Error(JSON.stringify(msg.error)));
    else resolve(msg.result);
    return;
  }
  if (msg.method === 'Runtime.exceptionThrown') {
    const d = msg.params.exceptionDetails || {};
    jsExceptions.push((d.exception && d.exception.description) || d.text || 'exception');
  } else if (msg.method === 'Log.entryAdded' && msg.params.entry && msg.params.entry.level === 'error') {
    consoleErrors.push(msg.params.entry.text);
  } else if (msg.method === 'Network.responseReceived') {
    const r = msg.params.response;
    netResponses.push({ url: r.url, status: r.status });
  } else if (msg.method === 'Network.loadingFailed' && !msg.params.canceled) {
    // 排除导航切换造成的 canceled（非真实失败）
    netFailures.push({ error: msg.params.errorText, type: msg.params.type });
  }
});
await new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });

function send(method, params = {}, sessionId) {
  const id = ++idc;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify(sessionId ? { id, method, params, sessionId } : { id, method, params }));
    setTimeout(() => { if (pending.has(id)) { pending.delete(id); reject(new Error(method + ' timeout')); } }, 30000);
  });
}

const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
await send('Page.enable', {}, sessionId);
await send('Runtime.enable', {}, sessionId);
await send('Log.enable', {}, sessionId);
await send('Network.enable', {}, sessionId);
await send('Page.addScriptToEvaluateOnNewDocument', {
  source: `try{localStorage.setItem('cogmem.token', ${JSON.stringify(TOKEN)});localStorage.setItem('cogmem.ws','default');}catch(e){}`,
}, sessionId);
await send('Page.navigate', { url: `http://127.0.0.1:${PORT}/ui` }, sessionId);
for (let i = 0; i < 30; i++) {
  const rs = await send('Runtime.evaluate', { expression: 'document.readyState', returnByValue: true }, sessionId);
  if (rs.result.value === 'complete') break;
  await sleep(500);
}
await sleep(3500);

const evalJs = (expr) => send('Runtime.evaluate', { expression: expr, returnByValue: true }, sessionId)
  .then((r) => (r && r.result ? r.result.value : undefined));

// 外壳 vs 首启向导判定
const shell = await evalJs(`(() => ({
  aside: !!document.querySelector('aside'),
  navButtons: document.querySelectorAll('aside button[title]').length,
  title: document.title,
}))()`);

const clickNav = (label) => evalJs(`(() => {
  const b = [...document.querySelectorAll('aside button[title]')]
    .find((el) => el.getAttribute('title') === ${JSON.stringify(label)} && el.offsetParent !== null);
  if (b) { b.click(); return 'clicked'; }
  return 'not-found';
})()`);

const mainSignal = () => evalJs(`(() => {
  const m = document.querySelector('main');
  if (!m) return { present: false, chars: 0, els: 0, errorLike: false, emptyLike: false };
  const txt = m.innerText || '';
  return {
    present: true,
    chars: txt.length,
    els: m.querySelectorAll('*').length,
    errorLike: /操作失败|加载失败|请求失败|出错了|错误[:：]|Error:/.test(txt),
    emptyLike: /暂无|没有|空|No data|empty/i.test(txt) && txt.length < 600,
  };
})()`);

// 17 视图（侧栏标签 → ViewId），源自 packages/ui-kit/src/shell/nav.ts + i18n/dict.ts
const VIEWS = [
  ['首页', 'home'], ['记忆', 'memories'], ['会话', 'threads'], ['蒸馏队列', 'distill'],
  ['资料', 'materials'], ['图谱', 'graph'], ['知识库', 'wiki'], ['助手', 'chat'],
  ['技能', 'skills'], ['上下文', 'context'], ['身份', 'identity'], ['工作区', 'workspace'],
  ['批量审阅', 'digest'], ['行动建议', 'advice'], ['中断卡片', 'impasse'],
  ['设置', 'settings'], ['红线试跑', 'redline'],
];

const reset = () => { jsExceptions = []; consoleErrors = []; netResponses = []; netFailures = []; };
const report = [];

try {
  if (!shell || !shell.aside) {
    console.log('SHELL_MISSING — 侧栏未渲染（可能被首启向导挡住或令牌无效）: ' + JSON.stringify(shell));
  } else {
    console.log(`shell ok: navButtons=${shell.navButtons} title=${shell.title}`);
    reset(); // 清掉外壳挂载期（onboarding/health/digest）的请求，让逐视图采集干净
    let idx = 0;
    for (const [label, id] of VIEWS) {
      idx += 1;
      reset();
      const clicked = await clickNav(label);
      const wait = id === 'graph' ? 5200 : (id === 'home' || id === 'chat' || id === 'workspace' ? 3200 : 2800);
      await sleep(wait);
      const sig = await mainSignal();
      const shotName = `view-${String(idx).padStart(2, '0')}-${id}.png`;
      await send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true }, sessionId)
        .then((s) => writeFileSync(path.join(OUT, shotName), Buffer.from(s.data, 'base64')))
        .catch(() => {});
      const bad = netResponses.filter((r) => r.status >= 400);
      report.push({
        idx, id, label, clicked,
        rendered: !!(sig && sig.present && sig.chars > 0),
        chars: sig ? sig.chars : 0,
        els: sig ? sig.els : 0,
        errorLike: sig ? sig.errorLike : false,
        emptyLike: sig ? sig.emptyLike : false,
        js_exceptions: jsExceptions.slice(0, 4),
        console_errors: consoleErrors.slice(0, 4),
        http_errors: bad.map((r) => ({ status: r.status, url: r.url.replace(`http://127.0.0.1:${PORT}`, '') })),
        net_failures: netFailures.slice(0, 4),
      });
    }
  }
  writeFileSync(path.join(OUT, 'console_audit.json'), JSON.stringify({ shell, report }, null, 2));
  let pass = 0, check = 0;
  for (const r of report) {
    const srv5xx = r.http_errors.filter((e) => e.status >= 500).length;
    const ok = r.rendered && r.js_exceptions.length === 0 && srv5xx === 0 && !r.errorLike;
    if (ok) pass += 1; else check += 1;
    const httpStr = r.http_errors.length ? ' http=' + JSON.stringify(r.http_errors) : '';
    const jsStr = r.js_exceptions.length ? ' JS=' + JSON.stringify(r.js_exceptions).slice(0, 200) : '';
    console.log(`[${ok ? 'PASS' : 'CHECK'}] ${String(r.idx).padStart(2)} ${r.label}(${r.id}) click=${r.clicked} chars=${r.chars} els=${r.els} err=${r.errorLike} empty=${r.emptyLike}${jsStr}${httpStr}`);
  }
  console.log(`\nSUMMARY: ${pass} PASS / ${check} CHECK (of ${report.length})`);
} finally {
  try { ws.close(); } catch {}
  chrome.kill(); // 只杀自己拉起的进程（pid 级）
  rmSync(profileDir, { recursive: true, force: true }); // 清理含 token 的临时 profile
}