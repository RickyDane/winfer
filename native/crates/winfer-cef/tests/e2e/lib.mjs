// Starts the demo app in a bundle and drives it: lines on stdin, Chromium over DevTools.
import { spawn } from 'node:child_process';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export const wait = ms => new Promise(r => setTimeout(r, ms));
export async function until(what, f, ms = 5000) {
  const end = Date.now() + ms;
  for (let last; ; await wait(40)) {
    try { last = await f(); if (last) return last; } catch (e) { last = e; }
    if (Date.now() > end) throw new Error(`timed out: ${what} (${last instanceof Error ? last.message : JSON.stringify(last)})`);
  }
}

/// `app`: a bundle with the framework in Contents/Frameworks (see README.md).
export async function start({ app = process.env.DEMO_APP, data = fs.mkdtempSync(path.join(os.tmpdir(), 'winfer-cef-')), port = 9340 + (process.pid % 200) } = {}) {
  const c = path.join(app, 'Contents');
  const child = spawn(path.join(c, 'MacOS/Demo'), [path.join(c, 'Frameworks/Chromium Embedded Framework.framework'), path.join(c, 'winfer-browser-helper'), data, String(port)], { stdio: ['pipe', 'pipe', process.env.VERBOSE ? 'inherit' : 'ignore'] });
  const events = [], waiting = [];
  let rest = '', exit = null;
  child.on('exit', (code, signal) => { exit = signal ?? code; waiting.splice(0).forEach(w => w[1](new Error(`the app ended (${exit})`))); });
  child.stdout.on('data', d => {
    const lines = (rest + d).split('\n');
    rest = lines.pop();
    for (const l of lines) {
      if (process.env.VERBOSE) console.error('  <', l);
      if (l.startsWith('event ')) events.push(l.slice(6));
      else { const w = waiting.shift(); if (l.startsWith('err')) w?.[1](new Error(l)); else w?.[0](l.slice(3)); }
    }
  });
  const send = line => new Promise((r, j) => { if (exit !== null) return j(new Error('the app ended')); waiting.push([r, j]); child.stdin.write(line + '\n'); });
  await until('start', () => events.some(e => e.startsWith('Started')), 20000);
  const demo = {
    send, events, data, port, child, exit: () => exit,
    async open(profile, url) { const [target, context] = (await send(`open ${profile} ${url}`)).split(' '); return { target, context }; },
    async stop() { if (exit === null) { await send('quit').catch(() => {}); await until('exit', () => exit !== null); } return exit; },
  };
  return demo;
}

export async function cdp(port, where) {
  const url = where ?? (await (await fetch(`http://127.0.0.1:${port}/json/version`)).json()).webSocketDebuggerUrl;
  const ws = new WebSocket(url);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  let id = 0;
  const pending = new Map(), events = [];
  ws.onmessage = m => {
    const d = JSON.parse(m.data);
    if (!d.id) return events.push(d);
    const p = pending.get(d.id);
    pending.delete(d.id);
    d.error ? p[1](new Error(`${p[2]}: ${d.error.message}`)) : p[0](d.result);
  };
  const send = (method, params = {}, sessionId) => new Promise((r, j) => {
    pending.set(++id, [r, j, method]);
    ws.send(JSON.stringify({ id, method, params, sessionId }));
    setTimeout(() => j(new Error(`no answer: ${method}`)), 10000);
  });
  const attach = async targetId => {
    const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
    return {
      sessionId,
      send: (m, p) => send(m, p, sessionId),
      eval: async (expression, o = {}) => {
        const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, ...o }, sessionId);
        if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
        return r.result.value;
      },
    };
  };
  return { send, events, attach, close: () => ws.close() };
}

/// Pages by path; a function gets the request.
export async function serve(pages) {
  const server = http.createServer((req, res) => {
    const page = pages[req.url.split('?')[0]];
    if (page === undefined) { res.writeHead(404); return res.end('not found'); }
    if (typeof page === 'function') return page(req, res);
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(page);
  });
  await new Promise(r => server.listen(0, '127.0.0.1', r));
  return { url: `http://127.0.0.1:${server.address().port}`, close: () => { server.closeAllConnections(); server.close(); } };
}

const results = [];
export async function check(name, f) {
  try { await f(); results.push(true); console.log(`ok   ${name}`); } catch (e) { results.push(false); console.log(`FAIL ${name}\n     ${e.message}`); }
}
export const done = () => { const bad = results.filter(r => !r).length; console.log(`${results.length - bad} passed, ${bad} failed`); process.exit(bad ? 1 : 0); };
export const eq = (a, b) => { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`${JSON.stringify(a)} is not ${JSON.stringify(b)}`); };
export const ok = (v, what = 'not true') => { if (!v) throw new Error(what); };
