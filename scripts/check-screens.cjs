// Run only against the disposable Compose install. Never print the test cookie.
const { chromium } = require('playwright-core');
const axe = require('axe-core');
const fs = require('node:fs');
const assert = require('node:assert/strict');

async function checkAxeAndOverflow(page, route, width) {
  await page.setViewportSize({width, height: 850});
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${route} @ ${width}px overflowed`);
  await page.evaluate(axe.source);
  const issues = await page.evaluate(async () => (await axe.run()).violations
    .filter(v => ['serious', 'critical'].includes(v.impact))
    .map(v => [v.id, v.nodes.map(n => [n.target, n.failureSummary])]));
  assert.deepEqual(issues, [], `${route} @ ${width}px axe violations: ${JSON.stringify(issues)}`);
}

async function assertToastClear(page, selector, expectedLive) {
  const toast = page.locator(selector);
  await toast.waitFor({timeout: 10000});
  assert.equal(await toast.getAttribute('aria-live'), expectedLive);
  assert.equal(await toast.getAttribute('aria-atomic'), 'true');
  const overlapsHeader = await page.evaluate((sel) => {
    const t = document.querySelector(sel)?.getBoundingClientRect();
    const h = document.querySelector('header')?.getBoundingClientRect();
    if (!t || !h) return false;
    return !(t.bottom <= h.top || t.top >= h.bottom || t.right <= h.left || t.left >= h.right);
  }, selector);
  assert.equal(overlapsHeader, false, `${selector} overlaps sticky header`);
}

async function check() {
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  const token = fs.readFileSync(0, 'utf8').trim().split('=')[1];
  const browser = await chromium.launch({channel: 'chrome', headless: true});
  try {
    const origin = 'http://localhost:8080';
    const context = await browser.newContext();
    const page = await context.newPage();
    for (const route of ['/sign-in', '/password-reset', '/password-reset/confirm', '/settings/region', '/admin/brand', '/admin/people', '/admin/roles', '/admin/groups', '/admin/plugins', '/admin/view-as', '/admin/activity', '/admin/gdpr', '/admin/gdpr/retention']) {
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
      for (const width of [360, 768, 1280]) {
        await checkAxeAndOverflow(page, route, width);
        console.log(route, width, 'layout and axe passed');
      }
    }
    await page.goto(origin + '/settings/region');
    await page.locator('[name=currency]').selectOption('EUR');
    await page.locator('[name=timezone]').selectOption('Europe/Paris');
    await page.locator('[name=week_start]').selectOption('7');
    await page.locator('form[action="/settings/region"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    await checkAxeAndOverflow(page, '/settings/region#toast', 360);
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
    await assertToastClear(page, '[role="status"]', 'polite');
    assert((await page.locator('main').innerText()).includes(inviteEmail));
    await checkAxeAndOverflow(page, '/admin/people#invited', 360);
    await page.locator('form[action="/admin/people/invite"] [name=name]').fill('Smoke Staff');
    await page.locator('form[action="/admin/people/invite"] [name=email]').fill(inviteEmail);
    await page.locator('form[action="/admin/people/invite"] button').click();
    await assertToastClear(page, '[role="alert"]', 'assertive');
    await checkAxeAndOverflow(page, '/admin/people#alert', 360);

    // Create and edit a role card and assign it to the invited staff member at 360 px.
    await page.goto(origin + '/admin/roles');
    await page.locator('form[action="/admin/roles/save"] [name=name]').fill('Coordinator');
    await page.locator('form[action="/admin/roles/save"] select[name="perm:my_work.view"]').selectOption('all');
    await page.locator('form[action="/admin/roles/save"] select[name="perm:leads.view"]').selectOption('own');
    await page.locator('form[action="/admin/roles/save"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    const createdRolesText = await page.locator('main').innerText();
    assert(createdRolesText.includes('Coordinator'));
    assert(createdRolesText.includes('Open My work: All'));
    assert(createdRolesText.includes('View leads: Own'));
    await checkAxeAndOverflow(page, '/admin/roles#created', 360);

    await page.locator('li', {hasText: 'Coordinator'}).locator('a', {hasText: 'Edit role and grid'}).click();
    assert.equal(await page.locator('form[action="/admin/roles/save"] select[name="perm:leads.view"]').inputValue(), 'own');
    await page.locator('form[action="/admin/roles/save"] select[name="perm:leads.view"]').selectOption('team');
    await page.locator('form[action="/admin/roles/save"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    assert((await page.locator('main').innerText()).includes('View leads: Team'));
    await checkAxeAndOverflow(page, '/admin/roles#edited', 360);

    const assignForm = page.locator('form[action="/admin/roles/assign"]:has(select[name="person"])');
    const invitedPersonVal = await assignForm
      .locator('select[name="person"] option', {hasText: 'Smoke Staff'})
      .first()
      .getAttribute('value');
    const coordinatorRoleVal = await assignForm
      .locator('select[name="role"] option', {hasText: 'Coordinator'})
      .first()
      .getAttribute('value');
    assert(invitedPersonVal && coordinatorRoleVal);
    await assignForm.locator('select[name="person"]').selectOption(invitedPersonVal);
    await assignForm.locator('select[name="role"]').selectOption(coordinatorRoleVal);
    await assignForm.locator('select[name="assigned"]').selectOption('true');
    await assignForm.locator('button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    const coordinatorCardText = await page.locator('li', {hasText: 'Coordinator'}).first().innerText();
    assert(coordinatorCardText.includes('Smoke Staff (Invited)'));
    assert(coordinatorCardText.includes('1 staff'));
    await checkAxeAndOverflow(page, '/admin/roles#assigned', 360);

    await assignForm.locator('select[name="person"]').selectOption(invitedPersonVal);
    await assignForm.locator('select[name="role"]').selectOption(coordinatorRoleVal);
    await assignForm.locator('select[name="assigned"]').selectOption('true');
    await assignForm.locator('button').click();
    await assertToastClear(page, '[role="alert"]', 'assertive');
    await checkAxeAndOverflow(page, '/admin/roles#conflict', 360);

    // Owner plugin restriction on Coordinator keeps View leads truthfully Off across a rename and restores Own/Team afterwards.
    await page.goto(origin + `/admin/plugins?role=${coordinatorRoleVal}`);
    await page.locator('li', {hasText: 'Leads'}).locator('button', {hasText: 'Restrict Leads'}).click();
    await assertToastClear(page, '[role="status"]', 'polite');
    await checkAxeAndOverflow(page, '/admin/plugins#restricted', 360);

    await page.goto(origin + `/admin/roles?role=${coordinatorRoleVal}`);
    const restrictedHtml = await page.locator('main').innerText();
    assert(restrictedHtml.includes('View leads: Off (owner switch)'));
    assert(restrictedHtml.includes('Restore in Plugins'));
    assert(await page.locator('select#locked-leads\\.view').isDisabled());
    await page.locator('form[action="/admin/roles/save"] [name=name]').fill('Lead Coordinator');
    await page.locator('form[action="/admin/roles/save"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    const renamedText = await page.locator('main').innerText();
    assert(renamedText.includes('Lead Coordinator'));
    assert(renamedText.includes('View leads: Off (owner switch)'));
    await checkAxeAndOverflow(page, '/admin/roles#restricted-renamed', 360);

    await page.goto(origin + `/admin/plugins?role=${coordinatorRoleVal}`);
    await page.locator('li', {hasText: 'Leads'}).locator('button', {hasText: 'Allow Leads'}).click();
    await assertToastClear(page, '[role="status"]', 'polite');

    await page.goto(origin + '/admin/roles');
    assert((await page.locator('li', {hasText: 'Lead Coordinator'}).first().innerText()).includes('View leads: Team'));

    // Create, rename, inspect detail and manage membership for a group at 360 px.
    await page.goto(origin + '/admin/groups');
    assert((await page.locator('main').innerText()).includes('No groups yet'));
    await page.locator('form[action="/admin/groups/save"] [name=name]').fill('Operations');
    await page.locator('form[action="/admin/groups/save"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    const createdGroupText = await page.locator('main').innerText();
    assert(createdGroupText.includes('Operations'));
    assert(createdGroupText.includes('0 staff'));
    await checkAxeAndOverflow(page, '/admin/groups#created', 360);

    await page.locator('li', {hasText: 'Operations'}).locator('a', {hasText: 'Edit group'}).click();
    assert.equal(await page.locator('form[action="/admin/groups/save"] [name=name]').inputValue(), 'Operations');
    assert((await page.locator('main').innerText()).includes('Editing now'));
    await page.locator('form[action="/admin/groups/save"] [name=name]').fill('Ops Team');
    await page.locator('form[action="/admin/groups/save"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    assert((await page.locator('main').innerText()).includes('Ops Team'));
    await checkAxeAndOverflow(page, '/admin/groups#renamed', 360);

    const groupMemberForm = page.locator('form[action="/admin/groups/member"]:has(select[name="person"])');
    const groupPersonVal = await groupMemberForm
      .locator('select[name="person"] option', {hasText: 'Smoke Staff'})
      .first()
      .getAttribute('value');
    const opsGroupVal = await groupMemberForm
      .locator('select[name="group"] option', {hasText: 'Ops Team'})
      .first()
      .getAttribute('value');
    assert(groupPersonVal && opsGroupVal);
    await groupMemberForm.locator('select[name="person"]').selectOption(groupPersonVal);
    await groupMemberForm.locator('select[name="group"]').selectOption(opsGroupVal);
    await groupMemberForm.locator('select[name="member"]').selectOption('true');
    await groupMemberForm.locator('button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    const opsCardText = await page.locator('li', {hasText: 'Ops Team'}).first().innerText();
    assert(opsCardText.includes('Smoke Staff (Invited)'));
    assert(opsCardText.includes('1 staff'));
    await checkAxeAndOverflow(page, '/admin/groups#member-added', 360);

    await groupMemberForm.locator('select[name="person"]').selectOption(groupPersonVal);
    await groupMemberForm.locator('select[name="group"]').selectOption(opsGroupVal);
    await groupMemberForm.locator('select[name="member"]').selectOption('true');
    await groupMemberForm.locator('button').click();
    await assertToastClear(page, '[role="alert"]', 'assertive');
    await checkAxeAndOverflow(page, '/admin/groups#member-conflict', 360);

    await page.locator('li', {hasText: 'Ops Team'}).first().locator('form[action="/admin/groups/member"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    const opsClearedText = await page.locator('li', {hasText: 'Ops Team'}).first().innerText();
    assert(opsClearedText.includes('0 staff'));
    assert(opsClearedText.includes('No staff members in this group yet.'));
    await checkAxeAndOverflow(page, '/admin/groups#member-removed', 360);

    await page.goto(origin + '/admin/people');
    const invitedCard = page.locator('li', {hasText: inviteEmail});
    assert((await invitedCard.innerText()).includes('Lead Coordinator'));
    await invitedCard.locator('details summary', {hasText: 'Deactivate'}).click();
    await invitedCard.locator('input[name=confirm]').check();
    await invitedCard.locator('form[action$="/deactivate"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));

    // Enabled plugin metadata drives navigation across desktop and mobile shell frames.
    const disabledResp = await page.goto(origin + '/app/my_work');
    assert.equal(disabledResp.status(), 404);
    await page.goto(origin + '/menu');
    assert.equal(await page.locator('a[href="/app/my_work"]').count(), 0);
    const enableResp = await page.request.post(origin + '/api/plugins', {
      headers: {Origin: origin},
      form: {plugin: 'my_work', enabled: 'true'},
    });
    assert.equal(enableResp.status(), 204);
    const pluginListResp = await page.request.get(origin + '/api/plugins');
    assert.equal(pluginListResp.status(), 200);
    assert.deepEqual(await pluginListResp.json(), ['my_work']);

    for (const width of [360, 768, 1280]) {
      await page.goto(origin + '/menu');
      await checkAxeAndOverflow(page, '/menu', width);
      assert.equal(await page.locator('h1').count(), 1);
      assert((await page.locator('nav:visible a[href="/app/my_work"]').count()) >= 1);
      if (width < 1024) {
        assert.equal(await page.locator('nav[aria-label="Quick links"]:visible').count(), 1);
        assert.equal(await page.locator('nav[aria-label="Main menu"]:visible').count(), 0);
      } else {
        assert.equal(await page.locator('nav[aria-label="Main menu"]:visible').count(), 1);
        assert.equal(await page.locator('nav[aria-label="Quick links"]:visible').count(), 0);
      }
      const pluginResp = await page.goto(origin + '/app/my_work');
      assert.equal(pluginResp.status(), 200);
      assert((await page.locator('main').innerText()).includes('Nothing here yet'));
      assert((await page.locator('nav:visible a[href="/app/my_work"][aria-current="page"]').count()) >= 1);
      await checkAxeAndOverflow(page, '/app/my_work', width);
      console.log('/menu and /app/my_work', width, 'plugin nav, layout and axe passed');
    }

    // Accessible mobile navigation & keyboard traversal at 360 px.
    await page.setViewportSize({width: 360, height: 850});
    await page.goto(origin + '/menu');
    const mobileTapMin = await page.evaluate(() =>
      Math.min(...Array.from(document.querySelectorAll('nav[aria-label="Quick links"] a'))
        .map(a => a.getBoundingClientRect().height)));
    assert(mobileTapMin >= 44, `mobile tap target too small: ${mobileTapMin}`);
    await page.keyboard.press('Tab');
    assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('href')), '#main');
    await page.keyboard.press('Enter');
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'main');

    // Light and dark themes (prefers-color-scheme and explicit shell toggle) maintain contrast.
    const lightBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    await page.emulateMedia({colorScheme: 'dark'});
    await page.reload();
    const systemDarkBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    assert.notEqual(systemDarkBg, lightBg);
    await checkAxeAndOverflow(page, '/menu#system-dark', 360);
    await page.emulateMedia({colorScheme: 'light'});
    await page.reload();

    await Promise.all([
      page.waitForNavigation(),
      page.locator('form[action="/theme"] button').click(),
    ]);
    assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
    assert.equal(await page.evaluate(() => getComputedStyle(document.body).backgroundColor), systemDarkBg);
    for (const themedRoute of ['/menu', '/settings/region', '/admin/brand', '/admin/people', '/admin/roles', '/admin/groups', '/admin/plugins', '/admin/view-as', '/admin/activity', '/admin/gdpr', '/admin/gdpr/retention', '/app/my_work']) {
      await page.goto(origin + themedRoute);
      assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
      for (const width of [360, 1280]) {
        await checkAxeAndOverflow(page, `${themedRoute}#dark`, width);
      }
    }
    await Promise.all([
      page.waitForNavigation(),
      page.locator('form[action="/theme"] button').click(),
    ]);
    assert.equal(await page.locator('html').getAttribute('data-theme'), 'light');
    assert.equal(await page.evaluate(() => getComputedStyle(document.body).backgroundColor), lightBg);

    const disableResp = await page.request.post(origin + '/api/plugins', {
      headers: {Origin: origin},
      form: {plugin: 'my_work', enabled: 'false'},
    });
    assert.equal(disableResp.status(), 204);
    assert.equal((await page.goto(origin + '/app/my_work')).status(), 404);

    // Full #130 mobile owner journey at 360 px: invite, create role with enabled plugin grant,
    // assign, view-as preview, restrict for role, re-preview verification, and activity sentences + references.
    await page.setViewportSize({width: 360, height: 850});
    for (const plugin of ['my_work', 'leads']) {
      const resp = await page.request.post(origin + '/api/plugins', {
        headers: {Origin: origin},
        form: {plugin, enabled: 'true'},
      });
      assert.equal(resp.status(), 204);
    }

    await page.goto(origin + '/admin/people');
    const journeyEmail = `journey-${Date.now()}@example.invalid`;
    await page.locator('form[action="/admin/people/invite"] [name=name]').fill('Journey Staff');
    await page.locator('form[action="/admin/people/invite"] [name=email]').fill(journeyEmail);
    await page.locator('form[action="/admin/people/invite"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    assert((await page.locator('main').innerText()).includes(journeyEmail));
    await checkAxeAndOverflow(page, '/admin/people#journey-invited', 360);

    await page.goto(origin + '/admin/roles');
    await page.locator('form[action="/admin/roles/save"] [name=name]').fill('Journey Role');
    await page.locator('form[action="/admin/roles/save"] select[name="perm:my_work.view"]').selectOption('all');
    await page.locator('form[action="/admin/roles/save"] select[name="perm:leads.view"]').selectOption('all');
    await page.locator('form[action="/admin/roles/save"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    assert((await page.locator('main').innerText()).includes('Journey Role'));
    await checkAxeAndOverflow(page, '/admin/roles#journey-role', 360);

    const journeyAssignForm = page.locator('form[action="/admin/roles/assign"]:has(select[name="person"])');
    const journeyPersonId = await journeyAssignForm
      .locator('select[name="person"] option', {hasText: 'Journey Staff'})
      .first()
      .getAttribute('value');
    const journeyRoleId = await journeyAssignForm
      .locator('select[name="role"] option', {hasText: 'Journey Role'})
      .first()
      .getAttribute('value');
    assert(journeyPersonId && journeyRoleId);
    await journeyAssignForm.locator('select[name="person"]').selectOption(journeyPersonId);
    await journeyAssignForm.locator('select[name="role"]').selectOption(journeyRoleId);
    await journeyAssignForm.locator('select[name="assigned"]').selectOption('true');
    await journeyAssignForm.locator('button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    assert((await page.locator('li', {hasText: 'Journey Role'}).first().innerText()).includes('Journey Staff (Invited)'));
    await checkAxeAndOverflow(page, '/admin/roles#journey-assigned', 360);

    await page.goto(origin + '/admin/view-as');
    await page.locator('form[action="/admin/view-as"] select[name="person"]').selectOption(journeyPersonId);
    await page.locator('form[action="/admin/view-as"] button').click();
    const previewMain = await page.locator('main').innerText();
    assert(previewMain.includes('Read-only preview'));
    assert(previewMain.includes('Viewing as Journey Staff'));
    assert(previewMain.includes('Invited'));
    assert(previewMain.includes('Journey Role'));
    assert(previewMain.includes('Open My work: All'));
    assert(previewMain.includes('View leads: All'));
    const previewNavText = await page.locator('main section', {hasText: 'Menu preview'}).innerText();
    assert(previewNavText.includes('My work'));
    assert(previewNavText.includes('Leads'));
    for (const width of [360, 768, 1280]) {
      await checkAxeAndOverflow(page, '/admin/view-as#preview', width);
    }
    await page.setViewportSize({width: 360, height: 850});
    await page.locator('a[href="/admin/view-as"]', {hasText: 'Exit view-as'}).click();
    assert(!(await page.locator('main').innerText()).includes('Viewing as Journey Staff'));
    await checkAxeAndOverflow(page, '/admin/view-as#exited', 360);

    await page.goto(origin + `/admin/plugins?role=${journeyRoleId}`);
    await page.locator('li', {hasText: 'Leads'}).locator('button', {hasText: 'Restrict Leads'}).click();
    await assertToastClear(page, '[role="status"]', 'polite');
    await checkAxeAndOverflow(page, '/admin/plugins#journey-restricted', 360);

    await page.goto(origin + '/admin/view-as');
    await page.locator('form[action="/admin/view-as"] select[name="person"]').selectOption(journeyPersonId);
    await page.locator('form[action="/admin/view-as"] button').click();
    const restrictedPreviewMain = await page.locator('main').innerText();
    assert(restrictedPreviewMain.includes('Viewing as Journey Staff'));
    assert(restrictedPreviewMain.includes('Open My work: All'));
    assert(restrictedPreviewMain.includes('View leads: No access'));
    const restrictedNavText = await page.locator('main section', {hasText: 'Menu preview'}).innerText();
    assert(restrictedNavText.includes('My work'));
    assert(!restrictedNavText.includes('Leads'));
    for (const width of [360, 768, 1280]) {
      await checkAxeAndOverflow(page, '/admin/view-as#repreview-restricted', width);
    }
    await page.setViewportSize({width: 360, height: 850});
    await page.locator('a[href="/admin/view-as"]', {hasText: 'Exit view-as'}).click();

    for (const plugin of ['leads', 'my_work']) {
      const resp = await page.request.post(origin + '/api/plugins', {
        headers: {Origin: origin},
        form: {plugin, enabled: 'false'},
      });
      assert.equal(resp.status(), 204);
    }

    // Verify M2 activity log sentences at 360 px: readable, reference-only, and accessible.
    await page.setViewportSize({width: 360, height: 850});
    const activityResp = await page.goto(origin + '/admin/activity');
    assert.equal(activityResp.status(), 200);
    assert.equal(await page.locator('h1').innerText(), 'Activity log');
    const activityText = await page.locator('main').innerText();
    assert(activityText.includes('invited staff member'));
    assert(activityText.includes('saved role'));
    assert(activityText.includes('updated role membership for staff member'));
    assert(activityText.includes('saved group'));
    assert(activityText.includes('updated membership for group'));
    assert(activityText.includes('deactivated staff member'));
    assert(activityText.includes('changed feature switch'));
    assert(activityText.includes(`invited staff member ${journeyPersonId}`));
    assert(activityText.includes(`saved role ${journeyRoleId}`));
    assert(activityText.includes(`updated role membership for staff member ${journeyPersonId}`));
    assert(activityText.includes(`updated feature access for role ${journeyRoleId}`));
    assert.equal(activityText.split(`previewed access as staff member ${journeyPersonId}`).length - 1, 2);
    assert(!activityText.includes(inviteEmail));
    assert(!activityText.includes(journeyEmail));
    assert(!activityText.includes('Smoke Staff'));
    assert(!activityText.includes('Journey Staff'));
    assert(!activityText.includes('Ops Team'));
    assert(!activityText.includes('core.'));
    await checkAxeAndOverflow(page, '/admin/activity#populated', 360);

    // Verify GDPR tools hub and read-only retention screen at 360 px with keyboard traversal and axe.
    await page.setViewportSize({width: 360, height: 850});
    const gdprResp = await page.goto(origin + '/admin/gdpr');
    assert.equal(gdprResp.status(), 200);
    assert.equal(await page.locator('h1').innerText(), 'GDPR tools');
    const gdprText = await page.locator('main').innerText();
    assert(gdprText.includes('8 processing activities recorded.'));
    assert(gdprText.includes('No breaches recorded yet.'));
    assert(gdprText.includes('Impact assessments'));
    assert(gdprText.includes('No impact assessments recorded yet.'));
    assert(gdprText.includes('8 data types configured (0 in force).'));
    assert(!gdprText.toLowerCase().includes('dpia'));
    assert.equal(await page.locator('main a[href="/gdpr/processing-register.csv"]').count(), 1);
    assert.equal(await page.locator('main a[href="/gdpr/breach-register.csv"]').count(), 1);
    const breachPdfLink = page.locator('main a[href="/gdpr/breach-register.pdf"]');
    assert.equal(await breachPdfLink.count(), 1);
    assert.equal(await breachPdfLink.innerText(), 'Download breach register (PDF)');
    const dpiaLink = page.locator('main a[href="/gdpr/dpia-register.csv"]');
    assert.equal(await dpiaLink.count(), 1);
    assert.equal(await dpiaLink.innerText(), 'Download impact assessment register (CSV)');
    assert.equal(await page.locator('main a[href="/admin/gdpr/retention"]').count(), 1);
    assert.equal(await page.locator('main a[href="/admin/people"]').count(), 1);
    assert.equal(await page.locator('main a[href="/gdpr/consent"]').count(), 1);
    await checkAxeAndOverflow(page, '/admin/gdpr#populated', 360);

    const procCsvResp = await page.request.get(origin + '/gdpr/processing-register.csv');
    assert.equal(procCsvResp.status(), 200);
    assert(procCsvResp.headers()['content-type'].includes('text/csv'));
    const breachCsvResp = await page.request.get(origin + '/gdpr/breach-register.csv');
    assert.equal(breachCsvResp.status(), 200);
    assert(breachCsvResp.headers()['content-type'].includes('text/csv'));
    const [breachPdfResp, breachPdfDownload] = await Promise.all([
      page.waitForResponse(
        r => new URL(r.url()).pathname === '/gdpr/breach-register.pdf',
      ),
      page.waitForEvent('download'),
      breachPdfLink.click(),
    ]);
    assert.equal(breachPdfResp.status(), 200);
    assert.equal(breachPdfResp.headers()['content-type'], 'application/pdf');
    assert.equal(breachPdfResp.headers()['cache-control'], 'no-store');
    assert.equal(breachPdfResp.headers()['x-content-type-options'], 'nosniff');
    assert.equal(
      breachPdfResp.headers()['content-disposition'],
      'attachment; filename="breach-register.pdf"',
    );
    assert.equal(breachPdfDownload.suggestedFilename(), 'breach-register.pdf');
    const breachPdfPath = await breachPdfDownload.path();
    assert(breachPdfPath);
    const breachPdfBytes = fs.readFileSync(breachPdfPath);
    assert(breachPdfBytes.subarray(0, 5).equals(Buffer.from('%PDF-')));
    assert(breachPdfBytes.toString('latin1').trimEnd().endsWith('%%EOF'));
    const dpiaCsvResp = await page.request.get(origin + '/gdpr/dpia-register.csv');
    assert.equal(dpiaCsvResp.status(), 200);
    assert(dpiaCsvResp.headers()['content-type'].includes('text/csv'));
    assert((await dpiaCsvResp.text()).trim().length > 0);

    await page.locator('a[href="/admin/gdpr/retention"]').focus();
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('href')),
      '/admin/gdpr/retention',
    );
    await Promise.all([
      page.waitForNavigation(),
      page.keyboard.press('Enter'),
    ]);
    assert.equal(new URL(page.url()).pathname, '/admin/gdpr/retention');
    assert.equal(await page.locator('h1').innerText(), 'Retention rules');
    const retentionText = await page.locator('main').innerText();
    assert(retentionText.includes('Staff accounts'));
    assert(retentionText.includes('Not in force'));
    assert(retentionText.includes('36500 days'));
    assert.equal(await page.locator('main form').count(), 0);
    await checkAxeAndOverflow(page, '/admin/gdpr/retention#keyboard', 360);

    await page.locator('main a[href="/admin/gdpr"]').focus();
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('href')),
      '/admin/gdpr',
    );
    await Promise.all([
      page.waitForNavigation(),
      page.keyboard.press('Enter'),
    ]);
    assert.equal(new URL(page.url()).pathname, '/admin/gdpr');

    // Follow consent from GDPR tools at 360 px via keyboard, exercise synthetic consent & duplicate boundary, and return via Menu.
    await page.locator('main a[href="/gdpr/consent"]').focus();
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('href')),
      '/gdpr/consent',
    );
    await Promise.all([
      page.waitForNavigation(),
      page.keyboard.press('Enter'),
    ]);
    assert.equal(new URL(page.url()).pathname, '/gdpr/consent');
    assert.equal(await page.locator('h1').innerText(), 'Your consent');
    await checkAxeAndOverflow(page, '/gdpr/consent#from-gdpr', 360);

    await page.locator('form[action="/gdpr/consent"] [name=purpose]').fill('privacy_mobile_check');
    await page.locator('form[action="/gdpr/consent"] [name=notice_version]').fill('2026-01-v1');
    await page.locator('form[action="/gdpr/consent"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    const consentGivenText = await page.locator('main').innerText();
    assert(consentGivenText.includes('Consent recorded.'));
    assert(consentGivenText.includes('Privacy mobile check'));
    assert(consentGivenText.includes('2026-01-v1'));
    await checkAxeAndOverflow(page, '/gdpr/consent#given', 360);

    await page.locator('form[action="/gdpr/consent"] [name=purpose]').fill('privacy_mobile_check');
    await page.locator('form[action="/gdpr/consent"] [name=notice_version]').fill('2026-01-v1');
    await page.locator('form[action="/gdpr/consent"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    assert((await page.locator('main').innerText()).includes('You have already given consent for that purpose.'));
    await checkAxeAndOverflow(page, '/gdpr/consent#duplicate-boundary', 360);

    await page.locator('form[action="/gdpr/consent/withdraw"] [name=purpose]').fill('privacy_mobile_check');
    await page.locator('form[action="/gdpr/consent/withdraw"] button').click();
    await assertToastClear(page, '[role="status"]', 'polite');
    assert((await page.locator('main').innerText()).includes('Consent withdrawn.'));
    await checkAxeAndOverflow(page, '/gdpr/consent#withdrawn', 360);

    await page.locator('nav[aria-label="Quick links"] a[href="/menu"]').focus();
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('href')),
      '/menu',
    );
    await Promise.all([
      page.waitForNavigation(),
      page.keyboard.press('Enter'),
    ]);
    assert.equal(new URL(page.url()).pathname, '/menu');
    await page.locator('main a[href="/admin/gdpr"]').focus();
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('href')),
      '/admin/gdpr',
    );
    await Promise.all([
      page.waitForNavigation(),
      page.keyboard.press('Enter'),
    ]);
    assert.equal(new URL(page.url()).pathname, '/admin/gdpr');
    assert.equal(await page.locator('h1').innerText(), 'GDPR tools');

    // Follow people/erasure from GDPR tools at 360 px via keyboard, inspect erasure entry point without erasing, and return via Menu.
    await page.locator('main a[href="/admin/people"]').focus();
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('href')),
      '/admin/people',
    );
    await Promise.all([
      page.waitForNavigation(),
      page.keyboard.press('Enter'),
    ]);
    assert.equal(new URL(page.url()).pathname, '/admin/people');
    assert.equal(await page.locator('h1').innerText(), 'People');
    await checkAxeAndOverflow(page, '/admin/people#from-gdpr', 360);

    const selfOwnerCard = page.locator('li', {hasText: 'You'}).first();
    assert.equal(await selfOwnerCard.locator('form[action$="/erase"]').count(), 0);
    const journeyEraseCard = page.locator('li', {hasText: journeyEmail});
    const eraseSummary = journeyEraseCard.locator('details summary', {hasText: 'Erase personal data (GDPR)'});
    await eraseSummary.focus();
    assert.equal(
      await page.evaluate(() => document.activeElement?.tagName),
      'SUMMARY',
    );
    await page.keyboard.press('Enter');
    const eraseForm = journeyEraseCard.locator('form[action$="/erase"]');
    await eraseForm.waitFor({state: 'visible'});
    await page.keyboard.press('Tab');
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('name')),
      'confirm_email',
    );
    assert.equal(await eraseForm.locator('input[name="confirm_email"]').count(), 1);
    assert.equal(await eraseForm.locator('input[name="reason"]').count(), 1);
    assert.equal(await eraseForm.locator('input[name="code"]').count(), 1);
    assert.equal(await eraseForm.locator('button[type="submit"]').innerText(), 'Confirm permanent erasure');
    await checkAxeAndOverflow(page, '/admin/people#erasure-entry', 360);
    assert((await journeyEraseCard.innerText()).includes(journeyEmail));

    await page.locator('nav[aria-label="Quick links"] a[href="/menu"]').focus();
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('href')),
      '/menu',
    );
    await Promise.all([
      page.waitForNavigation(),
      page.keyboard.press('Enter'),
    ]);
    assert.equal(new URL(page.url()).pathname, '/menu');
    await page.locator('main a[href="/admin/gdpr"]').focus();
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('href')),
      '/admin/gdpr',
    );
    await Promise.all([
      page.waitForNavigation(),
      page.keyboard.press('Enter'),
    ]);
    assert.equal(new URL(page.url()).pathname, '/admin/gdpr');
    assert.equal(await page.locator('h1').innerText(), 'GDPR tools');
    await checkAxeAndOverflow(page, '/admin/gdpr#returned', 360);

    // Verify Projects task list screen at 360 px (and 768 / 1280 px + dark mode):
    // disabled 404 -> enabled nav + empty state -> filter form + filtered empty -> invalid query -> disabled 404.
    await page.setViewportSize({width: 360, height: 850});
    assert.equal((await page.goto(origin + '/app/projects')).status(), 404);
    await checkAxeAndOverflow(page, '/app/projects#disabled', 360);

    for (const plugin of ['my_work', 'projects']) {
      const resp = await page.request.post(origin + '/api/plugins', {
        headers: {Origin: origin},
        form: {plugin, enabled: 'true'},
      });
      assert.equal(resp.status(), 204);
    }

    await page.goto(origin + '/menu');
    assert((await page.locator('nav:visible a[href="/app/projects"]').count()) >= 1);
    await checkAxeAndOverflow(page, '/menu#with-projects', 360);

    await page.locator('nav[aria-label="Quick links"] a[href="/app/projects"]').focus();
    await Promise.all([
      page.waitForNavigation(),
      page.keyboard.press('Enter'),
    ]);
    assert.equal(new URL(page.url()).pathname, '/app/projects');
    assert.equal(await page.locator('h1').innerText(), 'Projects');
    assert((await page.locator('main').innerText()).includes('No tasks yet'));
    assert((await page.locator('nav:visible a[href="/app/projects"][aria-current="page"]').count()) >= 1);
    for (const width of [360, 768, 1280]) {
      await checkAxeAndOverflow(page, '/app/projects', width);
    }

    await page.setViewportSize({width: 360, height: 850});
    await page.locator('form[action="/app/projects"] select[name="status"]').selectOption('todo');
    await page.locator('form[action="/app/projects"] input[name="overdue"]').check();
    await Promise.all([
      page.waitForNavigation(),
      page.locator('form[action="/app/projects"] button[type="submit"]').click(),
    ]);
    const filteredUrl = new URL(page.url());
    assert.equal(filteredUrl.pathname, '/app/projects');
    assert.equal(filteredUrl.searchParams.get('status'), 'todo');
    assert.equal(filteredUrl.searchParams.get('overdue'), 'true');
    assert((await page.locator('main').innerText()).includes('No matching tasks'));
    await checkAxeAndOverflow(page, '/app/projects#filtered-empty', 360);

    await Promise.all([
      page.waitForNavigation(),
      page.locator('form[action="/app/projects"] a[href="/app/projects"]').click(),
    ]);
    assert.equal(new URL(page.url()).search, '');
    assert((await page.locator('main').innerText()).includes('No tasks yet'));

    const invalidResp = await page.goto(origin + '/app/projects?status=invalid');
    assert.equal(invalidResp.status(), 400);
    assert((await page.locator('main [role="alert"]').innerText()).includes('Check your task filters and try again.'));
    await checkAxeAndOverflow(page, '/app/projects#invalid', 360);

    await page.goto(origin + '/app/projects');
    await Promise.all([
      page.waitForNavigation(),
      page.locator('form[action="/theme"] button').click(),
    ]);
    assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
    await checkAxeAndOverflow(page, '/app/projects#dark', 360);
    await Promise.all([
      page.waitForNavigation(),
      page.locator('form[action="/theme"] button').click(),
    ]);
    assert.equal(await page.locator('html').getAttribute('data-theme'), 'light');

    for (const plugin of ['projects', 'my_work']) {
      const resp = await page.request.post(origin + '/api/plugins', {
        headers: {Origin: origin},
        form: {plugin, enabled: 'false'},
      });
      assert.equal(resp.status(), 204);
    }
    assert.equal((await page.goto(origin + '/app/projects')).status(), 404);
  } finally {
    await browser.close();
  }
}
check().catch(error => {console.error(error.message); process.exitCode = 1;});
