import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
await check(async (page,nav,call)=>{
  await nav('节点');
  const row=page.locator('[data-node-id="b"]');
  await row.click({button:'right'});
  await page.getByRole('menuitem',{name:/测真实延迟/}).click();
  assert.deepEqual((await call('test_nodes_latency')).ids,['b']);
  await row.getByText(/123ms/).waitFor();
  await page.locator('.nodes-toolbar').getByText('测真实延迟',{exact:true}).click();
  await page.waitForFunction(()=>calls.some(([cmd,a])=>cmd==='test_nodes_latency' && a.ids.length===3));
  await page.locator('[data-node-id="c"]').getByText(/123ms/).waitFor();
  await page.getByText('网格',{exact:true}).click();
  await page.locator('.node-card[data-node-id="b"]').getByText(/123ms/).waitFor();
},{core_type:'xray',multi_core_enabled:false});
