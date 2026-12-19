import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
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

  // Same synthetic document as the Rust import + generator tests. Here the
  // bridge is mocked: verify the raw viewer and the skip report only.
  const yaml=await readFile(new URL('../src-tauri/tests/fixtures/warp_mock.yaml',import.meta.url),'utf8');
  await page.evaluate(body=>{
    const bridge=window.__TAURI_INTERNALS__;
    const invoke=bridge.invoke.bind(bridge);
    bridge.invoke=async(cmd,args)=>{
      if(cmd==='get_subscription_raw_config') return body;
      if(cmd==='refresh_subscription') return {
        subscription:{id:'a',name:'Fixture a',format:'clash_yaml',source_display:'mock'},
        node_count:5,skipped_count:2,skipped:[
          {name:'Bad type',reason:'协议不支持：unsupported type: unsupported-fixture'},
          {name:'Missing endpoint',reason:'字段缺失或无效（wireguard）：peers[0] 的 server/port 或 endpoint'},
        ],
      };
      return invoke(cmd,args);
    };
  },yaml);
  await page.getByRole('menuitem',{name:'查看配置'}).click();
  const raw=await page.locator('.raw-config-pre').innerText();
  assert.match(raw,/amnezia-wg-option:/);
  assert.match(raw,/dialer-proxy: 🚀 节点选择/);
  assert.match(raw,/ping: true/);
  assert.match(raw,/handshake-timeout: 15/);
  assert.match(raw,/comp-lzo: adaptive/);
  assert.match(raw,/data-ciphers:/);
  await page.locator('.raw-config-modal .icon-btn').click();
  await cards.first().locator('.sub-menu-trigger').click();
  await page.getByRole('menuitem',{name:'更新',exact:true}).click();
  const report=page.locator('.skipped-nodes-modal');
  assert.match(await report.locator('h2').innerText(),/2 个节点未能导入/);
  assert.match(await report.innerText(),/协议不支持/);
  assert.match(await report.innerText(),/字段缺失或无效.*peers\[0\]/);
  assert.doesNotMatch(await report.innerText(),/VPN Gate|WARP AmneziaWG/);
});
