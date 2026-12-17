import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
await check(async (page,nav,call)=>{
  await nav('订阅');
  for(const screen of [false,true]) {
    await page.getByText('添加配置',{exact:true}).first().click();
    const modal=page.locator('.config-add-modal');
    await modal.getByText(screen?'扫描屏幕二维码':'识别二维码图片',{exact:true}).click();
    await call(screen?'capture_qr_screen':'read_qr_image');
    await page.waitForFunction(screen=>screen ? document.querySelector('textarea.config-paste')?.value.includes('edge.node') : document.querySelector('input[placeholder="https://…"]')?.value==='https://example.test/sub',screen);
    assert.equal(await page.evaluate(()=>calls.some(([c])=>c.startsWith('add_subscription_'))),false);
    await modal.getByText('取消',{exact:true}).click();
  }
});
