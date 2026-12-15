// 隔离动作流审计·第三批（微）：补两个因按钮标签/页签猜错而未触发的动作——
//   知识库 刷新主题（=生成主题页） / 技能 运行与运维页签→重建索引。
// 用法: COGMEM_TOKEN=… COGMEM_PORT=… node action_audit3.mjs <outdir>
import { spawn } from 'node:child_process';
import { writeFileSync, mkdirSync, existsSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
const TOKEN = process.env.COGMEM_TOKEN, PORT = process.env.COGMEM_PORT, OUT = process.argv[2];
if (!TOKEN || !PORT || !OUT) { console.error('need env'); process.exit(2); }
mkdirSync(OUT, { recursive: true });
const BASE = `http://127.0.0.1:${PORT}`;
async function api(m, p, b) { const r = await fetch(BASE + p, { method: m, headers: { authorization: `Bearer ${TOKEN}`, ...(b !== undefined ? { 'content-type': 'application/json' } : {}) }, body: b !== undefined ? JSON.stringify(b) : undefined }); const t = await r.text(); let j; try { j = t ? JSON.parse(t) : null; } catch { j = t; } return { status: r.status, body: j }; }
await api('POST', '/v1/memories/propose', { gist: 'WIKI3 种子记忆甲：报销红线', origin_uri: 'cli://a3', workspace_id: 'default' });
await api('POST', '/v1/memories/propose', { gist: 'WIKI3 种子记忆乙：部署流程', origin_uri: 'cli://a3', workspace_id: 'default' });
const CHROME = ['C:/Program Files/Google/Chrome/Application/chrome.exe', 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe'].find((p) => existsSync(p));
const profileDir = path.join(os.tmpdir(), 'cogmem-cdp-a3-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', '--disable-gpu', '--no-sandbox', '--remote-debugging-port=0', '--user-data-dir=' + profileDir, 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let wsUrl = null, errBuf = '';
chrome.stderr.on('data', (d) => { errBuf += d.toString(); const m = errBuf.match(/DevTools listening on (ws:\/\/\S+)/); if (m && !wsUrl) wsUrl = m[1]; });
for (let i = 0; i < 60 && !wsUrl; i++) await sleep(250);
if (!wsUrl) { console.error('no DevTools'); chrome.kill(); rmSync(profileDir, { recursive: true, force: true }); process.exit(1); }
const ws = new WebSocket(wsUrl); let idc = 0; const pending = new Map(); const errs = [];
ws.addEventListener('message', (ev) => { const msg = JSON.parse(typeof ev.data === 'string' ? ev.data : ev.data.toString());
  if (msg.id !== undefined && pending.has(msg.id)) { const { resolve, reject } = pending.get(msg.id); pending.delete(msg.id); msg.error ? reject(new Error(JSON.stringify(msg.error))) : resolve(msg.result); return; }
  if (msg.method === 'Runtime.exceptionThrown') { const d = msg.params.exceptionDetails || {}; errs.push('JS: ' + ((d.exception && d.exception.description) || d.text || '?')); }
  else if (msg.method === 'Log.entryAdded' && msg.params.entry && msg.params.entry.level === 'error') errs.push('CONSOLE: ' + msg.params.entry.text); });
await new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
function send(m, p = {}, s) { const id = ++idc; return new Promise((resolve, reject) => { pending.set(id, { resolve, reject }); ws.send(JSON.stringify(s ? { id, method: m, params: p, sessionId: s } : { id, method: m, params: p })); setTimeout(() => { if (pending.has(id)) { pending.delete(id); reject(new Error(m + ' timeout')); } }, 30000); }); }
const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
await send('Page.enable', {}, sessionId); await send('Runtime.enable', {}, sessionId); await send('Log.enable', {}, sessionId);
await send('Page.addScriptToEvaluateOnNewDocument', { source: `try{localStorage.setItem('cogmem.token', ${JSON.stringify(TOKEN)});localStorage.setItem('cogmem.ws','default');}catch(e){}` }, sessionId);
await send('Page.navigate', { url: `${BASE}/ui` }, sessionId);
for (let i = 0; i < 30; i++) { const rs = await send('Runtime.evaluate', { expression: 'document.readyState', returnByValue: true }, sessionId); if (rs.result.value === 'complete') break; await sleep(500); }
await sleep(3000);
const evalJs = (e) => send('Runtime.evaluate', { expression: e, returnByValue: true }, sessionId).then((r) => (r && r.result ? r.result.value : undefined));
const bodyText = () => evalJs('document.body ? document.body.innerText : ""');
const shot = (n) => send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true }, sessionId).then((s) => writeFileSync(path.join(OUT, n), Buffer.from(s.data, 'base64'))).catch(() => {});
const clickNav = (l) => evalJs(`(() => { const b=[...document.querySelectorAll('aside button[title]')].find(el=>el.getAttribute('title')===${JSON.stringify(l)}&&el.offsetParent!==null); if(b){b.click();return 'clicked';} return 'not-found'; })()`);
const clickContains = (kw) => evalJs(`(() => { const els=[...document.querySelectorAll('button,[role=button]')].filter(el=>el.textContent.includes(${JSON.stringify(kw)})&&el.offsetParent!==null); if(els.length){els[0].click();return els[0].textContent.trim().slice(0,30);} return 'not-found'; })()`);
const R = {};
const flow = async (n, f) => { try { R[n] = await f(); } catch (e) { R[n] = { error: String(e && e.message || e) }; } };
try {
  await flow('W_wiki_refresh', async () => {
    await clickNav('知识库'); await sleep(2500);
    const gen = await clickContains('刷新主题');
    await sleep(4000);
    const txt = await bodyText();
    await shot('w-wiki-refresh.png');
    return { gen, generated: /已生成 \d+ 个主题页/.test(txt) || !txt.includes('还没有主题页'), topicsShown: /结果 · [1-9]/.test(txt) || txt.includes('WIKI3') };
  });
  await flow('S_skills_rebuild', async () => {
    await clickNav('技能'); await sleep(2000);
    const tab = await clickContains('运行与运维');
    await sleep(1500);
    const rb = await clickContains('重建索引');
    await sleep(4000);
    const txt = await bodyText();
    await shot('s-skills-rebuild.png');
    return { tab, rb, noFail: !/失败|Error/i.test(txt.slice(0, 300)) };
  });
  writeFileSync(path.join(OUT, 'action_audit3.json'), JSON.stringify({ R, errs }, null, 2));
  for (const [k, v] of Object.entries(R)) console.log(`[${k}] ${JSON.stringify(v)}`);
  if (errs.length) { console.log('ERRORS:'); errs.slice(0, 10).forEach((e) => console.log('  ' + e.slice(0, 200))); }
  console.log('DONE');
} finally { try { ws.close(); } catch {} chrome.kill(); await sleep(800); try { rmSync(profileDir, { recursive: true, force: true, maxRetries: 3, retryDelay: 300 }); } catch {} }