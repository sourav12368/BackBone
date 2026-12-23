// Run axe-core on the main screens at three widths. Usage:
//   BASE_URL=http://localhost:8080 SESSION_TOKEN=<64 hex> AXE_JS=node_modules/axe-core/axe.min.js \
//     NODE_PATH=<dir with playwright> node scripts/check-axe.cjs
// Exits 1 when any violation of impact serious or critical is found; lists the rest.
const { chromium } = require('playwright');
const fs = require('fs');
const base = process.env.BASE_URL || 'http://localhost:8080';
const token = process.env.SESSION_TOKEN;
if (!token || !process.env.AXE_JS) { console.error('set SESSION_TOKEN and AXE_JS'); process.exit(2); }
const axe = fs.readFileSync(process.env.AXE_JS, 'utf8');
const pages = (process.env.PAGES || '/sign-in,/menu,/app/my_work,/app/projects/projects,/app/projects/tasks,/app/leads,/app/leads/new,/app/people/staff,/app/people/leave,/app/payroll,/app/finance/invoices,/app/finance/customers/new,/app/automation,/app/automation/history,/admin/people,/admin/roles').split(',');
(async () => {
  const browser = await chromium.launch();
  const found = {};
  let checked = 0;
  for (const width of [390, 768, 1280]) {
    for (const path of pages) {
      const ctx = await browser.newContext({ viewport: { width, height: 900 } });
      if (path !== '/sign-in') await ctx.addCookies([{ name: '__Host-session', value: token, domain: new URL(base).hostname, path: '/', secure: true, httpOnly: true, sameSite: 'Strict' }]);
      const page = await ctx.newPage();
      const res = await page.goto(base + path);
      if (res.status() >= 400) { console.log(`${width} ${path} answered ${res.status()}`); await ctx.close(); continue; }
      await page.evaluate(axe);
      const out = await page.evaluate(() => axe.run(document, { runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'best-practice'] } }));
      checked++;
      for (const v of out.violations) {
        const key = `${v.impact} ${v.id}`;
        (found[key] ??= { help: v.help, where: new Set() }).where.add(`${width}${path}`);
      }
      await ctx.close();
    }
  }
  await browser.close();
  console.log(`checked ${checked} page views`);
  for (const [key, v] of Object.entries(found)) console.log(`${key}: ${v.help} (${v.where.size} views)`);
  process.exit(Object.keys(found).some((k) => /^(serious|critical)/.test(k)) ? 1 : 0);
})();
