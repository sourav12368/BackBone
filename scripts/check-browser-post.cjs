// Post a form from a real browser and check the page keeps its Origin. Usage:
//   BASE_URL=http://localhost:8080 SESSION_TOKEN=<64 hex> NODE_PATH=<dir with playwright> \
//     node scripts/check-browser-post.cjs
// The HTTP tests set the Origin header by hand, so they cannot see a header policy that makes a
// browser send `Origin: null` (that is what `Referrer-Policy: no-referrer` did, see PR 414). This
// submits an empty, invalid form to a plugin action: the answer must not be 403 and the request
// must carry the page's own origin. Nothing is saved. Exits 1 on failure.
const { chromium } = require('playwright');
const base = process.env.BASE_URL || 'http://localhost:8080';
const token = process.env.SESSION_TOKEN;
if (!token) { console.error('set SESSION_TOKEN'); process.exit(2); }
const actions = (process.env.ACTIONS || '/app/people/do/employee_save,/app/leads/do/lead_new,/app/finance/do/customer_save').split(',');
(async () => {
  const browser = await chromium.launch();
  const ctx = await browser.newContext();
  await ctx.addCookies([{ name: '__Host-session', value: token, domain: new URL(base).hostname, path: '/', secure: true, httpOnly: true, sameSite: 'Strict' }]);
  let failed = false;
  for (const action of actions) {
    const page = await ctx.newPage();
    await page.goto(base + '/menu');
    let origin = null;
    page.on('request', (r) => { if (r.method() === 'POST') origin = r.headers().origin; });
    const [res] = await Promise.all([
      page.waitForResponse((r) => r.request().method() === 'POST'),
      page.evaluate((a) => { const f = document.createElement('form'); f.method = 'POST'; f.action = a; document.body.appendChild(f); f.submit(); }, action),
    ]);
    const ok = res.status() !== 403 && origin === new URL(base).origin;
    console.log(`${ok ? 'ok  ' : 'FAIL'} POST ${action} -> ${res.status()}, Origin ${origin}`);
    if (!ok) failed = true;
    await page.close();
  }
  await browser.close();
  process.exit(failed ? 1 : 0);
})();
