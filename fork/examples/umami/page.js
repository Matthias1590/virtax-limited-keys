// page.js <file.png> [stay]: opens the overview in a browser, signed in, and takes a picture once it is all there.
// With "stay" it stays open: when /tmp/changed appears, it waits until the page looks different, then until it is still,
// and takes a picture to the file that is named there.
const fs = require('node:fs');
const { chromium } = require('/pw/node_modules/playwright-core');
const say = (...x) => console.log('@', Date.now(), ...x);
const sleep = ms => new Promise(done => setTimeout(done, ms));
const here = 'http://localhost:3000';
const json = async (path, body, token) => (await fetch(here + path, { method: body ? 'POST' : 'GET', body: body && JSON.stringify(body),
  headers: { 'content-type': 'application/json', ...(token && { authorization: `Bearer ${token}` }) } })).json();
const find = dir => fs.readdirSync(dir, { recursive: true }).map(f => `${dir}/${f}`).sort((a, b) => b.endsWith('.real') - a.endsWith('.real')).find(f => /\/(chrome-)?headless[-_]shell(\.real)?$/.test(f) && !fs.statSync(f).isDirectory() && (fs.statSync(f).size > 1e6));
(async () => {
  const browser = await chromium.launch({ executablePath: find('/pw/ch'), args: ['--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage'] });
  const page = await browser.newPage({ viewport: { width: 1200, height: 750 } });
  page.setDefaultTimeout(+process.env.WAIT || 400000);
  for (const what of ['pageerror', 'crash', 'requestfailed']) page.on(what, x => say(what, String(x?.stack ?? x?.url?.() ?? '').slice(0, 300)));
  page.on('console', m => m.type() === 'error' && Promise.all(m.args().map(a => a.evaluate(x => String(x?.stack ?? x)).catch(String))).then(a => say('console', a.join(' ').slice(0, 500))));
  await page.route('**/icons.duckduckgo.com/**', r => r.fulfill({ contentType: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><circle cx="4" cy="4" r="4" fill="#2680eb"/></svg>' }));
  while (!(await fetch(`${here}/api/heartbeat`).then(r => r.ok, () => false))) await sleep(100);
  say('server');
  const { token } = await json('/api/auth/login', { username: 'admin', password: 'umami-demo' });
  const site = (await json('/api/websites', null, token)).data.find(w => /SaaS/.test(w.name));
  await page.addInitScript(t => localStorage.setItem('umami.auth', JSON.stringify(t)), token);
  await page.goto(`${here}/websites/${site.id}?date=30day`);
  await page.waitForSelector('canvas').catch(async e => { say('there is', (await page.evaluate(() => document.body.innerText).catch(String)).slice(0, 600)); throw e; });
  await page.waitForFunction(() => /Visitors\s+[\d.]+k/.test(document.body.innerText)); // the numbers, and the chart
  say('page');
  const shot = async () => (await page.screenshot({ clip: { x: 260, y: 160, width: 940, height: 590 } })).toString('base64');
  await sleep(1000);
  await page.screenshot({ path: process.argv[2], scale: 'css' });
  if (process.argv[3] !== 'stay') process.exit();
  let before = await shot();
  say('stays');
  while (!fs.existsSync('/tmp/changed')) await sleep(50);
  let now;
  while ((now = await shot()) === before) await sleep(50);
  say('different');
  for (let last; last !== now; await sleep(300)) { last = now; now = await shot(); }
  await page.screenshot({ path: fs.readFileSync('/tmp/changed', 'utf8').trim() });
  say('picture');
  process.exit();
})().catch(async e => { say(String(e)); process.exit(1); });
