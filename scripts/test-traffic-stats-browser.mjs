import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
await check(async (page,nav,call)=>{
  await nav('连接');
  await page.locator('[data-traffic-menu] button').click();
  await page.getByRole('menuitem',{name:'流量统计'}).click();
  await call('get_traffic_breakdown');
  const table=page.locator('.traffic-stats-table table');
  await table.waitFor();
  assert.equal(await table.locator('tbody tr').count(),3);
  assert.match(await table.innerText(),/未分类/);
  for (const width of [960,1280]) {
    await page.setViewportSize({width,height:720});
    assert.ok(await table.evaluate(el=>el.getBoundingClientRect().right<=innerWidth));
  }
  await page.waitForFunction(()=>calls.filter(([c])=>c==='get_traffic_breakdown').length>=2);
  await page.locator('.modal-header button').click();
  await table.waitFor({state:'detached'});
});
