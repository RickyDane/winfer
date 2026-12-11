// What winfer's backend and Playwright need of the DevTools endpoint:
// DEMO_APP=<bundle> PLAYWRIGHT=<playwright-core's folder> node bridge.mjs
import { start, cdp, serve, until, check, done, eq, ok, wait } from './lib.mjs';
import { createRequire } from 'node:module';
import fs from 'node:fs';
import path from 'node:path';
const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT ?? 'playwright-core');

const site = await serve({
  '/': `<title>Home</title><button onclick="this.textContent='clicked'">press</button><input aria-label=name><input type=file aria-label=file onchange="document.title=this.files[0].name">
    <a href="/other" target=_blank>blank</a><a href="/file">file</a><button onclick="document.title=confirm('sure?')">ask</button>
    <select aria-label=pick><option>a<option>b</select><iframe src="/other"></iframe>
    <script>document.cookie='here=1; max-age=999'</script>`,
  '/other': '<title>Other</title><p>other</p>',
  '/file': (req, res) => { res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-disposition': 'attachment; filename="a.bin"' }); res.end('hello'); },
});
const app = await start();
const dev = await cdp(app.port);
const url = `http://127.0.0.1:${app.port}`;

await check('a web page can\'t use the endpoint', async () => {
  for (const p of ['/json/version', '/json/list']) eq((await fetch(url + p, { headers: { origin: 'https://example.com' } })).status, 403);
  eq((await fetch(url + '/json/new?about:blank', { method: 'PUT' })).status, 405);
  ok((await (await fetch(url + '/json/version')).json()).webSocketDebuggerUrl.includes(`:${app.port}/`));
});

let context;
await check('a workspace\'s context, whose helper tab stays hidden', async () => {
  await dev.send('Target.setDiscoverTargets', { discover: true });
  const n = dev.events.length;
  context = (await dev.send('Target.createBrowserContext', { disposeOnDetach: false })).browserContextId;
  ok((await dev.send('Target.getBrowserContexts')).browserContextIds.includes(context));
  await wait(200);
  eq(dev.events.slice(n), []);
  eq((await dev.send('Target.getTargets')).targetInfos.filter(t => t.browserContextId === context), []);
});
await check('cookies of a context without tabs', async () => {
  const n = dev.events.length;
  await dev.send('Storage.setCookies', { browserContextId: context, cookies: [{ name: 'kept', value: 'x', domain: '127.0.0.1', path: '/', expires: Date.now() / 1000 + 999 }] });
  eq((await dev.send('Storage.getCookies', { browserContextId: context })).cookies.map(c => c.name), ['kept']);
  eq(dev.events.slice(n), []);
});
let tab;
await check('a tab opens in its context and is told of', async () => {
  tab = (await dev.send('Target.createTarget', { url: site.url + '/', browserContextId: context })).targetId;
  await until('told', () => dev.events.some(e => e.method === 'Target.targetCreated' && e.params.targetInfo.targetId === tab && e.params.targetInfo.browserContextId === context));
  await dev.send('Target.createTarget', { url: 'about:blank', browserContextId: 'nope' }).then(() => { throw new Error('opened'); }, e => ok(/Failed to find browser context/.test(e.message), e.message));
});
await check('a new title is told', async () => {
  const p = await dev.attach(tab);
  await until('loaded', () => p.eval('location.href!=="about:blank"&&document.readyState==="complete"'));
  await p.eval('document.title="Another title"');
  await until('told', () => dev.events.some(e => e.method === 'Target.targetInfoChanged' && e.params.targetInfo.targetId === tab && e.params.targetInfo.title === 'Another title'));
});
await check('dialogs wait for an answer over DevTools', async () => {
  const p = await dev.attach(tab);
  await p.send('Page.enable');
  for (const [accept, text, answer] of [[true, 'typed', 'typed'], [false, undefined, null]]) {
    const n = dev.events.length;
    const said = p.eval('prompt("Name?")');
    await until('dialog', () => dev.events.slice(n).some(e => e.method === 'Page.javascriptDialogOpening' && e.params.message === 'Name?'));
    await wait(300);
    ok(!dev.events.slice(n).some(e => e.method === 'Page.javascriptDialogClosed'));
    await p.send('Page.handleJavaScriptDialog', { accept, ...(text ? { promptText: text } : {}) });
    eq(await said, answer);
  }
});
await check('screencast frames of a parked tab', async () => {
  const p = await dev.attach(tab);
  await p.send('Emulation.setFocusEmulationEnabled', { enabled: true });
  await p.send('Page.enable');
  await p.send('Page.startScreencast', { format: 'jpeg', quality: 50 });
  await p.eval('setInterval(()=>document.body.style.paddingTop=Math.random()*9+"px",50);1');
  await until('frame', () => dev.events.some(e => e.method === 'Page.screencastFrame'));
  await p.send('Page.stopScreencast');
});

const browser = await chromium.connectOverCDP(url);
await check('Playwright finds the tab', async () => {
  const pages = browser.contexts().flatMap(c => c.pages());
  ok(pages.some(p => p.url() === site.url + '/'), pages.map(p => p.url()).join());
});
await check('Playwright: a context of its own, separate and thrown away', async () => {
  const c = await browser.newContext({ viewport: { width: 700, height: 500 }, userAgent: 'test/1', locale: 'de-DE', acceptDownloads: true });
  const page = await c.newPage();
  await page.goto(site.url + '/');
  eq(await page.evaluate('[innerWidth,innerHeight,navigator.userAgent,navigator.language]'), [700, 500, 'test/1', 'de-DE']);
  await page.getByRole('button', { name: 'press' }).click();
  await page.getByRole('button', { name: 'clicked' }).waitFor();
  await page.getByLabel('name').fill('héllo');
  await page.getByLabel('name').press('End');
  await page.keyboard.type('!');
  eq(await page.getByLabel('name').inputValue(), 'héllo!');
  await page.getByLabel('pick').selectOption('b');
  eq(await page.getByLabel('pick').inputValue(), 'b');
  eq(await page.frameLocator('iframe').locator('p').textContent(), 'other');
  page.once('dialog', d => d.accept());
  await page.getByRole('button', { name: 'ask' }).click();
  eq(await page.title(), 'true');
  const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.getByLabel('file').click()]);
  fs.writeFileSync(path.join(app.data, 'up.txt'), 'x');
  await chooser.setFiles(path.join(app.data, 'up.txt'));
  eq(await page.title(), 'up.txt');
  const [popup] = await Promise.all([page.waitForEvent('popup'), page.getByRole('link', { name: 'blank' }).click()]);
  await popup.waitForLoadState();
  eq([popup.url(), c.pages().length, await popup.opener() === page], [site.url + '/other', 2, true]);
  const [download] = await Promise.all([page.waitForEvent('download'), page.getByRole('link', { name: 'file' }).click()]);
  eq([download.suggestedFilename(), fs.readFileSync(await download.path(), 'utf8')], ['a.bin', 'hello']);
  const shot = await page.screenshot({ fullPage: true });
  ok(shot.length > 1000);
  eq((await c.cookies()).map(x => x.name), ['here']);
  await c.addCookies([{ name: 'more', value: '1', url: site.url }]);
  await c.clearCookies({ name: 'here' });
  eq((await c.cookies()).map(x => x.name), ['more']);
  await c.grantPermissions(['geolocation', 'clipboard-read', 'clipboard-write'], { origin: site.url });
  await c.setGeolocation({ latitude: 5, longitude: 6 });
  eq(await page.evaluate('new Promise(r=>navigator.geolocation.getCurrentPosition(p=>r(p.coords.latitude),e=>r(e.message)))'), 5);
  await c.clearPermissions();
  await c.grantPermissions(['notifications']);
  eq(await page.evaluate('Notification.permission'), 'granted');
  await page.goto(site.url.replace('127.0.0.1', 'localhost') + '/other');
  eq(await page.evaluate('Notification.permission'), 'granted');
  await c.clearPermissions();
  eq(await page.evaluate('Notification.permission'), 'default');
  await popup.close();
  eq(c.pages().length, 1);
  eq((await dev.send('Storage.getCookies', { browserContextId: context })).cookies.map(x => x.name).sort(), ['here', 'kept']);
  await c.close();
});
await check('Playwright: routing and pdf', async () => {
  const c = await browser.newContext();
  const page = await c.newPage();
  await page.route('**/other', r => r.fulfill({ contentType: 'text/html', body: '<title>mocked</title>' }));
  await page.goto(site.url + '/other');
  eq(await page.title(), 'mocked');
  console.log('     pdf:', await page.pdf().then(b => b.length, e => e.message.split('\n')[0]));
  await c.close();
});
await check('many tabs at once', async () => {
  const c = await browser.newContext();
  const pages = await Promise.all(Array.from({ length: 8 }, () => c.newPage()));
  await Promise.all(pages.map((p, i) => p.goto(`${site.url}/other?${i}`)));
  eq(await Promise.all(pages.map(p => p.evaluate('location.search'))), pages.map((_, i) => `?${i}`));
  await Promise.all(pages.map(p => p.screenshot()));
  await c.close();
});
await check('contexts end with the connection that made them', async () => {
  const other = await chromium.connectOverCDP(url);
  const c = await other.newContext();
  await (await c.newPage()).goto(site.url + '/other?mine');
  const there = async () => (await dev.send('Target.getTargets')).targetInfos.some(t => t.url.endsWith('?mine'));
  ok(await there());
  await other.close();
  await until('gone', async () => !(await there()));
  ok((await dev.send('Target.getBrowserContexts')).browserContextIds.includes(context));
});
await check('Browser.close leaves the app alone', async () => {
  await dev.send('Browser.close').then(() => { throw new Error('closed'); }, () => {});
  eq(app.exit(), null);
});
await browser.close();
await check('a workspace\'s context can be dropped', async () => {
  await dev.send('Target.disposeBrowserContext', { browserContextId: context });
  await until('gone', async () => !(await dev.send('Target.getTargets')).targetInfos.some(t => t.targetId === tab));
  ok(!(await dev.send('Target.getBrowserContexts')).browserContextIds.includes(context));
});
dev.close();
eq(await app.stop(), 0);
fs.rmSync(app.data, { recursive: true, force: true });
site.close();
done();
