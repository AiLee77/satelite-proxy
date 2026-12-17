import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
await check(async (page,nav,call)=>{
  await nav('节点');
  const modal=page.getByRole('alertdialog');
  for (const [selector,n] of [['.nodes-timeout-action',1],['.nodes-failure-action',2]]) {
    await page.locator(selector).click();
    assert.match(await modal.innerText(),new RegExp(`${n} 条代理链`));
    await modal.getByText('取消',{exact:true}).click();
  }
  assert.equal(await page.evaluate(()=>calls.some(([c])=>c==='delete_nodes')),false);
  await page.locator('.nodes-toolbar .search').fill('Node');
  await page.locator('[data-node-toolbar-menu] .sub-menu-trigger').click();
  await page.getByText(/删除搜索结果中的节点/).click();
  assert.match(await modal.innerText(),/2 条代理链/);
  await modal.getByRole('button',{name:'删除',exact:true}).click();
  const args=await call('delete_nodes');
  assert.deepEqual(args.ids.sort(),['a','b','c']);
  assert.deepEqual(args.confirmedChains.sort(),['one','two']);
  await page.locator('[data-node-id]').first().waitFor({state:'detached'});
});
