import assert from 'node:assert/strict';
import { check } from './ui-smoke/session.mjs';
for(const theme of ['day','aerospace']) await check(async (page,nav,call)=>{
  await page.locator('.dash-hero-title').getByText(/Node a/).or(page.locator('.dash-hero-title').filter({hasText:/Node a/})).first().waitFor();
  assert.match(await page.locator('.dash-hero-sub').innerText(),/Fixture a/);
  await call('check_exit_ip');
  await page.locator('.exit-summary').getByText(/203\.0\.113\.7/).waitFor();
  const exit = page.locator('.exit-summary');
  const refresh = exit.locator('.exit-refresh');
  await page.evaluate(() => {
    const bridge = window.__TAURI_INTERNALS__;
    const invoke = bridge.invoke.bind(bridge);
    window.route = {mix_mode:false, enabled_subscription_ids:['a'], core_started_at:1};
    window.probes = [];
    window.hold = {};
    window.release = {};
    window.nextIp = '203.0.113.8';
    bridge.invoke = async (cmd, args) => {
      if (cmd === 'get_proxy_status') return {...await invoke(cmd,args), ...window.route};
      if (cmd === 'list_chains') return [{id:'x',name:'Chain X',hops:[{kind:'node',node_id:'a'},{kind:'node',node_id:'b'}]}];
      const ip = window.nextIp;
      const responses = {
        check_exit_ip:{ip,countryCode:'US',viaProxy:true}, check_ip_metadata:{ip,organization:'Org '+ip},
        test_nodes_latency:{results:[{id:'a',latency_ms:window.delay ?? 215,tested_at:1900000001}]},
        measure_chain_latency:777,chain_selection_status:{chain_id:'x',members:[]},
      };
      if (!(cmd in responses)) return invoke(cmd,args);
      window.probes.push(cmd);
      if (window.hold[cmd]) {
        delete window.hold[cmd];
        await new Promise(resolve => window.release[cmd] = resolve);
      }
      return responses[cmd];
    };
  });
  const change = (patch,ip,holds=[]) => page.evaluate(async ({patch,ip,holds}) => {
    Object.assign(window.route,patch);
    window.nextIp = ip;
    for(const cmd of holds) window.hold[cmd] = true;
    await (await import('/src/api.ts')).getProxyStatus();
  },{patch,ip,holds});
  const count = () => page.evaluate(()=>window.probes.filter(c=>c==='check_exit_ip').length);
  const reading = ip => page.waitForFunction(ip=>document.querySelector('.exit-summary .instrument-value').textContent===ip,ip);
  await change({current_node_id:'chain:x'},'203.0.113.8',['check_ip_metadata','chain_selection_status']);
  await reading('203.0.113.8');
  await page.waitForFunction(()=>window.release.chain_selection_status && window.release.check_ip_metadata);
  await change({current_node_id:'a',config_pending:true},'203.0.113.9');
  await reading('测量中…');
  assert.equal(await refresh.isDisabled(),true);
  assert.doesNotMatch(await page.locator('.dashboard-page').innerText(),/203\.0\.113\.|777 ms|123 ms/);
  assert.equal(await count(),1);
  await change({config_pending:false,config_apply_failed:true},'203.0.113.9');
  await reading('配置应用失败');
  assert.equal(await refresh.isDisabled(),true);
  assert.equal(await exit.getAttribute('aria-busy'),'false');
  await exit.click();
  await page.waitForTimeout(1100);
  await reading('配置应用失败');
  assert.doesNotMatch(await page.locator('.dashboard-page').innerText(),/203\.0\.113\.|777 ms|123 ms/);
  assert.equal(await count(),1,'a retained old core must not supply the new route');
  await change({config_apply_failed:false,core_started_at:2},'203.0.113.10',['check_exit_ip','test_nodes_latency']);
  await page.waitForFunction(()=>window.release.check_exit_ip && window.release.test_nodes_latency);
  await page.evaluate(()=>window.delay=87);
  await change({mix_mode:true},'203.0.113.11');
  await reading('203.0.113.11');
  await page.waitForFunction(()=>document.body.innerText.includes('87 ms'));
  await page.evaluate(()=>Object.values(window.release).forEach(release=>release()));
  await exit.getByText('Org 203.0.113.11').waitFor();
  assert.doesNotMatch(await page.locator('.dashboard-page').innerText(),/203\.0\.113\.(8|10)\b|777 ms|215 ms/);
  assert.equal(await count(),3);
  await change({enabled_subscription_ids:['b','a']},'203.0.113.12');
  await reading('203.0.113.12');
  await change({enabled_subscription_ids:['a','b']},'203.0.113.13');
  await page.waitForTimeout(1150);
  assert.equal(await count(),4,'same scope and ordinary status polls do not remeasure');
  await refresh.press('Enter');
  await reading('203.0.113.13');
  assert.equal(await count(),5);
  await page.evaluate(()=>window.nextIp='2001:db8:1111:2222:3333:4444:5555:6666');
  await refresh.click();
  await reading('2001:db8:1111:2222:3333:4444:5555:6666');
  assert.equal(await count(),6);
  for (const width of [960,1280]) {
    await page.setViewportSize({width,height:720});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth && document.querySelector('.dash-hero').getBoundingClientRect().right<=innerWidth));
    assert.ok(await exit.evaluate(el=>{
      const button=el.querySelector('.exit-refresh');
      const r=button.getBoundingClientRect(), box=el.getBoundingClientRect();
      return r.width>20 && r.left>=box.left && r.right<=box.right && r.bottom<=box.bottom &&
        button.scrollWidth<=button.clientWidth && el.scrollWidth<=el.clientWidth;
    }));
    assert.equal(await page.locator('.topnav-item').count(),7);
  }
  await page.locator('.dash-more-btn').click();
  await page.locator('.dash-more-menu').waitFor();
  assert.ok(await page.evaluate(()=>calls.filter(([c])=>c==='get_core_info').every(([,a])=>a.kind==='singbox')));
},{theme});
