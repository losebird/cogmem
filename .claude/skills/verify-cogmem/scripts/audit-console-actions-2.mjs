// 隔离实例动作流审计·第二批——补第一轮未覆盖的视图动作：
//   会话 扫描增量(watcher 导入)+入队蒸馏 / 蒸馏队列 消费 / 知识库 生成 /
//   技能 重建索引 / 工作区 保存工作记忆 / 中断卡片 裁决(探针播种)。
// 播种：COGMEM_CLAUDE_PROJECTS_DIR 下放 Claude 格式 jsonl（格式取自
// threads_api.rs write_fixture）；onboarding 经 REST 预完成（稳定外壳）。
// 用法: COGMEM_TOKEN=… COGMEM_PORT=… node action_audit2.mjs <outdir>
import { spawn } from 'node:child_process';
import { writeFileSync, mkdirSync, existsSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const TOKEN = process.env.COGMEM_TOKEN;
const PORT = process.env.COGMEM_PORT;
const OUT = process.argv[2];
if (!TOKEN || !PORT || !OUT) { console.error('need COGMEM_TOKEN, COGMEM_PORT, outdir'); process.exit(2); }
mkdirSync(OUT, { recursive: true });
const BASE = `http://127.0.0.1:${PORT}`;
const TAG = process.env.COGMEM_AUDIT_TAG || ('AUDIT2' + Date.now().toString(36).toUpperCase());

async function api(method, p, body) {
  const r = await fetch(BASE + p, { method, headers: { authorization: `Bearer ${TOKEN}`, ...(body !== undefined ? { 'content-type': 'application/json' } : {}) }, body: body !== undefined ? JSON.stringify(body) : undefined });
  const t = await r.text(); let j; try { j = t ? JSON.parse(t) : null; } catch { j = t; }
  return { status: r.status, body: j };
}
// 播种 wiki/工作区可用的记忆内容
await api('POST', '/v1/memories/propose', { gist: `${TAG} 审计种子记忆甲：报销红线`, origin_uri: 'cli://audit2', workspace_id: 'default' });
await api('POST', '/v1/memories/propose', { gist: `${TAG} 审计种子记忆乙：部署流程`, origin_uri: 'cli://audit2', workspace_id: 'default' });

const CHROME = ['C:/Program Files/Google/Chrome/Application/chrome.exe', 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe'].find((p) => existsSync(p));
if (!CHROME) { console.error('no chrome'); process.exit(2); }
const profileDir = path.join(os.tmpdir(), 'cogmem-cdp-a2-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', '--disable-gpu', '--no-sandbox', '--remote-debugging-port=0', '--user-data-dir=' + profileDir, 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let wsUrl = null, errBuf = '';
chrome.stderr.on('data', (d) => { errBuf += d.toString(); const m = errBuf.match(/DevTools listening on (ws:\/\/\S+)/); if (m && !wsUrl) wsUrl = m[1]; });
for (let i = 0; i < 60 && !wsUrl; i++) await sleep(250);
if (!wsUrl) { console.error('no DevTools:\n' + errBuf.slice(-400)); chrome.kill(); rmSync(profileDir, { recursive: true, force: true }); process.exit(1); }
const ws = new WebSocket(wsUrl);
let idc = 0; const pending = new Map(); const errs = [];
ws.addEventListener('message', (ev) => { const msg = JSON.parse(typeof ev.data === 'string' ? ev.data : ev.data.toString());
  if (msg.id !== undefined && pending.has(msg.id)) { const { resolve, reject } = pending.get(msg.id); pending.delete(msg.id); msg.error ? reject(new Error(JSON.stringify(msg.error))) : resolve(msg.result); return; }
  if (msg.method === 'Runtime.exceptionThrown') { const d = msg.params.exceptionDetails || {}; errs.push('JS: ' + ((d.exception && d.exception.description) || d.text || '?')); }
  else if (msg.method === 'Log.entryAdded' && msg.params.entry && msg.params.entry.level === 'error') errs.push('CONSOLE: ' + msg.params.entry.text); });
await new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
function send(method, params = {}, sessionId) { const id = ++idc; return new Promise((resolve, reject) => { pending.set(id, { resolve, reject }); ws.send(JSON.stringify(sessionId ? { id, method, params, sessionId } : { id, method, params })); setTimeout(() => { if (pending.has(id)) { pending.delete(id); reject(new Error(method + ' timeout')); } }, 30000); }); }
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
const clickNav = (label) => evalJs(`(() => { const b=[...document.querySelectorAll('aside button[title]')].find(el=>el.getAttribute('title')===${JSON.stringify(label)}&&el.offsetParent!==null); if(b){b.click();return 'clicked';} return 'not-found'; })()`);
// 关键词匹配点击（按钮文本包含 kw 的第一个可见按钮）——比全等更鲁棒
const clickContains = (kw) => evalJs(`(() => { const els=[...document.querySelectorAll('button,[role=button]')].filter(el=>el.textContent.includes(${JSON.stringify(kw)})&&el.offsetParent!==null); if(els.length){els[0].click();return els[0].textContent.trim().slice(0,30);} return 'not-found'; })()`);

const R = {};
const flow = async (name, fn) => { try { R[name] = await fn(); } catch (e) { R[name] = { error: String(e && e.message || e) }; } };

try {
  // T1 会话：扫描增量（watcher 导入 jsonl）
  await flow('T1_threads_scan', async () => {
    await clickNav('会话'); await sleep(2500);
    const scan = await clickContains('扫描增量');
    await sleep(3500);
    const txt = await bodyText();
    await shot('t1-threads-scan.png');
    return { scan, scanDone: /扫描完成/.test(txt), threadListed: txt.includes(TAG) || /新增 [1-9]/.test(txt) };
  });
  // T2 会话：入队蒸馏
  await flow('T2_threads_enqueue', async () => {
    const enq = await clickContains('蒸馏');
    await sleep(2000);
    const txt = await bodyText();
    await shot('t2-threads-enqueue.png');
    return { enq, queued: txt.includes('已加入蒸馏队列') || txt.includes('蒸馏队列') };
  });
  // T3 蒸馏队列：消费/处理
  await flow('T3_distill_process', async () => {
    await clickNav('蒸馏队列'); await sleep(2500);
    const before = await bodyText();
    let proc = await clickContains('消费');
    if (proc === 'not-found') proc = await clickContains('处理');
    await sleep(3500);
    const txt = await bodyText();
    await shot('t3-distill.png');
    return { proc, changed: txt !== before, queueShown: /队列|候选|蒸馏/.test(txt) };
  });
  // T4 知识库：生成主题页
  await flow('T4_wiki_generate', async () => {
    await clickNav('知识库'); await sleep(2500);
    const gen = await clickContains('生成');
    await sleep(3500);
    const txt = await bodyText();
    await shot('t4-wiki.png');
    return { gen, generated: /已生成|主题/.test(txt) };
  });
  // T5 技能：重建索引
  await flow('T5_skills_rebuild', async () => {
    await clickNav('技能'); await sleep(2500);
    const rb = await clickContains('重建索引');
    await sleep(3500);
    const txt = await bodyText();
    await shot('t5-skills.png');
    return { rb, noFail: !/失败|Error/i.test(txt.slice(0, 300)) };
  });
  // T6 工作区：保存工作记忆
  await flow('T6_workspace_save', async () => {
    await clickNav('工作区'); await sleep(2500);
    const typed = await evalJs(`(() => { const ta=document.querySelector('main textarea'); if(!ta) return 'no-textarea'; const set=Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype,'value').set; set.call(ta, ${JSON.stringify(TAG + ' 工作记忆置顶内容')}); ta.dispatchEvent(new Event('input',{bubbles:true})); return 'typed'; })()`);
    await sleep(600);
    const saved = await clickContains('保存');
    await sleep(2000);
    const txt = await bodyText();
    await shot('t6-workspace.png');
    return { typed, saved, ok: /保存成功|已保存/.test(txt) || txt.includes(TAG) };
  });
  // T7 中断卡片：探针播种（precheck 高风险）→ 若有待裁决则裁决
  await flow('T7_impasse', async () => {
    const pre = await api('POST', '/v1/cognition/precheck', { workspace_id: 'default', caller_id: 'audit2', session_id: 's1', object_id: 'obj_x', action_id: 'act_approve', params: { amount: 999999 }, risk_level: 'high' });
    const pend = await api('GET', '/v1/cognition/pending?workspace_id=default&caller_id=audit2&session_id=s1');
    const pendAll = await api('GET', '/v1/cognition/pending-all?workspace_id=default');
    const n = ((pend.body && pend.body.pending) || []).length + ((pendAll.body && pendAll.body.pending) || []).length;
    let load = null, resolved = null;
    if (n > 0) {
      await clickNav('中断卡片'); await sleep(2500);
      load = await clickContains('加载待裁决'); await sleep(2000);
      resolved = await clickContains('裁决');
      if (resolved === 'not-found') resolved = await clickContains('入档');
      await sleep(2000);
    }
    await shot('t7-impasse.png');
    return { precheckStatus: pre.status, pendingCount: n, load, resolved };
  });

  writeFileSync(path.join(OUT, 'action_audit2.json'), JSON.stringify({ TAG, R, errs }, null, 2));
  for (const [k, v] of Object.entries(R)) console.log(`[${k}] ${JSON.stringify(v)}`);
  if (errs.length) { console.log('JS/CONSOLE ERRORS (' + errs.length + '):'); errs.slice(0, 20).forEach((e) => console.log('  ' + e.slice(0, 250))); }
  console.log('DONE');
} finally {
  try { ws.close(); } catch {}
  chrome.kill();
  await sleep(800);
  try { rmSync(profileDir, { recursive: true, force: true, maxRetries: 3, retryDelay: 300 }); } catch (e) { console.log('profile cleanup deferred: ' + e.message); }
}