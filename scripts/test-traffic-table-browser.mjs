import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
await check(async (page,nav,call)=>{
  await nav('连接');
  for(const [tab,cmd] of [['连接中','list_connection_changes'],['已关闭','list_requests'],['失败','list_request_failures']]) {
    await page.locator('.traffic-header .glass-seg').getByText(tab,{exact:true}).click();
    await call(cmd);
    const table=page.locator('.traffic-panel table');
    await table.waitFor();
    assert.match(await table.innerText(),/example.test/);
    assert.ok(await table.evaluate(el=>el.closest('.table-wrap').getBoundingClientRect().right<=innerWidth));
    assert.equal(await page.locator('.traffic-panel').count(),1);
  }
});
