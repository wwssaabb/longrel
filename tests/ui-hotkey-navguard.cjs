/**
 * 无头 Chrome + CDP 断言：hotkey-settings.html 的未保存改动导航拦截。
 * 运行：node tests/ui-hotkey-navguard.cjs
 * 零依赖：Node 22 内置 WebSocket，spawn 系统 Chrome。
 */
'use strict';
const { spawn } = require('child_process');
const path = require('path');
const http = require('http');

const fs = require('fs');
const CHROME_CANDIDATES = [
  'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
  'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
  path.join(process.env.LOCALAPPDATA || '', 'Google\\Chrome\\Application\\chrome.exe'),
  'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
];
const CHROME = CHROME_CANDIDATES.find((p) => p && fs.existsSync(p));
if (!CHROME) {
  console.error('未找到 Chrome/Edge，可设置环境变量 CHROME_PATH 指向浏览器可执行文件。');
  process.exit(2);
}
const CHROME_BIN = process.env.CHROME_PATH || CHROME;
const PORT = 9333;
const PAGE = 'file:///' + path.resolve(__dirname, '..', 'ui', 'hotkey-settings.html').replace(/\\/g, '/');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const getJSON = (url) => new Promise((resolve, reject) => {
  http.get(url, (res) => {
    let d = '';
    res.on('data', (c) => (d += c));
    res.on('end', () => { try { resolve(JSON.parse(d)); } catch (e) { reject(e); } });
  }).on('error', reject);
});

let chrome;
let ws;
let seq = 0;
const pending = new Map();

function cdp(method, params = {}) {
  return new Promise((resolve, reject) => {
    const id = ++seq;
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
}

function onMessage(raw) {
  const msg = JSON.parse(raw);
  if (msg.id && pending.has(msg.id)) {
    const p = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) p.reject(new Error(JSON.stringify(msg.error)));
    else p.resolve(msg.result);
  }
}

async function evaluate(expr) {
  const r = await cdp('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true });
  if (r.exceptionDetails) throw new Error('eval exception: ' + JSON.stringify(r.exceptionDetails));
  return r.result && r.result.value;
}

const results = [];
function check(name, pass, detail) {
  results.push({ name, pass, detail });
  console.log((pass ? 'PASS' : 'FAIL') + ' ' + name + (detail ? ' — ' + detail : ''));
}

async function main() {
  chrome = spawn(CHROME_BIN, [
    '--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check',
    '--remote-debugging-port=' + PORT,
    '--user-data-dir=' + path.join(require('os').tmpdir(), 'navguard-cdp-' + Date.now()),
    'about:blank',
  ], { stdio: 'ignore' });

  let target;
  for (let i = 0; i < 60; i++) {
    await sleep(200);
    try {
      const list = await getJSON('http://127.0.0.1:' + PORT + '/json/list');
      target = list.find((t) => t.type === 'page');
      if (target) break;
    } catch (_) { /* 启动中 */ }
  }
  if (!target) throw new Error('Chrome 调试端口未就绪');

  ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
  ws.onmessage = (e) => onMessage(e.data);

  await cdp('Page.enable');
  await cdp('Runtime.enable');
  async function gotoPage() {
    await cdp('Page.navigate', { url: PAGE });
    for (let i = 0; i < 50; i++) {
      await sleep(100);
      try {
        if (await evaluate('!!window.__navGuard && !!document.getElementById("resetAll")')) return;
      } catch (_) { /* 导航中 */ }
    }
    throw new Error('页面脚本未就绪：' + PAGE);
  }
  await gotoPage();

  // 1) 初始：无改动，导航拦截未激活，链接仍指向 settings.html
  const init = await evaluate(`JSON.stringify({
    dirty: window.__navGuard.dirty,
    blocked: window.__navGuard.blocked,
    href: document.querySelector('.setnav a[href="settings.html"]').getAttribute('href')
  })`);
  const s0 = JSON.parse(init);
  check('初始无改动、拦截未激活、链接有效', s0.dirty === false && s0.blocked === false && s0.href === 'settings.html', JSON.stringify(s0));

  // 2) 无改动点导航：不拦截（outcome 保持 none，用 href 判定放行）
  const cleanClick = await evaluate(`(function(){
    window.__navGuard.outcome='none';
    var a=document.querySelector('.setnav a[href="settings.html"]');
    var ev=new MouseEvent('click',{bubbles:true,cancelable:true});
    a.dispatchEvent(ev);
    return JSON.stringify({defaultPrevented:ev.defaultPrevented, blocked:window.__navGuard.blocked});
  })()`);
  const s1 = JSON.parse(cleanClick);
  check('无改动时导航不被拦截', s1.defaultPrevented === false && s1.blocked === false, JSON.stringify(s1));
  // 上一步默认行为真的跳到了 settings.html，重新回到快捷键页继续后续断言
  await gotoPage();

  // 3) 制造 dirty：点「恢复默认」（会 setDirty(true)）
  const madeDirty = await evaluate(`(function(){
    document.getElementById('resetAll').click();
    return JSON.stringify({dirty:window.__navGuard.dirty, saveDisabled:document.getElementById('save').disabled});
  })()`);
  const s2 = JSON.parse(madeDirty);
  check('改动后 dirty=true 且保存按钮可用', s2.dirty === true && s2.saveDisabled === false, JSON.stringify(s2));

  // 4) dirty 点导航：拦截、确认条出现、URL 不变
  const dirtyClick = await evaluate(`(function(){
    var a=document.querySelector('.setnav a[href="settings.html"]');
    var ev=new MouseEvent('click',{bubbles:true,cancelable:true});
    a.dispatchEvent(ev);
    return JSON.stringify({
      defaultPrevented:ev.defaultPrevented,
      blocked:window.__navGuard.blocked,
      guardHidden:document.getElementById('navGuard').hidden,
      outcome:window.__navGuard.outcome,
      url:location.pathname
    });
  })()`);
  const s3 = JSON.parse(dirtyClick);
  check('有改动时导航被拦截、确认条显示、未跳转',
    s3.defaultPrevented === true && s3.blocked === true && s3.guardHidden === false &&
    s3.outcome === 'blocked' && /hotkey-settings\.html$/.test(s3.url), JSON.stringify(s3));

  // 5) 点「留在这里」：关闭确认条、dirty 仍在、outcome=stayed
  const stayed = await evaluate(`(function(){
    document.getElementById('navStay').click();
    return JSON.stringify({
      blocked:window.__navGuard.blocked, dirty:window.__navGuard.dirty,
      outcome:window.__navGuard.outcome
    });
  })()`);
  const s4 = JSON.parse(stayed);
  check('点「留在这里」关闭确认条且保留改动',
    s4.blocked === false && s4.dirty === true && s4.outcome === 'stayed', JSON.stringify(s4));

  // 6) 再次 dirty 点导航 → 点「丢掉改动并离开」：outcome=left、目标记录正确
  const left = await evaluate(`(function(){
    var a=document.querySelector('.setnav a[href="settings.html"]');
    a.dispatchEvent(new MouseEvent('click',{bubbles:true,cancelable:true}));
    document.getElementById('navLeave').click();
    return JSON.stringify({
      outcome:window.__navGuard.outcome,
      lastTarget:window.__navGuard.lastTarget,
      blocked:window.__navGuard.blocked
    });
  })()`);
  const s5 = JSON.parse(left);
  check('点「丢掉改动并离开」记录目标且关闭确认条',
    s5.outcome === 'left' && s5.lastTarget === 'settings.html' && s5.blocked === false, JSON.stringify(s5));

  // 7) 保存后 dirty=false，再点导航放行
  const afterSave = await evaluate(`(function(){
    document.getElementById('save').click();
    var a=document.querySelector('.setnav a[href="settings.html"]');
    var ev=new MouseEvent('click',{bubbles:true,cancelable:true});
    a.dispatchEvent(ev);
    return JSON.stringify({dirty:window.__navGuard.dirty, defaultPrevented:ev.defaultPrevented});
  })()`);
  const s6 = JSON.parse(afterSave);
  check('保存后导航恢复放行', s6.dirty === false && s6.defaultPrevented === false, JSON.stringify(s6));

  ws.close();
  chrome.kill();
  const failed = results.filter((r) => !r.pass);
  console.log('\nTOTAL ' + results.length + '  PASS ' + (results.length - failed.length) + '  FAIL ' + failed.length);
  process.exit(failed.length ? 1 : 0);
}

main().catch((e) => {
  console.error('ERROR', e);
  if (chrome) chrome.kill();
  process.exit(2);
});
