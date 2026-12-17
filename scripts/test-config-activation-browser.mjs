import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
await check(async (page,nav,call)=>{
  await nav('订阅');
  const cards=page.locator('.sub-card');
  await cards.first().waitFor();
  assert.equal(await cards.count(),2);
  const active=page.locator('.sub-card.enabled h3');
  assert.match(await active.innerText(),/Fixture a/);
  await cards.filter({hasText:'Fixture b'}).click();
  assert.equal((await call('activate_subscription')).id,'b');
  assert.match(await active.innerText(),/Fixture b/);
  await cards.first().locator('.sub-menu-trigger').click();
  await page.getByRole('menu').waitFor();
  assert.equal(await page.evaluate(()=>calls.filter(([c])=>c==='activate_subscription').length),1);
});
