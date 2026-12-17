import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
for(const theme of ['day','aerospace']) await check(async (page,nav,call)=>{
  await page.locator('.dash-hero-title').getByText(/Node a/).or(page.locator('.dash-hero-title').filter({hasText:/Node a/})).first().waitFor();
  assert.match(await page.locator('.dash-hero-sub').innerText(),/Fixture a/);
  await call('check_exit_ip');
  await page.locator('.exit-summary').getByText(/203\.0\.113\.7/).waitFor();
  for (const width of [960,1280]) {
    await page.setViewportSize({width,height:720});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth && document.querySelector('.dash-hero').getBoundingClientRect().right<=innerWidth));
    assert.equal(await page.locator('.topnav-item').count(),7);
  }
  await page.locator('.dash-more-btn').click();
  await page.locator('.dash-more-menu').waitFor();
  assert.ok(await page.evaluate(()=>calls.filter(([c])=>c==='get_core_info').every(([,a])=>a.kind==='singbox')));
},{theme});
