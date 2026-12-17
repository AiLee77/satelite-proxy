import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
await check(async (page,nav,call)=>{
  await nav('设置');
  await page.getByText('内核设置',{exact:true}).click();
  const card=page.locator('.core-groups');
  await card.locator('summary').waitFor();
  assert.equal(await card.evaluate(e=>e.open),false);
  await card.locator('summary').click();
  await call('get_mihomo_groups');
  const ini='[custom]\ncustom_proxy_group=Example`select`[]DIRECT`.*';
  await card.locator('textarea').fill(ini);
  await card.getByRole('switch').click();
  await card.getByText(/保存/).first().click();
  assert.deepEqual(await call('save_mihomo_groups'),{enabled:true,ini});
  await nav('节点');
  await page.locator('[data-node-id="b"]').click();
  assert.equal((await call('set_current_node')).nodeId,'b');
},{core_type:'mihomo',multi_core_enabled:false});
