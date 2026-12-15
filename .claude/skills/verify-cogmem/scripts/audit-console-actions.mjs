// 隔离实例动作流审计（CDP 驱动 headless Chrome）——在隔离 home 上触发**写/交互**动作并验证效果。
// 与只读视图审计（console_audit.mjs）互补：这里故意触发会变更数据的动作（入档/忘记/发送/试跑/静音），
// 但跑在隔离实例上，不碰生产。
// 流程：REST 播种（propose 草稿 + ingest 文档）→ CDP：首启向导→完成 → 逐动作流 触发→验证效果。
// 用法: COGMEM_TOKEN=… COGMEM_PORT=… node action_audit.mjs <outdir>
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
const TAG = 'AUDITFLOW' + Date.now().toString(36).toUpperCase();

const CHROME = ['C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe'].find((p) => existsSync(p));
if (!CHROME) { console.error('no chrome/edge'); process.exit(2); }
const profileDir = path.join(os.tmpdir(), 'cogmem-cdp-action-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', '--disable-gpu', '--no-sandbox',
  '--remote-debugging-port=0', '--user-data-dir=' + profileDir, 'about:blank'],
  { stdio: ['ignore', 'ignore', 'pipe'] });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ── REST 播种（onboarding 是 UI 门、不挡 API；先播种再走 CDP）──
async function api(method, p, body) {
  const r = await fetch(BASE + p, {
    method,
    headers: { authorization: `Bearer ${TOKEN}`, ...(body !== undefined ? { 'content-type': 'application/json' } : {}) },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const t = await r.text();
  let j; try { j = t ? JSON.parse(t) : null; } catch { j = t; }
  return { status: r.status, body: j };
}
const seed = await api('POST', '/v1/memories/propose', { gist: `${TAG} 待批审的审计提案记忆`, origin_uri: 'cli://actionaudit', workspace_id: 'default' });
const docText = `# 审计文档\n${TAG} 第一段内容，用于资料下钻。\n${TAG} 第二段内容，用于忘记流程。`;
const ing = await api('POST', '/v1/ingest/document', { filename: 'actionaudit-doc.md', content_base64: Buffer.from(docText, 'utf8').toString('base64'), workspace_id: 'default' });
console.log(`seed: propose=${seed.status} ingest=${ing.status} tag=${TAG}`);

// ── CDP 握手 ──
let wsUrl = null, errBuf = '';
chrome.stderr.on('data', (d) => { errBuf += d.toString(); const m = errBuf.match(/DevTools listening on (ws:\/\/\S+)/); if (m && !wsUrl) wsUrl = m[1]; });
for (let i = 0; i < 60 && !wsUrl; i++) await sleep(250);
if (!wsUrl) { console.error('no DevTools:\n' + errBuf.slice(-400)); chrome.kill(); rmSync(profileDir, { recursive: true, force: true }); process.exit(1); }
const ws = new WebSocket(wsUrl);
let idc = 0; const pending = new Map();
const errs = [];
ws.addEventListener('message', (ev) => { const msg = JSON.parse(typeof ev.data === 'string' ? ev.data : ev.data.toString());
  if (msg.id !== undefined && pending.has(msg.id)) { const { resolve, reject } = pending.get(msg.id); pending.delete(msg.id);
    msg.error ? reject(new Error(JSON.stringify(msg.error))) : resolve(msg.result); return; }
  if (msg.method === 'Runtime.exceptionThrown') { const d = msg.params.exceptionDetails || {}; errs.push('JS: ' + ((d.exception && d.exception.description) || d.text || '?')); }
  else if (msg.method === 'Log.entryAdded' && msg.params.entry && msg.params.entry.level === 'error') { errs.push('CONSOLE: ' + msg.params.entry.text); } });
await new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
function send(method, params = {}, sessionId) { const id = ++idc;
  return new Promise((resolve, reject) => { pending.set(id, { resolve, reject });
    ws.send(JSON.stringify(sessionId ? { id, method, params, sessionId } : { id, method, params }));
    setTimeout(() => { if (pending.has(id)) { pending.delete(id); reject(new Error(method + ' timeout')); } }, 30000); }); }
const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
await send('Page.enable', {}, sessionId);
await send('Runtime.enable', {}, sessionId);
await send('Log.enable', {}, sessionId);
await send('Page.addScriptToEvaluateOnNewDocument', {
  source: `try{localStorage.setItem('cogmem.token', ${JSON.stringify(TOKEN)});localStorage.setItem('cogmem.ws','default');}catch(e){}`,
}, sessionId);
await send('Page.navigate', { url: `${BASE}/ui` }, sessionId);
for (let i = 0; i < 30; i++) { const rs = await send('Runtime.evaluate', { expression: 'document.readyState', returnByValue: true }, sessionId); if (rs.result.value === 'complete') break; await sleep(500); }
await sleep(3000);

const evalJs = (e) => send('Runtime.evaluate', { expression: e, returnByValue: true }, sessionId).then((r) => (r && r.result ? r.result.value : undefined));
const bodyText = () => evalJs('document.body ? document.body.innerText : ""');
const shot = (n) => send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true }, sessionId).then((s) => writeFileSync(path.join(OUT, n), Buffer.from(s.data, 'base64'))).catch(() => {});
const clickNav = (label) => evalJs(`(() => { const b=[...document.querySelectorAll('aside button[title]')].find(el=>el.getAttribute('title')===${JSON.stringify(label)}&&el.offsetParent!==null); if(b){b.click();return 'clicked';} return 'not-found'; })()`);
const clickText = (text) => evalJs(`(() => { const els=[...document.querySelectorAll('button,a,[role=button]')].filter(el=>el.textContent.trim()===${JSON.stringify(text)}&&el.offsetParent!==null); if(els.length){els[els.length-1].click();return 'clicked';} return 'not-found'; })()`);
const clickTitle = (title) => evalJs(`(() => { const b=[...document.querySelectorAll('button[title]')].find(el=>el.getAttribute('title')===${JSON.stringify(title)}&&el.offsetParent!==null); if(b){b.click();return 'clicked';} return 'not-found'; })()`);
const clickInRow = (rowText, btnText) => evalJs(`(() => { const rows=[...document.querySelectorAll('tr,li,[class*=row]')].filter(tr=>tr.textContent.includes(${JSON.stringify(rowText)})); for(const tr of rows){const b=[...tr.querySelectorAll('button')].find(x=>x.textContent.trim()===${JSON.stringify(btnText)}); if(b){b.click();return 'clicked';}} return 'not-found'; })()`);
const hasAside = () => evalJs('!!document.querySelector("aside")');

const R = {}; // 结果
const flow = async (name, fn) => { try { R[name] = await fn(); } catch (e) { R[name] = { error: String(e && e.message || e) }; } };

try {
  // ── A) 首启向导 → 完成 → 外壳 ──
  // onboarding status 异步解析：首渲染 onb=null 壳先在场，status 回来后向导才接管。
  // 故先探一次、再等向导浮现、再完成；否则后续流全被向导挡住。
  await flow('A_onboarding', async () => {
    await sleep(1000);
    const asideEarly = await hasAside();
    await sleep(2500); // 等 onb status 解析、向导浮现
    let aside = await hasAside();
    const wizardFirst = !aside;
    for (let i = 0; i < 10 && !aside; i++) {
      const clicked = await evalJs(`(() => { const b=[...document.querySelectorAll('button')].find(el=>/跳过引导|下一步|开始|完成|进入|知道了|启动|继续/.test(el.textContent.trim())&&el.offsetParent!==null); if(b){b.click();return b.textContent.trim();} return null; })()`);
      if (!clicked) break;
      await sleep(1500);
      aside = await hasAside();
    }
    if (!aside) { await api('POST', '/v1/onboarding/complete', {}); await send('Page.navigate', { url: `${BASE}/ui` }, sessionId); await sleep(3000); aside = await hasAside(); }
    await shot('a-onboarding.png');
    return { asideEarly, wizardFirst, shellAfter: aside };
  });

  // ── B) 批量审阅：入档草稿（点头入档 draft→active）──
  await flow('B_digest_archive', async () => {
    await clickNav('批量审阅'); await sleep(3000);
    // 草稿记忆在「入档」tab（缺省 tab 是提案）；先切过去
    const tab = await evalJs(`(() => { const b=[...document.querySelectorAll('button')].find(el=>el.textContent.trim().startsWith('入档')&&el.offsetParent!==null); if(b){b.click();return b.textContent.trim();} return 'not-found'; })()`);
    await sleep(1500);
    let txt = await bodyText();
    const draftVisible = txt.includes(TAG);
    await shot('b1-digest-before.png');
    const archived = await clickText('点头入档');
    await sleep(2500);
    txt = await bodyText();
    await shot('b2-digest-after.png');
    // 验证：REST 侧该记忆 lifecycle 由 draft → active
    const mem = await api('GET', `/v1/memories?workspace_id=default&q=${encodeURIComponent(TAG)}&limit=5`);
    const items = Array.isArray(mem.body) ? mem.body : (mem.body && (mem.body.items || mem.body.units)) || [];
    const item = items.find((x) => String(x.gist || '').includes(TAG));
    return { tab, draftVisible, archived, draftsEmptyAfter: txt.includes('无待入档的草稿记忆'), memLifecycle: item ? (item.lifecycle_state || item.lifecycle || item.state) : null };
  });

  // ── C) 资料：下钻 + 忘记（两步确认，软删除）──
  await flow('C_materials_forget', async () => {
    await clickNav('资料'); await sleep(2800);
    let txt = await bodyText();
    const listed = txt.includes('actionaudit-doc.md');
    await shot('c1-materials.png');
    const drill = await clickInRow('actionaudit-doc.md', '记忆');
    await sleep(1800);
    txt = await bodyText();
    const drilled = txt.includes(TAG);
    await shot('c2-drill.png');
    const arm = await clickInRow('actionaudit-doc.md', '忘记');
    await sleep(700);
    txt = await bodyText();
    const armed = txt.includes('确认忘记');
    const conf = await clickInRow('actionaudit-doc.md', '确认忘记');
    await sleep(2500);
    txt = await bodyText();
    await shot('c3-after-forget.png');
    const docs = await api('GET', '/v1/ingest/documents?workspace_id=default');
    const docsArr = Array.isArray(docs.body) ? docs.body : (docs.body && (docs.body.documents || docs.body.items)) || [];
    const docRow = docsArr.find((d) => d.filename === 'actionaudit-doc.md');
    return { listed, drill, drilled, armed, conf, goneFromList: !txt.includes('actionaudit-doc.md'), docStatus: docRow ? docRow.status : null };
  });

  // ── D) 助手：提问 → 回答（零 LLM 降级）──
  await flow('D_chat_send', async () => {
    await clickNav('助手'); await sleep(2500);
    const focused = await evalJs(`(() => { const el=document.querySelector('input[placeholder*="随便问"]'); if(el){el.focus();return 'ok';} return 'no-input'; })()`);
    await send('Input.insertText', { text: `${TAG} 总结我最近的记忆` }, sessionId);
    await sleep(400);
    const sent = await clickTitle('发送');
    await sleep(4000);
    const txt = await bodyText();
    await shot('d-chat.png');
    return { focused, sent, answered: txt.includes(TAG) || /降级|未配置|配置|零 LLM|回答/.test(txt), snippetLen: txt.length };
  });

  // ── E) 红线试跑：零 LLM 干跑 ──
  await flow('E_redline', async () => {
    await clickNav('红线试跑'); await sleep(2200);
    const before = await bodyText();
    const run = await clickText('试跑');
    await sleep(3000);
    const txt = await bodyText();
    await shot('e-redline.png');
    return { run, changed: txt !== before, resultShown: /红线|触发|规则|通过|拦截|risk|red/i.test(txt) };
  });

  // ── F) 记忆：搜索 → 检查器 → 静音 ──
  await flow('F_memories_mute', async () => {
    await clickNav('记忆'); await sleep(2500);
    const searched = await evalJs(`(() => { const el=document.querySelector('main input.w-48')||document.querySelector('main input[placeholder*="搜索"]')||document.querySelector('main input'); if(!el) return 'no-search'; const set=Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype,'value').set; set.call(el, ${JSON.stringify(TAG)}); el.dispatchEvent(new Event('input',{bubbles:true})); return 'typed'; })()`);
    await sleep(2000);
    let txt = await bodyText();
    const found = txt.includes(TAG);
    const opened = await evalJs(`(() => { const tr=[...document.querySelectorAll('tr,li,[class*=row]')].find(x=>x.textContent.includes(${JSON.stringify(TAG)})); if(tr){tr.click();return 'clicked';} return 'not-found'; })()`);
    await sleep(1500);
    await shot('f1-inspector.png');
    const muted = await clickTitle('静音');
    await sleep(1500);
    txt = await bodyText();
    await shot('f2-after-mute.png');
    return { searched, found, opened, muted, showsUnmute: txt.includes('取消静音') || txt.includes('已静音') };
  });

  // ── G) 图谱：图例显隐 + tab 切换 ──
  await flow('G_graph', async () => {
    await clickNav('图谱'); await sleep(4500);
    let txt = await bodyText();
    const m1 = txt.match(/(\d+) 节点/);
    const legend = await evalJs(`(() => { const b=document.querySelector('button[title="点击类型可显隐节点"]'); if(!b) return 'no-legend'; const l=b.textContent.trim(); b.click(); return l; })()`);
    await sleep(2000);
    txt = await bodyText();
    const m2 = txt.match(/(\d+) 节点/);
    await shot('g-graph.png');
    const tab = await clickText('3D 投影');
    await sleep(2500);
    txt = await bodyText();
    await shot('g-3d.png');
    return { nodesBefore: m1 ? +m1[1] : null, legend, nodesAfter: m2 ? +m2[1] : null, reduced: m1 && m2 && +m2[1] < +m1[1], tab3d: tab, tab3dRendered: /3D|投影|canvas/i.test(txt) };
  });

  // ── H) 命令面板：打开 + 检索 + 主题切换 ──
  await flow('H_palette', async () => {
    const opened = await clickNav('搜索').catch(() => 'not-found');
    // 搜索按钮 title=搜索；点它打开面板
    await evalJs(`(() => { const b=[...document.querySelectorAll('aside button[title]')].find(el=>el.getAttribute('title')==='搜索'); if(b) b.click(); })()`);
    await sleep(1200);
    const typed = await evalJs(`(() => { const el=document.querySelector('input[placeholder*="搜索"], input[type=search], [contenteditable]'); if(el){ el.focus(); return 'ok'; } return 'no-input'; })()`);
    await send('Input.insertText', { text: TAG }, sessionId);
    await sleep(1800);
    let txt = await bodyText();
    const showsResult = txt.includes(TAG) || txt.includes('记忆') || txt.includes('页面');
    await shot('h-palette.png');
    // 关闭面板，切主题（palette 动作或 TopBar）
    await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }, sessionId);
    await sleep(600);
    const themeBefore = await evalJs('document.documentElement.className + "|" + (document.body?document.body.className:"")');
    const themeBtn = await clickTitle('深色').catch(() => 'nf');
    const themeBtn2 = themeBtn === 'not-found' ? await clickTitle('浅色') : themeBtn;
    await sleep(800);
    const themeAfter = await evalJs('document.documentElement.className + "|" + (document.body?document.body.className:"")');
    await shot('h-theme.png');
    return { opened, typed, showsResult, themeChanged: themeBefore !== themeAfter };
  });

  // ── I) 设置：语言/密度切换 ──
  await flow('I_settings', async () => {
    await clickNav('设置'); await sleep(2200);
    const before = await bodyText();
    const langBtn = await clickText('EN').catch(() => 'nf');
    await sleep(1200);
    const txt = await bodyText();
    await shot('i-settings.png');
    return { langBtn, langChanged: txt !== before, hasEnContent: /Settings|Language|Theme|Density/.test(txt) || txt !== before };
  });

  writeFileSync(path.join(OUT, 'action_audit.json'), JSON.stringify({ TAG, R, errs }, null, 2));
  for (const [k, v] of Object.entries(R)) console.log(`[${k}] ${JSON.stringify(v)}`);
  if (errs.length) { console.log('JS/CONSOLE ERRORS (' + errs.length + '):'); errs.slice(0, 25).forEach((e) => console.log('  ' + e.slice(0, 300))); }
  console.log('DONE');
} finally {
  try { ws.close(); } catch {}
  chrome.kill();
  await sleep(800);
  try { rmSync(profileDir, { recursive: true, force: true, maxRetries: 3, retryDelay: 300 }); } catch (e) { console.log('profile cleanup deferred: ' + e.message); }
}