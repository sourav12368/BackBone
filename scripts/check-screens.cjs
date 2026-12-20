// Run only against the disposable Compose install. Never print the test cookie.
const { chromium } = require('playwright-core');
const axe = require('axe-core');
const fs = require('node:fs');
const assert = require('node:assert/strict');

async function check() {
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  const token = fs.readFileSync(0, 'utf8').trim().split('=')[1];
  const browser = await chromium.launch({channel: 'chrome', headless: true});
  try {
    const origin = 'http://localhost:8080';
    const context = await browser.newContext();
    const page = await context.newPage();
    for (const route of ['/sign-in', '/password-reset', '/password-reset/confirm', '/settings/region', '/admin/brand', '/admin/people']) {
      if (route.includes('settings')) {
        // Let Chrome apply the host-only cookie as an HTTP response on localhost.
        await page.route(origin + '/test-session', route => route.fulfill({
          status: 200, contentType: 'text/html', body: '<!doctype html>',
          headers: {'Set-Cookie': '__Host-session=' + token + '; Path=/; Secure; HttpOnly; SameSite=Strict'}
        }), {times: 1});
        await page.goto(origin + '/test-session');
        assert((await context.cookies(origin)).some(cookie => cookie.name === '__Host-session'));
      }
      const response = await page.goto(origin + route);
      assert.equal(response.status(), 200);
      assert.equal(await page.locator('h1').count(), 1);
      assert.equal(await page.evaluate(() => document.styleSheets.length), 2);
      await page.evaluate(axe.source);
      for (const width of [360, 768, 1280]) {
        await page.setViewportSize({width, height: 850});
        assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
        const issues = await page.evaluate(async () => (await axe.run()).violations
          .filter(v => ['serious','critical'].includes(v.impact))
          .map(v => [v.id, v.nodes.map(n => [n.target,n.failureSummary])]));
        assert.deepEqual(issues, []);
        console.log(route, width, 'layout and axe passed');
      }
    }
    await page.goto(origin + '/settings/region');
    await page.locator('[name=currency]').selectOption('EUR');
    await page.locator('[name=timezone]').selectOption('Europe/Paris');
    await page.locator('[name=week_start]').selectOption('7');
    await page.locator('form[action="/settings/region"] button').click();
    await page.getByRole('status').waitFor({timeout: 10000});
    await page.goto(origin + '/settings/region');
    assert.equal(await page.locator('[name=currency]').inputValue(), 'EUR');
    assert.equal(await page.locator('[name=timezone]').inputValue(), 'Europe/Paris');
    assert.equal(await page.locator('[name=week_start]').inputValue(), '7');
    await page.setViewportSize({width: 360, height: 850});
    await page.goto(origin + '/admin/people');
    const inviteEmail = `smoke-${Date.now()}@example.invalid`;
    await page.locator('form[action="/admin/people/invite"] [name=name]').fill('Smoke Staff');
    await page.locator('form[action="/admin/people/invite"] [name=email]').fill(inviteEmail);
    await page.locator('form[action="/admin/people/invite"] button').click();
    await page.getByRole('status').waitFor({timeout: 10000});
    assert((await page.locator('main').innerText()).includes(inviteEmail));
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await page.evaluate(axe.source);
    assert.deepEqual(await page.evaluate(async () => (await axe.run()).violations
      .filter(v => ['serious','critical'].includes(v.impact)).map(v => v.id)), []);
    await page.locator('form[action="/admin/people/invite"] [name=name]').fill('Smoke Staff');
    await page.locator('form[action="/admin/people/invite"] [name=email]').fill(inviteEmail);
    await page.locator('form[action="/admin/people/invite"] button').click();
    await page.getByRole('alert').waitFor({timeout: 10000});
    const invitedCard = page.locator('li', {hasText: inviteEmail});
    await invitedCard.locator('details summary', {hasText: 'Deactivate'}).click();
    await invitedCard.locator('input[name=confirm]').check();
    await invitedCard.locator('form[action$="/deactivate"] button').click();
    await page.getByRole('status').waitFor({timeout: 10000});
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    // The signed-in frame: full menu page, no overflow, reachable navigation, no serious axe issues.
    for (const width of [360, 768, 1280]) {
      await page.setViewportSize({width, height: 850});
      await page.goto(origin + '/menu');
      assert.equal(await page.locator('h1').count(), 1);
      assert((await page.locator('nav:visible').count()) >= 1);
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      await page.evaluate(axe.source);
      const issues = await page.evaluate(async () => (await axe.run()).violations
        .filter(v => ['serious','critical'].includes(v.impact)).map(v => v.id));
      assert.deepEqual(issues, []);
      console.log('/menu', width, 'frame, layout and axe passed');
    }
  } finally {
    await browser.close();
  }
}
check().catch(error => {console.error(error.message); process.exitCode = 1;});
