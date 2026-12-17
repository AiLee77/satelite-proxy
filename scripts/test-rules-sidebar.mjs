import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
await check(async (page,nav,call) => {
  await nav('设置');
  await page.getByText('规则',{exact:true}).first().click();
  const items = page.locator('.ruleset-list [data-ruleset-id]');
  await items.first().waitFor();
  assert.equal(await items.count(),24);
  for (const zoom of [1,1.25,1.5]) {
    await page.evaluate(zoom=>document.body.style.zoom=String(zoom),zoom);
    const last=items.last();
    await last.scrollIntoViewIfNeeded();
    await last.click();
    await page.waitForFunction(()=>calls.some(([cmd,args])=>cmd==='get_rule_set' && args.id==='s23'));
    await last.locator('.rule-menu-trigger').click();
    await last.locator('.rule-menu-pop').waitFor();
    await last.locator('.rule-menu-trigger').click();
    await items.first().click();
  }
  assert.equal((await call('get_rule_set')).id,'s0');
});
