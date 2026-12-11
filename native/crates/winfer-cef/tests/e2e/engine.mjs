// The engine by itself: DEMO_APP=<bundle> node engine.mjs
import { start, cdp, serve, wait, until, check, done, eq, ok } from './lib.mjs';
import fs from 'node:fs';
import path from 'node:path';

const site = await serve({
  '/': `<title>Home</title><body style="margin:0;height:3000px">
    <button id=b style="position:absolute;left:100px;top:100px;width:100px;height:40px" onclick="window.n=(window.n||0)+1">b</button>
    <input id=i style="position:absolute;left:100px;top:200px;width:200px;height:30px">
    <a id=blank href="/other" target=_blank style="position:absolute;left:100px;top:300px;width:100px;height:30px;display:block">blank</a>
    <a id=link href="/other?plain" style="position:absolute;left:100px;top:350px;width:100px;height:30px;display:block">link</a>
    <p style="position:absolute;left:100px;top:400px">needle one needle two <span>needle</span></p>
    <script>window.events=[];for(const t of ['keydown','wheel','contextmenu','dblclick'])addEventListener(t,e=>events.push(t+':'+(e.key??'')))</script>`,
  '/other': '<title>Other</title>other',
  '/cookie': (req, res) => { res.writeHead(200, { 'content-type': 'text/html', 'set-cookie': ['sid=1; Path=/; Max-Age=9999; HttpOnly', 'sess=2; Path=/'] }); res.end(`got ${req.headers.cookie ?? 'none'}`); },
  '/file': (req, res) => { res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-disposition': 'attachment; filename="r é.bin"' }); res.end('hello'); },
  '/slow': (req, res) => { res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-disposition': 'attachment; filename="slow.bin"', 'content-length': 10_000_000 }); const t = setInterval(() => res.write(Buffer.alloc(1000)), 50); req.on('close', () => clearInterval(t)); },
});

let app = await start();
let dev = await cdp(app.port);
const one = await app.open('one', site.url + '/');
const two = await app.open('two', site.url + '/other');
const page = await dev.attach(one.target), second = await dev.attach(two.target);
const X = 220; // the sidebar
const event = (start, ms) => until(`event ${start}`, () => app.events.find(e => e.startsWith(start)), ms);

await check('profiles are separate contexts', () => ok(one.context !== two.context && one.target !== two.target));
await check('a parked tab has its size and is hidden', async () => { eq(await page.eval('[innerWidth,innerHeight,document.visibilityState]'), [1280, 800, 'hidden']); });
await check('focus emulation wakes a parked tab', async () => {
  await second.send('Emulation.setFocusEmulationEnabled', { enabled: true });
  eq(await second.eval('document.visibilityState'), 'visible');
  ok(await second.eval('new Promise(r=>{let n=0;const s=performance.now();const f=()=>++n>10?r(performance.now()-s<1500):requestAnimationFrame(f);f()})'), 'animation frames are slow');
  const shot = await second.send('Page.captureScreenshot', {});
  ok(shot.data.length > 1000);
});
await check('the shown tab fills its place and follows it', async () => {
  await app.send(`show ${one.target}`);
  await until('size', async () => JSON.stringify(await page.eval('[innerWidth,innerHeight,document.visibilityState]')) === JSON.stringify([1100 - X, 760, 'visible']));
  await app.send('size 900 600');
  await until('size', async () => (await page.eval('innerWidth+"x"+innerHeight')) === `${900 - X}x600`);
  await app.send('size 1100 760');
  await until('size', async () => (await page.eval('innerWidth+"x"+innerHeight')) === `${1100 - X}x760`);
});
await check('a click reaches the page, gives it the keyboard and tells the app', async () => {
  await app.send(`click ${X + 150} 120`);
  await until('click', () => page.eval('window.n===1'));
  const s = await app.send('state');
  ok(s.includes('pageFocus=true') && s.includes('clicks=1'), s);
  await event(`Focused { target: "${one.target}"`);
});
await check('typing goes to the page', async () => {
  await app.send(`click ${X + 150} 215`);
  await app.send('type hello');
  await until('text', () => page.eval('i.value==="hello"'));
  await app.send('key 123 none left');
  await app.send('type X');
  await until('text', () => page.eval('i.value==="hellXo"')).catch(async e => { throw new Error(e.message + await page.eval('i.value')); });
  ok(!app.events.some(e => e.startsWith('GpuiKey') && !/cmd|ctrl/.test(e)), 'plain keys went to the app: ' + app.events.filter(e => e.startsWith('GpuiKey')));
});
await check('shortcuts are offered to the app first', async () => { await app.send('key 17 cmd t'); await event('GpuiKey cmd-t'); });
await check('editing commands', async () => {
  await app.send(`edit ${one.target} selectall`);
  await until('selection', () => page.eval('i.selectionEnd-i.selectionStart===6'));
  await app.send(`edit ${one.target} undo`);
  await until('undo', () => page.eval('i.value!=="hellXo"'));
});
await check('the app takes the keyboard back', async () => {
  await app.send('focus app');
  ok((await app.send('state')).includes('pageFocus=false'));
  const before = await page.eval('i.value');
  await app.send('type zz');
  await wait(150);
  eq(await page.eval('i.value'), before);
});
await check('the wheel and a drag', async () => {
  await app.send(`drag ${X + 100} 425 ${X + 260} 425`);
  await until('selection', () => page.eval('getSelection().toString().includes("needle")'));
});
await check('something of the app over the page gets the mouse', async () => {
  const n = await page.eval('window.n');
  await app.send('menu on');
  await wait(200);
  await app.send(`click ${X + 150} 120`);
  await wait(200);
  eq(await page.eval('window.n'), n);
  await app.send('menu off');
  await wait(200);
  await app.send(`click ${X + 150} 120`);
  await until('click', () => page.eval(`window.n===${n + 1}`));
});
await check('double click', async () => { await app.send(`click ${X + 150} 425 left 2`); await until('dblclick', () => page.eval('events.includes("dblclick:")')); });
await check('find', async () => {
  await app.send(`find ${one.target} needle`);
  ok((await event('Found')).includes('count: 3, index: '), app.events.filter(e => e.startsWith('Found')).join());
  await app.send(`findnext ${one.target} needle`);
  await until('next', () => app.events.some(e => e.includes('count: 3, index: 2')));
});
await check('zoom', async () => {
  await app.send(`zoom ${one.target} 2`);
  await until('zoom', () => page.eval('devicePixelRatio>=2 && innerWidth===440'));
  await app.send(`zoom ${one.target} 1`);
  await until('zoom', () => page.eval('innerWidth===880'));
});
await check('navigation over DevTools leaves the keyboard alone', async () => {
  await app.send('focus app');
  await page.send('Page.navigate', { url: site.url + '/other' });
  await page.send('Page.bringToFront');
  await dev.send('Target.activateTarget', { targetId: one.target });
  await wait(500);
  const s = await app.send('state');
  ok(s.includes('pageFocus=false'), s);
  await page.send('Page.navigate', { url: site.url + '/' });
  await until('home', () => page.eval('document.title==="Home"'));
});
await check('a page\'s new window becomes a tab with its opener', async () => {
  await page.eval('window.w=window.open("/other","x","width=300,height=200");1', { userGesture: true });
  const e = await event('Popup');
  ok(e.includes(`opener: "${one.target}", foreground: true`) && e.includes(`context: "${one.context}"`), e);
  const target = e.match(/target: "(\w+)"/)[1];
  const popup = await dev.attach(target);
  await until('loaded', () => popup.eval('document.title==="Other"'));
  ok(await popup.eval('!!window.opener'));
  await page.eval('w.close()');
  await event(`Closed { target: "${target}"`);
  ok(!(await dev.send('Target.getTargets')).targetInfos.some(t => t.targetId === target));
});
await check('a click on a target=_blank link', async () => {
  const n = app.events.filter(e => e.startsWith('Popup')).length;
  await app.send(`click ${X + 150} 315`);
  await until('popup', () => app.events.filter(e => e.startsWith('Popup')).length === n + 1);
});
await check('a tab closed over DevTools is gone and the window stays', async () => {
  const t = await app.open('two', site.url + '/other');
  await dev.send('Target.closeTarget', { targetId: t.target });
  await event(`Closed { target: "${t.target}"`);
  await app.send(`show ${t.target}`);
  await app.send(`show ${one.target}`);
  ok((await app.send('state')).includes('key='));
});
await check('the shown tab closes; the app gets the keyboard', async () => {
  const t = await app.open('two', site.url + '/');
  await app.send(`show ${t.target}`);
  await wait(300);
  await app.send(`click ${X + 150} 215`);
  ok((await app.send('state')).includes('pageFocus=true'));
  await app.send(`close ${t.target}`);
  await event(`Closed { target: "${t.target}"`);
  const s = await app.send('state');
  ok(s.includes('responder=GPUIView'), s);
  await app.send(`show ${one.target}`);
});
await check('a page with unsaved changes doesn\'t block closing', async () => {
  const t = await app.open('two', site.url + '/');
  const p = await dev.attach(t.target);
  await p.eval('onbeforeunload=e=>e.preventDefault();1', { userGesture: true });
  await app.send(`close ${t.target}`);
  await event(`Closed { target: "${t.target}"`);
});
const files = fs.mkdtempSync(path.join(app.data, 'files-'));
const heard = (method, f = () => true, from = 0) => dev.events.slice(from).filter(e => e.method === `Browser.${method}`).map(e => e.params).find(f);
await check('downloads', async () => {
  await dev.send('Browser.setDownloadBehavior', { behavior: 'allowAndName', browserContextId: one.context, downloadPath: files, eventsEnabled: true });
  await page.eval('location.href="/file";1', { userGesture: true });
  const d = await until('began', () => heard('downloadWillBegin'));
  eq([d.frameId, d.suggestedFilename, d.url], [one.target, 'r é.bin', site.url + '/file']);
  const end = await until('done', () => heard('downloadProgress', p => p.guid === d.guid && p.state === 'completed'));
  eq(end.filePath, path.join(files, d.guid));
  eq(fs.readFileSync(end.filePath, 'utf8'), 'hello');
});
await check('a canceled and a refused download', async () => {
  await page.eval('location.href="/slow";1', { userGesture: true });
  const { guid } = await until('began', () => heard('downloadWillBegin', d => d.suggestedFilename === 'slow.bin'));
  await until('running', () => heard('downloadProgress', p => p.guid === guid && p.receivedBytes > 0));
  await dev.send('Browser.cancelDownload', { guid });
  await until('canceled', () => heard('downloadProgress', p => p.guid === guid && p.state === 'canceled'));
  await dev.send('Browser.setDownloadBehavior', { behavior: 'deny', browserContextId: one.context, eventsEnabled: true });
  const n = dev.events.length;
  await page.eval('location.href="/file";1', { userGesture: true });
  await until('refused', () => heard('downloadProgress', p => p.state === 'canceled', n));
  eq(fs.readdirSync(files).length, 1);
});
await check('a profile in memory is dropped with its tabs', async () => {
  const t = await app.open('mem1', site.url + '/cookie');
  await app.send('closeprofile mem1');
  await event(`Closed { target: "${t.target}"`);
});
await check('cookies over a page session, by profile', async () => {
  const a = await app.open('one', site.url + '/cookie');
  const p = await dev.attach(a.target);
  await until('loaded', () => p.eval('document.body.innerText.startsWith("got")'));
  const names = async (s, m) => (await s.send(m)).cookies.map(c => c.name).sort();
  eq(await names(p, 'Network.getAllCookies'), ['sess', 'sid']);
  eq(await names(second, 'Network.getAllCookies'), []);
  console.log('     Storage.getCookies on a page session:', await names(p, 'Storage.getCookies').catch(e => e.message), '/', await names(second, 'Storage.getCookies').catch(e => e.message));
});
await check('permissions', async () => {
  const q = s => s.eval('Notification.permission');
  for (const [setting, want] of [['granted', 'granted'], ['denied', 'denied'], ['prompt', 'default']]) {
    await dev.send('Browser.setPermission', { permission: { name: 'notifications' }, setting, origin: site.url, browserContextId: one.context });
    await until(want, async () => (await q(page)) === want);
    eq(await q(second), 'default');
  }
  // Every name DevTools has: some crash Chromium when set.
  for (const n of 'geolocation midi midiSysex audioCapture videoCapture backgroundSync sensors paymentHandler idleDetection clipboardReadWrite clipboardSanitizedWrite storageAccess windowManagement localFonts nonsense'.split(' '))
    for (const origin of [site.url, undefined]) await dev.send('Browser.grantPermissions', { permissions: [n], origin, browserContextId: one.context }).catch(e => ok(/can't set/.test(e.message) && /midi|nonsense/.test(n), e.message));
  await until('granted', async () => (await q(page)) === 'default');
  await dev.send('Browser.resetPermissions', { browserContextId: one.context });
  eq(await page.eval('1'), 1);
});
await check('a made-up location, only where it was let', async () => {
  const where = s => s.eval('new Promise(r=>{navigator.geolocation.getCurrentPosition(p=>r(p.coords.latitude),e=>r(e.code));setTimeout(()=>r("none"),3000)})');
  const at = { latitude: 12, longitude: 2, accuracy: 1 };
  for (const s of [page, second]) await s.send('Emulation.setGeolocationOverride', at);
  await app.send(`show ${one.target}`);
  eq(await where(page), 1);
  await dev.send('Browser.grantPermissions', { permissions: ['geolocation'], origin: site.url, browserContextId: two.context });
  await second.send('Page.navigate', { url: site.url + '/other?2' });
  await until('loaded', () => second.eval('location.search==="?2"'));
  eq(await where(second), 12);
});
await check('no window of Chromium\'s own', async () => {
  const r = await page.send('Browser.getWindowForTarget').catch(e => e.message);
  console.log('     getWindowForTarget:', JSON.stringify(r));
});
dev.close();
await check('it quits cleanly, and cookies are there after a restart', async () => {
  eq(await app.stop(), 0);
  app = await start({ data: app.data });
  dev = await cdp(app.port);
  const a = await app.open('one', site.url + '/cookie');
  const p = await dev.attach(a.target);
  ok(/sid=1; sess=2/.test(await until('loaded', () => p.eval('document.body.innerText'))), 'no cookies');
  dev.close();
  eq(await app.stop(), 0);
});
fs.rmSync(app.data, { recursive: true, force: true });
site.close();
done();
